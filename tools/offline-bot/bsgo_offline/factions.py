"""Factions by marker colour, in one place.

We fly for the Cylons, whom the game draws red: red markers are allies. Blue markers
(Colonial players) and yellow markers (NPC enemies) are enemies. The user: "red are allies,
cylon race is red and we are cylon. codify that enemies are blue and yellow".
"""
from .spectris_vision import colour_markers

FACTION = {"red": "ally", "blue": "enemy", "yellow": "enemy"}
ENEMY_COLOURS = tuple(colour for colour, side in FACTION.items() if side == "enemy")


def enemy_markers(image, scale, font=None):
    """Distance labels of every enemy colour outside the HUD panels:
    [{"x", "y", "distance", "colour"}]. Red (allied) labels are never among them."""
    return [marker for colour in ENEMY_COLOURS for marker in colour_markers(image, scale, colour, font)]
