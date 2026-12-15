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
        assertEquals("Mining is running.", readiness(panel, Toggle.SCAN_RUN, Mode.MINING, emptySet()).why)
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
        val start = startCommand(idle, Toggle.SCAN_RUN, Mode.MINING, emptySet(), MineMethod.FIRST_FOUND)!!.body
        assertEquals("visible", start.getJSONObject("request").getString("assessment_token"))
        val stale = Panel.parse(live.getJSONObject("startup"),
            live.getJSONObject("actions").put("server_monotonic", 1e12), live.getJSONObject("game"), live.getJSONObject("activity"))
        assertNull(stale.visibleToken)
        assertNull(startCommand(stale, Toggle.SCAN_RUN, Mode.MINING, emptySet(), MineMethod.FIRST_FOUND))
    }

    @Test fun `each farm mode sends its own request`() {
        val gemino = startCommand(panel, Toggle.FARM, Mode.GEMINO, emptySet(), MineMethod.FIRST_FOUND)!!.body.getJSONObject("request")
        assertEquals("blue", gemino.getString("prey"))
        val bonamist = startCommand(panel, Toggle.FARM, Mode.BONAMIST, emptySet(), MineMethod.FIRST_FOUND)!!.body.getJSONObject("request")
        assertEquals(4250, bonamist.getInt("platform_hp"))
        val spectris = startCommand(panel, Toggle.FARM, Mode.SPECTRIS, setOf("Drones"), MineMethod.FIRST_FOUND)!!.body.getJSONObject("request")
        assertEquals("""["Drones"]""", spectris.getJSONArray("targets").toString())
        assertEquals("Pick what to fire at.", readiness(panel.copy(owner = null, routines = emptyMap()), Toggle.FARM, Mode.SPECTRIS, emptySet()).why)
    }

    @Test fun `auto-mine sends a survey only when surveying first`() {
        val first = startCommand(panel, Toggle.AUTO_MINE, Mode.MINING, emptySet(), MineMethod.FIRST_FOUND)!!.body.getJSONObject("request")
        assertFalse(first.has("survey"))
        val survey = startCommand(panel, Toggle.AUTO_MINE, Mode.MINING, emptySet(), MineMethod.SURVEY)!!.body.getJSONObject("request")
        assertEquals(25, survey.getInt("survey"))
        assertEquals(first.getJSONArray("resources").toString(), survey.getJSONArray("resources").toString())
    }

    @Test fun `no answer reads plainly`() {
        assertFalse(Panel.EMPTY.connected)
        assertEquals("Waiting for the game.", readiness(Panel.EMPTY, Toggle.SCAN_RUN, Mode.MINING, emptySet()).why)
        assertEquals("Pick at least one resource to mine.", readiness(Panel.EMPTY, Toggle.AUTO_MINE, Mode.MINING, emptySet()).why)
        assertEquals("Needs a still view and at least half the hull.", words("fresh_stopped_scene_with_half_hull_required"))
        assertEquals("Some new reason.", words("some_new_reason"))
        assertEquals("Hostile near: blue enemy at 2427 m", words("hostile_near: blue enemy at 2427 m"))
    }

    private val watch = JSONObject(javaClass.classLoader!!.getResource("live-watch.json").readText())

    @Test fun `the selected target reads with its kind, range and HP`() {
        assertEquals(Target("asteroid", 1593.0, 5810.0, 5810.0), panel.target)
        assertEquals(Target.NONE, Target.parse(JSONObject().put("present", false)))
    }

    @Test fun `a live frame names its image and age, and a missing one says why`() {
        val f = LiveFrame.parse(watch.getJSONObject("live_frame"))
        assertEquals("/api/live-image?identity=150fc688b5a74089ad1caa3281abb78e&version=4667", f.imagePath)
        assertEquals(listOf<Any?>(4667L, 0.344, true), listOf(f.sequence, f.ageSeconds, f.fresh))
        val none = LiveFrame.parse(watch.getJSONObject("no_frame"))
        assertNull(none.imagePath)
        assertEquals("Native live frame provider unavailable.", words(none.reason))
    }

    @Test fun `today reads mining rocks per resource and npc kills with cubits`() {
        val t = Today.parse(watch.getJSONObject("today"))!!
        assertEquals(MiningDay(runs = 6, minutes = 101, rocks = 46, rocksPerHour = 27.4, resources = listOf(
            Mined("Titanium", 8, 100051), Mined("Tylium", 18, 111391), Mined("Water", 20, 48317))), t.mining)
        assertEquals(NpcDay(runs = 9, kills = 31, minutes = 51, cubits = 7534, lastKills = 13, lastMinutes = 21), t.npc)
        assertNull(Today.parse(JSONObject()))
    }

    @Test fun `an empty day has no pace and no resources`() {
        val t = Today.parse(JSONObject("""{"mining":{"runs":0,"minutes":0,"rocks":0,"rocks_per_hour":null,"resources":{}},
            "npc":{"runs":0,"kills":0,"seconds":0,"last_run":null,"cubits":0}}"""))!!
        assertEquals(MiningDay(0, 0, 0, null, emptyList()), t.mining)
        assertEquals(NpcDay(0, 0, 0, 0, null, null), t.npc)
    }

    @Test fun `the connection step finds the window while waiting, offers nothing while connecting and fits an unreadable size`() {
        fun step(startup: String) = Panel.parse(JSONObject(startup), null, null, null).connection
        assertEquals(Connection.FIND_WINDOW, step("""{"phase":"blocked","retry_available":true}"""))
        assertNull(step("""{"phase":"blocked","retry_available":false}"""))
        assertNull(step("""{"phase":"connecting","retry_available":true}"""))
        assertNull(step("""{"phase":"connected"}"""))
        assertEquals(Connection.FIT_WINDOW, step("""{"phase":"connected","game":{"startup_layout":{"control_supported":false}}}"""))
        assertNull(step("""{"phase":"connected","game":{"startup_layout":{"control_supported":false,
            "scaled_routines":["auto_mine"],"calibration":{"method":"measured_hud_scale"}}}}"""))
        // Scans and Auto-mine need a 16:9 client of 2560 or wider: offer the fit at any other size.
        assertEquals(Connection.FIT_WINDOW, step("""{"phase":"connected","game":{"startup_layout":{"control_supported":false,
            "client_size":[2329,1231],"scaled_routines":["auto_mine"],"calibration":{"method":"measured_hud_scale"}}}}"""))
        assertEquals(Connection.FIT_WINDOW, step("""{"phase":"connected","game":{"startup_layout":{"client_size":[1920,1080]}}}"""))
        assertNull(step("""{"phase":"connected","game":{"startup_layout":{"control_supported":true,"client_size":[2560,1440]}}}"""))
        assertNull(step("""{"phase":"connected","game":{"startup_layout":{"control_supported":false,"client_size":[3840,2160],
            "scaled_routines":["auto_mine"],"calibration":{"method":"measured_hud_scale"}}}}"""))
        assertEquals("Needs the game at 2560 × 1440: tap Fit game to 2560 × 1440.", words("game_window_must_be_2560x1440"))
        assertNull(panel.connection)
        val retry = Connection.FIND_WINDOW.command()
        assertEquals("/api/startup", retry.path)
        assertEquals("retry_connection", retry.body.getString("action"))
        assertEquals("fit_game_window", Connection.FIT_WINDOW.command().body.getString("action"))
    }

    @Test fun `a running routine reads as what it does, never as its own name`() {
        // Live 2026-12-05: a ship change published processing = its name and waited on the game window.
        val shipChange = Routine.parse("ship_change", JSONObject("""{"active":true,"phase":"waiting_for_clear_game_window",
            "processing":"ship_change","waiting_for":"waiting_for_clear_game_window","loop":{"step":"waiting_for_clear_game_window"}}"""))
        assertEquals("Waiting for clear game window.", shipChange.doing)
        val baseline = Routine.parse("auto_mine", JSONObject("""{"processing":"verifying two fresh stopped images","phase":"baseline"}"""))
        assertEquals("verifying two fresh stopped images", baseline.doing)
        assertEquals("Baseline.", Routine.parse("scan_field", JSONObject("""{"phase":"baseline"}""")).doing)
        assertNull(Routine.parse("scan_field", JSONObject("{}")).doing)
        assertEquals("Stopping scan run.", stopCommand("scan_field").doneText)
    }
}
