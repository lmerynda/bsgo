"""A scripted look at a game screen: a short list of clicks, keys and hovers, a frame after each.

For mapping screens before a routine is written for them (the user, 2026-11-29: gear changes
while docked, tried first on a low-level weapon from the hold). Each step is one of
  {"click": [x, y]}  (optionally "button": "right"), {"double": [x, y]}, {"hover": [x, y]},
  {"key": "Escape"}, {"wait": seconds}, {"drag": [x, y, to_x, to_y]}
in the game client's own pixels, each optionally with a "label". The run keeps
frames/NN-<label>.png: the start, then one after every step. Nothing is read or decided; a
step is sent only through the guarded dispatcher (stop file, focus). Docked there is no hull,
so the hull gate is off, as for the ship change.
"""
import time
from pathlib import Path

from .program import Program, run_program

KINDS = ("click", "double", "hover", "key", "wait", "drag")
MAX_STEPS = 40


def parse_steps(steps):
    """The steps as given, or ValueError naming the first bad one."""
    if not isinstance(steps, list) or not 0 < len(steps) <= MAX_STEPS:
        raise ValueError("steps")
    parsed = []
    for index, step in enumerate(steps):
        kinds = [kind for kind in KINDS if isinstance(step, dict) and kind in step]
        if len(kinds) != 1:
            raise ValueError(f"step {index}: one of {KINDS}")
        kind, value = kinds[0], step[kinds[0]]
        if kind in ("click", "double", "hover"):
            if not (isinstance(value, list) and len(value) == 2 and all(type(v) is int and v >= 0 for v in value)):
                raise ValueError(f"step {index}: {kind} needs [x, y]")
        elif kind == "drag":
            if not (isinstance(value, list) and len(value) == 4 and all(type(v) is int and v >= 0 for v in value)):
                raise ValueError(f"step {index}: drag needs [x, y, to_x, to_y]")
        elif kind == "key":
            if not isinstance(value, str) or not value:
                raise ValueError(f"step {index}: key")
        elif type(value) not in (int, float) or not 0 <= value <= 30:
            raise ValueError(f"step {index}: wait 0-30 s")
        button = step.get("button", "left")
        if button not in ("left", "right"):
            raise ValueError(f"step {index}: button")
        label = str(step.get("label") or kind)[:40]
        parsed.append({"kind": kind, "value": value, "button": button,
                       "label": "".join(c if c.isalnum() or c in "-_" else "-" for c in label)})
    return parsed


class UiProbe(Program):
    name = "ui_probe"
    initial = "run"
    hud_watch = False  # docked: no flight HUD

    def __init__(self, steps, *, settle=1.2):
        super().__init__()
        self.steps, self.settle = parse_steps(steps), settle
        self.folder = None
        self.shots = 0
        self.result.update(frames=[])

    def keep(self, ship, label):
        image = ship.capture()
        if image is None or self.folder is None:
            return
        name = f"{self.shots:02d}-{label}.png"
        image.save(self.folder / name)
        self.shots += 1
        self.result["frames"].append(name)

    def state_run(self, ship):
        self.keep(ship, "start")
        for index, step in enumerate(self.steps):
            kind, value = step["kind"], step["value"]
            if kind == "click":
                ship.click(*value, "probe_click", button=step["button"])
            elif kind == "double":
                ship.click(*value, "probe_double")
                time.sleep(.12)
                ship.click(*value, "probe_double")
            elif kind == "drag":
                ship.drag(*value, "probe_drag")
            elif kind == "hover":
                ship.hover(*value, reason="probe_hover")
            elif kind == "key":
                ship.press(value, reason="probe_key")
            else:
                time.sleep(value)
            self.decide("step", index=index, action=kind, value=value)
            time.sleep(self.settle)
            self.keep(ship, step["label"])
        self.result.update(state="recorded", reason="probed")
        return None


def run_ui_probe(output, steps, **kwargs):
    program = UiProbe(steps)
    program.folder = Path(output) / "frames"
    program.folder.mkdir(parents=True, exist_ok=True)
    return run_program(program, output, guard=lambda record: True, **kwargs)
