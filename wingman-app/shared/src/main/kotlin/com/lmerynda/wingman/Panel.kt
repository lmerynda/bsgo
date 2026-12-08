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
    val connection: Connection?,
    val owner: String?,
    val manualMode: Boolean,
    val routines: Map<String, Routine>,
    val visibleToken: String?,
    val targetToken: String?,
    val ship: Ship,
    val target: Target,
    val resources: Set<String>,
    val autoRepair: Boolean,
    val ammoRestock: Boolean,
    val activity: Activity,
) {
    /** The routine that owns input now, or one the server reports active. */
    val active: String? get() = owner ?: routines.values.firstOrNull { it.active }?.name

    companion object {
        val EMPTY = Panel(false, "no answer yet", null, null, false,
            emptyMap(), null, null, Ship(null, null, null, null, null), Target.NONE, emptySet(), true, false, Activity.EMPTY)

        fun parse(startup: JSONObject?, actions: JSONObject?, game: JSONObject?, activity: JSONObject?): Panel {
            val routines = actions?.optJSONObject("routines")?.let { all ->
                all.keys().asSequence().associateWith { Routine.parse(it, all.getJSONObject(it)) }
            } ?: emptyMap()
            val now = actions?.optDouble("server_monotonic", Double.NaN) ?: Double.NaN
            return Panel(
                connected = startup?.optString("phase") == "connected",
                phaseReason = startup?.strOrNull("reason"),
                connection = Connection.of(startup),
                owner = actions?.optJSONObject("ownership")?.strOrNull("owner"),
                manualMode = actions?.optString("actual_mode") == "manual" && actions.optBoolean("mode_pending") != true,
                routines = routines,
                visibleToken = freshToken(actions?.optJSONObject("visible_assessment_context"), now),
                targetToken = freshToken(actions?.optJSONObject("assessment_context"), now),
                ship = Ship.parse(game?.optJSONObject("ship")),
                target = Target.parse(game?.optJSONObject("target")),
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

data class Routine(
    val name: String, val available: Boolean, val ready: Boolean, val active: Boolean, val state: String?,
    val reason: String?, val phase: String?, val processing: String?, val step: String?, val resultReason: String?,
    /** The running loop's published state (step, limits, decisions), or the finished run's last one. */
    val loop: JSONObject?, val lastLoop: JSONObject?, val stoppedBy: String?, val waitingFor: String?,
) {
    /** What the run does now, in words: its own sentence, else what it waits for, its step or its phase. */
    val doing: String? get() = processing?.takeIf { it != name } ?: words(waitingFor) ?: words(step) ?: words(phase)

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
            loop = o.optJSONObject("loop"),
            lastLoop = o.optJSONObject("result")?.optJSONObject("probe_evidence")?.optJSONObject("loop"),
            stoppedBy = o.optJSONObject("result")?.optJSONObject("probe_evidence")?.strOrNull("stopped_by"),
            waitingFor = o.strOrNull("waiting_for"),
        )
    }
}

data class Ship(val hull: Double?, val hullMax: Double?, val energy: Double?, val energyMax: Double?, val speed: Double?) {
    val hullPercent: Int? get() = if (hull != null && hullMax != null && hullMax > 0) (100 * hull / hullMax).toInt() else null

    companion object {
        fun parse(o: JSONObject?) = Ship(o.reading("hull_current"), o.reading("hull_max"), o.reading("energy_current"),
            o.reading("energy_max"), o.reading("speed"))
    }
}

/** The selected target as the HUD reads it (/api/game-state target), or none. */
data class Target(val kind: String?, val distance: Double?, val hp: Double?, val hpMax: Double?) {
    companion object {
        val NONE = Target(null, null, null, null)

        fun parse(o: JSONObject?): Target = if (o?.optBoolean("present") != true) NONE else Target(
            kind = o.optJSONObject("kind")?.takeIf { it.optBoolean("usable") }?.strOrNull("value"),
            distance = o.reading("distance"), hp = o.reading("current_hp"), hpMax = o.reading("max_hp"))
    }
}

/** The newest game capture (/api/live-frame): where to fetch it and how old it is. */
data class LiveFrame(val imagePath: String?, val sequence: Long?, val ageSeconds: Double?, val fresh: Boolean, val reason: String?) {
    companion object {
        fun parse(o: JSONObject?) = LiveFrame(
            imagePath = o?.takeIf { it.optBoolean("available") }?.strOrNull("image_url"),
            sequence = o?.optLong("acquisition_sequence", -1)?.takeIf { it >= 0 },
            ageSeconds = o?.optDouble("age_seconds", Double.NaN)?.takeIf { !it.isNaN() },
            fresh = o?.optBoolean("fresh") == true,
            reason = o?.strOrNull("reason"),
        )
    }
}

/** Today (/api/today): the Wingman day runs from 08:00 Austin time, so a midnight session stays one day. */
data class Today(val mining: MiningDay, val npc: NpcDay) {
    companion object {
        fun parse(o: JSONObject?): Today? {
            val mining = o?.optJSONObject("mining") ?: return null
            val npc = o.optJSONObject("npc") ?: return null
            val resources = mining.optJSONObject("resources")
            return Today(
                MiningDay(mining.optInt("runs"), mining.optInt("minutes"), mining.optInt("rocks"),
                    if (mining.isNull("rocks_per_hour")) null else mining.optDouble("rocks_per_hour"),
                    resources?.keys()?.asSequence()?.map { name ->
                        resources.getJSONObject(name).let { Mined(name, it.optInt("rocks"), it.optLong("amount")) } }?.sortedBy { it.resource }?.toList() ?: emptyList()),
                npc.optJSONObject("last_run").let { last ->
                    NpcDay(npc.optInt("runs"), npc.optInt("kills"), (npc.optDouble("seconds", 0.0) / 60).toInt(), npc.optLong("cubits"),
                        last?.optInt("kills"), last?.let { (it.optDouble("seconds", 0.0) / 60).toInt() }) })
        }
    }
}

/** Auto-mine today: rocks broken per resource with what they paid, and the pace over its running time. */
data class MiningDay(val runs: Int, val minutes: Int, val rocks: Int, val rocksPerHour: Double?, val resources: List<Mined>)

data class Mined(val resource: String, val rocks: Int, val amount: Long)

/** NPC fights today: Auto-fight's kills, runs and time, Cubits from fights and farms, and the last run. */
data class NpcDay(val runs: Int, val kills: Int, val minutes: Int, val cubits: Long, val lastKills: Int?, val lastMinutes: Int?)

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

/** A HUD reading the server marks usable, or null. */
internal fun JSONObject?.reading(name: String): Double? = this?.optJSONObject(name)?.let {
    if (it.optBoolean("usable") && !it.isNull("value")) it.optDouble("value").takeIf { v -> !v.isNaN() } else null
}

internal fun JSONObject.strOrNull(name: String): String? = if (isNull(name)) null else optString(name).ifEmpty { null }

internal fun JSONArray?.strings(): List<String> =
    if (this == null) emptyList() else (0 until length()).mapNotNull { optString(it).ifEmpty { null } }

/** The PC panel's global hotkeys (/api/dock): the latest press, and keys another app holds. */
data class Dock(val sequence: Long, val lastSequence: Long?, val lastKey: String?, val lastAction: String?, val missing: List<String>) {
    companion object {
        fun parse(o: JSONObject): Dock? {
            val hotkeys = o.optJSONObject("hotkeys") ?: return null
            val last = hotkeys.optJSONObject("last")
            val registered = hotkeys.optJSONObject("registered")
            return Dock(
                sequence = hotkeys.optLong("sequence"),
                lastSequence = last?.optLong("sequence"),
                lastKey = last?.strOrNull("key"),
                lastAction = last?.strOrNull("action"),
                missing = registered?.keys()?.asSequence()?.filter { registered.opt(it) == false }?.sorted()?.toList() ?: emptyList(),
            )
        }
    }
}

/**
 * The one step the dashboard offers on the connection (dock.html's state action): find the game window
 * again once the game is open, or fit a window whose size the HUD cannot be read at.
 */
enum class Connection(val label: String, private val action: String, private val doneText: String) {
    FIND_WINDOW("Retry connection", "retry_connection", "Looking for the game window…"),
    FIT_WINDOW("Fit game to 2560 × 1440", "fit_game_window", "Game window resized. Reconnecting…");

    fun command() = Command("/api/startup", JSONObject().put("action", action), doneText)

    companion object {
        fun of(startup: JSONObject?): Connection? {
            val phase = startup?.optString("phase")
            if (phase != "connected") return if (phase != "connecting" && startup?.optBoolean("retry_available") == true) FIND_WINDOW else null
            val layout = startup.optJSONObject("game")?.optJSONObject("startup_layout") ?: return null
            // Scans and Auto-mine read only a 16:9 client of 2560 or wider (manual_routines.supports_visible_scan).
            val size = layout.optJSONArray("client_size")
            if (size != null && size.length() == 2) {
                val (w, h) = size.optInt(0) to size.optInt(1)
                if (w < 2560 || w * 9 != h * 16) return FIT_WINDOW
            }
            if (layout.opt("control_supported") != false) return null
            val scaled = (layout.optJSONArray("scaled_routines")?.length() ?: 0) > 0
            val measured = layout.optJSONObject("calibration")?.optString("method") == "measured_hud_scale"
            return if (!scaled || !measured) FIT_WINDOW else null
        }
    }
}
