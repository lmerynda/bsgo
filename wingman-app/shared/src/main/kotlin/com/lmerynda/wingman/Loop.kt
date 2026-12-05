package com.lmerynda.wingman

import org.json.JSONArray
import org.json.JSONObject
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import kotlin.math.roundToLong

/**
 * A routine's decision loop as words (dock.html GRAPHS and DECISION): its steps, the current one lit,
 * the mini goal, a stats line and the latest decisions. Built from the loop the routine publishes,
 * or from the finished run's last loop, so why it ended stays on screen.
 */
data class LoopView(
    val title: String, val steps: List<String>, val current: String?, val running: Boolean,
    val goal: String, val stats: String, val trail: List<Pair<String, String>>,
)

private class Graph(val title: String, val steps: List<Pair<String, String>>,
                    val goal: (JSONObject, JSONObject) -> String?, val stats: (JSONObject) -> String)

private fun fmt(v: Any?): String = when (v) {
    is Number -> "%,d".format(v.toDouble().roundToLong())
    else -> "—"
}

private fun JSONObject.num(name: String): Number? = if (has(name) && !isNull(name)) opt(name) as? Number else null

private fun count(n: Number?, word: String): String {
    val k = n?.toLong() ?: 0
    return "${fmt(k)} $word${if (k == 1L) "" else "s"}"
}

private fun list(a: JSONArray?): String = a.strings().ifEmpty { listOf("chosen") }.joinToString(", ")

private val GRAPHS = mapOf(
    "auto_mine" to Graph("Auto-mine loop",
        listOf("choosing" to "Pick", "scanning" to "Scan", "turning" to "Turn", "roaming" to "Move",
            "approaching" to "Approach", "mining" to "Mine", "collecting" to "Collect"),
        goal = { l, lim ->
            val turns = l.optJSONObject("spot")?.num("turns")?.toLong() ?: 0
            when (l.optString("step")) {
                "choosing" -> "Pick a scanned ${list(lim.optJSONArray("resources"))} rock within ${fmt(lim.num("max_target_distance"))} m"
                "scanning" -> "Scan the rocks in view for ${list(lim.optJSONArray("resources"))}"
                "turning" -> "Turn to view ${fmt(turns + 2)} · ${fmt(l.optJSONObject("spot")?.num("scanned") ?: 0)} rocks scanned here"
                "roaming" -> "Fly toward open space · ${fmt(l.num("travelled_m"))} / ${fmt(lim.num("roam_distance"))} m"
                "approaching" -> "Close in on the ${l.optJSONObject("target")?.optString("resource") ?: ""} rock · ${fmt(l.num("distance"))} m → ${fmt(lim.num("stop_at"))} m"
                "mining", "scanning_while_mining" -> "Break the ${l.optString("resource")} rock · HP ${fmt(l.num("hp"))}".replace("the  rock", "the rock")
                "collecting" -> "Read the ${l.optString("resource")} yield off the combat log"
                else -> null
            }
        },
        stats = { l ->
            val mined = l.optJSONObject("mined")
            val got = mined?.keys()?.asSequence()?.sorted()?.map { k ->
                "${mined.opt(k)} $k" + (l.optJSONObject("yield")?.num(k)?.let { " (+${fmt(it)})" } ?: "")
            }?.toList().orEmpty()
            listOf(got.ifEmpty { listOf("0 mined") }.joinToString(", "),
                count(l.optJSONObject("spot")?.num("scanned"), "rock") + " scanned here", count(l.num("moves"), "move")).joinToString(" · ")
        }),
    "spectris_farm" to Graph("Farm loop",
        listOf("look" to "Look", "target" to "Fire", "waiting" to "Wait"),
        goal = { l, _ ->
            val engaged = l.optJSONObject("engaged")?.let { e -> e.keys().asSequence().joinToString("") { e.optString(it) } }.orEmpty()
            when (l.optString("step")) {
                "look" -> "Find one target: a platform first"
                "target" -> "Every weapon on the ${engaged.ifEmpty { "target" }} · wait for the kill"
                "waiting" -> "Platforms respawning · look again soon"
                else -> null
            }
        },
        stats = { l ->
            val c = l.optJSONObject("counts") ?: JSONObject()
            listOf(count(c.num("platforms"), "platform"), count(c.num("drones"), "drone"), count(c.num("clicks"), "click")).joinToString(" · ")
        }),
    "scan_field" to Graph("Scan run loop",
        listOf("scanning" to "Scan", "steering" to "Turn", "moving" to "Move", "stopping" to "Stop"),
        goal = { l, lim ->
            when (l.optString("step")) {
                "scanning" -> "Scan the rocks in view ${fmt((l.num("cycle")?.toLong() ?: 0) + 1)}"
                "steering" -> "Turn toward the densest rocks"
                "moving" -> "Move about ${fmt(lim.num("max_distance"))} m to a new view"
                "stopping" -> "Stop to scan the new view"
                else -> null
            }
        },
        stats = { l ->
            val found = l.optJSONObject("resources")?.let { r -> r.keys().asSequence().sorted().map { "${r.opt(it)} $it" }.toList() }.orEmpty()
            (listOf(count(l.num("cycle"), "view"), count(l.num("scans"), "scan"), count(l.num("moves"), "move")) + found).joinToString(" · ")
        }),
)

private val GAVE_UP = mapOf("readings_lost" to "readings stopped, braked", "target_lost" to "lost the target",
    "not_closing" to "not closing in", "approach_timeout" to "approach took too long", "hp_not_falling" to "HP not falling",
    "stopped" to "stopped")

