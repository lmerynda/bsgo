"""The galaxy map (N): where a beacon jump starts.

The user resets a mined-out field by jumping to the sector's beacon from the galaxy map
(N, or the globe icon beside the radar): every asteroid goes back to unscanned. The map
covers the middle of the screen with its red "Cygnus Nebula: Veil Sector" panel; in flight
that middle is dark space and HUD. Measured: 0.73-0.75 of the middle half's pixels red with
the map open (4K and a 2075 x 1460 window), under 0.1 on 30 flight captures.

The jump itself (the current sector's card, its Beacon row) is not built yet: Auto-mine
opens the map when a field runs dry and keeps a picture of it to measure that from.
"""
import numpy as np

MAP_RED = .4


def red_share(image):
    """The share of the middle half of `image` that is the map's red."""
    width, height = image.size
    rgb = np.asarray(image.convert("RGB").crop((width // 4, height // 4, 3 * width // 4, 3 * height // 4)),
                     dtype=np.int16)
    red = (rgb[..., 0] > 150) & (rgb[..., 0] > rgb[..., 1] + 50) & (rgb[..., 0] > rgb[..., 2] + 50)
    return float(red.mean())


def map_shown(image):
    return image is not None and red_share(image) >= MAP_RED
