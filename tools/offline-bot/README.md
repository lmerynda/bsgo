# Offline bot experiments

> Historical record: the logs, captures and corpora named below were deleted in the October 12, 2026 cleanup and are no longer in the repository or its history. New runtime output goes to `logs/`.

This Python harness tests the mining application's observation and control boundaries without opening or controlling BSGO. It supports real OCR on saved screenshots, a synthetic receiver that consumes recorded mouse/keyboard requests, and an opt-in native Windows test against its own receiver window. Python remains the current implementation choice. Memory retains recent telemetry, while a separate disk journal records events beyond those recent windows. The synthetic receiver's motion is an invented test model, not measured game physics.

The new `simulate-mining` mode executes one complete cycle with a preselected synthetic asteroid. It uses semantic input intents, local selection tracking, retained gameplay events, pure routines, and bounded stop/pause handling. The original `simulate` mode remains the approach-only compatibility experiment. [Implementation results and limits](../../docs/architecture/mining-runtime-offline-results.md).

## Run

From the repository root, use Python 3.12 with NumPy and Pillow. The existing experiment environment is ready:

```powershell
$env:PYTHONPATH = (Resolve-Path 'tools/offline-bot').Path
$offlinePython = 'tools/model-runtimes/fastvlm-venv/Scripts/python.exe'
& $offlinePython -m bsgo_offline replay --output logs/offline-bot/saved-frames
& $offlinePython -m bsgo_offline simulate --output logs/offline-bot/nominal
& $offlinePython -m unittest discover -s tools/offline-bot/tests -v
```

The simulation uses the Python standard library. Screenshot replay additionally needs the packages in [requirements.txt](requirements.txt); Torch, Ollama, and model weights are not needed. To use an ordinary Python installation instead of the existing experiment environment:

```powershell
python -m venv tools/offline-bot/.venv
& 'tools/offline-bot/.venv/Scripts/python.exe' -m pip install -r tools/offline-bot/requirements.txt
$offlinePython = 'tools/offline-bot/.venv/Scripts/python.exe'
```

This code uses repository files and Python APIs only. Codex does not need to remain running after a command is launched in your terminal.

## Complete synthetic mining cycle

After setting `$env:PYTHONPATH` and `$offlinePython` as above:

```powershell
& $offlinePython -m bsgo_offline simulate-mining --no-planner --output logs/offline-bot/mining-demo
& $offlinePython -m bsgo_offline simulate-mining --reward-missing --output logs/offline-bot/mining-no-reward
& $offlinePython tools/offline-bot/acceptance.py --output logs/offline-bot/mining-acceptance
& $offlinePython tools/offline-bot/run_tests.py --output logs/offline-bot/mining-tests.txt
```

Use new output directories for repeated experiments. Additional fault options are `--scan-missing`, `--ineligible`, `--mining-ignored`, `--inventory-conflict`, `--ignore-brake`, `--stall-after` and `--fault-after`. `--planner-delay` delays fake observation advice in real seconds; `--no-planner` runs deterministic control alone. All input remains recording-only. Synthetic scan/mining bindings are rejected on other surfaces.

`report.json` records transitions, track/context, action request and delivery links, gameplay events, reward evidence, source hash, journal statistics and worker shutdown. `MiningCoordinator.read_status()` returns immutable current status. `pause()` cancels work and reports its observed cleanup result; `resume()` requires a new drained backend session and fresh route/equipment preflight. The fake reward amount and physics are invented test parameters.

The new runtime observes stopping after a fault using speed alone, independently of target selection. Cleanup ends as stopped, already stopped, stop unverified or control unavailable. This behavior belongs to `simulate-mining`; legacy `simulate` retains its existing approach-only failure result.

## Saved screenshot recognition

A limited offline resource-notification reader and its manually labeled native
crops were measured on a v3 corpus that has since been deleted; its tests use the packed fixtures.
Run `evaluate_reward_notices.py` to verify and score them without game access.
This reader reports visible notice text only; it is not enabled in the default
runtime and cannot produce inventory deltas, attributed rewards or mission success.

`replay` defaults to the `sol-tylium-live-2321` run of the deleted v1 corpus; only the four frames its tests use survive, restored from `tools/test-fixtures`, so replay is now a test seam rather than a corpus tool. `--source-run`, `--limit`, `--interval`, `--profile`, and `--consumer-delay` configure the experiment. Recognition owns its thread and publishes deeply immutable snapshots into a short-lock shared store. The delayed consumer retrieves already published state and never requests recognition.

Frames are ordered by their original capture names and ordinals, rather than hash filenames. Capture-run boundaries change the session epoch. Acquisition times belong to the synthetic replay schedule; they do not recreate original game rendering timestamps. The explicit original/restart calibration profile is not inferred from successful reads. Invalid current fields remain unknown, with OCR rejection evidence available separately. A normal finite replay preserves its last observation and marks the source exhausted; its age continues to increase. A source or recognizer exception publishes unhealthy state with unknown fields.

`replay --mining-observations` additionally exposes scan, mining activation, inventory and inventory-conflict fields as explicitly unknown. Their game-image recognizers remain unvalidated; the calibrated HUD reader still supplies its supported observations. `inventory_evidence.py` verifies the frozen corpus and produces source-group review sheets without game capture.

## Recording input and receiving it

`simulate` sends a target click at frame coordinates `(1200, 600)` to the recording backend. A separate fake receiver consumes it, selects the synthetic target, and applies PageUp/PageDown requests to its synthetic motion. Recognition publishes that receiver's resulting state independently. The coordinator uses the latest snapshots to approach, brake, and verify a later observed zero speed.

Three layers of evidence remain separate: recorded requests, receiver-reported effects, and published observations. A request or idle-throttle effect alone does not prove stopping. `report.json` contains recent records from these layers, coordinator decisions, state provenance, telemetry statistics, and shutdown results. `input.jsonl` exports recent requests and identifies their dispositions: discarded before receipt, dequeued for the receiver, or still pending. Open `receiver.html` in a browser to inspect recent click locations and the request/effect timeline; it is a self-contained local file with no server or external assets.

The same HTML file is also a manual input receiver: click its frame to focus it, then click or press/release keys. Green markers show received left clicks, and a separate live trace records frame coordinates, mouse buttons, key names/codes, repeats, and focus loss. Download received events exports this trace as JSON. It retains up to 256 events and observes only events delivered to that focused browser frame; it does not install a global keyboard hook or send input to another application. Browser event times have their own clock and are not mixed with simulation timestamps.

## Recent history and disk traces

Recent memory defaults are 64,000 entries each for input requests, native delivery records, coordinator events, and synthetic receiver effects. History eviction increments counters and leaves the routine running. The separate action queue remains bounded and can reject a genuine receiver backlog overflow; filling recent history is not backlog overflow.

`input.jsonl` is a recent-history export. Its `input.jsonl.stats.json` sidecar states `scope: recent_record_history` and `complete_lifetime_trace: false`, with lifetime and eviction statistics. Reports and HTML views also use recent windows; they should not be presented as complete long-running traces.

For events beyond those windows, the simulation and native harnesses configure [TraceJournal](bsgo_offline/trace.py) under the output directory's `trace` folder. The active package holds up to 64,000 events in JSONL segments, with an 8 MiB segment-size threshold. A full package becomes `trace-UUID-package-NNNNNN.zip`, containing its segments and a manifest with event counts, sequence bounds, and sizes. The writer closes and verifies the ZIP's entries, sizes, manifest, and CRCs, publishes it, then removes only its verified raw files. Recording continues in a fresh package. Partial packages stay as raw JSONL on shutdown; archives and earlier runs are retained. An archive failure preserves the raw files and exposes a journal error. Each request, disposition, delivery, coordinator event, or receiver effect counts as one package event.

The writer has a bounded 64,000-event backlog and performs disk I/O and compression on its own thread. `submit` does not perform filesystem calls. Full backlogs and write failures are recorded in journal statistics, with component counters for submissions lost before reaching the journal. These telemetry failures do not stop input or change routine outcomes. Shutdown waits a bounded time for logging; inspect `write_complete`, `dropped`, `pending`, `error`, and component drop counters before considering a disk trace complete. A `trace-UUID-summary.json` accompanies a finished journal when summary writing succeeds.

Reports expose `complete_event_trace` (simulation) or `complete_backend_trace` (native test), combining writer completion, producer shutdown, and component gap counters. Journal statistics retain only the latest 128 segment and archive names plus lifetime counts. `archive_count`, `archived_events`, and `active_package_events` describe package progress. Use `bsgo_offline.trace.iter_trace_events(directory, run_id)` to stream the complete history across ZIPs and active JSONL, including deduplication if raw cleanup failed after ZIP publication. A single event envelope may exceed the segment-size threshold. `unwritten` counts accepted events not written; successful output is flushed normally without a crash-durability guarantee.

The reproducible no-desktop retention soak uses a real disk journal with mocked native input:

```powershell
& $offlinePython tools/offline-bot/tests/test_history_integration.py --output logs/offline-bot/history-64000 --cycles 24000
```

It processes 72,000 ordinary requests, retains 64,000 requests and deliveries in memory, then checks hold release and the cleanup stop pair. See the saved result (`logs/offline-bot/history-64000/soak-report.json`) and [history validation](../../docs/architecture/offline-bot-experiments.md).

The browser receiver's 256-event cap and native receiver fixture's 1,024-event cap remain limits on those test surfaces, separate from the application's rolling histories and disk trace.

## Native Windows receiver test

```powershell
& $offlinePython -m bsgo_offline.native_test --output logs/offline-bot/native --focus-timeout 120
```

This opt-in test opens its own native receiver and uses real Windows capture and `SendInput`. Leave that test window focused until it closes; if Windows refuses its initial activation, click it manually. The test verifies received click/key messages separately from stream insertion, observes pixel changes on the independent recognition thread, releases a held key on cancellation, and rejects a window resize. It uses no game window and no Codex runtime API. All ordinary replay/simulation commands remain recording-only. [Native experiment details and limits](../../docs/architecture/native-backend-experiments.md).

The fake planner delays a proposal on another thread. It can propose only observation, never flight input. On return, epoch, layout, dimensions, target signature, portrait, observation age, and expiry are checked. New snapshot sequence numbers alone do not invalidate a still-applicable proposal. No LLM or network request occurs.

The retained approach policy still uses a two-second decision cadence, while freshness and target checks run between decisions. Its per-sample closing guard would falsely report stalls if run on every high-rate recognition frame. The synthetic clock defaults to 20 times wall speed so scenarios finish quickly; recorded timestamps use that clock, and any cleanup-clock fallback is explicitly labeled.

## Fault experiments

```powershell
& $offlinePython -m bsgo_offline simulate --ignore-brake --output logs/offline-bot/ignored-brake
& $offlinePython -m bsgo_offline simulate --stall-after 8 --output logs/offline-bot/stale-state
& $offlinePython -m bsgo_offline simulate --fault-after 8 --output logs/offline-bot/capture-fault
```

An ignored brake must not produce a completed stop. Stalled publication ages out even if the latest snapshot is still marked healthy. A source failure publishes unhealthy unknown state. These faults cancel ordinary queued requests and request a bounded cleanup stop; they explicitly report that stopping was not observed.

Cancellation discards pending ordinary acceleration and clicks while preserving evidence in recent history and the configured journal. It releases holds already handed to the receiver and reserves space for an idempotent cleanup PageDown pair. A record already dequeued cannot be recalled; the receiver rechecks cancellation before applying ordinary requests. Normal commands cannot impersonate cleanup. The action queue is bounded; recent telemetry rolls over and logging failures do not prevent cleanup.

## Validation boundary

`MiningCoordinator.read_preflight(capabilities)` returns every readiness blocker
in one read-only assessment: observations, ownership, stopped speed, selection,
distance, revision, route, equipment, bindings and explicitly declared recognizer
capabilities. It never queues input or changes tracking. `MiningHudRecognizer`
declares the unimplemented ownership, revision and mining fields as unsupported.
`read_status()` separates fresh observation health from usable control fields;
unknown or stale ownership is `null`, while observed lost ownership is `false`.
These diagnostics do not override the existing execution guards.

The read-only live experiment uses the application capture and recognizer:

```powershell
$env:PYTHONPATH = (Resolve-Path 'tools/offline-bot').Path
& $offlinePython -m bsgo_offline.diagnose --hwnd <current-game-window-handle> --pid <current-game-pid> --profile restart-20261001 --seconds 6 --frames 6 --output logs/mining/<new-run>
```

