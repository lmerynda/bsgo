package com.lmerynda.wingman

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.yield
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** Taps against a dashboard that holds each answer until the test releases it (the 4 s write timeout, compressed). */
class SenderTest {
    private class Dashboard {
        val received = mutableListOf<String>()
        val answers = mutableMapOf<String, CompletableDeferred<JSONObject?>>()
        var refreshes = 0
        suspend fun send(c: Command): JSONObject? {
            val action = c.body.optString("action").ifEmpty { c.body.toString() }
            received += action
            return answers.getOrPut(action) { CompletableDeferred() }.await()
        }
        fun answer(action: String, reply: JSONObject?) = answers.getOrPut(action) { CompletableDeferred() }.complete(reply)
    }

    private fun scenario(body: suspend CoroutineScope.(Sender, Dashboard) -> Unit) = runBlocking {
        val d = Dashboard()
        val s = Sender(this, d::send) { d.refreshes++ }
        body(s, d)
        d.answers.values.forEach { it.complete(JSONObject()) }
    }

    private val start = startCommand(Panel.EMPTY, Toggle.AUTO_MINE, Mode.MINING, emptySet(), MineMethod.FIRST_FOUND)!!
    private val accepted = JSONObject().put("accepted", true)

    @Test fun `Stop everything goes out at once while another command waits, and says Stopping first`() = scenario { s, d ->
        s.run(start)
        yield()
        assertTrue(s.busy)
        s.run(stopEverythingCommand())
        assertEquals("Stopping…", s.notice)
        yield()
        assertEquals(listOf("start", "stop_everything"), d.received)
        d.answer("stop_everything", accepted)
        yield()
        assertEquals("Stopping everything.", s.notice)
        assertTrue("the start still waits", s.busy)
    }

    @Test fun `Stop movement and a routine's stop also bypass a pending command`() = scenario { s, d ->
        s.run(start)
        s.run(stopMovementCommand())
        s.run(stopCommand("auto_mine"))
        yield()
        assertEquals(listOf("start", "stop_movement", "stop"), d.received)
        assertEquals("Stopping…", s.notice)
    }

    @Test fun `a second ordinary command while one waits is still dropped`() = scenario { s, d ->
        s.run(start)
        s.run(switchCommand("gemino_farm"))
        yield()
        assertEquals(listOf("start"), d.received)
    }

    @Test fun `the older command's late answer does not hide the stop, and frees the gate`() = scenario { s, d ->
        s.run(start)
        s.run(stopEverythingCommand())
        yield()
        d.answer("stop_everything", accepted)
        yield()
        d.answer("start", accepted)
        yield()
        assertEquals("Stopping everything.", s.notice)
        assertFalse(s.busy)
        assertEquals(2, d.refreshes)
    }

    @Test fun `an unanswered stop says so even after a later command answered`() = scenario { s, d ->
        s.run(stopEverythingCommand())
        assertFalse("a stop never holds the gate", s.busy)
        s.run(start)
        yield()
        d.answer("start", JSONObject().put("accepted", false).put("reason", "routine_not_ready"))
        yield()
        assertEquals("Not ready yet.", s.notice)
        d.answer("stop_everything", null)
        yield()
        assertEquals("No answer from Wingman. Tap Stop everything if anything may be moving.", s.notice)
    }

    @Test fun `only stops are stops`() {
        assertTrue(stopEverythingCommand().isStop)
        assertTrue(stopMovementCommand().isStop)
        assertTrue(stopCommand("npc_fight").isStop)
        assertFalse(start.isStop)
        assertFalse(switchCommand("gemino_farm").isStop)
        assertFalse(Connection.FIND_WINDOW.command().isStop)
        assertFalse(repairCommand(false).isStop)
    }
}
