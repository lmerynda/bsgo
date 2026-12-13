---
name: wingman-operator
description: Stand by as Wingman's operator - wait for incidents (runs Wingman ended by itself), claim them, put things right through Wingman's commands or a code fix, start the routine again and resolve. Use when the user asks to watch, babysit or operate Wingman, or when a Wingman incident or hand-over arrives.
---

# Wingman operator

Wingman starts and runs the activity. When a run ends by itself (not a stop by the user, a threat or death, or a finished job), it opens an **incident** and waits for help instead of only shutting down. You are that help.

`W` below is the dashboard's CLI. In PowerShell: `& "C:\Projects\bsgo\dashboard\target\release\bsgo-dashboard.exe" wingman`. In Git Bash: `/c/Projects/bsgo/dashboard/target/release/bsgo-dashboard.exe wingman`.

## Stand by

Run `W incidents --wait 0` in the background (Bash `run_in_background`, or a Monitor). It prints the first open incident and exits. While it polls, Wingman counts an operator as attached and starts no separate Claude session. When it exits, handle the incident, then start the waiter again. With no waiter for 90 s, Wingman goes back to starting a background `claude --bg` hand-over per incident.

## Handle an incident

1. **Claim** within 3 minutes of the run's end: `W incident claim <id>`. An unclaimed incident expires and the run stays ended, with the ship stopped.
2. **Look**: who started the run, from the `start_requested` event just before its `run_arming` in `logs/mining/dashboard-launcher/events/` (`source`: panel switch, phone, a hotkey, cli; a run you or a script of yours started is yours to explain). `W log --why --run <run_id>`, `W status`, `W shot <png>` (keep shots in the scratchpad), and the run's folder under `logs/mining/live-*/<run_id>/` (`stop.json`, `moves/report.json` decisions, `view-*/visible-scan.json`, frames).
3. **Act**:
   - The game is in a state Wingman's commands fix (a map open, ship drifting): `W closemap`, `W ship stop`, `W fit`.
   - The ship needs a new spot: start the routine again. scan_field turns and moves by itself.
   - Wingman's code is at fault: fix it with a test and commit (never push). Rebuild and restart with `tools/offline-bot/restart-dashboard.ps1` (add `-Force` only when no move is under way; a forced restart mid-move leaves the throttle on, so `W ship stop` after). Hot fixes are allowed: the user chose "operate and hot-fix".
4. **Start again**: `W start <routine>` with the same options, only when it should now work and the area is safe. Never after hostiles, an attack or a death, and never twice for the same cause without a change.
5. **Resolve**: `W incident resolve <id> --note "cause; what you did; started again or not"`.

## Rules

- Never leave a loop of your own that starts routines (a keep-alive) running when a test ends or the user says stop; kill it and check it is gone. On 2026-12-13 a forgotten keep-alive started 193 runs while the user played, and they read as the user's.

- The user may be playing. Before any input, check `W status`: if another routine runs or the user stopped one (stop by hand), leave the game alone.
- Wingman's own routines decide clicks and keys. You do not drive the game by hand except `ship stop`.
- Report each incident in one or two lines: time, routine, cause, what you did.
