package com.lmerynda.wingman

import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** The panel as the dashboard answered live (2026-11-29, Hatir, Auto-mine running), trimmed. */
class PanelTest {
    private val live = JSONObject(javaClass.classLoader!!.getResource("live-mining.json").readText())
    private val panel = Panel.parse(live.getJSONObject("startup"), live.getJSONObject("actions"),
        live.getJSONObject("game"), live.getJSONObject("activity"))

    @Test fun `a running auto-mine reads as the active routine and its toggle as on`() {
        assertTrue(panel.connected)
        assertEquals("auto_mine", panel.active)
        assertTrue(readiness(panel, Toggle.AUTO_MINE, Mode.MINING, emptySet()).running)
        assertEquals("Mining is running.", readiness(panel, Toggle.SCAN_FIELD, Mode.MINING, emptySet()).why)
        val stop = stopCommand("auto_mine")
        assertEquals("/api/manual-actions", stop.path)
        assertEquals(listOf("stop", "auto_mine"), listOf(stop.body.getString("action"), stop.body.getString("routine")))
    }

    @Test fun `ship readings, settings and the activity list come through`() {
        assertEquals(100, panel.ship.hullPercent)
        assertEquals(setOf("Tylium", "Titanium"), panel.resources)
        assertTrue(panel.autoRepair)
        assertFalse(panel.ammoRestock)
        assertTrue(panel.activity.activities.any { it.first == "gemino_farm" })
        assertTrue("HATIR" in panel.activity.sectors)
    }

    @Test fun `a scan start carries the still-scene token only while it is fresh`() {
        val idle = Panel.parse(live.getJSONObject("startup"),
            live.getJSONObject("actions").put("ownership", JSONObject().put("owner", JSONObject.NULL)),
            live.getJSONObject("game"), live.getJSONObject("activity"))
        val start = startCommand(idle, Toggle.SCAN_FIELD, Mode.MINING, emptySet())!!.body
        assertEquals("visible", start.getJSONObject("request").getString("assessment_token"))
        val stale = Panel.parse(live.getJSONObject("startup"),
            live.getJSONObject("actions").put("server_monotonic", 1e12), live.getJSONObject("game"), live.getJSONObject("activity"))
        assertNull(stale.visibleToken)
        assertNull(startCommand(stale, Toggle.SCAN_FIELD, Mode.MINING, emptySet()))
    }

    @Test fun `each farm mode sends its own request`() {
        val gemino = startCommand(panel, Toggle.FARM, Mode.GEMINO, emptySet())!!.body.getJSONObject("request")
        assertEquals("blue", gemino.getString("prey"))
        val bonamist = startCommand(panel, Toggle.FARM, Mode.BONAMIST, emptySet())!!.body.getJSONObject("request")
        assertTrue(bonamist.getBoolean("all_rockets"))
        val spectris = startCommand(panel, Toggle.FARM, Mode.SPECTRIS, setOf("Drones"))!!.body.getJSONObject("request")
        assertEquals("""["Drones"]""", spectris.getJSONArray("targets").toString())
        assertEquals("Pick what to fire at.", readiness(panel.copy(owner = null, routines = emptyMap()), Toggle.FARM, Mode.SPECTRIS, emptySet()).why)
    }

    @Test fun `no answer and a paused session read plainly`() {
        assertFalse(Panel.EMPTY.connected)
        assertEquals("Waiting for the game.", readiness(Panel.EMPTY, Toggle.SCAN_FIELD, Mode.MINING, emptySet()).why)
        assertEquals("Pick at least one resource to mine.", readiness(Panel.EMPTY, Toggle.AUTO_MINE, Mode.MINING, emptySet()).why)
        assertEquals("Needs a still view and at least half the hull.", words("fresh_stopped_scene_with_half_hull_required"))
        assertEquals("Some new reason.", words("some_new_reason"))
    }
}
