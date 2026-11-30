package com.lmerynda.wingman

import android.content.Context
import android.content.SharedPreferences
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectTransformGestures
import androidx.compose.foundation.layout.*
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import android.graphics.Bitmap
import android.os.SystemClock
import androidx.compose.foundation.rememberScrollState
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
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import androidx.navigation.NavGraph.Companion.findStartDestination
import androidx.navigation.compose.NavHost
import androidx.navigation.compose.composable
import androidx.navigation.compose.currentBackStackEntryAsState
import androidx.navigation.compose.rememberNavController
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        enableEdgeToEdge()
        super.onCreate(savedInstanceState)
        val prefs = getSharedPreferences("wingman", Context.MODE_PRIVATE)
        setContent { MaterialTheme(colorScheme = darkColorScheme(primary = Color(0xFF6FD3A3))) { WingmanApp(prefs) } }
    }
}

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
    val notify: (String) -> Unit,
    val run: (Command) -> Unit,
    val toggle: (Toggle, Mode) -> Unit,
)

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun WingmanApp(prefs: SharedPreferences) {
    // The dashboard: its tailnet origin, or an adb-reversed http://127.0.0.1:8765 for local tests.
    var origin by remember { mutableStateOf(prefs.getString("origin", WingmanClient.DEFAULT_ORIGIN)!!) }
    val client = remember(origin) { WingmanClient(origin) }
    var panel by remember { mutableStateOf(Panel.EMPTY) }
    var notice by remember { mutableStateOf("") }
    var busy by remember { mutableStateOf(false) }
    var settingsOpen by remember { mutableStateOf(false) }
    var farmTargets by remember { mutableStateOf(prefs.getStringSet("farm", FARM_TARGETS.toSet())!!.toSet()) }
    val scope = rememberCoroutineScope()
    val lifecycle = LocalLifecycleOwner.current
    val nav = rememberNavController()

    // One read a second while the app is in front; none in the background.
    LaunchedEffect(client) {
        lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
            while (true) { panel = client.panel(); delay(1000) }
        }
    }

    fun run(command: Command, then: (suspend () -> Unit)? = null) {
        if (busy) return
        busy = true
        scope.launch {
            val reply = client.send(command)
            notice = when {
                reply == null -> "No answer from Wingman. Tap Pause everything if anything may be moving."
                reply.optBoolean("accepted", true) && !reply.has("error") -> command.doneText
                else -> words(reply.optString("reason").ifEmpty { reply.optString("error") }) ?: "Refused."
            }
            if (reply?.optBoolean("accepted", true) == true) then?.invoke()
            panel = client.panel()
            busy = false
        }
    }

    val controller = Controller(
        panel = panel, busy = busy, farmTargets = farmTargets,
        setFarmTargets = { farmTargets = it; prefs.edit().putStringSet("farm", it).apply() },
        notify = { notice = it },
        run = { run(it) },
        toggle = { t, mode ->
            val ready = readiness(panel, t, mode, farmTargets)
            when {
                ready.running -> run(stopCommand(t.routine))
                !ready.ok -> notice = ready.why ?: ""
                ready.enableFirst -> run(enableCommand(panel)) {
                    val fresh = client.panel(); panel = fresh
                    startCommand(fresh, t, mode, farmTargets)?.let { client.send(it) }
                }
                else -> startCommand(panel, t, mode, farmTargets)?.let { run(it) } ?: run { notice = "Waiting for a still view. Stop the ship." }
            }
        },
    )

    Scaffold(
        topBar = { TopArea(controller, notice) { settingsOpen = true } },
        bottomBar = {
            val current = nav.currentBackStackEntryAsState().value?.destination?.route
            NavigationBar {
                Screen.entries.forEach { s ->
                    NavigationBarItem(
                        selected = current == s.route,
                        onClick = {
                            nav.navigate(s.route) {
                                popUpTo(nav.graph.findStartDestination().id) { saveState = true }
                                launchSingleTop = true
                                restoreState = true
                            }
                        },
                        icon = { Icon(s.icon, contentDescription = s.label) },
                        label = { Text(s.label) },
                        modifier = Modifier.testTag("nav-${s.route}"),
                    )
                }
            }
        },
    ) { padding ->
        NavHost(nav, startDestination = Screen.MINING.route, modifier = Modifier.padding(padding)) {
            composable(Screen.MINING.route) { MiningScreen(controller) }
            composable(Screen.FIGHT.route) { FightScreen(controller) }
            composable(Screen.FARM.route) { FarmScreen(controller, prefs) }
            composable(Screen.TRAVEL.route) { TravelScreen(controller) }
            composable(Screen.LIVE.route) { LiveScreen(controller, client) }
        }
    }

    // Settings rarely change (auto-repair is on by default for every mode), so they live in a sheet
    // behind the gear, swiped away when done.
    if (settingsOpen) {
        ModalBottomSheet(onDismissRequest = { settingsOpen = false }, modifier = Modifier.testTag("settings-sheet")) {
            SettingsSheet(controller, origin) { origin = it; prefs.edit().putString("origin", it).apply() }
        }
    }
}