Select the current game window and profile before running. The command refuses
an existing nonempty output folder. `manifest.json` is written at startup with
the configuration, Git revision and hashes of the runtime and HUD reader.
`status.json` updates during the run with worker timing, observation age, usable
fields, preflight blockers, frame backlog, action/input counts and journal loss.
The trace stores each published snapshot and observed event with acquisition
identity, plus frame retention and action lifecycle events. Captured pixels go
through a bounded background writer into `frames/`; the trace records their
SHA-256 hashes. A missing frame, queue overflow or writer failure is explicit;
a routine frame past `max_frames` is skipped by choice and the run stays complete
(a scan pass keeps 1: they kept their first 640, 53 GB of PNGs in three days).
**Rolling images.** Each dashboard start prunes the images (`*.png`) of older runs
(`log_retention.py`): only the newest 10 runs keep theirs, within 5 GB in all, the
newest always. Run JSON, sidecars, `threat.png` and `logs/wingman.sqlite` are never
touched. `python -m bsgo_offline.log_retention --dry-run` shows what a prune frees.
Every rejected image read is queued into `failed-recognition/` instead of the
routine frame folder, up to its own `max_failed_frames` limit (32 per run by
default; later failures are counted in `budget_skipped`). Without it a session
that misread every frame kept them all: 158 sessions filled an 879 GB drive. Each has a JSON sidecar with field
rejection reasons, acquisition/context identity, the full observation including
OCR evidence, image SHA-256, run ID and source-code hashes. Native RGB frames are
saved as lossless PNG; replay images are byte-exact source copies. Unimplemented
recognizers, verified absent asteroid identity and an unknown selected-scan
display (no visible world label or scan texture) do not trigger this archive.
The queue and per-frame byte limit still bound work outside the control loop;
storage errors, overflow and unavailable pixels appear in
`frames.failed_recognition.missing` and make its `complete` flag false. Images
and sidecars remain local run artifacts and must not be committed.
`DiagnosticRun(max_frames=None)` explicitly removes the routine frame count
limit for continuous observation; the writer queue and per-frame byte bound
still apply, and `budget_skipped` remains zero unless a finite limit is set.
`report.json` records the final result, zero or more input requests, diagnostic
completeness and each worker's shutdown outcome. A complete diagnostic record
can still prove that the game control preflight failed. The diagnostic command
never starts a native input dispatcher or the mining mission.

`simulate-mining` also creates this package for its complete synthetic cycle.
Its `manifest.json`, `status.json`, `diagnostics-report.json`, frame references
and trace sit beside the existing `report.json`. Synthetic samples contain no
pixels; `pixels_unavailable` counts them explicitly. A complete event trace
requires the diagnostic writer, action history and input history to finish
without loss. Read `diagnostics-report.json` for worker and queue statistics
and each worker's shutdown result when a scenario fails.

For a repeatable startup check, run the calibration command with the current
window handle and process ID:

```powershell
& $offlinePython -m bsgo_offline.startup_diagnostics --hwnd <current-game-window-handle> --pid <current-game-pid> --profile restart-20261001 --source-size 3840x2160 --seconds 8 --frames 6 --output logs/mining/<new-startup-run>
```

It writes `startup-calibration.json` alongside the diagnostic run package.
The report counts valid and rejected readings across the captured frame sequence,
checks window identity and hashed frame retention, and lists each current
preflight blocker plus worker and queue status. It includes SHA-256 hashes of
the HUD reader, templates and calibration file used at startup. The command
sends no game input. Repeated OCR values show availability and variation;
they do not establish accuracy or native control. Use a fresh empty output
directory for each attempt. A 4K BOX conversion is experimental, so its
recognizer capability checks remain blocked for control.

For the enlarged HUD at native 2560×1440, explicitly select
`--profile largehud-20261003 --source-size native-2560`. This development
profile uses labeled HUD crops and fixed digit, decimal and separator geometry;
it rejects resampled sources. Its current calibration covers stationary
readings, including the measured tall distance six. Motion and full mining
capabilities remain unvalidated and are not granted by selecting this profile.

Recheck a saved startup package entirely offline, including the current hashes
of its retained frames:

```powershell
& $offlinePython -m bsgo_offline.startup_diagnostics --reassess logs/mining/<saved-startup-run>
```

This reads the recorded manifest, observations and frame files without opening
the game. It reports a changed or missing frame as an evidence failure and
leaves the original `startup-calibration.json` untouched.

The active command-response probe is a separate, supervised command:

```powershell
& $offlinePython -m bsgo_offline.calibrate --hwnd <current-game-window-handle> --pid <current-game-pid> --profile restart-20261001 --source-size 3840x2160 --clear-heading-assessed --output logs/mining/<new-control-run>
```

First inspect the live game, establish a clear heading and a stopped ship, and
keep other controllers idle. This probe reads two stopped images, sends PageUp,
then sends PageDown after image-observed motion or its independent 1.5-second
deadline. It requires fresh images of motion and a sustained stop to certify
speed feedback. Window/process, foreground and geometry checks remain active
at delivery. `control-calibration.json` records the outcome, linked commands,
observation sequences, source hashes and worker shutdown. Its short-lived
certificate proves only motion/braking feedback in that session; targeting,
scanning, inventory and mining still need their own calibration probes.
The native probe holds each key for at least 50 ms from confirmed insertion,
including the reserved idle press. Use `--key-hold-ms` to choose another bounded
duration (0–500 ms). Delivery timestamps record the actual dwell; shutdown and
emergency key release can interrupt it.
The game probe defaults to virtual-key encoding. `--keyboard-mode scan_code`
is available for comparison; live scan-code attempts with immediate, 50 ms and
150 ms holds inserted Windows events but produced no image-observed motion.
Virtual-key input with 50 ms holds did move and stop the ship. Its first probe
still rejected the certificate because intermediate speed readings were
ambiguous; this distinction is retained in the report.
The scoped 4K reader correction now accepts the measured complete raster
variants, with damaged-glyph checks retained. The probe does not recognize hull
health, combat or exclusive human/bot input ownership; these appear explicitly
as unverified. A supervisor must inspect the latest scene before launching it.
The later corrected run took place during combat and is excluded from clean
acceptance, despite passing its narrow speed-feedback checks.

For one supervised stationary asteroid selection click, run:

```powershell
& $offlinePython -m bsgo_offline.selection_probe --hwnd <current-game-window-handle> --pid <current-game-pid> --profile largehud-20261003 --x <asteroid-frame-x> --y <asteroid-frame-y> --safe-scene-assessed --output logs/mining/<new-selection-run>
```

The supervisor must inspect a fresh stopped, safe scene and choose the visible
asteroid point in 2560×1440 client coordinates. The probe pins the native
window and capture context, waits up to four seconds for two consecutive fresh
zero-speed images, and sends no click if that baseline fails. A temporarily
unreadable speed before input resets the count and is archived with its
rejection sidecar; observed motion or a changed capture context blocks the run.
It sends one guarded mouse click with a 50 ms settle and hold, then captures
four seconds of images. Two later, matching target-identity images after
confirmed click insertion are required to report the narrow selection effect.
Input insertion alone is insufficient, and post-click invalid speed or context
blocks the result. `selection-probe.json` includes the baseline retries,
before/after observations, delivery, shutdown and blockers. It neither moves
the ship nor sets `mining_ready`.
Under a continuous supervisor, pass `selection_probe --cancel-file <persistent-stop-marker>`.
An existing or newly created marker blocks a pending click or ends the
post-click observation with a blocked result. The marker stays on disk.

The next narrow experiment records a stationary asteroid scan:

```powershell
& $offlinePython -m bsgo_offline.scan_probe --hwnd <current-game-window-handle> --pid <current-game-pid> --profile restart-20261001 --safe-scene-assessed --output logs/mining/<new-scan-run>
```

Inspect the current scene, hull and combat indicators, confirm a stopped ship
with a selected asteroid, and keep other controllers idle before invoking it.
Use a new empty output directory and the current HWND/PID; for a 3840×2160
client, add `--source-size 3840x2160`. The probe requires two fresh, healthy
image readings of zero speed, selection, distance, target identity and target
maximum HP. It sends exactly one Z down/up pair using virtual-key encoding and
a 50 ms hold, then captures approximately eight seconds of images. Context,
target identity, maximum HP and stationary distance remain guarded. It does
not issue thrust, braking, mining or clicks. Native focus, PID and client
geometry are checked again when the input is delivered.

`scan-probe.json` links the before/after observation identities, request and
delivery records, shutdown and blockers. The diagnostic package keeps every
frame, and every rejected image reading has a JSON sidecar. A complete run
reports `scan_effect_unverified` even if Windows accepted Z: the application
does not yet classify scan-result pixels or resources. Inspect the retained
frames independently before adding a semantic scan recognizer. This probe
never sets `mining_ready`.

For a continuous supervised loop, `scan_probe --cancel-file <persistent-stop-marker>`
blocks Z when the marker already exists or appears during the baseline, and
ends post-Z observation with a blocked result if it appears later. The probe
does not remove the marker.

The supervised approach experiment uses the same independent capture and input
workers, plus the existing pure `ApproachPolicy`:

```powershell
& $offlinePython -m bsgo_offline.approach_probe --hwnd <current-game-window-handle> --pid <current-game-pid> --profile largehud-20261003 --clear-corridor-assessed --aligned-heading-assessed --safe-stopped-scene-assessed --output logs/mining/<new-approach-run>
```

For continuous supervised runs, add `--cancel-file logs/mining/live-20261003/continuous-stop.request`.
Creating that marker blocks launch if it already exists; while thrust is active,
the independent 50 ms watchdog requests reserved PageDown, then the probe
continues observing for two fresh zero-speed images. A canceled run remains
blocked even after a verified stop. The marker is never removed by the probe.

The supervisor must inspect the fresh scene and confirm full hull, no combat,
an unobstructed corridor, a heading aligned toward one already selected
asteroid, and a stopped ship. These assertions are recorded separately from
image evidence because combat, corridor clearance and heading are not yet
validated fields. Hull is also checked from fresh HUD readings below.
The native client must be exactly 2560×1440. The probe requires two fresh,
consistent stopped target readings before one PageUp press. It validates target
identity, portrait, maximum HP, context, distance and speed on every new image.
It also requires fresh numeric `hull_current` and `hull_max` readings: full hull
before acceleration, the same hull maximum throughout flight, and no damage.
Missing or invalid hull readings and observed hull loss request PageDown and
block approach proof, while cleanup still verifies two fresh zero-speed images.
Hull checks continue during coast-down after PageDown; damage or unreadable hull
there blocks proof even when the speed-only cleanup confirms a stop.
The same selected-target checks also continue through coast-down; a lost,
changed or unreadable target blocks approach proof while stop cleanup proceeds.
Reports retain the observed brake-start range/speed, every valid coast-down row,
actual brake request/delivery times and final same-target stopped range. The
observed range difference is recorded separately as `observed_braking_distance`.
These measurements support calibration; they do not estimate stopping physics.
The failed hull reading or loss remains in the diagnostic trace; the independent
watchdog records its rejection cause. Combat and obstacle detection still
require supervision.
The normal launch guard requires at least 250 m beyond the brake threshold.
For an explicitly supervised short-approach calibration, `--brake-at 800
--launch-clearance 75` allows a stopped target at 875 m or farther to launch.
Launch clearance accepts 75–250 m and defaults to 250 m; the same guard applies
both to policy authorization and actual PageUp delivery. These settings are
recorded in the report and do not establish a safe stopping distance. Full hull,
fresh images, corridor/heading assessments, cancellation and observed stop
remain required. Use five-second samples for the initial short-distance trial.
At 900 m it requests a reserved PageDown brake. An independent watchdog also
requests PageDown on stale or invalid images. Normal transit has no elapsed-time
cutoff and checks distance every 5 seconds; `--sample-seconds` accepts 5 to 10.
Freshness and observation-gap guards allow that cadence while still rejecting
missing samples. Two fresh zero-speed images after acceleration delivery block
an ignored control. `--max-thrust-seconds` optionally bounds a diagnostic trial
from 0.1 to 180 seconds. After PageDown, the probe
watches deceleration for up to 35 seconds by default; `--stop-seconds` accepts
a bounded value up to 45 seconds. This extends observation only, not thrust.
Continuous approaches retain routine frames without a total frame-count cap.
Bounded trials size their retention budget to the observation cadence and
configured windows, including cleanup headroom. It reports success only
after image-observed closure and speed, injected controls and two fresh zero
speed images after the brake delivery. A short run that stops before 900 m is
retained as a blocked, bounded segment. The gun ranges are recorded as 760 m
optimal and 800 m maximum, but this experiment does not fire, scan or mine.
`approach-probe.json` and the diagnostic package retain every frame, rejected
image sidecars, requests, deliveries, observations, shutdown and blockers.
`mining_ready` remains false even after a successful approach stop.

