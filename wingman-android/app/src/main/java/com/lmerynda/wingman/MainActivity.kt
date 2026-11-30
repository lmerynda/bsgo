package com.lmerynda.wingman

import android.content.Context
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val prefs = getSharedPreferences("wingman", Context.MODE_PRIVATE)
        setContent { MaterialTheme(colorScheme = darkColorScheme(primary = Color(0xFF6FD3A3))) { WingmanScreen(prefs) } }
    }
}

private val BACKGROUND = Color(0xFF0E1412)
private val CARD = Color(0xFF17211D)

@Composable
fun WingmanScreen(prefs: android.content.SharedPreferences) {
    // The dashboard: its tailnet origin, or an adb-reversed http://127.0.0.1:8765 for local tests.
    var origin by remember { mutableStateOf(prefs.getString("origin", WingmanClient.DEFAULT_ORIGIN)!!) }
    val client = remember(origin) { WingmanClient(origin) }
    var panel by remember { mutableStateOf(Panel.EMPTY) }
    var notice by remember { mutableStateOf("") }
    var busy by remember { mutableStateOf(false) }
    var mode by remember { mutableStateOf(runCatching { Mode.valueOf(prefs.getString("mode", "MINING")!!) }.getOrDefault(Mode.MINING)) }
    var farmTargets by remember { mutableStateOf(prefs.getStringSet("farm", FARM_TARGETS.toSet())!!.toSet()) }
    val scope = rememberCoroutineScope()
    val lifecycle = LocalLifecycleOwner.current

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

    fun toggle(t: Toggle) {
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
    }

    Column(
        Modifier.fillMaxSize().background(BACKGROUND).verticalScroll(rememberScrollState()).padding(14.dp).systemBarsPadding(),
        verticalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text("WINGMAN", fontWeight = FontWeight.Bold, letterSpacing = 2.sp, color = Color.White)
            Spacer(Modifier.weight(1f))
            Text(if (panel.connected) "● Game connected" else "○ No game", color = if (panel.connected) Color(0xFF6FD3A3) else Color(0xFFE0A050),
                fontSize = 13.sp, modifier = Modifier.testTag("connection"))
        }
        StatusCard(panel, mode)
        // Always two lines tall, empty or not: a notice appearing must never move the buttons under a
        // finger (live 2026-11-29 a tap meant for Ammo restock landed on Auto-repair as it shifted).
        Text(notice, color = Color(0xFFE8D27A), fontSize = 14.sp, minLines = 2, maxLines = 2, modifier = Modifier.testTag("notice"))

        Button(onClick = { run(pauseCommand()) }, Modifier.fillMaxWidth().testTag("pause"),
            colors = ButtonDefaults.buttonColors(containerColor = Color(0xFF7A1E1E), contentColor = Color.White)) { Text("Pause everything") }
        if (!panel.control.enabled) OutlinedButton(onClick = { run(enableCommand(panel)) }, Modifier.fillMaxWidth()) { Text("Enable actions") }
        OutlinedButton(onClick = { run(stopMovementCommand()) }, Modifier.fillMaxWidth()) { Text("Stop movement") }

        ScrollableTabRow(selectedTabIndex = mode.ordinal, containerColor = CARD, edgePadding = 0.dp) {
            Mode.entries.forEach { m ->
                Tab(selected = m == mode, onClick = { mode = m; prefs.edit().putString("mode", m.name).apply() },
                    text = { Text(m.label) })
            }
        }
        when (mode) {
            Mode.MINING -> {
                ToggleRow(panel, Toggle.SCAN_VIEW, mode, farmTargets, ::toggle)
                ToggleRow(panel, Toggle.SCAN_FIELD, mode, farmTargets, ::toggle)
                ToggleRow(panel, Toggle.AUTO_SCAN, mode, farmTargets, ::toggle)
                ToggleRow(panel, Toggle.AUTO_MINE, mode, farmTargets, ::toggle)
                Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                    MINE_RESOURCES.forEach { r ->
                        FilterChip(selected = r in panel.resources, label = { Text(r) }, onClick = {
                            val chosen = if (r in panel.resources) panel.resources - r else panel.resources + r
                            if (chosen.isEmpty()) notice = "Pick at least one resource to mine." else run(resourcesCommand(chosen))
                        })
                    }
                }
            }
            Mode.NPC -> ToggleRow(panel, Toggle.AUTO_FIGHT, mode, farmTargets, ::toggle)
            else -> {
                ToggleRow(panel, Toggle.FARM, mode, farmTargets, ::toggle, label = "${mode.label} farm")
                if (mode == Mode.SPECTRIS) Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                    FARM_TARGETS.forEach { t ->
                        FilterChip(selected = t in farmTargets, label = { Text(t) }, enabled = panel.active != "spectris_farm", onClick = {
                            farmTargets = if (t in farmTargets) farmTargets - t else farmTargets + t
                            prefs.edit().putStringSet("farm", farmTargets).apply()
                        })
                    }
                }
            }
        }

        ShipCard(panel.ship)
        ActivityCard(panel, busy, onSwitch = { run(switchCommand(it)) }, onJump = { run(jumpCommand(it)) })

        Row(verticalAlignment = Alignment.CenterVertically) {
            Text("Auto-repair", color = Color.White, modifier = Modifier.weight(1f))
            Switch(checked = panel.autoRepair, onCheckedChange = { run(repairCommand(it)) })
        }
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text("Ammo restock", color = Color.White, modifier = Modifier.weight(1f))
            Switch(checked = panel.ammoRestock, onCheckedChange = { run(restockCommand(it)) })
        }
        var draft by remember(origin) { mutableStateOf(origin) }
        OutlinedTextField(value = draft, onValueChange = { draft = it.trim() }, label = { Text("Wingman address") },
            singleLine = true, modifier = Modifier.fillMaxWidth().testTag("origin"))
        if (draft != origin) OutlinedButton(onClick = { origin = draft; prefs.edit().putString("origin", draft).apply() },
            modifier = Modifier.fillMaxWidth().testTag("origin-save")) { Text("Use this address") }
    }
}

