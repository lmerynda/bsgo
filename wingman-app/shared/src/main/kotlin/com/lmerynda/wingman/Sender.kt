package com.lmerynda.wingman

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.launch
import org.json.JSONObject

/**
 * Sends the taps: one ordinary command at a time (`busy` while it waits, up to the 4 s write timeout),
 * but a stop never waits behind one. A stop goes out at once, even mid-command, and says "Stopping…"
 * before any answer, as dock.html's stop buttons did. Once a stop is sent, an older command's late answer
 * no longer overwrites the notice. `refresh` re-reads the panel after each answer.
 */
class Sender(
    private val scope: CoroutineScope,
    private val send: suspend (Command) -> JSONObject?,
    private val refresh: suspend () -> Unit,
) {
    var busy by mutableStateOf(false)
        private set
    var notice by mutableStateOf("")
    private var sent = 0
    private var lastStop = 0

    fun run(command: Command) {
        if (command.isStop) {
            notice = "Stopping…"
        } else {
            if (busy) return
            busy = true
        }
        val id = ++sent
        if (command.isStop) lastStop = id
        scope.launch {
            val reply = send(command)
            if (command.isStop || id > lastStop) notice = when {
                reply == null -> "No answer from Wingman. Tap Stop everything if anything may be moving."
                reply.optBoolean("accepted", true) && !reply.has("error") -> command.doneText
                else -> words(reply.optString("reason").ifEmpty { reply.optString("error") }) ?: "Refused."
            }
            refresh()
            if (!command.isStop) busy = false
        }
    }
}
