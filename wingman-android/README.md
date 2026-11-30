# Wingman: native Android app

A Kotlin + Jetpack Compose port of the phone panel (`tools/offline-bot/bsgo_offline/dock.html`, the PWA).
It speaks the dashboard's own HTTP API, unchanged: it reads `/api/startup`, `/api/manual-actions`,
`/api/game-state` and `/api/activity` once a second while in front, and every button is one POST
(`Actions.kt`: start/stop a routine, pause, enable, stop movement, switch activity, jump, resources,
auto-repair, ammo restock). The PWA keeps working beside it.

- `Panel.kt` parses one snapshot at the boundary; the UI renders only that.
- `WingmanClient.kt` talks to the dashboard. Its POSTs carry `Origin` = the dashboard's own origin and
  `Content-Type: application/json` exactly (the dashboard refuses OkHttp's `; charset=utf-8`).
- The address is a setting (bottom of the screen): by default the tailnet origin
  (`https://lukaszpc.tailf6eaa7.ts.net:8447`, from `logs/mining/dashboard-launcher/tailnet.json`), on the
  phone with Tailscale on; for the emulator `http://127.0.0.1:8765` after `adb reverse tcp:8765 tcp:8765`.

Blind port, 2026-11-29: Approach target (its four manual checks) and the loop graphs are not ported yet.

## Build

JDK 21 and the Android SDK at `F:\Android\Sdk` (as NT-remote; `local.properties` points there and is git-ignored):

```powershell
$env:JAVA_HOME='C:\Program Files\Zulu\zulu-21'
.\gradlew.bat testDebugUnitTest assembleDebug
F:\Android\Sdk\platform-tools\adb.exe install -r app\build\outputs\apk\debug\app-debug.apk
```
