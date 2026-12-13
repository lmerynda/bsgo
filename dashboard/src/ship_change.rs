//! Change ship at the sector's outpost: the first leg of the activity switcher (`ship_change.py`).

pub const SHIPS: [&str; 3] = ["Hel", "Jormung", "Nidhogg"];
/// Each ship's hull maximum on the flight HUD (live 2026-11-24): the ship flown now, without docking.
/// The Nidhogg's is not read yet: it is always docked for.
pub const SHIP_HULL: [(&str, i64); 2] = [("Hel", 5005), ("Jormung", 7147)];
