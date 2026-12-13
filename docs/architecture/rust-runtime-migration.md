# Rust runtime migration

The dashboard/runtime (`tools/offline-bot/bsgo_offline/`, started by
`Mining Dashboard.cmd` → `start-dashboard.ps1` → `easy_launcher`) moves to one
native Rust binary, `dashboard/` → `bsgo-dashboard.exe`. The Kotlin Wingman apps
(`wingman-app/`) stay and talk to it over the same HTTP API.

## Done means

1. `Mining Dashboard.cmd` starts `bsgo-dashboard.exe`; it serves the dashboard,
   `/dock` and the API on 127.0.0.1:8765 (and the tailnet origin) and opens the
   desktop panel exe exactly as `dock_window.open_panel` does.
2. Every module the launcher reaches is ported, with Rust tests reproducing
   the Python tests and golden outputs on the same fixtures.
3. The live dashboard is checked with actions paused (new sessions start
   paused; nothing sends game input until the user enables it).
4. The Python runtime is deleted in its own commit once 1–3 hold.

## Decisions

| Decision | Why |
|---|---|
| No Python worker. Image code is pure Rust. | The runtime's "OCR" is its own template/glyph matching over numpy arrays. OpenCV is used for 13 calls only: `connectedComponents(WithStats)`, `dilate`, `matchTemplate(TM_CCOEFF_NORMED)`. These are small enough to write by hand (`dashboard/src/cv.rs`). The Windows OCR script (`hud-reader/read-ocr.ps1`) is an experiment the runtime never calls. |
| PIL operations are reimplemented exactly (`dashboard/src/pil.rs`). | Glyph matching resizes masks with PIL BILINEAR/BICUBIC/BOX and converts with PIL's `L` formula. A different resampler shifts match scores near thresholds, so the reimplementation copies Pillow's fixed-point resample. It is checked against Pillow output. |
| JSON is written by a Python-`json.dumps`-compatible writer (`dashboard/src/pyjson.rs`). | Byte-compatible API bodies: `", "`/`": "` separators, `ensure_ascii=False`, Python float `repr`, insertion order. |
| HTTP is a small hand-written HTTP/1.0 server on `std::net`, one thread per connection. | Same semantics as `ThreadingHTTPServer` + `BaseHTTPRequestHandler`: exact status lines, header set and order, Host/Origin/`Content-Type: application/json` checks, `Sec-Fetch-*` rules and the tailnet origin. A framework would reorder or add headers. Only the `Server:` header changes, to name the Rust app. |
| One crate, one Rust module per Python module (`foo.py` → `src/foo.rs`). | Lets the port proceed module by module against the Python tests as the oracle, and lets reviewers diff the two side by side. Restructuring comes after parity. |
| Images are `image::RgbImage` / `GrayImage`. Numeric arrays are `Vec<f64>`/`Vec<u8>` with explicit width/height. | No ndarray dependency. numpy semantics that matter (truncating `astype(uint8)`, banker's rounding of `round`, float64 means) are written out where they are used. |
| Goldens: `dashboard/parity/*.py` dumped the Python results on the fixtures into `dashboard/tests/goldens/*.json` before Python was deleted. | The goldens stay as the frozen oracle after the Python code is gone. |
| Windows APIs via the `windows` crate: Windows Graphics Capture for the exact HWND, `SendInput` with the same GDI guards, DPI contexts, `EnumWindows`, `SetWindowPos`. | Replaces `windows-capture` and ctypes. |
| Launcher: `start-dashboard.ps1` runs `dashboard/target/release/bsgo-dashboard.exe`; `restart-dashboard.ps1` builds it in `target/staging` (the running exe locks `target/release`) and copies it in after stopping the old one. | One fixed output folder per checkout, like the panel exe, so the firewall and the panel path stay stable. |

## Sequence

Waves follow the Python import layers (computed from the import graph from
`easy_launcher`; 80 modules, 22.8k lines plus `hud-reader/hud_reader.py` and
`large_hud_reader.py`). Each wave's ports depend only on earlier waves.

0. **Scaffold** (this commit): crate, `pyjson`, `pil`, `cv`, `fixtures`
   (Rust port of `tools/test-fixtures/restore.py`), and the core modules many
   others import: `artifacts`, `event_log`, `events`, `state`, `hud_regions`.
1. **Leaves, in parallel**
   - infra: `auto_repair`, `log_retention`, `run_timing`, `execution`,
     `execution_status`, `trace`, `replay`, `policy`, `tracking`, `readiness`,
     `diagnostics`, `npc_farm`, `npc_farm_demo`, `npc_stats`, `day_stats`,
     `stats`, `loadout`, `weapon_slots`, `ammo_plates`, `ammo_restock`,
     `scan_catalog`.
   - vision core: `hud_layout`, `hud_calibration`, `ship_telemetry`,
     `game_state`, `stationary_scan`, `recognition` (+ `hud_reader`,
     `large_hud_reader`), `mining_recognition`, `hud_scale`,
     `selected_scan_vision`, `visible_scan_vision`, `squad_targets`,
     `dialogs`, `galaxy_map`.
   - native: `input`, `native_input`, `window_capture`, `native_capture`,
     `live_frame`, `game_observation`, `observation_api`, `dock_window`,
     `hotkeys`, `side_panel`.
2. **Second ring, in parallel**
   - vision 2: `combat_log`, `sector`, `selected_target`, `spectris_vision`,
     `factions`, `station`, `startup_layout`.
   - assist: `manual_assist`, `ui_probe`, `program`, `ship`, `ship_change`,
     `gear`, `travel`, `escalate`, `selected_scan_toggle`.
3. **Routines, in parallel**: `mining`; probes (`approach_probe`,
   `scan_probe`, `throttle_probe`, `visible_scan_probe`, `field_scan`,
   `flying_scan`); fights (`npc_fight`, `spectris_farm`, `activities`,
   `wingman`).
4. **Top**: `observer_ui` (HTTP), `manual_routines`, `manual_assist_session`,
   `easy_launcher` → `main.rs`. Switch the launcher scripts.
5. **Remove Python runtime** in its own commit; keep goldens. Done: every `.py` file, the
   parity scripts, `requirements.txt`, the OCR worker (`start-worker.ps1`) and the Node capture
   loop that talked to it are gone. The pages, calibrations and `data/` moved from
   `tools/offline-bot/bsgo_offline` to `dashboard/assets`. The Python-only test files with no
   golden (`test_dock_ui`, `test_modes_ui`, `test_display_bars`, `test_ship_telemetry_ui`) were
   ported first (`tests/page_ui.rs`, `tests/display_bars.rs`). No Python worker remains: OCR is
   pure Rust.

Progress and decisions taken during the run are logged in
`docs/architecture/rust-runtime-migration-log.tsv`.
