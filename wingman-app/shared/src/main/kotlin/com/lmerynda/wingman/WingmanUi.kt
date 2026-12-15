package com.lmerynda.wingman

import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectTransformGestures
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Place
import androidx.compose.material.icons.filled.PlayArrow
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material.icons.filled.Search
import androidx.compose.material.icons.filled.Settings
import androidx.compose.material.icons.filled.Star
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import org.json.JSONObject

/** What differs between the phone and the PC: settings storage, image decoding, hotkeys. */
interface Platform {
    /** The PC panel claims the dashboard's F8-F11 presses (/api/dock); the phone has none. */
    val hotkeys: Boolean
    fun string(key: String, default: String): String
    fun putString(key: String, value: String)
    fun stringSet(key: String, default: Set<String>): Set<String>
    fun putStringSet(key: String, value: Set<String>)
    /** A JPEG as an image, scaled down as the screen needs; null when it does not decode. */
    fun decode(bytes: ByteArray): ImageBitmap?
}

/** Dark, with one green for what is on: switches, chips, the tab in front and the lit loop step. */
val WingmanColors = darkColorScheme(
    primary = Color(0xFF6FD3A3), onPrimary = Color(0xFF00382A),
    secondaryContainer = Color(0xFF1E4A3B), onSecondaryContainer = Color(0xFFC2F0DA),
)

private fun monotonicMillis() = System.nanoTime() / 1_000_000

/** The app's screens, one per kind of work (the bottom navigation bar). Settings are a sheet, not a screen. */
enum class Screen(val route: String, val label: String, val icon: ImageVector) {
    MINING("mining", "Mining", Icons.Filled.Search),
    FIGHT("fight", "Fight", Icons.Filled.Star),
    FARM("farm", "Farm", Icons.Filled.Refresh),
    TRAVEL("travel", "Travel", Icons.Filled.Place),
    LIVE("live", "Live", Icons.Filled.PlayArrow),
}

/** What every screen gets: the latest panel and how to act. */
class Controller(
    val panel: Panel,
    val busy: Boolean,
    val farmTargets: Set<String>,
    val setFarmTargets: (Set<String>) -> Unit,
    val mineMethod: MineMethod,
    val setMineMethod: (MineMethod) -> Unit,
    val notify: (String) -> Unit,
    val run: (Command) -> Unit,
    val toggle: (Toggle, Mode) -> Unit,
)

