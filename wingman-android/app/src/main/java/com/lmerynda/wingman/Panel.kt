package com.lmerynda.wingman

import org.json.JSONArray
import org.json.JSONObject

/**
 * One snapshot of the dashboard, parsed at the boundary from its four reads (/api/startup,
 * /api/manual-actions, /api/game-state, /api/activity). The UI renders only this; every button
 * becomes one [Command]. A blind port of dock.html's derived state.
 */
data class Panel(
    val connected: Boolean,
    val phaseReason: String?,
    val control: Control,
    val owner: String?,
    val paused: Boolean,
    val manualMode: Boolean,
    val routines: Map<String, Routine>,
    val visibleToken: String?,
    val targetToken: String?,
    val ship: Ship,
    val resources: Set<String>,
    val autoRepair: Boolean,
    val ammoRestock: Boolean,
    val activity: Activity,
) {
    /** The routine that owns input now, or one the server reports active. */
    val active: String? get() = owner ?: routines.values.firstOrNull { it.active }?.name

    /** Session-start and F8 pauses are lifted by the next start; an external pause switch is not. */
    val autoEnable: Boolean
        get() = !control.enabled && control.ackToken != null && !control.globalPause &&
            control.pauseReason !in setOf("cleanup_unresolved", "controller_closed")

    companion object {
        val EMPTY = Panel(false, "no answer yet", Control(false, null, false, null), null, true, false,
            emptyMap(), null, null, Ship(null, null, null, null, null), emptySet(), true, false, Activity.EMPTY)

        fun parse(startup: JSONObject?, actions: JSONObject?, game: JSONObject?, activity: JSONObject?): Panel {
            val c = actions?.optJSONObject("action_control") ?: startup?.optJSONObject("action_control")
            val routines = actions?.optJSONObject("routines")?.let { all ->
                all.keys().asSequence().associateWith { Routine.parse(it, all.getJSONObject(it)) }
            } ?: emptyMap()
            val now = actions?.optDouble("server_monotonic", Double.NaN) ?: Double.NaN
            return Panel(
                connected = startup?.optString("phase") == "connected",
                phaseReason = startup?.strOrNull("reason"),
                control = Control(
                    enabled = c?.optBoolean("enabled") == true,
                    ackToken = c?.strOrNull("acknowledgment_token"),
                    globalPause = c?.optBoolean("global_pause_present") == true,
                    pauseReason = c?.strOrNull("pause_reason"),
                ),
                owner = actions?.optJSONObject("ownership")?.strOrNull("owner"),
                paused = actions?.optBoolean("paused", true) ?: true,
                manualMode = actions?.optString("actual_mode") == "manual" && actions.optBoolean("mode_pending") != true,
                routines = routines,
                visibleToken = freshToken(actions?.optJSONObject("visible_assessment_context"), now),
                targetToken = freshToken(actions?.optJSONObject("assessment_context"), now),
                ship = Ship.parse(game?.optJSONObject("ship")),
                resources = actions?.optJSONArray("mining_resources").strings().toSet(),
                autoRepair = actions?.optBoolean("auto_repair", true) ?: true,
                ammoRestock = actions?.optBoolean("ammo_restock", false) ?: false,
                activity = Activity.parse(activity),
            )
        }

        /** A scene token still inside its lifetime by the server's own clock, or null. */
        private fun freshToken(context: JSONObject?, now: Double): String? {
            val token = context?.strOrNull("token") ?: return null
            if (context.strOrNull("context_key") == null) return null
            val expires = context.optDouble("expires_at", Double.NaN)
            return if (!now.isNaN() && !expires.isNaN() && now < expires) token else null
        }
    }
}

data class Control(val enabled: Boolean, val ackToken: String?, val globalPause: Boolean, val pauseReason: String?)

data class Routine(
    val name: String, val available: Boolean, val ready: Boolean, val active: Boolean, val state: String?,
    val reason: String?, val phase: String?, val processing: String?, val step: String?, val resultReason: String?,
) {
    companion object {
        fun parse(name: String, o: JSONObject) = Routine(
            name = name,
            available = o.optBoolean("available"),
            ready = o.optBoolean("ready"),
            active = o.optBoolean("active"),
            state = o.strOrNull("state"),
            reason = o.strOrNull("reason"),
            phase = o.strOrNull("phase"),
            processing = o.strOrNull("processing"),
            step = o.optJSONObject("loop")?.strOrNull("step"),
            resultReason = o.optJSONObject("result")?.strOrNull("reason"),
        )
    }
}

data class Ship(val hull: Double?, val hullMax: Double?, val energy: Double?, val energyMax: Double?, val speed: Double?) {
    val hullPercent: Int? get() = if (hull != null && hullMax != null && hullMax > 0) (100 * hull / hullMax).toInt() else null

    companion object {
        fun parse(o: JSONObject?): Ship {
            fun value(name: String): Double? = o?.optJSONObject(name)?.let {
                if (it.optBoolean("usable") && !it.isNull("value")) it.optDouble("value").takeIf { v -> !v.isNaN() } else null
            }
            return Ship(value("hull_current"), value("hull_max"), value("energy_current"), value("energy_max"), value("speed"))
        }
    }
}

data class Activity(
    val activities: List<Pair<String, String>>, val sectors: List<String>, val running: Boolean,
    val current: String?, val lastReason: String?, val next: String?,
) {
    companion object {
        val EMPTY = Activity(emptyList(), emptyList(), false, null, null, null)

        fun parse(o: JSONObject?): Activity {
            if (o == null) return EMPTY
            val names = o.optJSONObject("activities")
            return Activity(
                activities = names?.keys()?.asSequence()?.map { it to names.getString(it) }?.toList() ?: emptyList(),
                sectors = o.optJSONArray("sectors").strings(),
                running = o.optBoolean("running"),
                current = o.strOrNull("activity") ?: o.strOrNull("sector"),
                lastReason = o.optJSONObject("outcome")?.strOrNull("reason"),
                next = o.optJSONObject("outcome")?.strOrNull("next"),
            )
        }
    }
}

internal fun JSONObject.strOrNull(name: String): String? = if (isNull(name)) null else optString(name).ifEmpty { null }

internal fun JSONArray?.strings(): List<String> =
    if (this == null) emptyList() else (0 until length()).mapNotNull { optString(it).ifEmpty { null } }
