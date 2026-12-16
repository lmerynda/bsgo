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

/// The user (2026-12-16): mine from the lasers' optimal range, about 850 m; past it they were
/// firing from 1.1-1.35 km. Fire from where the ship is up to the optimal range...
pub fn mine_fire_from() -> f64 {
    round_to(MINE_OPTIMAL, 1)
}

/// ... a rock farther out is approached, lasers on at the optimal range...
pub fn mine_fire_on() -> f64 {
    round_to(MINE_OPTIMAL, 1)
}

/// ... and the stop aimed at 85% of it, to end 720-850 m out.
pub fn mine_stop_at() -> f64 {
    round_to(0.85 * MINE_OPTIMAL, 1)
}

#[cfg(test)]
mod tests {
    #[test]
    fn mining_sits_at_the_optimal_range() {
        assert_eq!((super::mine_fire_from(), super::mine_fire_on(), super::mine_stop_at()), (844.4, 844.4, 717.8));
    }
}