/**
 * The whole app: one screen per kind of work behind a bottom bar, the status and stop buttons on top.
 * `origin` is the dashboard's address; `onOrigin` saves a new one (the phone's setting) or is null
 * when the platform gets it from elsewhere (the PC panel is started with it).
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun WingmanApp(platform: Platform, initialOrigin: String, screen: Screen, onScreen: (Screen) -> Unit,
               onOrigin: ((String) -> Unit)?) {
    var origin by remember { mutableStateOf(initialOrigin) }
    val client = remember(origin) { WingmanClient(origin) }
    var panel by remember { mutableStateOf(Panel.EMPTY) }
    var settingsOpen by remember { mutableStateOf(false) }
    var farmTargets by remember { mutableStateOf(platform.stringSet("farm", FARM_TARGETS.toSet())) }
    var mineMethod by remember { mutableStateOf(runCatching { MineMethod.valueOf(platform.string("mine-method", "FIRST_FOUND")) }.getOrDefault(MineMethod.FIRST_FOUND)) }
    var farmKind by remember { mutableStateOf(runCatching { Mode.valueOf(platform.string("farm-kind", "GEMINO")) }.getOrDefault(Mode.GEMINO)) }
    var dock by remember { mutableStateOf<Dock?>(null) }
    val scope = rememberCoroutineScope()
    val lifecycle = LocalLifecycleOwner.current

    // One read a second while the app is in front; none in the background.
    LaunchedEffect(client) {
        lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
            while (true) { panel = client.panel(); delay(1000) }
        }
    }

    // Stops bypass the one-command-at-a-time gate (Sender): a Stop tap mid-command is never dropped.
    val sender = remember(client) { Sender(scope, client::send) { panel = client.panel() } }

    val controller = Controller(
        panel = panel, busy = sender.busy, farmTargets = farmTargets,
        setFarmTargets = { farmTargets = it; platform.putStringSet("farm", it) },
        mineMethod = mineMethod,
        setMineMethod = { mineMethod = it; platform.putString("mine-method", it.name) },
        notify = { sender.notice = it },
        run = sender::run,
        toggle = { t, mode ->
            val ready = readiness(panel, t, mode, farmTargets)
            when {
                ready.running -> sender.run(stopCommand(t.routine))
                !ready.ok -> sender.notice = ready.why ?: ""
                else -> startCommand(panel, t, mode, farmTargets, mineMethod)?.let { sender.run(it) } ?: run { sender.notice = "Waiting for a still view. Stop the ship." }
            }
        },
    )

    // The effect outlives recompositions: it reads the screen in front now, not the one it started on.
    val front by rememberUpdatedState(Triple(screen, farmKind, controller))
    if (platform.hotkeys) LaunchedEffect(client) {
        // F8 stops everything in the dashboard itself; F9-F11 are requests this panel claims and
        // acts on with its own start checks (dock.html refresh()). Presses expire after 3 s.
        var seen: Long? = null
        while (true) {
            val d = client.dock()
            dock = d
            if (d != null) {
                val last = seen
                if (last == null || d.sequence < last) seen = d.sequence // first read or a restarted server: never replay
                else if (d.sequence > last) {
                    seen = d.sequence
                    val (now, kind, c) = front
                    hotkey(d, now, kind, c) { sequence ->
                        client.send(Command("/api/dock", JSONObject().put("action", "claim_hotkey").put("sequence", sequence), ""))
                            ?.optBoolean("accepted") == true
                    }
                }
            }
            delay(250)
        }
    }

    Scaffold(
        topBar = { TopArea(controller, sender.notice,if (platform.hotkeys) hotkeyLine(dock) else null) { settingsOpen = true } },
        bottomBar = {
            NavigationBar {
                Screen.entries.forEach { s ->
                    NavigationBarItem(
                        selected = screen == s,
                        onClick = { onScreen(s) },
                        icon = { Icon(s.icon, contentDescription = s.label) },
                        label = { Text(s.label) },
                        modifier = Modifier.testTag("nav-${s.route}"),
                    )
                }
            }
        },
    ) { padding ->
        Box(Modifier.padding(padding)) {
            when (screen) {
                Screen.MINING -> MiningScreen(controller)
                Screen.FIGHT -> FightScreen(controller)
                Screen.FARM -> FarmScreen(controller, farmKind) { farmKind = it; platform.putString("farm-kind", it.name) }
                Screen.TRAVEL -> TravelScreen(controller)
                Screen.LIVE -> LiveScreen(controller, client, platform)
            }
        }
    }

    // Settings rarely change (auto-repair is on by default for every mode), so they live in a sheet
    // behind the gear, swiped away when done.
    if (settingsOpen) {
        ModalBottomSheet(onDismissRequest = { settingsOpen = false }, modifier = Modifier.testTag("settings-sheet")) {
            SettingsSheet(controller, origin, onOrigin?.let { save -> { it: String -> origin = it; save(it) } })
        }
    }
}

/** On every screen: connection, what runs, the last notice, Stop everything and Stop movement. */
@Composable
private fun TopArea(c: Controller, notice: String, hotkeys: String?, onSettings: () -> Unit) {
    val panel = c.panel
    val active = panel.active
    val (title, line) = when {
        panel === Panel.EMPTY -> "No answer from Wingman" to "Check Tailscale is on and the dashboard runs."
        !panel.connected -> "No game" to (words(panel.phaseReason) ?: "Waiting for the game.")
        active != null -> {
            val r = panel.routines[active]
            labelOf(active) to (r?.doing ?: "Running.")
        }
        else -> "Ready" to "Pick what to do below."
    }
    Surface(tonalElevation = 2.dp) {
        Column(Modifier.statusBarsPadding().padding(horizontal = 14.dp, vertical = 8.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Column(Modifier.weight(1f).testTag("status")) {
                    Text(title, fontSize = 20.sp, fontWeight = FontWeight.SemiBold)
                    Text(line, fontSize = 13.sp, color = MaterialTheme.colorScheme.onSurfaceVariant)
                }
                Text(if (panel.connected) "● Game" else if (panel === Panel.EMPTY) "○ No Wingman" else "○ No game", fontSize = 13.sp,
                    color = if (panel.connected) Color(0xFF6FD3A3) else Color(0xFFE0A050), modifier = Modifier.testTag("connection"))
                IconButton(onClick = onSettings, modifier = Modifier.testTag("settings")) { Icon(Icons.Filled.Settings, "Settings") }
            }
            // Always two lines tall, empty or not: a notice appearing must never move a button under a
            // finger (live 2026-11-29 a tap meant for Ammo restock landed on Auto-repair as it shifted).
            Text(notice, color = Color(0xFFE8D27A), fontSize = 13.sp, minLines = 2, maxLines = 2, modifier = Modifier.testTag("notice"))
            // Never disabled: a stop goes out even while another command waits for its answer (Sender).
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                Button(onClick = { c.run(stopEverythingCommand()) }, Modifier.weight(1f).testTag("stop_everything"),
                    colors = ButtonDefaults.buttonColors(containerColor = Color(0xFF7A1E1E), contentColor = Color.White)) { Text("Stop everything") }
                OutlinedButton(onClick = { c.run(stopMovementCommand()) }, Modifier.weight(1f).testTag("stop_movement")) { Text("Stop movement") }
            }
            panel.connection?.let { step ->
                FilledTonalButton(onClick = { c.run(step.command()) }, Modifier.fillMaxWidth().testTag("connection_step"), enabled = !c.busy) { Text(step.label) }
            }
            if (hotkeys != null) Text(hotkeys, fontSize = 12.sp, color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.testTag("hotkeys"))
        }
    }
}

