package com.lmerynda.wingman

import android.content.Context
import android.content.SharedPreferences
import android.graphics.BitmapFactory
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.BackHandler
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap

/** The dashboard's tailnet origin (logs/mining/dashboard-launcher/tailnet.json); a setting on the phone. */
private const val DEFAULT_ORIGIN = "https://lukaszpc.tailf6eaa7.ts.net:8447"

class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        enableEdgeToEdge()
        super.onCreate(savedInstanceState)
        val prefs = getSharedPreferences("wingman", Context.MODE_PRIVATE)
        val platform = AndroidPlatform(prefs)
        setContent {
            MaterialTheme(colorScheme = WingmanColors) {
                var screen by rememberSaveable { mutableStateOf(Screen.MINING) }
                // Back from another tab returns to Mining, as the navigation bar's start screen.
                BackHandler(enabled = screen != Screen.MINING) { screen = Screen.MINING }
                // The dashboard: its tailnet origin, or an adb-reversed http://127.0.0.1:8765 for local tests.
                WingmanApp(platform, prefs.getString("origin", DEFAULT_ORIGIN)!!, screen, { screen = it }) {
                    prefs.edit().putString("origin", it).apply()
                }
            }
        }
    }
}


private class AndroidPlatform(private val prefs: SharedPreferences) : Platform {
    override val hotkeys = false
    override fun string(key: String, default: String) = prefs.getString(key, default)!!
    override fun putString(key: String, value: String) = prefs.edit().putString(key, value).apply()
    override fun stringSet(key: String, default: Set<String>) = prefs.getStringSet(key, default)!!.toSet()
    override fun putStringSet(key: String, value: Set<String>) = prefs.edit().putStringSet(key, value).apply()

    // 2560 wide is more than a phone shows: decoded at half size.
    override fun decode(bytes: ByteArray): ImageBitmap? = BitmapFactory.decodeByteArray(bytes, 0, bytes.size,
        BitmapFactory.Options().apply { inSampleSize = 2 })?.asImageBitmap()
}
