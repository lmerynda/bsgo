package com.lmerynda.wingman

import org.json.JSONArray
import org.json.JSONObject

/** The panel's modes (dock.html's tabs). */
enum class Mode(val label: String) { MINING("Mining"), NPC("Fight"), SPECTRIS("Spectris"), GEMINO("Gemino"), BONAMIST("Bonamist") }

/** One toggle on the panel: a routine and how a start request is built (dock.html's ROUTINE and trigger()). */
enum class Toggle(val routine: String, val label: String, val running: String, val token: Token) {
    SCAN_VIEW("scan_nearby_unscanned", "Scan this view", "Scanning this view", Token.VISIBLE),
    SCAN_FIELD("scan_field", "Scan field", "Scanning the field", Token.VISIBLE),
    AUTO_SCAN("auto_scan_selected", "Auto-scan selections", "Auto-scan on", Token.TARGET),
    AUTO_MINE("auto_mine", "Auto-mine", "Mining", Token.NONE),
    AUTO_FIGHT("npc_fight", "Auto-fight", "Auto-fight", Token.NONE),
    FARM("spectris_farm", "Farm", "Farming", Token.NONE);

    enum class Token { VISIBLE, TARGET, NONE }
}

val MINE_RESOURCES = listOf("Tylium", "Water", "Titanium")
val FARM_TARGETS = listOf("Platforms", "Drones")

/** A tap, as one POST: path and body. */
data class Command(val path: String, val body: JSONObject, val doneText: String)

/** Why a toggle can't start now, or null when it can (dock.html readiness()), and whether to enable first. */
data class Readiness(val ok: Boolean, val why: String? = null, val running: Boolean = false, val enableFirst: Boolean = false)

fun readiness(panel: Panel, toggle: Toggle, mode: Mode, farmTargets: Set<String>): Readiness {
    val r = panel.routines[toggle.routine]
    if (panel.active == toggle.routine) return Readiness(ok = true, running = true)
    if (toggle == Toggle.AUTO_MINE && panel.resources.isEmpty()) return Readiness(false, "Pick at least one resource to mine.")
    if (toggle == Toggle.FARM && mode == Mode.SPECTRIS && farmTargets.isEmpty()) return Readiness(false, "Pick what to fire at.")
    if (!panel.connected) return Readiness(false, "Waiting for the game.")
    val paused = !panel.control.enabled || panel.paused
    if (paused && !panel.autoEnable) {
        return Readiness(false, if (panel.control.globalPause) "A pause switch is on. Use Enable actions." else "Enable actions first.")
    }
    if (!panel.manualMode) return Readiness(false, "Switch to Assist first.")
    panel.active?.let { return Readiness(false, "${labelOf(it)} is running.") }
    if (r?.available != true) return Readiness(false, words(r?.reason) ?: "Not available.")
    if (paused) return Readiness(ok = true, enableFirst = true)
    if (r.ready != true) return Readiness(false, words(r.reason) ?: "Waiting for a clear reading.")
    if (toggle.token != Toggle.Token.NONE && token(panel, toggle) == null) return Readiness(false, "Waiting for a still view. Stop the ship.")
    return Readiness(true)
}

private fun token(panel: Panel, toggle: Toggle) = when (toggle.token) {
    Toggle.Token.VISIBLE -> panel.visibleToken
    Toggle.Token.TARGET -> panel.targetToken
    Toggle.Token.NONE -> null
}

fun startCommand(panel: Panel, toggle: Toggle, mode: Mode, farmTargets: Set<String>): Command? {
    val request = when (toggle) {
        Toggle.AUTO_MINE -> JSONObject().put("resources", JSONArray(MINE_RESOURCES.filter { it in panel.resources }))
        Toggle.AUTO_FIGHT -> JSONObject()
        Toggle.FARM -> when (mode) {
            // Gemino farm is Spectris farm on blue (Colonial) NPCs of any HP.
            Mode.GEMINO -> JSONObject().put("targets", JSONArray(listOf("Drones"))).put("prey", "blue").put("max_hp", 1000000)
            // Bonamist farm: its one 4250-HP platform and its drones under 2,000 HP, all rockets per target.
            Mode.BONAMIST -> JSONObject().put("targets", JSONArray(FARM_TARGETS)).put("prey", "yellow")
                .put("max_hp", 2000).put("platform_hp", 4250).put("all_rockets", true)
            else -> JSONObject().put("targets", JSONArray(FARM_TARGETS.filter { it in farmTargets }))
        }
        else -> {
            // For scanning, the tap is the still-scene confirmation.
            val bound = token(panel, toggle) ?: return null
            JSONObject().put("assessment_token", bound).put("supervisor_assessment", JSONObject().put("safe_stopped_scene", true))
        }
    }
    return Command("/api/manual-actions", JSONObject().put("action", "start").put("routine", toggle.routine).put("request", request),
        "${toggle.running}.")
}

