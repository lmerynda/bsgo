package com.lmerynda.wingman

import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.time.ZoneOffset

/** The loop card from Auto-mine's last loop as it ended live (2026-12-04, Hatir, a hostile at 2868 m), trimmed. */
class LoopTest {
    private val live = JSONObject(javaClass.classLoader!!.getResource("live-mining.json").readText())
    private val ended = JSONObject(javaClass.classLoader!!.getResource("loop-ended.json").readText())

    private fun panel(owner: Any, autoMine: (JSONObject) -> Unit): Panel {
        val actions = JSONObject(live.getJSONObject("actions").toString())
        actions.put("ownership", JSONObject().put("owner", owner))
        autoMine(actions.getJSONObject("routines").getJSONObject("auto_mine").put("active", owner == "auto_mine"))
        return Panel.parse(live.getJSONObject("startup"), actions, live.getJSONObject("game"), live.getJSONObject("activity"))
    }

    @Test fun `a finished run shows why it ended, its tally and the newest decisions first`() {
        val view = loopView(panel(JSONObject.NULL) { r ->
            r.remove("loop")
            r.put("result", JSONObject().put("reason", "hostile_near: blue enemy at 2868 m")
                .put("probe_evidence", JSONObject().put("loop", ended)))
        }, "auto_mine", ZoneOffset.UTC)!!
        assertEquals("Auto-mine loop · last run", view.title)
        assertFalse(view.running)
        assertEquals("Ended: Hostile near: blue enemy at 2868 m", view.goal)
        assertEquals("4 Titanium (+41,002), 7 Tylium (+32,977), 5 Water (+9,809) · 2 rocks scanned here · 0 moves", view.stats)
        assertEquals(6, view.trail.size)
        assertEquals("Ended: Hostile near: blue enemy at 2868 m", view.trail.first().second)
        assertEquals("Retreated 8 s · hull 5,005", view.trail[1].second)
        assertEquals("Turned away.", view.trail[2].second)
        assertTrue(view.trail.first().first.matches(Regex("\\d\\d:\\d\\d:\\d\\d")))
    }

    @Test fun `a running loop lights its step and states the goal`() {
        val running = JSONObject(ended.toString()).put("step", "mining").put("resource", "Water").put("hp", 4321)
        val view = loopView(panel("auto_mine") { it.put("loop", running) }, "auto_mine")!!
        assertTrue(view.running)
        assertEquals("Mine", view.current)
        assertEquals("Break the Water rock · HP 4,321", view.goal)
        assertEquals("Auto-mine loop", view.title)
    }

    @Test fun `scanning while mining lights Mine and a routine that never ran shows no card`() {
        val view = loopView(panel("auto_mine") { it.put("loop", JSONObject().put("step", "scanning_while_mining")) }, "auto_mine")!!
        assertEquals("Mine", view.current)
        assertNull(loopView(panel(JSONObject.NULL) { it.remove("loop"); it.remove("result") }, "auto_mine"))
    }

    @Test fun `decisions read as words, with zero, multi-digit and unknown kinds`() {
        fun d(kind: String, vararg pairs: Pair<String, Any>) = decisionText(JSONObject(mapOf("kind" to kind) + pairs))
        assertEquals("Scan found nothing new", d("scanned", "found" to 0, "far" to 0))
        assertEquals("Scan found 1 rock · 12 out of range", d("scanned", "found" to 1, "far" to 12))
        assertEquals("Mined Tylium +10,054", d("mined", "resource" to "Tylium", "amount" to 10054))
        assertEquals("Mined Water", d("mined", "resource" to "Water"))
        assertEquals("No other rock: lasers 2, 3 join the Tylium at 1,307 m",
            d("lasers_joined", "resource" to "Tylium", "distance" to 1307, "slots" to JSONArray(listOf(2, 3))))
        assertEquals("Gave up the Tylium rock: not closing in", d("skipped", "resource" to "Tylium", "outcome" to "not_closing"))
        assertEquals("Field dry.", d("field_dry"))
        assertEquals("Ended: Stopped (by native app)", d("ended", "reason" to "stopped", "by" to "explicit stop: native app"))
    }
}
