# FID run (Freighter in Distress)

What a FID run is, from the user's run recorded 2026-11-30 01:10-01:44 (687 frames, one every 3 s,
`F:\projects\experiments\bsgo-screenshots\fid-run-20261130-0110`, contact sheets beside it), and
what Wingman needs to do it.

## What happens

A FID run is a squad going from one **Freighter in Distress** event to the next. The user flew
the Jormung (rockets in slots 1-3, guns in slots 4-8) in a squad of six. Uprzejmy recruited
in Wing chat: "3 spots left on in fid, we're munnin if anyone interested".

Each event goes through these steps:

1. **Squad jump.** The squad leader jumps the squad. Every squad card's power drops to 0 and
   an "FTL Jump Time 00:05" counter shows in the middle of the screen. Then come a loading screen
   and the new sector, which was another Cylon outpost: Muninn, then Hatir, then a third one.
   The user pressed nothing for this. Someone in the squad names the sector in chat
   ("[07:20] Hatir").
2. **Distress signal.** The objective panel (right side, under the quest list) reads
   "FREIGHTER IN DISTRESS — Distress signal detected. Designation: Unknown. Investigate area
   and destroy any Human forces encountered." A green **FREIGHTER IN DISTRESS** marker with
   its distance in metres shows where the freighter is. That was 10,477 m away at Hatir and
   8,108 m at the third outpost.
3. **Protect.** About 2 minutes after arrival the panel changes to "Protect the freighter from
   Human forces until its FTL Drive is fully operational". It shows **Remaining Time** counting
   down from 10:00 and a yellow **Freighter Hull** bar with a percentage. Colonial NPCs (blue
   labels such as Seasoned Viper Mk VII, Seasoned Gungnir, Seasoned Aesir, Seasoned Jotunn and
   Seasoned Rhino) attack the freighter. The squad fights them, and the light Cylon freighter
   and Cylon escorts (red: Enhanced Heavy Raider, Evolved Marauder and others) fight on our
   side. Kills pay Cubits with a squad bonus ("+270 X Cubits (Faction bonus: +14, Squad bonus:
   +112, ...)") plus scrap metal, hull plates, power conduits, electronics and titanium.
4. **Done.** At 00:00 the panel shows "Mission accomplished" and a **BRONZE** medal, and the
   freighter jumps away. Shortly after, the leader starts the next squad jump.

| Event | Sector | Protect phase | Freighter hull |
|---|---|---|---|
| 1 | Muninn | already running at 01:10, done 01:20 | 90% → done |
| 2 | Hatir | 01:23:14 - 01:33:40 (arrived 01:21) | 90% → 87% |
| 3 | third outpost | 01:36:28 - (game closed 01:44 at 02:20 left) | 100% → 72% |

That is one event every ~13-14 minutes, of which 10 minutes are fighting.

## What the user did

- **Fought squad targets** in events 1 and 2. In frame 01:26:36 the selected target is a
  Seasoned Viper Mk VII. Rocket slots 1-3 show the white autofire outline, and the squad
  cards show squadmates' target crosshairs.
- **Flew to the freighter** after arriving at Hatir (speed 59-65) and fought next to it. At
  Muninn the ship mostly sat still (speed 0.0) in the middle of the fight.
- **Event 3: stayed at the outpost**, 8 km from the freighter, with speed 0 and nothing
  selected, until the game closed. Rewards still came in ("+299 X Cubits", "+139 X Cubits").
  That is probably the squad's loot share; it is not yet confirmed.
- **Never jumped by hand.** The squad leader did every jump.

## What Wingman has already

- `npc_fight` (Auto-fight) selects a squadmate's target through the squad-card crosshair and
  keeps guns (G) and rockets (F) on while the target lives. This is the same thing the user did
  during the protect phase.
- `combat_log` records the reward lines, so Cubits are counted per run.
- `auto_repair` is shared by every routine.

## What a FID run routine needs

The data shape is one reading per look:
`FidState(phase: none|distress|protect|done, remaining_s, hull_pct, freighter: (x, y, metres) | None)`.

1. **FID panel reader (vision).** Find the objective panel by its title. Its height changes
   with the quest list: it sits under "Weekly" when that is expanded and higher when it is
   collapsed. Then decide the phase:
   - distress: the text without a hull bar;
   - protect: the yellow hull bar, plus Remaining Time digits;
   - done: "Mission accomplished" and the medal.

   Check it on the 687 recorded frames, whose phases are known from the table above.
2. **Freighter marker reader.** Read the green FREIGHTER IN DISTRESS label, its screen
   position (or the edge arrow when it is off screen) and the distance under it.
3. **fid_run routine:**
   - in distress, or in protect with the freighter over ~2 km away, turn toward the marker,
     fly, and brake at ~1.5 km (ramming a rock costs 2500+ hull, so approaches brake early);
   - in protect, run Auto-fight's squad-target loop and steer back when the freighter drifts
     past ~2.5 km;
   - in done or none, weapons off and wait; the squad jump moves the ship.

   It ends on Stop, ship lost, or no FID panel for N minutes.
4. **Panels:** a "FID run" start in Fight, Today stats (Cubits are already counted), and a
   Live line with phase, remaining time and freighter hull.

Steps 1-2 get built and checked against the recording first, then step 3 in a live FID
session with the squad. Per the "develop only when live-testable" rule, that is one change per
live run.

## Open questions for the user

- Should Wingman fly to the freighter, or fight where the squad jump leaves it? Event 3
  suggests rewards arrive either way.
- Is joining the squad and the squad's own jumps always manual (the leader's call)? This plan
  assumes yes: Wingman never jumps on a FID run.