@Composable
private fun ScreenColumn(content: @Composable ColumnScope.() -> Unit) {
    Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(14.dp),
        verticalArrangement = Arrangement.spacedBy(10.dp), content = content)
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun MiningScreen(c: Controller) = ScreenColumn {
    ToggleRow(c, Toggle.SCAN_VIEW, Mode.MINING)
    ToggleRow(c, Toggle.SCAN_RUN, Mode.MINING)
    ToggleRow(c, Toggle.AUTO_SCAN, Mode.MINING)
    ToggleRow(c, Toggle.AUTO_MINE, Mode.MINING)
    Text("Auto-mine takes", fontSize = 13.sp, color = MaterialTheme.colorScheme.onSurfaceVariant)
    Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
        MINE_RESOURCES.forEach { r ->
            FilterChip(selected = r in c.panel.resources, label = { Text(r) }, onClick = {
                val chosen = if (r in c.panel.resources) c.panel.resources - r else c.panel.resources + r
                if (chosen.isEmpty()) c.notify("Pick at least one resource to mine.") else c.run(resourcesCommand(chosen))
            })
        }
    }
    Text("Auto-mine picks", fontSize = 13.sp, color = MaterialTheme.colorScheme.onSurfaceVariant)
    val methods = MineMethod.entries
    SingleChoiceSegmentedButtonRow(Modifier.fillMaxWidth()) {
        methods.forEachIndexed { i, m ->
            // A run keeps the method it started with: the choice applies to the next start.
            SegmentedButton(selected = c.mineMethod == m, onClick = { c.setMineMethod(m) },
                shape = SegmentedButtonDefaults.itemShape(i, methods.size)) { Text(m.label) }
        }
    }
    ShipCard(c.panel.ship)
    loopView(c.panel, "auto_mine")?.let { LoopCard(it) }
}

@Composable
private fun FightScreen(c: Controller) = ScreenColumn {
    ToggleRow(c, Toggle.AUTO_FIGHT, Mode.NPC)
    Text("Targets come from your squadmates' target buttons.", fontSize = 13.sp, color = MaterialTheme.colorScheme.onSurfaceVariant)
    ShipCard(c.panel.ship)
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun FarmScreen(c: Controller, kind: Mode, onKind: (Mode) -> Unit) = ScreenColumn {
    val kinds = listOf(Mode.SPECTRIS, Mode.GEMINO, Mode.BONAMIST)
    SingleChoiceSegmentedButtonRow(Modifier.fillMaxWidth()) {
        kinds.forEachIndexed { i, m ->
            SegmentedButton(selected = kind == m, onClick = { onKind(m) },
                shape = SegmentedButtonDefaults.itemShape(i, kinds.size)) { Text(m.label) }
        }
    }
    ToggleRow(c, Toggle.FARM, kind, label = "${kind.label} farm")
    if (kind == Mode.SPECTRIS) Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
        FARM_TARGETS.forEach { t ->
            FilterChip(selected = t in c.farmTargets, label = { Text(t) }, enabled = c.panel.active != "spectris_farm", onClick = {
                c.setFarmTargets(if (t in c.farmTargets) c.farmTargets - t else c.farmTargets + t)
            })
        }
    }
    ShipCard(c.panel.ship)
    loopView(c.panel, "spectris_farm")?.let { LoopCard(it) }
}

