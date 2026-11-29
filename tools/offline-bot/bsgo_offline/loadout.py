"""The ship fits Wingman assumes. Nothing is read at the start of a run: the user sets the ship up
before starting a farm or Auto-mine. The user, 2026-11-29: "we just fire stuff at NPCs below 2,7k
range", "we can just assume that we can do it". If a fit changes, change it here.
"""

# Farms and Auto-fight: rockets of 2805, 2805 and 2750 m (Damage 55, Reload 7.71 s), guns of 2000 m
# (optimal 1320 m).
# The farm fit as Wingman installs it (gear.LOADOUTS, launchers into the diagram's W1-W3): on the
# flight HUD the launchers come up in slots 3, 4 and 6 and the guns in 1, 2, 5, 7 and 8 (live
# 2026-11-29 on the Jormung, read by the ammo under each slot: 2034 missiles, 9259 heavy rounds).
FARM_ROCKET_SLOTS = (3, 4, 6)
FARM_GUN_SLOTS = (1, 2, 5, 7, 8)
FARM_RANGE = 2700.  # NPCs within this are fired at
FARM_ROCKET_DAMAGE, FARM_ROCKET_RELOAD = 55., 7.71

# Auto-mine (Hel as read live on every run 2026-11-24/27): mining lasers in slots 2-7, range 1595 m,
# optimal 844.44 m.
MINE_LASER_SLOTS = (2, 3, 4, 5, 6, 7)
MINE_REACH, MINE_OPTIMAL = 1595., 844.44
# Fire from where the ship is up to 85% of the lasers' reach (less damage past the optimal range,
# but no flight: live in Hatir, a 120 m approach to a rock at 832 m flew into another rock at 30 m/s
# and cost 2640 hull; at 90% of the reach four lasers did not break a rock at 1407 m in 180 s, while
# rocks at 1208-1273 m broke). When a flight is needed, lasers on at 85% of the optimal range and
# the stop aimed at 60% of it.
MINE_FIRE_FROM = round(.85 * MINE_REACH, 1)
MINE_FIRE_ON = round(.85 * MINE_OPTIMAL, 1)
MINE_STOP_AT = round(.6 * MINE_OPTIMAL, 1)
