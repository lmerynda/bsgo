//! Factions by marker colour, in one place (`factions.py`).
//!
//! We fly for the Cylons, whom the game draws red: red markers are allies. Blue markers
//! (Colonial players) and yellow markers (NPC enemies) are enemies. The user: "red are allies,
//! cylon race is red and we are cylon. codify that enemies are blue and yellow".
//!
//! Deviation: `FACTION` is a slice of (colour, side) pairs in Python's dict order.

use crate::hud_scale::ScaledFont;
use crate::spectris_vision::{Colour, Marker, colour_markers};
use image::RgbImage;

pub const FACTION: [(Colour, &str); 3] = [(Colour::Red, "ally"), (Colour::Blue, "enemy"), (Colour::Yellow, "enemy")];
pub const ENEMY_COLOURS: [Colour; 2] = [Colour::Blue, Colour::Yellow];

/// Distance labels of every enemy colour outside the HUD panels:
/// [{"x", "y", "distance", "colour"}]. Red (allied) labels are never among them.
pub fn enemy_markers(image: &RgbImage, scale: f64, font: Option<&ScaledFont>) -> Vec<Marker> {
    ENEMY_COLOURS.iter().flat_map(|&colour| colour_markers(image, scale, colour, font)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn red_is_allied_and_blue_and_yellow_are_enemies() {
        let sides: Vec<(&str, &str)> = FACTION.iter().map(|(c, s)| (c.name(), *s)).collect();
        assert_eq!(sides, [("red", "ally"), ("blue", "enemy"), ("yellow", "enemy")]);
        let enemies: Vec<Colour> = FACTION.iter().filter(|(_, s)| *s == "enemy").map(|(c, _)| *c).collect();
        assert_eq!(enemies, ENEMY_COLOURS);
    }
}