The explicit two-regime experiment adds `--brake-at 800
--reduced-transition-at 1300 --wheel-x <fresh-flight-area-x>
--wheel-y <fresh-flight-area-y> --flight-point-assessed` to the approach command.
It requires five-second sampling, no `--max-thrust-seconds`, a stopped target at
least 1550 m away, and the usual fresh full-hull/clear-corridor/heading evidence.
At the first fresh range at or below 1300 m, one ordinary PageDown pair reduces
thrust; exactly one upward wheel notch follows only after that pair's confirmed
native delivery. Fault or cancellation preempts the queued wheel with reserved
PageDown cleanup. The ship need not stop between the cruise and reduced phases.

Images must show deceleration after the wheel delivery and three closing
observations at 5.0 ± 0.3 m/s. Post-wheel speed increase or departure from the
proved reduced regime blocks the run and brakes. The first fresh range at or
below 800 m requests the final reserved PageDown. Proof requires two fresh zeros,
continued same-target/full-hull evidence and a final range of 700–800 m. The
report distinguishes transition requests and actual delivery from observed
speed effect. This opt-in mode still requires supervised native acceptance;
the one-notch-from-idle trial does not establish its moving transition.

To measure incremental thrust before choosing distance-based speed regimes,
use the supervised one-notch calibration probe:

```powershell
& $offlinePython -m bsgo_offline.throttle_probe --hwnd <current-game-window-handle> --pid <current-game-pid> --profile largehud-20261003 --wheel-x <fresh-flight-area-x> --wheel-y <fresh-flight-area-y> --wheel-steps 1 --clear-corridor-assessed --aligned-heading-assessed --safe-stopped-scene-assessed --flight-point-assessed --cancel-file logs/mining/live-20261003/continuous-stop.request --output logs/mining/<new-throttle-run>
```

Start stopped with full hull, one selected wanted asteroid and an independently
assessed clear heading. The wheel point must be a fresh flight-area coordinate,
clear of HUD panels. The probe sends exactly one signed notch (`1` or `-1`),
with a 50 ms pointer settle and delivery-time context checks. Direction and
throttle effect are experimental; Windows accepting the input is not proof.
Native images arrive every five seconds with no elapsed-flight or total-frame
limit. Three stable positive speed observations below full speed, with observed
range closure after wheel delivery, trigger PageDown. Full speed, 300 m of
approach travel, stale/invalid images, target/hull change or cancellation also
request cleanup and block proof. Two fresh post-delivery zeros with no movement
block an ignored or ineffective notch; the probe does not repeat it.

Cleanup verifies two fresh zero-speed images independently of a bad target or
hull reading. `throttle-probe.json` and the diagnostic package retain images,
requests, native deliveries, speed/range observations and rejection evidence.
A successful trial establishes one measured wheel effect and stop for that
scene; it does not calibrate other throttle levels or enable mining readiness.

After measuring a useful slow setting, add `--brake-at 800` for the explicit
reduced-speed transit experiment. This mode holds the single notch beyond
300 m of travel, checks every five seconds, and requests PageDown on the first
fresh range at or below 800 m. It has no elapsed-flight or total-frame cap.
Fresh baseline, native delivery dependencies, range closure, hull/target
guards and cancellation still apply. Proof requires three stable partial-speed
observations and two fresh same-target stopped readings within 700–800 m.
The report records the actual final range; this acceptance band is an experiment
setting, not a validated obstacle clearance or firing policy.

For a single supervised mining-gun feedback experiment on an already scanned
Water or Tylium asteroid, run:

```powershell
& $offlinePython -m bsgo_offline.firing_probe --hwnd <current-game-window-handle> --pid <current-game-pid> --safe-stopped-scene-assessed --wanted-resource-assessed Tylium --no-preexisting-firing-assessed --output logs/mining/<new-firing-run>
```

The supervisor must verify the resource independently, a stopped safe scene,
and no preexisting fire or HP loss. Stay with the game after the command:
**G may leave autofire active beyond the probe**, and the application has no
validated ceasefire control. The native client must be 2560×1440. The probe
requires a stable four-second image baseline with unchanged four-digit current
HP, target identity/portrait/maximum HP, and distance between 480 and 760 m.
For an independently assessed safe, stationary closer-target experiment,
`--min-distance 200` explicitly sets a 200 m lower bound. This is a calibration
setting, not a measured minimum gun range; the default remains 480 m and the
maximum defaults to 760 m. For the upgraded-gun trial, `--max-distance 800`
explicitly permits a stopped target up to 800 m. This setting accepts 760–800 m,
is recorded in the manifest and applies to both observations and the actual G
delivery guard. All stopped-image, target and delivery guards still apply.
It then sends one guarded G down/up pair with a 50 ms virtual-key hold. After
confirmed delivery, two fresh images with distinct falling current HP are
required for the narrow `firing_effect_verified` result. `--after-seconds`
can extend the observation from eight to at most 20 seconds; it does not
limit the game's firing duration. Invalid speed, HP, target or capture context
blocks the result. The diagnostic package retains frames, rejected reads,
requests, deliveries and shutdown; `firing-probe.json` explicitly leaves
autofire state, inventory and resource reward unverified, with `mining_ready`
false. Current HP OCR is validated only for measured complete four-digit
rasters; a drop below 1000 will block this finite probe until that raster is
calibrated.
Add `--cancel-file logs/mining/live-20261003/continuous-stop.request` when
running under the continuous supervisor. An existing marker blocks G; a new
marker ends the observation and releases any held input. It cannot establish
that game autofire ended, so the supervisor must remain until a safe boundary.
The marker persists for later probes.

To keep observing the same selected asteroid after the first verified HP
declines, add `--observe-until-target-gone` and a required `--cancel-file`.
This mode has no total observation time or routine frame-count cap. It sends G
only once, records the first two distinct post-delivery HP declines as an early
firing proof, then continues read-only capture while the selected target and
context remain stable. A declared unvalidated current-HP digit count after
proof is kept as unknown rather than treated as a health value; rejected frames
and sidecars remain in the package. Two fresh absent-selection images record
target disappearance, followed by two more read-only frames that may show a
reward popup. A newly validated numeric HP from 1 to 999 is accepted only
on an image acquired after the injected G key-up, even before firing proof;
two distinct declines remain required for proof. The pre-G baseline still
requires four digits. This later value remains subject to
the same target, range, portrait, context and stopped-speed guards.
Disappearance does not prove destruction or reward. A stale
image stream, changed context, bad unrelated HP reading or cancel marker ends
the run as blocked; any earlier scoped firing proof remains visible separately.
The `after` list in the report retains the most recent 256 observations and
its lifetime count, while the trace and frame package retain the full sequence.
The terminal trace event contains a short summary and a pointer to the full
report. The supervisor must remain present because G's ongoing autofire state
is still unverified when this probe exits.
If a declared HP-only OCR rejection occurs after the delivered G pair, the
continuous mode records the first blocker and switches to read-only fault
observation. It never retries G or joins HP values across the unreadable span.
Window identity, client geometry, capture context, fresh zero speed, stationary
distance and portrait still have to validate. If the target later disappears,
the report remains blocked with that first OCR cause while retaining the
absence and follow-up frames for independent review. Other invalid readings
end observation immediately.

For a game client area that is exactly 3840×2160, add `--source-size 3840x2160`.
The HUD adapter then explicitly resamples to its 2560×1440 crop coordinate
space while retaining the native frame size in snapshot context and the raw
4K pixels in the run package. The transformation and its experimental status
appear in each frame's `ocr_evidence`. Converted OCR is not yet validated for
control, so the preflight capability report continues to block those fields.

The tests cover concurrent publication, defensive immutability, per-field timestamps, rejected OCR fields, source/recognizer faults, target/session/layout changes, delayed planning, queued input cancellation, backlog overflow cleanup, ignored braking, and fresh stop acknowledgement. Rolling history and journal failure cases distinguish telemetry loss from control failure. Worker joins report whether shutdown finished; a blocked recognizer is not falsely reported stopped.

An optional browser smoke test checks the HTML receiver with Playwright and an isolated headless Chromium browser. With Playwright available to Node, run `node tools/offline-bot/verify_receiver.cjs logs/offline-bot/nominal "C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe"`. It saves received events, screenshots, and a verification report alongside the simulation report. It loads the local HTML file directly and closes its browser afterward.

The native receiver test validates only its owned receiver. The separate live
game calibration records bounded motion/braking and current recognition
limitations. These experiments do not establish mining approach braking
distances, asteroid acquisition, scanner/resources/rewards, three-dimensional
navigation, or model decisions. Saved-pixel OCR and the synthetic control loop
are complementary experiments; synthetic motion does not certify OCR accuracy
or gameplay safety. [Recorded offline results](../../docs/architecture/offline-bot-experiments.md).

## Mining dashboard

For normal use on Windows, double-click [Mining Dashboard.cmd](../../Mining%20Dashboard.cmd)
at the project root. The launcher opens the localhost dashboard, looks for a
single visible game window, reads its physical client dimensions and screen
origin, and configures capture for that detected size. It starts with **Manual actions
paused**. If the game is missing, duplicated, or unavailable, the
connection card explains the issue and offers **Retry game connection**.
Opening the dashboard or retrying never focuses the game or sends an input.

For a background restart while the human is playing, pass `--no-browser` to
`python -m bsgo_offline.easy_launcher --workspace C:\Projects\bsgo --port 8765`.
This starts or reuses the observer without opening the side panel or a browser window. Actions
still start paused; the app remains the owner of passive game capture.

### Side panel (Wingman)

The launcher opens the **side panel** instead of the full dashboard: a 640 px
Edge/Chrome app window (`/dock`, own profile under `logs/mining/dashboard-launcher`)
docked at the right edge of the game's screen. When the game leaves that edge free
(a windowed game, or the panel's own monitor) the panel stays always-on-top and is
marked non-activating, so clicking it does not take keyboard focus from the game.
When the game fills the screen (one monitor) the panel sits **behind** the game:
captures see only the game, keyboard focus goes back to the game once when the
panel first opens, and Alt+Tab or the taskbar brings the panel up until you click
the game again. A minimised panel is left minimised. F8-F11 work either way: the
browser is started with background throttling off, so the hidden page still claims
each press within the 3 s window (checked live after 5½ minutes minimised).
Drag it anywhere, such as onto a second monitor, and it stays there (the panel's
footer says **moved by you**); close and reopen it to dock it beside the game again.
Pass `--dashboard` to also open the full dashboard; the panel's **Full dashboard ›**
link opens it too. Running the launcher again reopens a closed panel.

Global hotkeys are registered while the launcher runs ([hotkeys.py](bsgo_offline/hotkeys.py)):

| Key | Effect |
| --- | --- |
| F8 | Pause everything. Handled by the core even when the panel is closed. |
| F9 | Start or stop **Scan this view** (`scan_nearby_unscanned`). |
| F10 | Start or stop **Approach target** (`approach_current_target`). |
| F11 | Turn **Auto-scan selections** (`auto_scan_selected`) on or off. |

F9–F11 are requests that the panel handles exactly like its buttons. One press
starts Scan this view or Auto-scan: the press itself confirms the still scene and
binds the server's current scene token, which must be fresh. If actions are
paused only by the session start or F8, that press enables them first; an
external pause switch (`global_pause_present`) still needs an explicit
**Enable actions**. Approach (F10) moves the ship, so it still needs the
**Ship stopped, scene clear** tick and its three checks; they clear when the
scene changes, and after every start. Hotkeys never
send game input themselves. `/api/dock` reports hotkey registration, the last
press, and the panel's placement. Each press is claimed by exactly one open panel
(`POST /api/dock` `claim_hotkey`), so a second panel cannot stop what the first
started.

An **Asteroids | NPC farm | Spectris farm | Gemino farm | Bonamist farm** switch at the top of the panel picks
the activity, remembered per panel, and is locked while a routine runs. Each farm
mode hides the mining keys, checks and scan list and keeps F8 and ship readings;
F9 toggles its own routine, and F10/F11 do nothing there. Spectris farm shows its
Platforms/Drones toggles, its switch and its loop graph. It clicks a yellow distance
label's marker icon: above the label, or, for a near object drawn in a gold bracket
(live, platforms at 1.7 km and a drone at 2.1 km), up and left of the label in the
bracket's corner; a bracket with the red hull bar is the selected target and is
skipped (`spectris_vision.py`). Nearby players do not interrupt the farm. The
selected prey colour, range, target card, and weapons arc guide what it fires at.
With Platforms and Drones enabled, Wingman checks for platforms across the
visible in-range markers before starting a drone engagement. It gives
previously seen platforms the first look and can fire at a platform at a new range.
Launcher 4 fires at the left platform and launcher 5 at the right. The farms
read no weapon tooltips: they assume the farm fit (rockets in slots
3, 4, 6, guns in 1, 2, 5, 7, 8, `loadout.FARM_*`) and fire at NPCs within 2.7 km.

For a missed target, inspect `spectris_farm/trace/trace-*.jsonl` in the run folder.
The `spectris_target_scan` event records numeric label reads, icon and HUD
rejections, the current rocket cutoff, known platforms, and counts and samples
of markers excluded before clicking. `spectris_target_probe` uses the same
`look_id` and records the requested and clicked markers, the selected target
card, individual rocket-slot readings, and the reason the farm fired or passed
over the target. The `timeline.jsonl` file records the resulting firing actions
and run summary decisions.
Where the NPCs are Colonial (blue labels, live in Gemino: Elite Vipers of 719-860 HP),
`wingman start spectris_farm --targets Drones --prey blue [--max-hp N]` hunts blue
markers instead (faint blue icons, also in brackets). Blue contacts use the same
target checks, including `--max-hp` (default 1000). The panel's **Gemino farm** mode (CLI
`wingman start gemino_farm`) is that run with no HP limit; a panel opened during a
blue run comes up in it.
The panel's **Bonamist farm** mode (CLI `wingman start bonamist_farm`) is Spectris farm
with Platforms and Drones on yellow prey under 2,000 HP: Bonamist has one platform (a Medium
Interdiction Platform, 4250 HP and 500 shield, sent as `platform_hp`), and
its drones (live 2026-11-24: High-Efficiency Hunter Drones) have 1650 HP, over the
default 1000. It also sends `all_rockets`: every target, the platform first, gets every
rocket with F, watched until it dies, then the next (no launcher 4/5 split). A panel opened
during a run with that limit comes up in it.

