package com.lmerynda.wingman

import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import org.json.JSONObject
import java.util.concurrent.TimeUnit

/**
 * The dashboard's HTTP API over the tailnet (tailscale serve adds the signed-in user, which the
 * dashboard checks). Its POSTs require a same-origin Origin header, which the PWA's browser sent;
 * the app sends the dashboard's own origin. Reads time out at 1.5 s and commands at 4 s, as the PWA.
 */
class WingmanClient(val origin: String) {
    private val reads = OkHttpClient.Builder().callTimeout(1500, TimeUnit.MILLISECONDS).build()
    private val images = OkHttpClient.Builder().callTimeout(3000, TimeUnit.MILLISECONDS).build()
    private val writes = OkHttpClient.Builder().callTimeout(4000, TimeUnit.MILLISECONDS).build()

    suspend fun panel(): Panel = withContext(Dispatchers.IO) {
        val startup = get("/api/startup")
        val actions = get("/api/manual-actions")
        val game = get("/api/game-state")
        val activity = get("/api/activity")
        if (startup == null && actions == null) Panel.EMPTY else Panel.parse(startup, actions, game, activity)
    }

    /**
     * The newest capture's metadata and, when it has one, its JPEG decoded at half size (2560 wide is
     * more than a phone shows); null when the dashboard did not answer.
     */
    suspend fun liveFrame(): Pair<LiveFrame, android.graphics.Bitmap?>? = withContext(Dispatchers.IO) {
        val frame = LiveFrame.parse(get("/api/live-frame") ?: return@withContext null)
        // The image URL names one version; fetched at once it is still served (a later one gets 409).
        val bitmap = frame.imagePath?.let { path ->
            runCatching {
                images.newCall(Request.Builder().url(origin + path).build()).execute().use { r ->
                    if (!r.isSuccessful) null else r.body?.bytes()?.let { bytes ->
                        android.graphics.BitmapFactory.decodeByteArray(bytes, 0, bytes.size,
                            android.graphics.BitmapFactory.Options().apply { inSampleSize = 2 })
                    }
                }
            }.getOrNull()
        }
        frame to bitmap
    }

    suspend fun npcStats(): NpcStats? = withContext(Dispatchers.IO) { NpcStats.parse(get("/api/npc-stats")) }

    /** The command's reply, or null when it got no answer. */
    suspend fun send(command: Command): JSONObject? = withContext(Dispatchers.IO) {
        // Exactly "application/json": the dashboard refuses OkHttp's own "; charset=utf-8" (json_required).
        val request = Request.Builder().url(origin + command.path)
            .header("Origin", origin)
            .header("Content-Type", "application/json")
            .post(command.body.toString().toByteArray().toRequestBody(null))
            .build()
        runCatching { writes.newCall(request).execute().use { JSONObject(it.body?.string() ?: "{}") } }.getOrNull()
    }

    private fun get(path: String): JSONObject? = runCatching {
        reads.newCall(Request.Builder().url(origin + path).header("Cache-Control", "no-store").build()).execute().use {
            JSONObject(it.body?.string() ?: return@use null)
        }
    }.getOrNull()

    companion object {
        /** The dashboard's tailnet origin (logs/mining/dashboard-launcher/tailnet.json). */
        const val DEFAULT_ORIGIN = "https://lukaszpc.tailf6eaa7.ts.net:8447"
    }
}
