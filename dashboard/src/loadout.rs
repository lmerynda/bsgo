//! The ship fits Wingman assumes (`loadout.py`). Nothing is read at the start of a run: the
//! user sets the ship up before starting a farm or Auto-mine. If a fit changes, change it here.

use crate::pyjson::round_to;

/// Farms and Auto-fight: launchers in slots 1-3, guns in 4-8.
pub const FARM_ROCKET_SLOTS: [u8; 3] = [1, 2, 3];
pub const FARM_GUN_SLOTS: [u8; 5] = [4, 5, 6, 7, 8];
/// NPCs within this are fired at: the line rockets reach a Spectris platform at 2861 m (the user, 2026-12-14).
pub const FARM_RANGE: f64 = 3000.0;

/// Auto-mine (Hel): mining lasers in slots 2-7, range 1595 m, optimal 844.44 m.
pub const MINE_LASER_SLOTS: [u8; 6] = [2, 3, 4, 5, 6, 7];
pub const MINE_REACH: f64 = 1595.0;
pub const MINE_OPTIMAL: f64 = 844.44;

/// Fire from where the ship is up to 85% of the lasers' reach.
pub fn mine_fire_from() -> f64 {
    round_to(0.85 * MINE_REACH, 1)
}

/// When a flight is needed, lasers on at 85% of the optimal range.
pub fn mine_fire_on() -> f64 {
    round_to(0.85 * MINE_OPTIMAL, 1)
}

/// ... and the stop aimed at 60% of it.
pub fn mine_stop_at() -> f64 {
    round_to(0.6 * MINE_OPTIMAL, 1)
}

#[cfg(test)]
mod tests {
    #[test]
    fn derived_ranges_match_python() {
        // MINE_FIRE_FROM, MINE_FIRE_ON, MINE_STOP_AT as Python computes them.
        assert_eq!((super::mine_fire_from(), super::mine_fire_on(), super::mine_stop_at()), (1355.8, 717.8, 506.7));
    }
}