**Switch activity** (the card under the mode tabs; CLI `wingman switch <activity>`, design in
docs/architecture/activity-switcher.md) stops what runs, changes to the activity's ship at this
sector's outpost, then starts the activity or says to fly to the farm spot and press F9. The
ship change is its own routine (`wingman start ship_change --ship Hel|Jormung`, ship_change.py):
beside the outpost it clicks the long red name labels until DOCK shows; otherwise it first jumps to
the own sector's beacon (galaxy map, 0 Tylium) and does that there; DOCK; Hangar (only while shut:
it is a toggle); each thumbnail until the name atop its description matches the learnt crop
(data/ship-names); COMMAND, Ok; UNDOCK until the flight HUD's hull reads. Each step that fails
ends it as an auto stop with its cause (beacon_jump_failed, dock_not_offered, hangar_not_opened,
ship_not_in_hangar, undock_failed, ...) and keeps every step's frame in the run's frames/ folder.
In another sector the switch then runs `travel` (alone: `wingman jump hatir`, any unique part of
a name, or the panel's Jump; travel.py): galaxy map, the destination's card; out of range (no jump
rows), sectors within ~12 LY that are nearer the destination are tried (Colonial-held ones last)
and the first in range is jumped to (Sector row); the destination itself on its Beacon row. All 47
named sectors of the map are measured (galaxy_map.SECTORS, in map-height units: 30.2 LY each); each jump waited out until the top bar names another sector and the hull reads. A ship
already flown (its hull maximum: Hel 5005, Jormung 7147) is not docked for.
`wingman start ship_change` with no `--ship` only docks (the beacon jump if needed) and stays docked.

**Gear changes** (gear.py, routine `gear_change`, part of Switch): docked, in the Item Shop (not
Ship Customization: that is paint, decals and the name). Install = drag a hold row onto a slot,
then INSTALL in its dialog; uninstall = drag a slot onto the hold list, then UNINSTALL; a dialog's
button is clicked only while that dialog is recognised. Ops (`wingman start gear_change --ship
Nidhogg --ops '[...]'`): `install` {row, slot}, `uninstall` {slot}, `clear` {slots, carry}
(uninstall what they hold; with carry "new"/"add" each removed item's icon is kept in
logs/mining/gear-carried, outside the runs folder that log retention prunes), `fill` {type, slots, carried} (the Weapons submenu's type filter,
applied anew before each install, then the first row, or with carried the row whose icon matches a
carried one, so spares of the type stay in the hold). Slot diagrams (W1-W8 by place) are measured
for the Jormung, Hel and Nidhogg; gear.LOADOUTS says which type goes where. Switch: an activity's
`gear_from` ships are each commanded (`ship_change --stay-docked`) and cleared with carry, then
its ship is commanded and filled with the carried items, before its own change and undock.
SELL, SELL ALL JUNK, REQUISITION and UPGRADE are never clicked and have no place in the code; the
ship change shuts the Item Shop before looking for the hangar (live, the shop passed for it and its
thumbnail clicks hit an UPGRADE button; nothing was spent). `wingman start ui_probe --steps
'[...]'` runs clicks, drags, keys and hovers with a frame after each, for mapping new screens.
Lasers (G, one per side at the rear) join only once the watched target fires back:
a rocket's launch does not aggro an NPC, only its hit does, so a full volley is in
flight before the first lands. G goes on when the hull drops more than 20 within
8 s and the volley has had time to land (range / 85 m/s), and off when that target
dies or the run ends. While the hull is dropping the farm keeps fighting; it rests
below 80% only when nothing is hitting it (live, it rested while a 580-HP Elite
Viper at 430 m shot it to half hull). Auto-repair (`auto_repair.py`, shared by every farm, Auto-fight included): with
the hull 1000 or more below full it clicks the hull repair (it heals over time: live, about 1900 in 40 s) (the ability with a use count, third in the row under
the weapon slots; (3408, 2016) at 4K, anchored to the bottom-right corner), at most
once a minute, and notes `repair_no_effect` when the hull did not rise. One
switch turns it on or off: the panel's Auto-repair box or `wingman repair on|off`,
stored in `auto-repair.json` beside the runs and read on every check, so it takes
effect in a running farm. Every dashboard start turns it on.
In NPC farm F9 toggles **Auto-fight** (`npc_fight`), an experimental live loop.
The game no longer selects the next enemy on X, so targets come from the squad:
a squadmate with a target shows a red crosshair button right of their squad card,
and clicking it selects that same target. Each frame's `squad_targets` field
(`bsgo_offline/squad_targets.py`) lists those buttons for the large HUD: two
columns of five card rows, own ship first, so up to nine squadmates, matched
against the measured button shape (real buttons score 0.8 or more, empty slots
0.3 or less on 90 native frames from 2026-10-12). The right column's first
button sits half under the target card and is clicked on its visible part.
Auto-fight runs full screen at 3840 × 2160 or in the fitted 2560 × 1440 window,
whatever the in-game HUD setting: see "Other window sizes" below.
Auto-fight clicks the buttons in squad order and reads the target card from the
first healthy image captured after each click; the first target with a readable
distance within 2,500 m and no asteroid title wins and the remaining squadmates
are not tried. Each next button is clicked only if the image judged after the
previous click still shows it, because a click on empty space steers the ship.
With no squad target in range (or no buttons) the pass is skipped and counted,
then it starts over after a random 1–2 s pause. A target given up without dying
(no damage, unreadable HP, left range) makes the next pass start at the
squadmate after it, and a target already at 0 HP (a button that outlived its
kill) is skipped. Weapons stay on for the whole target (the user: "we should not
be flipping weapons off after every single firing"): G (guns, lasers) and F
(rockets) are toggles, so it reads their state off the weapon slots' white
outline and presses a key only to change it: on when a target is chosen or the
game dropped it mid-fight, off only when a target is given up alive or the run
ends. A target that dies stops them in the game; nothing is pressed. Guns are
slots 1, 2, 5, 7, 8 and rockets 3, 4, 6 (the fit as gear moves install it, `loadout.FARM_*`), and it
fights targets within 2.7 km. Every
key and click waits a random 100–500 ms after the previous input. A stop or pause
once a weapon is on still turns it off. NPCs and players are not
distinguished, and a squadmate targeting a friendly is only left once it takes
no damage, so use it only in a safe spot. Every key and click goes through the
guarded native dispatcher. Before each input and capture every routine brings the
game back to the front when it lost it (Alt tap and SetForegroundWindow, at most
every 2 s; the user: "the app should be bringing focus on when it is lost"), and
ends only when that has not worked for 5 minutes. A refused key, F8 or a second F9
ends it. To use another window meanwhile, pause first. F10/F11 do nothing in
NPC mode, and switching activity is refused while either side's action runs. With the native
target-card reader (HP and shield ratios on any bar fill, range, asteroid
title), Auto-fight then stays on that target: every 1–2 s it reads the HP from a
fresh image and keeps the weapons on while the HP keeps dropping. It picks again once the
target dies (HP 0, or the card vanishes after damage), switches, leaves range,
takes no damage for 8 s, or its HP stays unreadable; hidden HP (`-- / --`) is
unknown, never a number. The panel's loop shows the live HP and kill count. Under it, **This run** shows kills,
run time and kills per hour (the last run between runs) and **Today** the day's
totals. Each run writes its counters to `logs/npc-stats/<YYYY-MM-DD>.json` (a
run crossing midnight is split), served read-only at `/api/npc-stats`.

Passive observation now uses exact-HWND Windows Graphics Capture, with the
Windows packages pinned in `requirements.txt`. An overlapping cockpit window
does not replace the game's pixels with desktop content. HWND/PID, physical
client geometry and original source timestamps remain checked; minimized,
resized or stale sources require a fresh connection. Action capture and input
continue to require the original foreground and obstruction guards.

At native 2560 × 1440, the ship instruments additionally read translucent own
hull/energy ratios and the measured speed font across brightness thresholds.
`current_observation.fields.ship_telemetry` carries these fresh **display-only**
readings and rejection reasons. They do not promote the separately calibrated
fields used by scan/approach routines. Unsupported, absent or incomplete text
stays unknown; the station view does not contain flight instruments.

General instrument readings do not depend on asteroid recognition succeeding. The
`GameStateReader` reads the original captured image before any target-panel
registration. At other window sizes it registers own-ship instrument geometry
across three newer images without requiring an asteroid selection. Ship bars
and speed have separate registration and rejection evidence; a lost target or
unreadable instrument cannot erase unrelated verified ship readings. A valid
capture remains healthy when only asteroid calibration fails. Wrong profiles,
changed capture geometry and source failures still invalidate the image.

The control panel uses this independent observation telemetry while actions are paused.
`GET /api/observation` exposes each instrument under `game_state.ship`, with
`value`, `usable`, `reason`, `unit` and `display_only`. The existing
`observation.fields` retain their calibrated action semantics, and routine
readiness never falls back to display telemetry. This separation does not
validate new HUD fonts or authorize input at new window sizes.

The application is a game control panel with optional features. `GameObservationFeed`
owns the immutable `SnapshotStore` and original live-frame store. The observation
worker publishes once; indicators, decision code, and mining routines consume that
state. Mining no longer owns the public game-state projection. `GET /api/game-state`
reads the shared feed directly, even if action-status callbacks fail. The browser
polls it independently of the slower control/status requests.

The **Asteroid mining** switch enables or disables mining recognition and its
controls while capture, own-ship instruments, and the shared state remain active.
`GET /api/features` reports feature availability; same-origin
`POST /api/features` with `{"feature":"mining","enabled":false}` changes it.
Feature changes leave actions paused and discard prior assessment tokens. An
active routine must be stopped before switching. Re-enabling the feature never
resumes input. The switch is session-local and defaults on for compatibility.

In-process decision code reads `observation_feed.latest()` or the store's
`read(event_cursor)`; `game_state_view(snapshot, now)` supplies the same validated
instrument projection as the UI. HTTP consumers use `/api/game-state`, whose
`observation` includes source sequence, epoch, time, geometry, and per-field
rejection reasons. `ship` contains currently usable speed, hull, and energy.
`target` independently reports selected-card HP and range at the measured
3096 × 1704 / 120% HUD profile, including when mining is off. Asteroid title
recognition supplies its kind; other names remain unknown while readable numbers
remain available. Missing or unreadable cards report unknown, never a fabricated
no-selection state. Readings expire with their source image and grant no input.
`hud_layout` says whether the in-game HUD still sits where the native 2560 × 1440
profile reads it (`bsgo_offline/hud_layout.py`). A frame matches when the own-ship
hull or energy ratio reads, or when the red hull bar's top edge is within 5 rows
of `hull_box` top + 6. Three consecutive fresh frames with that bar elsewhere and
no readable ratio report `status: "mismatch"`, `reason: "hud_layout_mismatch"`.
When the startup calibration measures a scale for such a shrunk HUD (the
2026-10-15 fixtures measure 0.868, the fitted window's scale), the HUD is read at
that scale instead and `hud_layout` is unavailable with `measured_hud_scale`; the
warning is for a HUD no scale is measured for. The first matching frame clears it. Frames without the panel (docked, menus) stay
`unverified`. The side panel then asks the player to restore the in-game HUD
scale, and Auto-fight logs its skips as `hud_layout_mismatch` instead of `no_target`.
Freshness and input authorization are separate: legacy `display_only` remains a
compatibility flag, and these observations grant no input authority. No autonomous
planner is attached to the current live session.

This establishes the core state boundary, not complete game understanding. General
target names and other layouts, weapon, and radar readers remain future work. Enabled mining recognition
still runs as an extension in the observation worker; exceptions are isolated,
but separate worker budgets would be needed to isolate a slow extension's latency.

### Wingman CLI

`python -m bsgo_offline.wingman` drives the running dashboard from a terminal
or a script, through the same HTTP API and checks as the panel; it reads the
dashboard URL from `logs/mining/dashboard-launcher/listener.json`.

| Command | Does |
|---|---|
| `status` | Phase, game window, action control, each routine's state, and the target and scan readings, as JSON |
| `shot PATH [--crop L T R B]` | Screenshot of the game's client area |
| `fit`, `retry`, `enable`, `pause` | Fit the window, retry the connection, enable or pause actions |
| `closemap` | Close the galaxy map when it shows (N, else Escape), while Wingman is idle; nothing is pressed when it does not |
| `start ROUTINE [--wait S]` | Bring the game to the front, enable actions, take the current still-scene token and start the routine, as an F9-F11 press does; `--wait` waits for it to finish |
| `stop ROUTINE` | Stop it |
| `log [--last N] [--run ID] [--why] [--file PATH]` | The event log (below); reads the files, so it works with the dashboard down |

### Event log: why Wingman stopped

Every dashboard start appends one JSON line per event to
`logs/mining/dashboard-launcher/events/<UTC start>-<launcher id>.jsonl`
([event_log.py](bsgo_offline/event_log.py)):

```json
{"utc": "2026-11-24T08:49:45.327Z", "mono": 83998.093, "source": "controller", "kind": "run_ended",
 "run_id": "manual-assist-21139b3e...", "detail": {"stop": "auto", "cause": "dashboard closing: ..."}}
```

`source` is the launcher, `session`, `controller`, `hotkeys`, `observation`, `ship` or the
routine (`spectris_farm`, `auto_mine`, `npc_fight`); `run_id` the run's `manual-assist-*`
folder. Logged: launcher start and exit, game window attach and detach, connection retries,
the session's start, capture stalls and end, enable and pause (with who paused), hotkey
presses and claims, start refusals, each run's arming, activation, stop requests (who sent
them) and end, the routine's state changes and decisions, focus lost and regained, capture
retries, the hull guard, HUD scale changes, and exceptions with their tracebacks. Only
changes are written, never a line per frame, and a failed write is ignored.

Every run end says how it stopped: `stop: "manual"` when the user stopped it (panel switch,
F8/F9, `wingman stop`/`pause`, the pause switch), with what they used as the cause, or
`stop: "auto"` when Wingman did or the run ended by itself, with the concrete cause (a
closing dashboard and why it closed, "game_disconnected: ...", the routine's error). The
panel's last result carries the same `stop` and `cause`; each run folder gets a
`stop.json`, and `python -m bsgo_offline.stats stops [--auto]` lists and counts them.
`wingman log --why` starts with that line and then shows the events from the run's arming
to its end and what followed (a closed controller, a pause).

The game is watched too: a run whose own hull, once read, stays unread for 60 s ends as
`game_disconnected` when the screen shows the game's CONNECTION LOST message, else as
`hud_lost` (Program farms and Auto-fight; fog hides the hull for seconds, not a minute).
A stalled window capture no longer ends the dashboard session: the capture is rebuilt
every second for up to 60 s (`capture_stalled`, `capture_recovered` in the log) while
routines wait for a fresh image.

After a code change, `restart-dashboard.ps1` restarts the dashboard and panel
like the desktop shortcut and reports the phase. It refuses while a routine owns
game input unless `-Force` is given; a forced kill can leave G or F toggled on.

### Hand-over to Claude Code when a run fails

When Wingman ends a run by itself, the dashboard hands the run to Claude Code
([escalate.py](bsgo_offline/escalate.py)). The run's `run_ended` starts a named
background session: `claude --bg --name "Wingman: <routine> <cause>" --permission-mode auto`,
in the repo, on the signed-in user's subscription. That session reads the event log
(`wingman log --why --run <id>`), the run folder and a fresh shot. It fixes Wingman with a test
and commits (never pushes), and restarts the dashboard. It puts the game right where Wingman's
commands can (a map left open, UI Scale). It starts the routine again at most once, and only
where it is safe. It ends with a report. `claude agents` lists the sessions, and
`claude attach <id>` opens one to read or continue it.

Handed over: Auto-mine, the farms, Auto-fight, Scan field, travel and ship change.
Not handed over: a stop or pause by the user; an ending by threat or death (`hostile_near`,
`under_attack`, `hull_lost`, a retreat), since no code fixes an overrun sector; a travel or ship
change that did its job (`arrived`, `ship_changed`); a routine handed over in the last 15 minutes;
more than 6 a day; or while an earlier hand-over is still working. A hand-over that `claude agents`
shows `blocked` or `done` no longer counts as working (one left blocked over a leftover shell held
every later hand-over for 30 hours).
Each decision is in the event log (`escalation started|skipped|failed`).
`wingman handover [on|off]` shows or sets the switch, today's count and the last sessions
(`claude-hand-over.json` in the runs folder).

### Wingman on a phone with Tailscale

Keep the game and Wingman running on the Windows PC. The phone must be connected
to Tailscale using the login allowed by Wingman. To enable this on another PC:

1. Find this PC's full Tailscale hostname and choose an unused HTTPS port for
   Wingman. The example uses port 8447.
2. Save `logs/mining/dashboard-launcher/tailnet.json` on the host with the exact
   HTTPS origin (no trailing slash) and the allowed Tailscale login:

   ```json
   {
     "origin": "https://your-pc.your-tailnet.ts.net:8447",
     "login": "owner@example.com"
   }
   ```

3. When Wingman is idle, run `tools/offline-bot/restart-dashboard.ps1`. In an
   Administrator PowerShell window, run `tailscale serve --bg --https=8447 8765`,
   substituting your chosen HTTPS port.
4. On the phone, open the HTTPS address printed by Serve. Tap a routine to start
   or stop it, or tap **Pause everything** to pause the session.

**Stop movement** presses Page Down in the attached game while Wingman is idle,
including when routines are paused. It cancels an active navigation routine so
the routine can brake and release control. If another routine owns input, pause
it before requesting the brake. Check the Ship speed readout for 0 m/s.

The backend listens on localhost and checks the Tailscale Serve HTTPS origin
and login. Desktop shortcuts stay on the PC. To turn off the route, run
`tailscale serve --https=8447 off` using its configured port. To turn off the
dashboard's opt-in, remove `tailnet.json` and restart Wingman.

### NPC farm: offline discovery and target return

The right-hand farming selector offers **Asteroid mining** or **NPC farming**;
the game capture and shared instruments remain visible for either feature.
NPC controls and compact rehearsal results live entirely in that right panel.
Pause an active routine before switching features. Choosing a feature never
starts it; the NPC rehearsal still has no live input authority.

The **NPC farming** feature rehearses step 1 using the same bounded decision
engine intended for a future live adapter. It has its own status and simulation
controls, independently of mining. Live activation is unavailable. Simulated
targets, selection and activity stay in the rehearsal board; they never replace
the shared game-state instruments or call a native input controller.

Each pass records the initial target, requests `X`, waits for a fresh acknowledged
selection, and records targets until it returns to the initial identity. It then
chooses the closest living hostile NPC (excluding players), or retains the prior
intended NPC if still eligible. A second cycle leaves the intended target selected
and verifies it. Only then does the next random wait begin (default 2–8 seconds,
configurable 1–60). This is a wait **between complete passes**, not between X
requests. Run one pass, Start demo loop, Pause demo, and Reset rehearsal are
available. Each start initializes the selected scenario from scratch.

`npc_farm.NpcFarm.tick(observation, now)` consumes timestamped observations and
returns at most one `select_next_enemy` intent. `Observation.selection_ack` must
match the pending intent ID, with a newer image sequence and acquisition time.
The adapter must distinguish a confirmed selection response from successful key
delivery alone, including a verified single-target cycle. Target identities must
be confirmed, session-local identifiers that distinguish identical NPCs and
persist across passes; names, HP and distance are not sufficient identifiers.
The existing visual reader does **not** yet provide that guarantee. The offline
adapter supplies explicitly simulated identities and never imports native input.

Bounds are 64 selection requests and 45 seconds per pass, with a 3-second wait
for selection acknowledgment. Ambiguous identities, stale/unreadable evidence,
session changes and targets disappearing during return cannot claim success.
An unknown range blocks a new closest-target decision. Pause discards pending
intents and the countdown. Future live wiring still needs NPC/player recognition,
selection continuity, guarded X delivery, chat/focus checks and shared input
ownership arbitration. It must not reuse mining-only admission conditions.

`GET /api/npc-farm` is a read-only simulation snapshot. Same-origin JSON
`POST /api/npc-farm` accepts `{"action":"start","scenario":"normal",
"interval":[2,8],"repeat":true}`, `{"action":"pause"}`, or `{"action":"reset"}`.
Scenarios also include `empty`, `ambiguous`, `unreadable`, and `target_lost`.
The worker advances independently of browser polling and stops on server close.
These rehearsals verify decision behavior; they do not establish live recognition
or game-input acceptance.

Selected-target scanning also has an independent `stationary_scan_evidence`
reader at native 2560 × 1440. It requires complete measured zero-speed text,
full own hull, a fresh matching frame, and no contradictory calibrated reading.
This evidence authorizes scanner input only. It does not promote display-only
telemetry into action fields or enable Approach; target identity, portrait,
range, pause, ownership and foreground guards remain required. Scan delivery
still does not establish a visible scan result or resource composition.

The same scanner evidence can read complete selected-asteroid HP ratios whose
translucent separator rejects the strict navigation reader. It requires the
independently recognized asteroid title, complete digit geometry and agreement
across brightness thresholds. Two native Gemino/Exrun target crops are retained
as development regressions. The passive selection tracker can use this ratio
while the human flies; scanner input still needs a fresh zero-speed/full-hull
proof. The cockpit labels these target readings **scanner only**.

The dashboard now uses the [mode-centered cockpit](../../docs/design/cockpit-astra-20261007/selected-direction.md):
Assist and Autopilot workspaces, acknowledged active mode and input authority,
persistent Pause/Cancel, original game pixels, and a focused action panel.
Selecting a workspace never activates a controller. Assist exposes the existing
selected-target scan and approach routines, with their assessment requirements.
Visible/nearby discovery and full Autopilot remain explicitly unavailable with
the current controller. Instruments distinguish calibrated action readings
from display-only HUD readings; field failures remain visible.

The selected world-marker locator also accepts the reviewed dim Exrun label at
native brightness 100, with the original template precision and complete-letter
requirements. Missing, clipped and multiple labels remain unknown. Its retained
label crop is a development regression, not evidence of general scene discovery.

The image viewer preserves aspect ratio and colors without overlays. It keeps
verified same-session pixels while a newer frame decodes, labels retained pixels
as not current, and clears them when the capture session changes. Mutation
requests have a bounded wait; Pause remains available during a pending request.
[Implementation and validation](../../docs/architecture/mining-cockpit-ui-results.md)
describe the checks and remaining live verification.

The earlier read-only cockpit study remains available separately:

```powershell
$env:PYTHONPATH = 'tools/offline-bot'
& 'tools/model-runtimes/fastvlm-venv/Scripts/python.exe' tools/offline-bot/preview-cockpit.py
```

Open `http://127.0.0.1:8874/`. This preview uses the desktop width, puts the
latest native game capture above ship systems and keeps the main controls
visible at 1280 × 800 and 1920 × 1080. It includes a mobile fallback. Its server
accepts only bounded local reads and rejects every write, so reviewing the
design cannot start a game action. Use `--upstream-port` if the normal launcher
uses another port. `/api/live-frame` and its identity/version-fenced image URL
retain one latest frame in memory independently of the diagnostic archive;
capture failure leaves an explicitly aged last-known image.

Startup and Retry discover dimensions afresh. At the calibrated 2560 × 1440
size, the enlarged-HUD reader uses native pixels. Asteroid-specific recognition
at other dimensions registers the selected asteroid panel, own hull ratio and
speed decimal together. Select an asteroid and keep its HUD visible for that
recognizer: three distinct, newer captures must
agree on the regions and a supported uniform HUD scale. Existing font, spacing,
ratio and clipping checks must also pass. This supports independently relocated
regions and different aspect ratios without stretching the entire frame.
Original frames, source hashes and observation identities retain the detected
native size. Only private recognition crops are registered to the existing reader.
General ship observation has its own independent registration and does not wait
for this asteroid-specific registration to succeed.
The measured 3096x1704 display profile reads the raw 120% own-ship font without
resampling. Its numeric glyphs came from manually labeled live bars; three later
captures excluded from calibration read hull 5210/5210 and energy 772, 797, and
819 out of 827. A subsequent fresh passive run matched hull 4696/5210, speed
0.0, and energy 774, 799, 824, and 827. These are bounded live checks, not a claim
that every HUD scale is supported. Only small numeric crops are retained as
regression fixtures; no game chat or full frame is included.
The flight point is derived from that size rather than a fixed screen location.

At other dimensions the startup HUD calibration (below) decides: routines with
scaled readers (Auto-fight, the selected-asteroid scans) can be enabled and
started once it is confirmed; the others' Start, and focus handover for all, stay
blocked until their HUD accuracy is validated. Until the calibration confirms,
the older region registration runs; it is experimental and uses the existing enlarged-HUD fonts;
it does not learn new numeric glyphs. Missing, duplicate, corrupted or unsupported
anchors keep the affected readings unknown. Moved regions, a capture gap over two seconds,
repeated/out-of-order captures or a changed session require new agreement.
The cockpit shows dimensions and calibration status; `/api/startup` and
`/api/observation` include `game.startup_layout.calibration` progress, scale,
region boxes and validation limits. A runtime move or resize
still invalidates the pinned session. Retry creates a fresh session and re-reads
the current size; it does not reuse old scene assessments or enable actions.

### Other window sizes: startup HUD calibration

Two setups are supported: the game **full screen at 3840 × 2160** (the most
detail, with the panel on another monitor), and a **window fitted to
2560 × 1440** by the panel. The game's HUD scales with the window height (on
2026-10-26 a factor of about height / 1665), so both are read at a measured HUD
factor: 1.2975 full screen and 0.866 windowed. At 2560 × 1440 the old native
profile's fixed boxes still serve when the in-game HUD setting matches the one
of 2026-10-12. Otherwise the startup calibration confirms a factor more than 2%
from 1 and the scaled readers take over there as well, and the fixed-box
`hud_layout` check stands down (`reason: "measured_hud_scale"`). Approach is
refused (`approach_requires_native_hud_scale`) while the HUD is read scaled.
A window dragged to any
other size cannot be reproduced exactly, so the panel keeps offering **Fit game
to 2560 × 1440** there, even once calibrated. Fitting resizes the game's client
area exactly and moves the window to its monitor's top-left corner, leaving the
right edge for the panel; it sends no focus change or game input. At 3229 × 1828
(factor 1.108) the 4K font rejected some glyphs (5, 1, S, R), so own hull and the
asteroid title went unread there.

At other client sizes or HUD settings the HUD is the native large HUD scaled:
the own ship card, squad panel and target card from the client's top-left
corner, the speed readout from its bottom centre; at 3840 × 2160 on 2026-10-25
by 1.2975. When the dashboard connects, the startup calibration
(`bsgo_offline/hud_scale.py`) measures that factor: the HP (red) and energy
(teal) bars start at fixed native points, the own card's bars give a rough
factor and every other card's bar edges refine it (solo about 0.6%, with
squadmates or a target about 0.1%). It is confirmed once three detections agree,
preferring those anchored farthest from the origin, and a factor 2% away (the
HUD setting changed) is confirmed afresh. One calibration serves the whole game
window: the recognizers built for each routine share it and start calibrated.
The `hud_scale` field and `game.startup_layout.calibration` (`method:
measured_hud_scale`) report it; the side panel says **Calibrating HUD** until then.

With the factor confirmed, the scaled readers publish the same routine fields as
the native reader (`distance`, `speed`, `asteroid_selected`, `target_identity`,
`target_portrait`, `target_max_hp`, `target_current_hp`, `hull_current`,
`hull_max`) plus display-only ship instruments:

- Text (bar ratios as `current/max` or `NN%`, range, card title) is read with a
  font measured at 4K (`scaled-hud-font.json`, five hand-read frames), each glyph
  resized to the one found; numbers match digits only and titles letters only
  (O/0, S/5, I/1). The 4K rasters shrunk to the 10-row windowed glyphs put
  strokes a row off (a 4 scored 0.2), so the font also keeps a set measured at
  0.866 (`sets`): digits from the max half of squad ratios in 15 frames of
  2026-10-26, labelled from the squad's known maxima, and ASTEROID from one
  frame. On the next 15 frames 240 of 240 squad ratios read and matched their
  bars (139 with the 4K set alone), and the target card's HP read on 27 of 30. Star specks are removed first. Three brightness thresholds
  must agree. On 400 frames at 4K, 2,833 squad HP ratios read this way all
  matched their bars' fill.
- The target card registers on its own bar edge, so the solo factor's error
  cannot shift its text; HP must agree with the bar's fill within 8%. Its title
  is ASTEROID when eight letters are found and at least seven read in place (a
  star may spoil one): 185 of 186 frames with a selected asteroid, 22 of 22
  asteroids selected during a fight, no NPC card.
- Speed is decoded segment by segment from the seven-segment readout, so every
  digit reads without samples; each segment must be clearly on or off, so a
  half-covered digit is unknown rather than another digit. Checked against the
  visible values on native flight frames (0.0–33.0) and 4K flights (up to 53.6).
- `squad_targets` resamples each slot to native size and matches the same button
  shape, searched 6 native px around the slot. On 400 frames at 4K, buttons scored
  0.65–0.9 (the pale ones over a pink nebula lowest) and empty slots 0.25 or less;
  the threshold is 0.5. Click points are in client pixels.
- The older ship-instrument and asteroid-panel searches use the detected factor
  instead of guessing scales. At 4K a frame takes about 0.3 s while calibrating
  and 0.17 s after.

Replaying the 703 frames saved while mining at 4K through the recognizer, 695
passed the scan routines' target check (the rest lacked one reading for a frame).
`startup_layout.SCALED_ROUTINES` lists the routines allowed at other sizes once
calibrated: `npc_fight`, `scan_selected`, `auto_scan_selected` (Auto-scan
selections, F11) and `scan_nearby_unscanned` (Scan this view, F9; 16:9 clients
of 2560 px or wider). For Scan this view:

- The rock finder resamples the frame to 2560 × 1440: the 3D view scales with
  the resolution, so rocks keep their native sizes, while the 4K HUD is drawn
  smaller than native there and stays inside the native exclusions. Points are
  mapped back to client pixels; nearness limits are native px times width / 2560.
- The selected asteroid's world label (ASTEROID above its icon) and the icon's
  scan colours are read on the frame resampled by 1 / HUD scale, so they are
  native size for the reviewed template and colour counts
  (`selected_scan_vision.read_selected_marker`). The translucent label is
  sensitive to the resampling phase, so bilinear is used and 0.3% either side
  is tried: the label was found in 697 of 699 saved 4K frames with a selected
  asteroid, about 0.16 s each. The same reading gives Auto-scan the marker's
  scanned state at 4K.
- Live 4K scanned rocks (Hatir, 2026-10-28) render darker and shifted from the
  native samples: orange Tylium (hue ~.07), deep-blue Water (~.61), magenta
  Titanium (~.83), mapping confirmed by the player. These bands apply only on
  resampled frames (on native frames they would overlap Titanium) and need no
  brightness floor; a dominant band then counts from 120 px, so a rock covering
  7% of the marker box still reads. Fixture: `oct28-4k-scanned-strip.png`.
- Rock proposals must stand out from dark space (inside ≥ ring + 8, ring ≤ 20):
  Hatir's brown nebula and planetoid surfaces were proposed before. Anything next
  to saturated red ink (player names, ship markers) is skipped.
- Grey rocks (Vidofnir) fail the brown mask: every pass there found nothing and
  Auto-mine roamed past a field. A second path proposes neutral rocks that differ
  by 12+ in brightness, either way, from a 49 px box average: lit rocks on dark
  space and dark rocks in front of a bright planet or pale nebula, which are
  smooth. A rock always has shadowed pixels (darkest tenth at most 40); planet
  cloud patches do not. Small rocks (from 8 px) in front of a bright planet show
  planet in their box but have a shadowed and a lit side (darkest twentieth 25+
  below the box average, brightest 8+ above); cloud patches are darker only.
  Dark rocks before a bright streaky nebula (Spectris) merged with its streaks,
  so blobs darker than their surroundings are also cut on their own: one passes
  when it is 25+ darker and its outline is crisp (90th percentile gradient per
  unit of darkness 0.25-0.6; rocks measured 0.29-0.40, nebula wisps and planet
  clouds 0.12-0.21, name labels about 0.9).
  Proposals near saturated ink of any colour (names, quest and sector
  text) are skipped. Like brown ones, they are at most 105 px: live, the largest
  proposal was a planetoid, clicked first, and selecting it swung the view. Spots
  inside a large bright textured body (over 36% of the 8 px blocks within 64 px;
  rocks measured at most 35%) are crater spots on a planetoid and skipped. Ships
  can still be proposed and are rejected when the HUD does not verify an asteroid.
- The HUD is cleared by area (top bar and cards, chat, radar block, bottom bar,
  right column, own ship) in proposals and in the scanned-rock finder. Before,
  everything below native y 925 was cleared, the lower third of the view, where
  rocks fill the space between chat and radar.
- A selecting click turns the ship slowly, even at speed 0. The view guard
  compares each frame with the previous one (a camera move still jumps in one
  frame), and the selected marker is followed as it slides; before, the drift
  added up past the guard 5 s in and cancelled the pass just after Z.
- A click on something that does not select (debris, empty space) steers the
  ship and turns the view. When the view changes while a click is being checked,
  that rock is given up with no Z, the pass waits for two still frames, reads the
  settled view's rocks and goes on (at most 8 times a pass). A camera move at any
  other moment still ends the pass. Live in Vidofnir, 6 of 7 clicks hit debris
  and each turn had ended the pass.

Live at 4K, one pass sent 31 clicks and 11 Z presses: 7 colours read, one rock
skipped as already scanned. Each Z counted in the game's own scan quest.
Clicks spread over the view (visible_scan_probe.next_candidate): the first goes
to the largest proposal, each next one to the proposal farthest from everything
clicked, and proposals near a rock read beyond 4 km are skipped. Before, the
largest proposals were one far cluster at 4.5-5.2 km and took the whole pass.
Remaining limits: proposals cannot tell scenery specks from selectable rocks or
see range, so about a third of the clicks select nothing or a rock beyond 4 km.

Approach (F10) still needs 2560 × 1440: its flight checks have no scaled readers
yet. Without a confirmed factor the older region registration supplies
experimental observation only.

The desktop shortcut **BSGO Mining Control** opens the same launcher with a
hidden shell and automatically finds or reuses this workspace's dashboard URL.
You do not need to remember a port or run a terminal command. To install or
recreate it after moving the project, run this once from the project root:

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File tools/offline-bot/install-desktop-shortcut.ps1
```

The installer uses Windows' actual Desktop location, including a redirected
OneDrive Desktop, and leaves unrelated shortcuts unchanged.

Choose **Enable actions** only when ready. That button acknowledges the
exact existing mining pause for this dashboard session; it neither removes the
pause marker nor starts a scan or approach. A later pause-marker change blocks
actions again. **Pause actions** stops the selected-target scan toggle
and cancels an owned routine while preserving cleanup evidence. The optional
return-to-game setting affects only an explicit routine Start/Cancel and stays
off by default. Overall control remains Manual: each individual action still
needs current image readings and its own safety assessment.

For an observer-only historical view without a connected action controller,
use this advanced command in a separate terminal:

```powershell
$env:PYTHONPATH = 'tools/offline-bot'
& 'tools/model-runtimes/fastvlm-venv/Scripts/python.exe' -m bsgo_offline.observer_ui --runs-root logs/mining/live-20261003 --port 8765
```

Open `http://127.0.0.1:8765/`. The cockpit refreshes current controller data every
second; its instrument panel stays UNKNOWN without an attached live controller.
The collapsed **History** drawer follows the newest real recorded package and
lets you pin a prior or explicitly synthetic run. It shows recorded execution
phase, wait and next step, readings, input request, delivery and observed effect,
plus saved failure evidence. Images are hidden until **Show retained images**
is selected because a game frame may include private chat.
The page distinguishes a live run from a finalized, blocked, or stale package; missing
execution evidence is labeled **UNKNOWN**. The server binds only to loopback,
and accepts image paths only from the selected
run's retained frame directories. A synthetic demonstration is labeled in the
run selector and display and never becomes the automatic latest run. Stop the
observer with Ctrl+C.

The standalone observer command has no attached action controller, so its Manual
action buttons are disabled with `controller_not_attached` and it sends no game
input. The top control-mode display is independent of the selected run. It shows the
controller-acknowledged actual mode, app input and decision availability,
requested/pending mode, and the handover blocker. With this standalone observer
there is no attached game controller: an Autopilot request is rejected with
`autopilot_controller_not_attached`, while actual mode stays Manual and app input stays
disabled. A native Manual-assist session can attach an action controller; only
its explicit, readiness-checked Start requests can launch a bounded routine.
The mode indicator never launches a probe, and selecting a historical
run never changes which live target a Manual action addresses.

Manual actions expose a visible-asteroid scan pass, an auto-scan toggle for
the human-selected target, a one-shot selected-target scan, and a one-shot
approach of the current target.
The default Assist action selects visible rock candidates in the native
2560 x 1440 stopped flight view. Each click must yield two fresh matching
selected-asteroid HUD images and a world marker near that candidate before Z
is permitted. It skips unverified selections, targets beyond 4,000 m, and known
scanned markers. It keeps at least 100 readable energy before requesting a
scan. Fresh zero speed, full hull, capture identity and a stable coarse view
are checked at delivery. A camera/view change or unreadable ship state stops
the pass; it never turns the camera or requests movement. Stop and Pause drain
the scanner/input lease before another action can start.

One pass checks at most 32 spatial candidates or four minutes. The UI shows
selection/scan counts, resource colors when readable, skipped selections and
unverified effects. Candidate detection is a bounded color/texture proposal,
not complete scene recognition, a world identity, or proof of an unscanned
asteroid. Small, dark, occluded and HUD-covered rocks can be missed or unreadable.
Change the view manually and assess a new pass to inspect another region.
The legacy API routine name `scan_nearby_unscanned` now runs this bounded visible
pass when its native runner is attached; complete nearby/radar discovery stays
unavailable. Input delivery alone does not verify a resource classification.

Hull: the scan routines and Scan field run while the hull regenerates. They
start and keep going at half the hull or more and stop below it
(`manual_assist.HULL_FLOOR`); only the share of the maximum counts, so an
improved hull changes nothing. Asteroid identity no longer includes the ship's
hull maximum.

**Scan field** (`scan_field`, panel button, no hotkey yet) repeats: scan this
view, move at most 1 km toward the next dense spot, scan the new view
(`field_scan.py`). Scanned rocks are coloured and never proposed, so the densest
cluster of rock proposals marks unscanned or out-of-range rocks
(`visible_scan_vision.dense_heading`). A left click on dark empty space inside it
steers the ship there (a click on a rock would select it), then PageUp gives full
throttle. The distance is added up from the HUD speed on each fresh image and
PageDown comes 150 m early for the coast; two fresh images must read speed 0
before the next pass. Without a dense spot to steer toward the run ends: live,
it flew on as it faced from the middle of an unscanned field. A pass cut short
by a view change, or refused for want of a readable still scene, is run again
(up to 3 times) before any move, and keys wait for the game to be in front, the
stop key even after a stop (the player typing elsewhere faulted a move). It is
armed like Scan this view (stopped, full hull, the press confirms the scene) and
runs until stopped. Hull loss ends it at once; the stop key also goes through
after a stop request or pause, and a run whose final stop was not seen keeps
ownership so nothing else starts while the ship may be moving.

Live at 4K: blind 10 s moves gave 13 and 7 scans in three views; steered moves
of ~860 m toward clusters of 17 and 23 rocks gave 27 (21 in the second view).
Every Z was counted by the game's scan quest. It does not see obstacles or know
where the field ends, so watch it.

**Auto-mine** (`auto_mine`, panel button under the Mine: Tylium / Water /
Titanium toggles; CLI `start auto_mine`) mines scanned asteroids of the chosen
resources (`mining.py`). The choice is one state the dashboard keeps
(`mining-resources.json` in the runs folder, across restarts): the panel's toggles
show and set it, `wingman resources` shows it and `wingman resources Water
Titanium` sets it, `wingman status` lists it, and a start without resources takes
it (`start auto_mine --resources ...` sets it too). API: `GET`/`POST
/api/mining-resources` (`{"resources": [...]}`), and `mining_resources` in
`/api/manual-actions`. Starting needs only a resource, no still-scene token or
ticks: a moving ship brakes (PageDown) before anything else, and a hull under half
is mended in place first. It reads no weapons at the start: it assumes the Hel
fit (lasers in slots 2-7, 1595 m reach, `loadout.MINE_*`), which sets the distances.
- **Picking.** Scanned rocks are found by their tint (`scanned_rocks`, with dark
  Water tints too) or, when a scan pass leaves one selected, by its marker icon.
  A click must show an asteroid of a chosen resource on the HUD. One within
  firing range (85% of the lasers' reach, 1356 m with 1595 m lasers) is taken at
  once; a farther one, up to 2 km, only when no other in view is nearer.
- **Lasers.** Each laser goes on by its own key (2-7), only at a rock it can reach:
  a laser icon shows red stripes when the selected rock is out of its arc or range
  (`weapon_slots.slot_states`, `reach`). Idle lasers go on further scanned rocks in
  view, up to three rocks at once. A rock counts as mined when its lasers go off by
  themselves; one not breaking in 180 s has its lasers switched off. Lasers are
  always switched off by their keys, never G. Energy is not waited for. With lasers
  idle and no scanned rock in view for them, a scan pass runs while the others burn
  (at most every 20 s) and the idle lasers go on a wanted rock it finds in range.
- **Approach.** A farther rock is right-clicked where its brackets are (the ship
  turns to it); the ship throttles up and presses PageDown at 1 km, whatever the
  coast estimate says: the line ship's inertia carries it in (live, braking at
  650-710 m rammed rocks for 2500-2800 hull). Re-aims when the range grows.
  No flight (approach or move) starts before the hull is full; rocks in range are
  mined meanwhile, and with nothing in reach the run waits in place for the hull.
- **Rams.** A hull drop whose newest combat log line is red "Asteroid deals N
  damage to you" (`combat_log.rammed`) is a collision, not an attack: the flight
  under way stops and mining goes on.
- **Yield.** After a kill the yield is read off the chat's Combat Log tab (switch
  the chat to it): "+ 7873 X Tylium (Faction bonus: +715)" (`combat_log.py`).