/** On every screen: connection, what runs, the last notice, Pause everything and Stop movement. */
@Composable
private fun TopArea(c: Controller, notice: String, onSettings: () -> Unit) {
    val panel = c.panel
    val active = panel.active
    val (title, line) = when {
        panel === Panel.EMPTY -> "No answer from Wingman" to "Check Tailscale is on and the dashboard runs."
        !panel.connected -> "No game" to (words(panel.phaseReason) ?: "Waiting for the game.")
        active != null -> {
            val r = panel.routines[active]
            "${labelOf(active)} on" to (r?.processing ?: r?.step?.let { words(it) } ?: words(r?.phase) ?: "Running.")
        }
        !panel.control.enabled || panel.paused -> "Actions paused" to "Enable actions to resume."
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
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                Button(onClick = { c.run(pauseCommand()) }, Modifier.weight(1f).testTag("pause"),
                    colors = ButtonDefaults.buttonColors(containerColor = Color(0xFF7A1E1E), contentColor = Color.White)) { Text("Pause everything") }
                OutlinedButton(onClick = { c.run(stopMovementCommand()) }, Modifier.weight(1f)) { Text("Stop movement") }
            }
            // Enable echoes the pause's token; with no game there is none (live: the button answered
            // "Acknowledgment token required.").
            if (!panel.control.enabled && panel.control.ackToken != null) OutlinedButton(onClick = { c.run(enableCommand(panel)) }, Modifier.fillMaxWidth()) { Text("Enable actions") }
        }
    }
}

@Composable
private fun ScreenColumn(content: @Composable ColumnScope.() -> Unit) {
    Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(14.dp),
        verticalArrangement = Arrangement.spacedBy(10.dp), content = content)
}

@Composable
private fun MiningScreen(c: Controller) = ScreenColumn {
    ToggleRow(c, Toggle.SCAN_VIEW, Mode.MINING)
    ToggleRow(c, Toggle.SCAN_FIELD, Mode.MINING)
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
    ShipCard(c.panel.ship)
}