@Composable
private fun StatusCard(panel: Panel, mode: Mode) {
    val active = panel.active
    val (title, line) = when {
        !panel.connected -> "No game" to (words(panel.phaseReason) ?: "Waiting for the game.")
        active != null -> {
            val r = panel.routines[active]
            "${labelOf(active)} on" to (r?.processing ?: r?.step?.let { words(it) } ?: words(r?.phase) ?: "Running.")
        }
        !panel.control.enabled || panel.paused -> "Actions paused" to "Enable actions to resume."
        else -> "Ready" to when (mode) {
            Mode.MINING -> "Choose a mining action."; Mode.NPC -> "Tap Auto-fight to start."
            else -> "Tap ${mode.label} farm to start."
        }
    }
    Card(colors = CardDefaults.cardColors(containerColor = CARD), modifier = Modifier.fillMaxWidth().testTag("status")) {
        Column(Modifier.padding(14.dp)) {
            Text(title, color = Color.White, fontSize = 20.sp, fontWeight = FontWeight.SemiBold)
            Text(line, color = Color(0xFFB8C4BE), fontSize = 14.sp)
        }
    }
}

@Composable
private fun ToggleRow(panel: Panel, toggle: Toggle, mode: Mode, farmTargets: Set<String>, onTap: (Toggle) -> Unit, label: String = toggle.label) {
    val ready = readiness(panel, toggle, mode, farmTargets)
    Card(colors = CardDefaults.cardColors(containerColor = CARD), modifier = Modifier.fillMaxWidth().testTag("toggle-${toggle.routine}")) {
        Row(Modifier.padding(horizontal = 14.dp, vertical = 6.dp), verticalAlignment = Alignment.CenterVertically) {
            Column(Modifier.weight(1f)) {
                Text(label, color = Color.White, fontSize = 16.sp)
                if (!ready.ok) Text(ready.why ?: "", color = Color(0xFF8E9A94), fontSize = 12.sp)
            }
            Switch(checked = ready.running, onCheckedChange = { onTap(toggle) })
        }
    }
}

@Composable
private fun ShipCard(ship: Ship) {
    Card(colors = CardDefaults.cardColors(containerColor = CARD), modifier = Modifier.fillMaxWidth().testTag("ship")) {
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
        Text(label, color = Color(0xFF8E9A94), fontSize = 12.sp)
        Text(value, color = Color.White, fontSize = 18.sp, fontWeight = FontWeight.SemiBold)
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun ActivityCard(panel: Panel, busy: Boolean, onSwitch: (String) -> Unit, onJump: (String) -> Unit) {
    val activity = panel.activity
    var chosen by remember { mutableStateOf<String?>(null) }
    var sector by remember { mutableStateOf<String?>(null) }
    Card(colors = CardDefaults.cardColors(containerColor = CARD), modifier = Modifier.fillMaxWidth().testTag("activity")) {
        Column(Modifier.padding(14.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Picker("Activity", activity.activities, chosen ?: activity.activities.firstOrNull()?.first) { chosen = it }
            Button(onClick = { (chosen ?: activity.activities.firstOrNull()?.first)?.let(onSwitch) }, enabled = !busy && !activity.running,
                modifier = Modifier.fillMaxWidth()) { Text("Switch") }
            Picker("Sector", activity.sectors.map { it to it }, sector ?: activity.sectors.firstOrNull()) { sector = it }
            OutlinedButton(onClick = { (sector ?: activity.sectors.firstOrNull())?.let(onJump) }, enabled = !busy && !activity.running,
                modifier = Modifier.fillMaxWidth()) { Text("Jump") }
            val state = when {
                activity.running -> "Switching…"
                activity.next != null -> "Done: ${activity.next}"
                activity.lastReason != null -> words(activity.lastReason) ?: ""
                else -> ""
            }
            if (state.isNotEmpty()) Text(state, color = Color(0xFFB8C4BE), fontSize = 13.sp)
        }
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