fun stopCommand(routine: String) = Command("/api/manual-actions",
    JSONObject().put("action", "stop").put("routine", routine).put("source", "native app"), "Stopping ${labelOf(routine).lowercase()}.")

fun pauseCommand() = Command("/api/startup", JSONObject().put("action", "pause_manual_actions").put("source", "panel"),
    "Paused. Nothing will act until you enable actions.")

fun enableCommand(panel: Panel) = Command("/api/startup",
    JSONObject().put("action", "enable_manual_actions").put("acknowledgment_token", panel.control.ackToken ?: ""), "Actions enabled.")

fun stopMovementCommand() = Command("/api/startup", JSONObject().put("action", "stop_movement"), "Page Down sent. Check ship speed.")

fun switchCommand(activity: String) = Command("/api/activity", JSONObject().put("activity", activity), "Switching.")

fun jumpCommand(sector: String) = Command("/api/activity", JSONObject().put("sector", sector), "Jumping.")

fun resourcesCommand(chosen: Set<String>) = Command("/api/mining-resources",
    JSONObject().put("resources", JSONArray(MINE_RESOURCES.filter { it in chosen })), "Saved.")

fun repairCommand(enabled: Boolean) = Command("/api/auto-repair", JSONObject().put("enabled", enabled), "Saved.")

fun restockCommand(enabled: Boolean) = Command("/api/ammo-restock", JSONObject().put("enabled", enabled), "Saved.")

fun labelOf(routine: String): String = when (routine) {
    "npc_fight" -> "Auto-fight"; "scan_nearby_unscanned" -> "Scanning this view"; "approach_current_target" -> "Approaching target"
    "auto_scan_selected" -> "Auto-scan"; "scan_selected" -> "Scanning target"; "scan_field" -> "Scanning the field"
    "auto_mine" -> "Mining"; "spectris_farm" -> "Farming"; "ship_change" -> "Changing ship"; "travel" -> "Jumping"
    "gear_change" -> "Changing gear"; "ui_probe" -> "Probing"
    else -> "Another action"
}

private val WORDS = mapOf(
    "game_connection_not_attached" to "The game is not connected.", "controller_not_attached" to "The game is not connected.",
    "manual_actions_paused" to "Actions are paused.", "input_owner_busy" to "Another action is still running.",
    "manual_mode_required" to "Switch to Assist first.", "routine_not_ready" to "Not ready yet.",
    "routine_not_active" to "That action is not running.", "session_paused" to "Actions are paused.", "operator_pause" to "Paused by you.",
    "fresh_healthy_image_not_available" to "Waiting for a fresh game image.", "selected_target_card_unverified" to "No asteroid selected.",
    "cancel_requested" to "Stopped.", "fresh_stopped_scene_with_half_hull_required" to "Needs a still view and at least half the hull.",
    "already_active" to "Already running.", "waiting_for_game_focus" to "Click into the game window to let it start.",
)

/** A server reason in words the player can act on (dock.html human()). */
fun words(code: String?): String? {
    if (code.isNullOrBlank()) return null
    val text = code.replace(Regex("^[A-Za-z]*Error: "), "")
    WORDS[text]?.let { return it }
    // "code: detail" (e.g. hostile_near: blue enemy at 2427 m) reads as "Hostile near: blue enemy at 2427 m".
    Regex("^([a-z_]+): (.+)$").matchEntire(text)?.destructured?.let { (code, detail) ->
        return code.replace('_', ' ').replaceFirstChar { it.uppercase() } + ": " + detail
    }
    if (text.contains(' ')) return text
    val s = text.replace(Regex("[_:]+"), " ").trim()
    return s.replaceFirstChar { it.uppercase() } + "."
}
