//! Auto-mine (`mining.py`): the module's constants, its threat error and the geometry it steers by.
//!
//! `run_mining` itself is not ported yet. Everything it calls is in the crate (program::stopped_by,
//! the visible_scan_vision readers, factions, combat_log::rammed, galaxy_map, station, dialogs);
//! its scan passes come from the caller (`pass_runner`, manual_routines' scan_view). What is
//! missing is a way to check a port: Python has no tests of it (the simulated mining tests were
//! removed 2026-11-28; live rocks per hour is the test), and these runs may not drive the game.
//!
//! Deviations: a marker is passed as its numbers (`turn_edge` takes its x, `gap` its x, y and
//! distance) where Python passed the label's dict.

use crate::pyjson::round_int;

pub const RESOURCES: [&str; 3] = ["Tylium", "Water", "Titanium"];
/// Steps after which the ship or camera has moved: a remembered on-screen point no longer holds.
pub const VIEW_MOVES: [&str; 6] = ["turning", "approaching", "roaming", "retreating", "jumping", "dialog_open"];

/// A hostile player near, or the hull falling fast: the ship retreats and the run ends.
/// `marker`: the enemy's label {"x", "y", ...} when one was seen, to turn away from.
/// (Python's `Threat(RuntimeError)`: its kind is "Threat".)
#[derive(Debug, Clone, PartialEq)]
pub struct Threat {
    pub reason: String,
    pub marker: Option<serde_json::Map<String, serde_json::Value>>,
}

impl std::fmt::Display for Threat {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.reason)
    }
}

impl std::error::Error for Threat {}

/// Where a right-click turns the ship away from a marker at `marker_x`, a step at a time: empty
/// sky near the view's edge on the other side (with no marker, the right). A mirror through the
/// view's centre stays in front of the ship: live in Hatir, three retreats that way flew from a
/// platform at 3183 m to 2703 m, then 1416 m, where it fired.
pub fn turn_edge(size: (u32, u32), marker_x: Option<f64>) -> (i64, i64) {
    let (width, height) = (size.0 as f64, size.1 as f64);
    let left = marker_x.is_some_and(|x| x > width / 2.0);
    (round_int(width * if left { 0.22 } else { 0.78 }), round_int(height * 0.37))
}

/// About how far the place `distance` m away toward `point` (image pixels) lies from a marker
/// at `marker` (its label's x, y and distance): the angle between the two from their spacing in
/// an image `view_degrees` wide (a guess, not measured: a narrower view counts places nearer),
/// then the law of cosines.
pub fn gap(size: (u32, u32), point: (f64, f64), distance: f64, marker: (f64, f64, f64), view_degrees: f64) -> f64 {
    let (x, y, far) = marker;
    let angle = view_degrees.to_radians() * (point.0 - x).hypot(point.1 - y) / size.0 as f64;
    (distance * distance + far * far - 2.0 * distance * far * angle.cos()).max(0.0).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turn_edge_is_the_far_side_of_the_view() {
        // Python: (1997, 533) (563, 533) (1997, 533) (2995, 799) (781, 370)
        assert_eq!(turn_edge((2560, 1440), None), (1997, 533));
        assert_eq!(turn_edge((2560, 1440), Some(1281.0)), (563, 533));
        assert_eq!(turn_edge((2560, 1440), Some(1280.0)), (1997, 533), "a marker at the centre turns right");
        assert_eq!(turn_edge((3840, 2160), Some(10.0)), (2995, 799));
        assert_eq!(turn_edge((1001, 999), None), (781, 370));
    }

    #[test]
    fn gap_matches_python() {
        // Python: 2000.0 2731.612737369607 0.0 1036.5464166705335
        assert_eq!(gap((2560, 1440), (1280.0, 720.0), 1000.0, (1280.0, 720.0, 3000.0), 60.0), 2000.0);
        assert_eq!(gap((2560, 1440), (100.0, 720.0), 1000.0, (2400.0, 300.0, 3183.0), 60.0), 2731.612737369607);
        assert_eq!(gap((2560, 1440), (1280.0, 720.0), 3000.0, (1280.0, 720.0, 3000.0), 60.0), 0.0);
        assert_eq!(gap((3840, 2160), (0.0, 0.0), 500.0, (3840.0, 2160.0, 800.5), 90.0), 1036.5464166705335);
    }
}