@Composable
private fun TravelScreen(c: Controller) = ScreenColumn {
    val activity = c.panel.activity
    var chosen by remember { mutableStateOf<String?>(null) }
    var sector by remember { mutableStateOf<String?>(null) }
    Text("Switch stops what runs, changes ship at this sector's outpost (moving the gear), then starts the activity.",
        fontSize = 13.sp, color = MaterialTheme.colorScheme.onSurfaceVariant)
    Picker("Activity", activity.activities, chosen ?: activity.activities.firstOrNull()?.first) { chosen = it }
    Button(onClick = { (chosen ?: activity.activities.firstOrNull()?.first)?.let { c.run(switchCommand(it)) } },
        enabled = !c.busy && !activity.running, modifier = Modifier.fillMaxWidth()) { Text("Switch") }
    Picker("Sector", activity.sectors.map { it to it }, sector ?: activity.sectors.firstOrNull()) { sector = it }
    OutlinedButton(onClick = { (sector ?: activity.sectors.firstOrNull())?.let { c.run(jumpCommand(it)) } },
        enabled = !c.busy && !activity.running, modifier = Modifier.fillMaxWidth()) { Text("Jump") }
    val state = when {
        activity.running -> "Switching…"
        activity.next != null -> "Done: ${activity.next}"
        else -> words(activity.lastReason) ?: ""
    }
    if (state.isNotEmpty()) Text(state, fontSize = 13.sp, color = MaterialTheme.colorScheme.onSurfaceVariant)
}

/**
 * The full dashboard's watch-only parts: the game view, every instrument, what Wingman is doing and
 * today's NPC tally. The image is fetched only while this screen is open (about 0.5 MB a second).
 */
@Composable
private fun LiveScreen(c: Controller, client: WingmanClient, platform: Platform) {
    var frame by remember { mutableStateOf<LiveFrame?>(null) }
    var image by remember { mutableStateOf<ImageBitmap?>(null) }
    var stats by remember { mutableStateOf<Today?>(null) }
    var zoomed by remember { mutableStateOf(false) }
    // When the shown frame arrived, by this phone's clock, so its age keeps counting if fetching stalls.
    var unanswered by remember { mutableStateOf(false) }
    var receivedAt by remember { mutableStateOf(0L) }
    var now by remember { mutableStateOf(monotonicMillis()) }
    LaunchedEffect(Unit) { while (true) { now = monotonicMillis(); delay(500) } }
    val lifecycle = LocalLifecycleOwner.current
    LaunchedEffect(client) {
        lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
            launch { while (true) { stats = client.today(); delay(15_000) } }
            while (true) {
                val got = client.liveFrame()
                unanswered = got == null
                got?.let { (f, b) ->
                    if (f.sequence != frame?.sequence) receivedAt = monotonicMillis()
                    frame = f
                    if (b != null) platform.decode(b)?.let { image = it }
                }
                delay(1000)
            }
        }
    }
    ScreenColumn {
        Card(Modifier.fillMaxWidth().testTag("game-view")) {
            Box(Modifier.fillMaxWidth().aspectRatio(16f / 9f).background(Color.Black).clickable(enabled = image != null) { zoomed = true },
                contentAlignment = Alignment.Center) {
                image?.let { Image(it, "Game view", Modifier.fillMaxSize(), contentScale = ContentScale.Fit) }
                    ?: Text("Waiting for the game image.", color = Color.Gray, fontSize = 13.sp)
            }
            val f = frame
            val age = f?.ageSeconds?.let { it + (now - receivedAt) / 1000.0 }
            val current = !unanswered && f?.fresh == true && age != null && age < 5
            val line = when {
                unanswered -> "No answer from Wingman" + (age?.let { " · last frame %.0f s old".format(it) } ?: "")
                f == null -> "Connecting…"
                f.imagePath == null -> words(f.reason) ?: "No captured frame."
                else -> "Frame #${f.sequence ?: "?"} · ${age?.let { "%.0f s old".format(it) } ?: "age unknown"}" +
                    if (current) "" else " · not current"
            }
            Text(line + if (image != null) " · tap to zoom" else "", fontSize = 12.sp,
                color = if (current) MaterialTheme.colorScheme.onSurfaceVariant else Color(0xFFE0A050),
                modifier = Modifier.padding(horizontal = 12.dp, vertical = 8.dp).testTag("frame-age"))
        }
        Instruments(c.panel)
        Doing(c.panel)
        stats?.let { TodayCard(it) }
    }
    if (zoomed) image?.let { ZoomedView(it) { zoomed = false } }
}

