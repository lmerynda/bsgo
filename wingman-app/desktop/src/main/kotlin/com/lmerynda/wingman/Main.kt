package com.lmerynda.wingman

import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.toComposeImageBitmap
import androidx.compose.ui.unit.DpSize
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Window
import androidx.compose.ui.window.application
import androidx.compose.ui.window.rememberWindowState
import com.sun.jna.Native
import com.sun.jna.Pointer
import com.sun.jna.platform.win32.WinDef
import com.sun.jna.ptr.IntByReference
import com.sun.jna.win32.StdCallLibrary
import java.util.prefs.Preferences

/**
 * The PC side panel: the phone app's screens in a window titled "BSGO Wingman", which the dashboard's
 * dock follower (dock_window.py) finds by that title and keeps beside the game. The dashboard starts
 * it with its own address as the one argument.
 */
fun main(args: Array<String>) {
    val origin = args.firstOrNull()?.trimEnd('/')
        ?: error("Usage: Wingman <dashboard address>, e.g. http://127.0.0.1:8765. The dashboard starts it.")
    val platform = DesktopPlatform(Preferences.userRoot().node("com/lmerynda/wingman"))
    application {
        Window(onCloseRequest = ::exitApplication, title = "BSGO Wingman",
            state = rememberWindowState(size = DpSize(640.dp, 1000.dp))) {
            LaunchedEffect(Unit) { darkTitleBar(window.windowHandle) }
            MaterialTheme(colorScheme = WingmanColors) {
                var screen by remember { mutableStateOf(Screen.MINING) }
                WingmanApp(platform, origin, screen, { screen = it }, onOrigin = null)
            }
        }
    }
}

private class DesktopPlatform(private val prefs: Preferences) : Platform {
    override val hotkeys = true
    override fun string(key: String, default: String): String = prefs.get(key, default)
    override fun putString(key: String, value: String) = prefs.put(key, value)
    // A set as one line: none of its values (resource and target names) holds a newline.
    override fun stringSet(key: String, default: Set<String>): Set<String> =
        prefs.get(key, null)?.split('\n')?.filter { it.isNotEmpty() }?.toSet() ?: default
    override fun putStringSet(key: String, value: Set<String>) = prefs.put(key, value.sorted().joinToString("\n"))
    override fun decode(bytes: ByteArray): ImageBitmap? =
        runCatching { org.jetbrains.skia.Image.makeFromEncoded(bytes).toComposeImageBitmap() }.getOrNull()
}

private interface Dwm : StdCallLibrary {
    fun DwmSetWindowAttribute(hwnd: WinDef.HWND, attribute: Int, value: IntByReference, size: Int): Int
}

/** Windows draws the title bar dark, as the panel under it (DWMWA_USE_IMMERSIVE_DARK_MODE). */
private fun darkTitleBar(handle: Long) {
    runCatching {
        Native.load("dwmapi", Dwm::class.java).DwmSetWindowAttribute(WinDef.HWND(Pointer(handle)), 20, IntByReference(1), 4)
    }
}