@Composable
private fun FightScreen(c: Controller) = ScreenColumn {
    ToggleRow(c, Toggle.AUTO_FIGHT, Mode.NPC)
    Text("Targets come from your squadmates' target buttons.", fontSize = 13.sp, color = MaterialTheme.colorScheme.onSurfaceVariant)
    ShipCard(c.panel.ship)
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun FarmScreen(c: Controller, prefs: SharedPreferences) = ScreenColumn {
    val kinds = listOf(Mode.SPECTRIS, Mode.GEMINO, Mode.BONAMIST)
    var kind by remember { mutableStateOf(runCatching { Mode.valueOf(prefs.getString("farm-kind", "GEMINO")!!) }.getOrDefault(Mode.GEMINO)) }
    SingleChoiceSegmentedButtonRow(Modifier.fillMaxWidth()) {
        kinds.forEachIndexed { i, m ->
            SegmentedButton(selected = kind == m, onClick = { kind = m; prefs.edit().putString("farm-kind", m.name).apply() },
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
private fun LiveScreen(c: Controller, client: WingmanClient) {
    var frame by remember { mutableStateOf<LiveFrame?>(null) }
    var image by remember { mutableStateOf<Bitmap?>(null) }
    var stats by remember { mutableStateOf<Today?>(null) }
    var zoomed by remember { mutableStateOf(false) }
    // When the shown frame arrived, by this phone's clock, so its age keeps counting if fetching stalls.
    var unanswered by remember { mutableStateOf(false) }
    var receivedAt by remember { mutableStateOf(0L) }
    var now by remember { mutableStateOf(SystemClock.elapsedRealtime()) }
    LaunchedEffect(Unit) { while (true) { now = SystemClock.elapsedRealtime(); delay(500) } }
    val lifecycle = LocalLifecycleOwner.current
    LaunchedEffect(client) {
        lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
            launch { while (true) { stats = client.today(); delay(15_000) } }
            while (true) {
                val got = client.liveFrame()
                unanswered = got == null
                got?.let { (f, b) ->
                    if (f.sequence != frame?.sequence) receivedAt = SystemClock.elapsedRealtime()
                    frame = f
                    if (b != null) image = b
                }
                delay(1000)
            }
        }
    }
    ScreenColumn {
        Card(Modifier.fillMaxWidth().testTag("game-view")) {
            Box(Modifier.fillMaxWidth().aspectRatio(16f / 9f).background(Color.Black).clickable(enabled = image != null) { zoomed = true },
                contentAlignment = Alignment.Center) {
                image?.let { Image(it.asImageBitmap(), "Game view", Modifier.fillMaxSize(), contentScale = ContentScale.Fit) }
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
            r?.processing?.let { Text(it, fontSize = 13.sp) }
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
private fun ZoomedView(image: Bitmap, onClose: () -> Unit) {
    var scale by remember { mutableStateOf(1f) }
    var offset by remember { mutableStateOf(androidx.compose.ui.geometry.Offset.Zero) }
    Dialog(onDismissRequest = onClose, properties = DialogProperties(usePlatformDefaultWidth = false)) {
        Box(Modifier.fillMaxSize().background(Color.Black)
            .pointerInput(Unit) { detectTransformGestures { _, pan, zoom, _ -> scale = (scale * zoom).coerceIn(1f, 6f); offset += pan } }
            .clickable(onClick = onClose).testTag("zoomed"), contentAlignment = Alignment.Center) {
            Image(image.asImageBitmap(), "Game view", Modifier.fillMaxWidth()
                .graphicsLayer(scaleX = scale, scaleY = scale, translationX = offset.x, translationY = offset.y), contentScale = ContentScale.Fit)
        }
    }
}

@Composable
private fun SettingsSheet(c: Controller, origin: String, onOrigin: (String) -> Unit) {
    Column(Modifier.fillMaxWidth().padding(horizontal = 14.dp).padding(bottom = 24.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
        Text("Settings", fontSize = 20.sp, fontWeight = FontWeight.SemiBold)
        SettingRow("Auto-repair", "Every mode clicks the hull repair 1,000 below full (on by default)", c.panel.autoRepair) { c.run(repairCommand(it)) }
        SettingRow("Ammo restock", "Every farm buys 2,000 rockets when fewer than 300 are left", c.panel.ammoRestock) { c.run(restockCommand(it)) }
        var draft by remember(origin) { mutableStateOf(origin) }
        OutlinedTextField(value = draft, onValueChange = { draft = it.trim() }, label = { Text("Wingman address") },
            singleLine = true, modifier = Modifier.fillMaxWidth().testTag("origin"))
        if (draft != origin) OutlinedButton(onClick = { onOrigin(draft) }, Modifier.fillMaxWidth().testTag("origin-save")) { Text("Use this address") }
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
            label = { Text(label) }, modifier = Modifier.menuAnchor(MenuAnchorType.PrimaryNotEditable).fillMaxWidth())
        ExposedDropdownMenu(expanded = open, onDismissRequest = { open = false }) {
            options.forEach { (id, name) -> DropdownMenuItem(text = { Text(name) }, onClick = { onPick(id); open = false }) }
        }
    }
}