@Composable
private fun Instruments(panel: Panel) {
    val t = panel.target
    val s = panel.ship
    fun pair(a: Double?, b: Double?) = if (a == null) "—" else if (b == null) "%,d".format(a.toInt()) else "%,d / %,d".format(a.toInt(), b.toInt())
    Card(Modifier.fillMaxWidth().testTag("instruments")) {
        Column(Modifier.padding(14.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
            Row {
                Stat(t.kind?.replaceFirstChar { it.uppercase() }?.let { "Target · $it" } ?: "Target", t.distance?.let { "%,d m".format(it.toInt()) } ?: "None", Modifier.weight(1f))
                Stat("Target HP", pair(t.hp, t.hpMax), Modifier.weight(1f))
            }
            Row {
                Stat("Hull", pair(s.hull, s.hullMax), Modifier.weight(1f))
                Stat("Energy", pair(s.energy, s.energyMax), Modifier.weight(1f))
            }
            Row { Stat("Speed", s.speed?.let { "${it.toInt()} m/s" } ?: "—", Modifier.weight(1f)) }
        }
    }
}

@Composable
private fun Doing(panel: Panel) {
    val active = panel.active
    val r = active?.let { panel.routines[it] }
    Card(Modifier.fillMaxWidth().testTag("doing")) {
        Column(Modifier.padding(14.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
            Text("Wingman", fontSize = 12.sp, color = MaterialTheme.colorScheme.onSurfaceVariant)
            Text(active?.let { labelOf(it) } ?: "Nothing running", fontSize = 18.sp, fontWeight = FontWeight.SemiBold)
            r?.phase?.let { Text("Phase: ${words(it)}", fontSize = 13.sp) }
            r?.doing?.let { Text(it, fontSize = 13.sp) }
            r?.step?.let { Text("Step: ${words(it)}", fontSize = 13.sp) }
            // The last finished routine's outcome, when nothing runs now.
            if (active == null) panel.routines.values.firstNotNullOfOrNull { it.resultReason?.let { why -> it.name to why } }?.let { (name, why) ->
                Text("Last: ${labelOf(name)} · ${words(why)}", fontSize = 13.sp, color = MaterialTheme.colorScheme.onSurfaceVariant)
            }
        }
    }
}

private fun count(n: Long) = "%,d".format(n)

private fun hours(minutes: Int) = if (minutes < 60) "$minutes min" else "${minutes / 60} h ${"%02d".format(minutes % 60)} min"

/** Today since 08:00: Auto-mine's rocks and pace, then NPC kills and Cubits. */
@Composable
private fun TodayCard(t: Today) {
    Card(Modifier.fillMaxWidth().testTag("today")) {
        Column(Modifier.padding(14.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
            Text("Today since 8:00", fontSize = 12.sp, color = MaterialTheme.colorScheme.onSurfaceVariant)
            Text("Mining", fontWeight = FontWeight.SemiBold)
            Row {
                Stat("Rocks", t.mining.rocks.toString(), Modifier.weight(1f))
                Stat("Per hour", t.mining.rocksPerHour?.let { "%.1f".format(it) } ?: "—", Modifier.weight(1f))
                Stat("Time", hours(t.mining.minutes), Modifier.weight(1f))
            }
            t.mining.resources.forEach { Text("${it.resource}: ${it.rocks} rocks · ${count(it.amount)}", fontSize = 13.sp) }
            HorizontalDivider()
            Text("NPC fights", fontWeight = FontWeight.SemiBold)
            Row {
                Stat("Kills", t.npc.kills.toString(), Modifier.weight(1f))
                Stat("Cubits", count(t.npc.cubits), Modifier.weight(1f))
                Stat("Time", hours(t.npc.minutes), Modifier.weight(1f))
            }
            if (t.npc.lastKills != null) Text("Last run: ${t.npc.lastKills} kills in ${t.npc.lastMinutes} min", fontSize = 13.sp)
        }
    }
}

/** The game view full screen: pinch to zoom, drag to pan, tap to close. */
@Composable
private fun ZoomedView(image: ImageBitmap, onClose: () -> Unit) {
    var scale by remember { mutableStateOf(1f) }
    var offset by remember { mutableStateOf(androidx.compose.ui.geometry.Offset.Zero) }
    Dialog(onDismissRequest = onClose, properties = DialogProperties(usePlatformDefaultWidth = false)) {
        Box(Modifier.fillMaxSize().background(Color.Black)
            .pointerInput(Unit) { detectTransformGestures { _, pan, zoom, _ -> scale = (scale * zoom).coerceIn(1f, 6f); offset += pan } }
            .clickable(onClick = onClose).testTag("zoomed"), contentAlignment = Alignment.Center) {
            Image(image, "Game view", Modifier.fillMaxWidth()
                .graphicsLayer(scaleX = scale, scaleY = scale, translationX = offset.x, translationY = offset.y), contentScale = ContentScale.Fit)
        }
    }
}

@Composable
private fun SettingsSheet(c: Controller, origin: String, onOrigin: ((String) -> Unit)?) {
    Column(Modifier.fillMaxWidth().padding(horizontal = 14.dp).padding(bottom = 24.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
        Text("Settings", fontSize = 20.sp, fontWeight = FontWeight.SemiBold)
        SettingRow("Auto-repair", "Every mode clicks the hull repair 1,000 below full (on by default)", c.panel.autoRepair) { c.run(repairCommand(it)) }
        SettingRow("Ammo restock", "Every farm buys 2,000 rockets when fewer than 300 are left", c.panel.ammoRestock) { c.run(restockCommand(it)) }
        if (onOrigin != null) {
            var draft by remember(origin) { mutableStateOf(origin) }
            OutlinedTextField(value = draft, onValueChange = { draft = it.trim() }, label = { Text("Wingman address") },
                singleLine = true, modifier = Modifier.fillMaxWidth().testTag("origin"))
            if (draft != origin) OutlinedButton(onClick = { onOrigin(draft) }, Modifier.fillMaxWidth().testTag("origin-save")) { Text("Use this address") }
        } else Text("Wingman at $origin", fontSize = 13.sp, color = MaterialTheme.colorScheme.onSurfaceVariant)
    }
}

@Composable
private fun SettingRow(title: String, detail: String, checked: Boolean, onChange: (Boolean) -> Unit) {
    ListItem(headlineContent = { Text(title) }, supportingContent = { Text(detail) },
        trailingContent = { Switch(checked = checked, onCheckedChange = onChange) }, modifier = Modifier.testTag("setting-$title"))
}

@Composable
private fun ToggleRow(c: Controller, toggle: Toggle, mode: Mode, label: String = toggle.label) {
    val ready = readiness(c.panel, toggle, mode, c.farmTargets)
    ListItem(
        headlineContent = { Text(label) },
        supportingContent = { if (!ready.ok) Text(ready.why ?: "") },
        trailingContent = { Switch(checked = ready.running, onCheckedChange = { c.toggle(toggle, mode) }) },
        modifier = Modifier.testTag("toggle-${toggle.routine}"),
    )
}

@Composable
private fun ShipCard(ship: Ship) {
    Card(Modifier.fillMaxWidth().testTag("ship")) {
        Row(Modifier.padding(14.dp)) {
            Stat("Hull", ship.hullPercent?.let { "$it%" } ?: "—", Modifier.weight(1f))
            Stat("Energy", ship.energy?.toInt()?.toString() ?: "—", Modifier.weight(1f))
            Stat("Speed", ship.speed?.let { "${it.toInt()} m/s" } ?: "—", Modifier.weight(1f))
        }
    }
}

@Composable
private fun Stat(label: String, value: String, modifier: Modifier) {
    Column(modifier) {
        Text(label, fontSize = 12.sp, color = MaterialTheme.colorScheme.onSurfaceVariant)
        Text(value, fontSize = 18.sp, fontWeight = FontWeight.SemiBold)
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun Picker(label: String, options: List<Pair<String, String>>, selected: String?, onPick: (String) -> Unit) {
    var open by remember { mutableStateOf(false) }
    ExposedDropdownMenuBox(expanded = open, onExpandedChange = { open = it }) {
        OutlinedTextField(value = options.firstOrNull { it.first == selected }?.second ?: "", onValueChange = {}, readOnly = true,
            label = { Text(label) }, modifier = Modifier.menuAnchor(ExposedDropdownMenuAnchorType.PrimaryNotEditable).fillMaxWidth())
        ExposedDropdownMenu(expanded = open, onDismissRequest = { open = false }) {
            options.forEach { (id, name) -> DropdownMenuItem(text = { Text(name) }, onClick = { onPick(id); open = false }) }
        }
    }
}

/** A dashboard hotkey press, acted on by the screen in front (dock.html refresh()). */
private suspend fun hotkey(d: Dock, screen: Screen, farmKind: Mode, c: Controller, claim: suspend (Long) -> Boolean) {
    val sequence = d.lastSequence ?: return
    val key = d.lastKey ?: "That key"
    val toggle: Pair<Toggle, Mode>? = when (d.lastAction) {
        "stop_everything" -> { c.notify("F8: stopping everything."); return }
        "scan_view" -> when (screen) {
            Screen.MINING -> Toggle.SCAN_VIEW to Mode.MINING
            Screen.FIGHT -> Toggle.AUTO_FIGHT to Mode.NPC
            Screen.FARM -> Toggle.FARM to farmKind
            else -> null
        }
        "auto_scan" -> if (screen == Screen.MINING) Toggle.AUTO_SCAN to Mode.MINING else null
        "approach" -> { c.notify("$key: Approach target is not in this panel."); return }
        else -> return
    }
    if (toggle == null) { c.notify("$key does nothing on ${screen.label}. Switch to Mining, Fight or Farm."); return }
    // Only the panel the server hands this press to acts on it: a second open panel must not undo it.
    if (claim(sequence)) c.toggle(toggle.first, toggle.second)
}

/** Which hotkeys work, or which another app holds. */
private fun hotkeyLine(dock: Dock?): String = when {
    dock == null -> "Hotkeys unavailable"
    dock.missing.isNotEmpty() -> "${dock.missing.joinToString(", ")} in use by another app"
    else -> "F8 stop everything · F9 this tab's main switch · F11 auto-scan, in game"
}

/** The routine's decision loop: its steps with the current one lit, the goal, stats and the latest decisions. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun LoopCard(v: LoopView) {
    Card(Modifier.fillMaxWidth().testTag("loop")) {
        Column(Modifier.padding(14.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Text(v.title, fontSize = 12.sp, color = MaterialTheme.colorScheme.onSurfaceVariant)
            FlowRow(horizontalArrangement = Arrangement.spacedBy(6.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                v.steps.forEach { step ->
                    val now = step == v.current && v.running
                    Surface(shape = RoundedCornerShape(50), color = if (now) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.surfaceVariant,
                        contentColor = if (now) MaterialTheme.colorScheme.onPrimary else MaterialTheme.colorScheme.onSurfaceVariant) {
                        Text(step, fontSize = 12.sp, fontWeight = if (now) FontWeight.SemiBold else FontWeight.Normal,
                            modifier = Modifier.padding(horizontal = 10.dp, vertical = 4.dp))
                    }
                }
            }
            Text(v.goal, fontWeight = FontWeight.SemiBold)
            if (v.stats.isNotEmpty()) Text(v.stats, fontSize = 13.sp, color = MaterialTheme.colorScheme.onSurfaceVariant)
            v.trail.forEach { (at, what) ->
                Row { Text(at, fontSize = 12.sp, color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.width(64.dp)); Text(what, fontSize = 13.sp) }
            }
        }
    }
}
