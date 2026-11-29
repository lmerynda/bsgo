# TODO: gear changes (paused 2026-11-29)

State: the Jormung carries the Nidhogg's former weapons (3 'Hounder' launchers, 5 'Crippler' guns)
in flight HUD slots 3, 4, 6 (launchers) and 1, 2, 5, 7, 8 (guns); the Nidhogg is empty. The hold has
the spares (Level 1 Blitzer, the Jormung's own old weapons). Gemino farm ran on this fit: 15 kills.

1. **Launchers to the left side.** Dock, then
   `wingman start gear_change --ship Jormung --ops '[{"clear":{"slots":["W1","W2","W3","W4","W5","W6","W7","W8"],"carry":"add"}},{"fill":{"type":"Missile launchers","slots":["W7","W4","W2"],"carried":true}},{"fill":{"type":"Cannons","slots":["W1","W3","W5","W6","W8"],"carried":true}},{"forget":{}}]'`,
   undock (`wingman start ship_change --undock`), and check the HUD ammo: missiles (2034) in slots 1-3.
   This also checks the inferred diagram-to-HUD map (gear.HUD_SLOTS: W7 -> 1, W8 -> 8).
   Then set `loadout.FARM_ROCKET_SLOTS = (1, 2, 3)` and `FARM_GUN_SLOTS = (4, 5, 6, 7, 8)`.
2. **One full uninterrupted Switch** (`wingman switch gemino_farm` / `hatir_npc_farm`): every part
   has worked on its own after today's fixes (confirm rhythm, carried icons outside the runs folder,
   resume, shop and hangar recognition, COMMAND only when shown); the whole chain not yet in one run.
3. **Farms read slot types themselves** instead of `loadout.FARM_*` (HUD hexagon icons or the ammo
   under each slot; a first icon try separated badly with an asteroid behind the HUD).
4. Not covered yet: non-weapon modules, the LOCKER tab, hold lists longer than 5 rows of a type,
   the Nidhogg's hull maximum (always docked for), buttons 1-5 by UNINSTALL ALL (did nothing visible).