- **Nothing in reach.** It runs a scan pass: every rock the scanner reaches (4 km) gets Z
  (again when no result shows within 1.2 km); wanted rocks it scanned only past the 2 km
  pick range are flown to right after that pass, before any turn: the one with the most
  wanted rocks within 1.2 km of it first, stopping 700 m short (the user, 2026-11-28: scan
  more, then move slightly and mine; 21 runs had left 347 rocks at 2-4 km unscanned). Points learnt from this spot (nothing there, not
  wanted, too far, empty) are skipped by the next passes; a click that selects a
  non-asteroid (a planetoid) rules out its surroundings; small lit specks of
  debris are not proposed. Still nothing: it turns in place to the next view (up
  to 8, or a full circle), then flies up to 1 km toward a rock cluster, at most
  five empty moves in a row; with no cluster in view it pitches up, then down.
  When nothing is left in reach, or the field runs dry (5 min with no rock to pick; a slow
  spot that still gives rocks is not dry), it **jumps to its own sector's beacon**, which resets every
  asteroid to unscanned, and mines on (at most 20 jumps a run): galaxy map (N), a click
  on the own sector (its place on the map from `galaxy_map.SECTORS`, Hatir so far, by the
  sector read off the top bar), the card's Beacon row ("Jump to: Beacon 0 Tylium": free),
  then 45 s for the jump (live: about 20 s of FTL charge, a loading screen, and a 10 s
  "Perform any action to enter the sector" count at the beacon by the Fortified Cylon
  Outpost). The first jump of a run keeps its frames in `mining/jump-01/`. When the map,
  sector or card does not read, the map is closed, keeping `mining/galaxy-map.png`; after two
  looks without the card (a sector that lost its outpost has no beacon) the run stops trying. After a jump that gave no rock it does not jump again that run
  (live, the Hatir beacon later sat in open space 7 km from the belt). With nothing in
  reach it also **flies to a far rock** a scan pass saw beyond the scanner (up to 10 km,
  at cruise speed) or a scanned wanted rock in view past the 2 km pick range: from the pass's
  own view once no rock has come for 2.5 min, else when the run would end, before any beacon
  jump; not twice without a rock between. Live: 2345 m flown, settled 1235 m
  from the rock. With no far rock and no beacon it **moves on** up to 2.5 km toward the densest
  rocks in view and mines on there; three moves in a row without a rock end the run (the user,
  2026-11-28: 9 of 11 Hatir runs that had mined ended field_dry with no beacon to jump to).
  N, Escape and clicks pass the hull gate while the map hides
  the HUD; a run that starts with the map up closes it first, and `wingman closemap`
  closes it while Wingman is idle.