private fun slots(d: JSONObject) = d.optJSONArray("slots").let { a -> (0 until (a?.length() ?: 0)).joinToString(", ") { a!!.opt(it).toString() } }

private fun ended(reason: String?, by: String?) =
    "Ended: ${(words(reason) ?: "").removeSuffix(".")}" + (by?.let { " (by ${it.removePrefix("explicit stop: ")})" } ?: "")

/** One decision in words (dock.html DECISION). */
fun decisionText(d: JSONObject): String {
    val s = { n: String -> d.optString(n) }
    return when (d.optString("kind")) {
        "picked" -> "Picked ${s("resource")} at ${fmt(d.num("distance"))} m → ${if (d.optBoolean("approach")) "approach" else "mine here"}"
        "no_scanned_rock" -> "No scanned rock in reach → scan"
        "scanned" -> (d.num("found")?.toLong()?.takeIf { it > 0 }?.let { "Scan found $it rock${if (it == 1L) "" else "s"}" } ?: "Scan found nothing new") +
            (d.num("far")?.toLong()?.takeIf { it > 0 }?.let { " · $it out of range" } ?: "")
        "scan_again" -> "Scan cut short (${(words(s("reason")) ?: "").removeSuffix(".")}) → again"
        "turned" -> if (d.optBoolean("around")) "Turned all the way around" else "Turned to view ${fmt(d.num("view"))}"
        "darker_view" -> "View too bright (${fmt(d.num("brightness"))}) → turn toward darker sky"
        "threat" -> "Threat: ${s("reason")} → stopped"
        "braking" -> "Braking at ${fmt(d.num("distance"))} m, ${fmt(d.num("speed"))} m/s"
        "settled" -> "Came to rest at ${fmt(d.num("distance"))} m (aimed for ${fmt(d.num("aim"))} m)"
        "retreated" -> "Retreated ${s("seconds")} s" + (d.num("hull")?.let { " · hull ${fmt(it)}" } ?: "")
        "lasers_on" -> "${s("resource")} at ${fmt(d.num("distance"))} m → lasers ${slots(d)} on"
        "lasers_joined" -> "No other rock: lasers ${slots(d)} join the ${s("resource")} at ${fmt(d.num("distance"))} m"
        "in_range" -> "In range of the ${s("resource")} rock → mine"
        "mined" -> "Mined ${s("resource")}" + (d.num("amount")?.let { " +${fmt(it)}" } ?: "")
        "skipped" -> "Gave up the ${s("resource")} rock: ${GAVE_UP[s("outcome")] ?: words(s("outcome"))}"
        "moved", "roamed" -> "Moved ${fmt(d.num("travelled_m"))} m"
        "ended" -> ended(s("reason"), d.optString("by").ifEmpty { null })
        "platform_fired" -> "Every weapon at a platform (${fmt(d.num("max_hp"))} HP) · ${fmt(d.num("distance"))} m"
        "platform_down" -> "Platform down"
        "drone_fired" -> "Every weapon at a drone (${fmt(d.num("max_hp"))} HP) · ${fmt(d.num("distance"))} m"
        "drone_down" -> "Drone down"
        "hull_recovering" -> "Hull ${fmt(d.num("hull"))} / ${fmt(d.num("maximum"))} · waiting for it to regenerate"
        "platform_skipped" -> "A platform at ${fmt(d.num("distance"))} m passed over: ${words(s("why"))}"
        "target_stalled" -> "The ${s("what")}'s HP stopped dropping (${fmt(d.num("hp"))}) · every weapon stays on it"
        "nothing_to_fire" -> "Nothing to fire at · ${count(d.num("markers"), "marker")} in view"
        else -> words(s("kind")) ?: "—"
    }
}

/**
 * The loop to show on a screen: the running routine's when it has a graph, else the last run of the
 * one this screen is about (`preferred`), or null when that never ran.
 */
fun loopView(panel: Panel, preferred: String, zone: ZoneId = ZoneId.systemDefault()): LoopView? {
    val active = panel.active
    val name = if (active != null && active in GRAPHS && (preferred == "spectris_farm") == (active == "spectris_farm")) active else preferred
    val graph = GRAPHS[name] ?: return null
    val routine = panel.routines[name] ?: return null
    val running = active == name
    val loop = (if (running) routine.loop else routine.lastLoop) ?: return if (running)
        LoopView(graph.title, graph.steps.map { it.second }, null, true, "Starting…", "", emptyList()) else null
    val limits = loop.optJSONObject("limits") ?: JSONObject()
    val step = loop.optString("step")
    val goal = when {
        step == "waiting_for_game_focus" -> "Wait for the game window to be in front"
        step == "ended" || !running -> ended(loop.strOrNull("reason") ?: routine.resultReason, routine.stoppedBy)
        else -> graph.goal(loop, limits) ?: words(step) ?: ""
    }
    val clock = DateTimeFormatter.ofPattern("HH:mm:ss").withZone(zone)
    val decisions = loop.optJSONArray("decisions")
    val trail = (0 until (decisions?.length() ?: 0)).mapNotNull { decisions!!.optJSONObject(it) }.takeLast(6).reversed().map { d ->
        val at = d.num("at")?.toDouble()
        (at?.let { clock.format(Instant.ofEpochMilli((it * 1000).toLong())) } ?: "") to decisionText(d)
    }
    val lit = graph.steps.firstOrNull { it.first == step || (step == "scanning_while_mining" && it.first == "mining") }?.second
    return LoopView(graph.title + if (running) "" else " · last run", graph.steps.map { it.second }, lit, running, goal, graph.stats(loop), trail)
}
