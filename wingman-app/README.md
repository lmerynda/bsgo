# Wingman apps: phone and PC

One Kotlin + Compose app in two shells, both speaking the dashboard's own HTTP API, unchanged:

- `app/`: the Android app (Jetpack Compose), over the tailnet.
- `desktop/`: the PC side panel (Compose Multiplatform for desktop), on loopback. The dashboard starts
  it (`tools/offline-bot/bsgo_offline/dock_window.py`, `open_panel`) with its address as the one
  argument, and its dock follower keeps the window titled "BSGO Wingman" on the right edge beside the
  game. It replaced the Edge window that showed `dock.html`; that page still serves the browser.
- `shared/`: everything else, compiled into both: the screens (`WingmanUi.kt`), the panel model
  parsed at the boundary (`Panel.kt`), the commands (`Actions.kt`), the sender (`Sender.kt`: one command
  at a time, but a stop goes out at once, even mid-command), the client (`WingmanClient.kt`)
  and the decision-loop card (`Loop.kt`, dock.html's loop graphs in words). The shells only supply a
  `Platform`: settings storage, image decoding, and whether the dashboard's F8-F11 hotkeys are
  claimed (the PC panel does, as dock.html did; the phone has none).

The app reads `/api/startup`, `/api/manual-actions`, `/api/game-state` and `/api/activity` once a second
while in front, and the PC panel `/api/dock` four times a second for hotkey presses. Every button is one
POST. Its POSTs carry `Origin` = the dashboard's own origin and `Content-Type: application/json` exactly
(the dashboard refuses OkHttp's `; charset=utf-8`).

On the phone the address is a setting: by default the tailnet origin (from
`logs/mining/dashboard-launcher/tailnet.json`), with Tailscale on; for the emulator
`http://127.0.0.1:8765` after `adb reverse tcp:8765 tcp:8765`.

Not ported from dock.html: Approach target (its four manual checks), the This view rock list and the
window-size hint.

## Build

JDK 21; for the phone also the Android SDK at `F:\Android\Sdk` (`local.properties` points there and is
git-ignored). The shared tests run in both builds.

```powershell
$env:JAVA_HOME='C:\Program Files\Zulu\zulu-21'
.\gradlew.bat :desktop:test :desktop:createDistributable
.\gradlew.bat :app:testDebugUnitTest :app:assembleDebug
F:\Android\Sdk\platform-tools\adb.exe install -r app\build\outputs\apk\debug\app-debug.apk
```

`createDistributable` writes `desktop\build\compose\binaries\main\app\Wingman\Wingman.exe`, the one path
the dashboard starts. Close the panel before rebuilding it (the running exe locks its files), then
restart the dashboard (`tools\offline-bot\restart-dashboard.ps1`), which stops the old panel and opens
the new one. Without a build the dashboard opens the browser dashboard instead.