- **Safety.** Half the hull or less, a hull drop of 200 in 4 s or of 400 in 30 s (live, a Phantom Maul's 12-40 per hit never made 200 in 4 s), or an enemy's
  distance label in range ends the run, the ship stopped and the lasers off.
  Enemies go by marker colour (`factions.py`): we are Cylon, drawn red, so red
  labels are allies and never stop a run; blue (Colonial players) and yellow (NPC
  enemies) are enemies. A label against a HUD panel or the radar and throttle controls
  is not read: its digits may run on underneath (a "4392" read as "392"); so is one at
  the screen's edge (live, "3637" read as 363 m). The stop
  needs the same enemy (its colour, within 500 m) on two looks in a row. A yellow one stops the run within 2 km as it is: it may
  be a platform, a stationary NPC that attacks nearer than that, and the user keeps
  the ship 2 km off them (3.5 km before; Hatir's platforms at 2.8-3.5 km never fired). A blue one within 3 km stops it only when near (800 m)
  or closing in (50 m nearer than the look before) while the ship is stopped, so its
  own flight does not count (damage, the hull's fall, ends a run anyway). No flight
  to a rock and no move heads for a place within 2 km of a yellow label: the
  distance there is estimated from the two labels' spacing on screen (a 60° view,
  not measured) and both distances; such a rock is skipped (`by_platform`), and a
  move tries one other cluster, then pitches instead. A distance label with scenery
  spoiling a digit is not read at all (live, a rock on the last digit of "3915" read
  as 391 m).
  On a confirmed threat, or the hull falling fast, the ship **retreats** (the user's
  choice, over fighting or sitting still): lasers off, the selection dropped (C) so
  the camera follows the ship, then right-clicks on empty sky near the view's edge
  away from the enemy's label, 4 s apart, until no enemy label in range is in view,
  then as many clicks again so it ends up behind (at most 10). Then full throttle
  until no enemy is in range and the hull has held for 8 s, and, from a yellow enemy,
  until the flight has put 2 km plus 500 m between them (its label is out of view
  behind the ship); at most 150 s, then it brakes. Live, a ship left stopped after a
  threat stop was destroyed by an NPC in 2 minutes, and retreats toward a point
  mirrored through the view's centre (still in front of the ship) closed on a
  platform from 3183 m to 1416 m, where it fired.
  After a retreat from a yellow label the run stops the ship and mines on from there,
  up to three times a run (Hatir's yellow labels sit under the split-triangle icon of
  interdiction platforms, stationary, so a retreat leaves them behind); a blue
  label or a fast hull loss still ends it.
  The frame a threat stop was judged on is kept as
  `mining/threat.png` with the labels found in `threat.json`, the only frame a run
  keeps. When the game is not in front it waits for it, up to 5 minutes.
- **Timing and history.** `python -m bsgo_offline.run_timing <run folder>` sums a
  run's steps and scan passes, worst first. Each finished run is loaded into
  `logs/wingman.sqlite` (`stats.py`): `stats daily`, `stats runs` (rocks per 12
  minutes per run), `stats sectors` (the sector read off the top bar,
  `sector.py`) and `stats periods --hours 4` (rocks, yield per resource and minutes
  mined per window of local time, by when each rock broke). Spectris farm runs count
  their kills (the report's `counts`) and journal every decision to the run's
  `timeline.jsonl`: `stats farm` gives runs, minutes, drones, platforms and drones per
  minute per day and per run (view `farm_stats`; starting target: 1 drone a minute).
- **Benchmark.** Auto-mine is judged by rocks mined per hour on live runs, not by
  simulated runs (the user, 2026-11-28). `stats bench [--since T] [--until T]` (local
  time; default the last 7 days) gives hours running, rocks, rocks and yield per hour,
  the hours the ship sat idle after runs Wingman ended itself (until the next start, at
  most 60 min each) and the pace over running plus that idle time, with each sector's
  pace and the auto stops' causes. Compare a change's live runs (`--since` its start)
  with the runs before it (`--until`). A misread sector ("H?IR") is filed under the one
  known sector it is close to, else as unknown. Week to 2026-11-28: 27.1 rocks/h
  running, 21 of 27 runs ended themselves, 8.2 h idle after, 10.6 rocks/h overall.

**Decision graph.** In Asteroids mode the panel draws the running loop, Auto-mine
or Scan field, as a row of boxes left to right under a bracket back to the start
(`dock.html`, `renderGraph`):
- **Steps.** Auto-mine is Pick → Approach → Mine → Collect, with Scan →
  Turn → Move as the fallback row under Pick. Scan field is Scan → Turn → Move → Stop.
  Boxes carry a short name; each box's rule is its tooltip.
- **Current step.** The current box is lit and shows only its live reading
  (range, HP, metres flown, energy).
- **Exits.** "↩ gave up" (Approach, Mine), "↻ again" and "■ none" (Scan field)
  appear only when they were the last decision.
- **Goal line.** One line above the graph names the current mini goal, for
  example "Close in on the Tylium rock · 1,350 m → 700 m"; hidden when idle.
- **Recent decisions.** The last four decisions are listed under the graph with
  the time: picked, scan found N, gave up and why, moved, mined +N.
- **Toggles.** The routine buttons are on/off switches, two per row for the
  640 px panel. A switch shows a status line only on hover (its tooltip) or a
  press that is refused (the notice line); a routine that is not ready is
  dimmed.
- **After a run.** When a run ends, its last loop stays on screen as "last run"
  with the reason it ended.
- **Data.** The loops publish `decisions` (the latest 12, each `at`, `kind` and
  detail), the current `target` and their `limits` in the routine's `loop`; a
  finished run keeps the loop in `result.probe_evidence.loop`.

Status: the pieces were checked live by hand at 4K (a selected Tylium rock at
959 m mined 5414 HP to 0 in ~15 s, also at 1152 m; energy 977 to 139 over two
rocks, back in ~30 s; the steering click keeps the selection). The routine's
first live run scanned and roamed toward a rock 4 km out while closer asteroids
were around, then stopped when the player took the game's focus. A second run
roamed 852 m and faulted when focus left just as PageDown went out; that stop
now waits for the game. Not yet
proven: a full live mining cycle; trying every rock in view before roaming.

The human-selected auto-scan toggle (F11) is the scan aid while the player
flies. Enabling it requires a fresh stopped-scene assessment, once; it can be
enabled before an asteroid is selected when a fresh healthy image verifies no
selected asteroid, zero speed and full hull. After that, speed and hull are not
read at all: each asteroid the player selects within 4 km gets one Z
(`flying_scan.py`), delivered only while the same asteroid is still selected in
range, and the marker is then watched for 6 s for the scan colour. A selection
off screen is scanned but its colour cannot be read. At a measured HUD scale the
launcher keeps the selected-target token, so F11 also works at 4K; Approach is
still refused there. Live at 4K, flying at 30 m/s, a newly selected asteroid got
its Z and the game's scan quest counted it.
The cockpit explains waiting, scanning, already attempted, and restart states,
and shows session attempt/input counts separately from observed resource color.
It attempts at most one scan per continuous selected-target track. The last
routine input evidence remains visible after it finishes; View saved run pins
the historical selector only when that diagnostic package is indexed by the
observer.
An approach requires fresh supervisor assertions for clear corridor, aligned
heading, safe stopped scene, and the separately assessed configured flight
point. The controller pins these to a short-lived target/context token and
revalidates before input. Stop/Cancel applies to the active routine; global
Manual mode means the human retains mission decisions while a routine may
temporarily own its stated input scope. Manual actions never inherit readiness
from the selected historical diagnostic package.

For nearby acquisition research, a read-only system-map contact extractor now
proposes native 2560 × 1440 marker locations. It verifies map controls, rejects
unsupported or crowded glyphs, and writes source-hashed JSON plus an overlay:

```powershell
& tools/model-runtimes/fastvlm-venv/Scripts/python.exe tools/offline-bot/discover_map_contacts.py --image SAVED_MAP.png --output logs/offline-bot/map-discovery-NEW-RUN
```

Use a new output directory. These contacts have unknown object type, distance,
scan state and resource; this command sends no game input. The chosen autoscan
route is map-contact selection followed by flight-HUD OCR verification and a
stationary scan. Map markers alone cannot enable the nearby toggle. Native
selection association, freshness while the map hides speed, and execution
acceptance remain pending. See [the mechanism and evidence](../../docs/architecture/asteroid-map-discovery.md).

For advanced pinned native startup, first stop the standalone observer on port
8765. Refresh the game's HWND and PID after every client restart, inspect the
current scene and flight point, and then launch a Manual-assist session with its
own cancellation marker:

```powershell
$env:PYTHONPATH = 'tools/offline-bot'
& 'tools/model-runtimes/fastvlm-venv/Scripts/python.exe' -m bsgo_offline.manual_assist_session --hwnd CURRENT_HWND --pid CURRENT_PID --profile largehud-20261003 --output logs/mining/live-20261003/manual-assist-session-001 --runs-root logs/mining/live-20261003 --pause-file logs/mining/live-20261003/continuous-stop.request --cancel-file logs/mining/live-20261003/manual-assist-session-stop.request --wheel-x ASSESSED_X --wheel-y ASSESSED_Y --flight-point-assessed --port 8765
```

Use `--flight-point-assessed` only after checking that the supplied native
client point is clear in the current scene. The existing continuous mining
pause file is respected and never removed by this command; if it remains
present, action starts are blocked. Session cancellation uses the independent
`manual-assist-session-stop.request` marker. The attached page still reports
Manual as the overall mode, with temporary routine input ownership shown
separately. Input requires the exact pinned foreground game window and a fresh
unchanged target. Optional `--allow-action-focus-handover` permits a bounded
focus request while arming, followed by fresh image revalidation; that path
remains pending native acceptance and may be blocked by a focus race. Without
the option, a non-foreground game window blocks input.

For live manual play, start the input-free passive reader in a separate terminal
with the current game window handle and PID (refresh these after a client
restart):

```powershell
$env:PYTHONPATH = 'tools/offline-bot'
& 'tools/model-runtimes/fastvlm-venv/Scripts/python.exe' -m bsgo_offline.passive_observer --hwnd CURRENT_HWND --pid CURRENT_PID --profile largehud-20261003 --interval 1 --output logs/mining/live-20261003/passive-observer-001 --cancel-file logs/mining/live-20261003/passive-observer-stop.request --routine-frames 64
```

It reads visible game pixels without foreground activation, input dispatch, or
mining decisions. Its `native_passive_observer` package appears in the observer
with a **PASSIVE OBSERVATION** banner, image-reading health, field rejection
reasons, and saved failure images. Stop this reader with Ctrl+C or its separate
`passive-observer-stop.request` marker. The first 64 routine frames are saved by
default; later routine frames are budget-skipped and diagnostic completeness
reflects that limit; failed-recognition images stop at their own limit. This
cancel marker is separate from the mining pause marker.

### Observation API for local LLM agents

`GET /api/observation` returns a versioned JSON snapshot of the same current
controller data used by the cockpit. It is read-only: polling never enables
actions, focuses the game, scans, moves the ship or asserts a safety check.
Use the **normal launcher's URL**, which may use a different port from the
standalone observer. From the project root:

```powershell
$dashboard = Get-Content 'logs/mining/dashboard-launcher/listener.json' -Raw | ConvertFrom-Json
$state = Invoke-RestMethod ($dashboard.url + 'api/observation')
$state | ConvertTo-Json -Depth 30
```

`GET /api/observation/schema` exposes its JSON Schema. Version 1 identifies
itself as `schema_version: "bsgo-observation-v1"`; consumers should check this
before interpreting the response. Both endpoints use the dashboard's existing
loopback-only listener and request guards. A local LLM tool or client running
on this computer can call them; a remote model needs such a local tool to reach
the listener. Poll about once per second while observing.

| Response member | Meaning |
| --- | --- |
| `connection` | Attachment phase, failure cause, session identity and Retry availability. |
| `control` | Acknowledged actual/requested mode, pending handover, action enable/pause and input ownership. A waiting auto-scan may be ON while input remains human-owned. |
| `observation` | Current image sequence, age, health, usable lifetime, field issues and readings with units/rejection reasons. |
| `state_machine` | Active routine, phase, processing, wait, expected next step and blockers. With no active routine this reports idle/paused/connection state. |
| `routines` | Availability, active state, machine readiness, blockers and required per-routine scene assessments. |
| `evidence` | Last input intent, stream delivery and image-confirmed effect, separately. Delivery does not prove a game effect or reward. |

Treat `observation.fields.<name>.value` as usable only when `usable` is true.
Missing, rejected, nonfinite, semantically invalid, wrong-image or stale readings
are JSON `null`, with an explicit reason. Zero speed is a valid zero; missing
speed is not zero. Unknown current target HP does not erase a usable maximum.
Distance is the actual scalar reading, including values above 3000 m; this API
does not interpret radar or infer a clear flight corridor. `recognition_valid`
and `reader_reason` preserve the reader's result separately from API usability.

In native 2560 × 1440 flight view, `selected_marker_scan_state` can report
`scanned` and `selected_scan_resource` can report `Water`, `Titanium`, `Tylium`,
or `empty`. These are current selected-texture observations, also displayed
under Scan findings while actions are paused. They require a fresh selected
asteroid, a uniquely located world label and sufficient color evidence. Unknown,
occluded, small or ambiguous textures stay null; missing color does not mean
unscanned. A finding does not prove that a particular Z press succeeded or give
resource quantity, inventory, reward, nearby discovery or mining authority.
`selection_track_id` is an ephemeral local continuity identifier, not a world
object ID. Recorded routine results remain separate from current readings.

Images become stale at two seconds. `valid_for_seconds` is the remaining usable
lifetime **at response generation**, not permission to cache a value indefinitely.
Clients should deduct time since receipt and their transport latency, then poll
again. Monotonic timestamps belong to the server process; they are not Unix time
and cannot be compared with another computer's clock. `collection` records the
collection interval and declares `atomic: false`: the providers publish
independently. Re-read before acting if mode, connection or ownership is changing.

`machine_ready` describes machine prerequisites only. It is never a Start
authorization: scene assessments remain explicit, and
`assessments_verified_by_api` is always false. An available assessment context
includes its original expiry and source sequence, but no action token. Polling
cannot renew an already checked assessment. Browser tab selection and checkbox
values are local to that browser; they are not controller state and are not
reported by this endpoint. The active controller routine and every routine's
readiness are available instead.

An unattached or disconnected controller returns `status: "unavailable"` with
null live values; it never substitutes a historical package. Provider exceptions
return HTTP **503** with the same response shape, explicit `source_errors` and
any independently available control/connection data. Read the error body rather
than retaining a previous successful snapshot. Historical diagnostics remain
at `GET /api/runs` and `GET /api/status?run=<name>`; that detail response links
retained images and failure sidecars through the existing image/sidecar APIs.
The live endpoint accepts no query parameters and no mutation requests.

After updating this server code, restart the normal dashboard to load the new
routes. A page reload alone only updates its HTML. Restart begins with Manual
actions paused, as usual.
