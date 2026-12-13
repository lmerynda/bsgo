"""Python oracle for `mining.run_mining`: scripted scenes run through Python's Auto-mine, recorded as
call tapes the Rust port replays (dashboard/tests/mining_parity.rs).

Python has no run_mining tests (live rocks per hour is its test), so the port is proven a translation:
each scenario drives the real `run_mining` through fakes at its outer edge only (the clock, the
snapshot and frame sources, every image reader, the reward log, the scan pass, the focus check,
the panel's resource toggles and a synchronous dispatcher), while a small scene reacts to the keys
and clicks the dispatcher delivers. Every call across that edge is taped in order with its
arguments and its answer; the Rust run gets the answers back and must make the same calls in the
same order, send the same inputs at the same virtual times, log the same decisions and states and
return the same result. Frames are blank images whose first pixel holds their number.

Run: python dashboard/parity/mining.py  (writes dashboard/tests/goldens/mining/<scenario>.json and
prints the branch coverage of mining.py)
"""
import copy
import dis
import json
import shutil
import sys
import tempfile
import threading
import types
from pathlib import Path

from PIL import Image

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tools" / "offline-bot"))
from bsgo_offline import event_log, mining  # noqa: E402
from bsgo_offline.native_input import DeliveryRecord  # noqa: E402

OUT = ROOT / "dashboard" / "tests" / "goldens" / "mining"
SIZE = (2560, 1440)
EPOCH = 1_800_000_000.0
FRAME_COST = .125  # a capture takes time: the mining loop's only clock while it reads slots
START = 1000.0
LASERS = (2, 3, 4, 5, 6, 7)


class Clock:
    def __init__(self):
        self.now = START

    def monotonic(self):
        return self.now

    def time(self):
        return EPOCH + self.now

    def sleep(self, seconds):
        self.now += seconds


def fid(image):
    if image is None:
        return None
    r, g, b = image.getpixel((0, 0))
    return r << 16 | g << 8 | b


def within(windows, t):
    return any(a <= t < b for a, b in windows)


class Scene:
    """The game as Auto-mine sees it: a ship in a field of rocks, views to turn through, spots to move
    to. Inputs change it (Scene.deliver); time moves it (Scene.advance)."""

    def __init__(self, clock, cfg, scratch):
        self.clock, self.cfg, self.scratch = clock, cfg, scratch
        self.tape, self.snapshots, self.snapshot_index = [], [], {}
        self.inputs = []
        self.hull = float(cfg.get("hull", 5000))
        self.hull_max = cfg.get("hull_max", 5000)
        self.speed = float(cfg.get("speed", 0))
        self.throttle = "up" if self.speed else "idle"
        self.rocks = {rock["id"]: {"hp": 3000, "alive": True, "scanned": True, "reach": list(LASERS), "pays": rock.get("resource"),
                                   "amount": 1000, "marker": "read", "dps_scale": 1.0, **rock}
                      for spot in cfg["spots"] for view in spot["views"] for rock in view.get("rocks", ())}
        self.spot, self.view = 0, 0
        self.selected = cfg.get("selected")
        self.heading, self.roamed, self.turning = None, 0., None
        self.g_on, self.lasers = False, {}
        self.map_open, self.card_open = cfg.get("map_open", False), False
        self.jump_at, self.docked_at = None, cfg.get("docked_at")
        self.turned_away = 0
        self.lines = []  # (visible from, amount, item)
        self.frames = {}
        self.last = clock.now
        self.passes = {}
        self.events = list(cfg.get("hull_events", ()))
        self.rammed_until = -1.
        self.canceled = False
        self.headings = {}
        self.view_fp = {}

    # The tape.
    def call(self, name, args, result):
        self.tape.append([name, args, result])
        if not self.canceled and self.cfg.get("cancel_at") is not None and self.clock.now >= self.cfg["cancel_at"]:
            self.canceled = True
            (self.scratch / "cancel.txt").write_text("stopped by the test")
            self.tape.append(["cancel"])
        return result

    def views(self):
        return self.cfg["spots"][self.spot]["views"]

    def view_cfg(self):
        return self.views()[self.view]

    def visible(self):
        return [self.rocks[rock["id"]] for rock in self.view_cfg().get("rocks", ()) if self.rocks[rock["id"]]["alive"]]

    def at(self, point):
        for rock in self.visible():
            if abs(rock["point"][0] - point[0]) <= 40 and abs(rock["point"][1] - point[1]) <= 40:
                return rock["id"]
        return None

    # Time.
    def advance(self):
        now = self.clock.now
        dt = now - self.last
        if dt <= 0:
            return
        self.last = now
        for event in [e for e in self.events if e["at"] <= now]:
            self.events.remove(event)
            if "hull" in event:
                self.hull = float(event["hull"])
            if event.get("ram"):
                self.rammed_until = now + 2.
            if event.get("deselect"):
                self.selected = None
        if self.hull < self.hull_max and not self.docked():
            self.hull = min(self.hull_max, self.hull + self.cfg.get("regen", 20.) * dt)
        top = self.cfg.get("top_speed", 30.)
        self.speed = min(top, self.speed + 3. * dt) if self.throttle == "up" else max(0., self.speed - 3. * dt)
        travelled = self.speed * dt
        if self.heading and self.heading[0] == "rock" and self.heading[1] in self.rocks:
            rock = self.rocks[self.heading[1]]
            if rock.get("away"):
                rock["distance"] += travelled
            elif not rock.get("still"):
                rock["distance"] = max(60., rock["distance"] - travelled)
        elif self.heading and self.heading[0] == "roam":
            self.roamed += travelled
            if self.roamed >= 300 and self.speed == 0:
                self.move_to(self.heading[1])
        for slot, rid in list(self.lasers.items()):
            rock = self.rocks[rid]
            if rock["alive"] and rock["distance"] <= 1595:
                rock["hp"] -= self.cfg.get("laser_dps", 120.) * rock["dps_scale"] * dt
        if self.g_on and self.selected in self.rocks and self.rocks[self.selected]["distance"] <= 1000:
            self.rocks[self.selected]["hp"] -= self.cfg.get("g_dps", 300.) * self.rocks[self.selected]["dps_scale"] * dt
        for rock in self.rocks.values():
            if rock["alive"] and rock["hp"] <= 0:
                rock["alive"] = False
                self.lasers = {slot: rid for slot, rid in self.lasers.items() if rid != rock["id"]}
                if self.selected == rock["id"]:
                    self.selected = None
                if rock["pays"] != "nothing":
                    self.lines.append((now + .5, rock["amount"], rock["pays"]))
        if self.jump_at is not None and now >= self.jump_at:
            self.jump_at = None
            self.move_to(self.cfg.get("jump_spot", self.spot))
        if self.turning and now >= self.turning[1]:
            self.view = self.turning[0]
            self.turning = None

    def move_to(self, spot):
        self.spot, self.view, self.heading, self.roamed = spot, 0, None, 0.
        self.selected = None

    def docked(self):
        return self.docked_at is not None and self.clock.now >= self.docked_at

    def speed_reading(self):
        if within(self.cfg.get("speed_unread", ()), self.clock.now):
            return None
        return 0 if self.speed == 0 else round(self.speed, 1)

    def marker(self, rock):
        mode = rock["marker"]
        if not rock["scanned"] or mode == "none":
            return None
        if mode == "flicker" and int(self.clock.now * 2) % 2 == 0:
            return None
        return rock.get("reads_as", rock["resource"])

    # Readings.
    def snapshot(self):
        self.advance()
        now = self.clock.now
        if within(self.cfg.get("blind", ()), now):
            return self.call("observe", [], None)
        fields = {}
        if not self.docked():
            if not within(self.cfg.get("hull_unread", ()), now):
                fields["hull_current"] = int(self.hull)
                fields["hull_max"] = self.hull_max
            speed = self.speed_reading()
            if speed is not None:
                fields["speed"] = speed
            fields["hud_scale"] = {"scale": 1.0}
            rock = self.rocks.get(self.selected)
            if rock and rock["alive"]:
                fields.update(asteroid_selected=True, target_identity="rock-" + rock["id"],
                              target_current_hp=max(0, int(rock["hp"])), selected_scan_resource=self.marker(rock),
                              selected_marker_scan_state="scanned" if rock["scanned"] else "unscanned",
                              selection_track_id=1)
                if not within(self.cfg.get("distance_unread", ()), now):
                    fields["distance"] = int(round(rock["distance"]))
            elif self.selected == "station":
                fields.update(asteroid_selected=False, distance=4200)
            else:
                fields["asteroid_selected"] = False
        key = json.dumps(fields, sort_keys=True)
        if key not in self.snapshot_index:
            self.snapshot_index[key] = len(self.snapshots)
            self.snapshots.append(fields)
        self.call("observe", [], [now, self.snapshot_index[key]])
        snapshot = types.SimpleNamespace(acquired_at=now, healthy=True, fields={
            name: types.SimpleNamespace(value=value, valid=True, observed_at=now) for name, value in fields.items()})
        return snapshot

    def observe(self):
        return self.snapshot()

    def fingerprint(self):
        if self.turning:
            started = self.turning[1] - 1.
            if self.clock.now >= started + .5:
                return f"moving-{len(self.frames)}"
        key = (self.spot, self.view if not self.view_cfg().get("stuck") else self.view)
        return f"view-{key[0]}-{key[1]}"

    def frame(self):
        self.clock.now += FRAME_COST
        self.advance()
        now = self.clock.now
        if within(self.cfg.get("frame_fail", ()), now):
            self.call("frame", [], {"raise": "RuntimeError: capture_failed"})
            raise RuntimeError("capture_failed")
        number = len(self.frames) + 1
        image = Image.new("RGB", SIZE)
        image.putpixel((0, 0), (number >> 16 & 255, number >> 8 & 255, number & 255))
        view = self.view_cfg()
        selected = self.rocks.get(self.selected)
        self.frames[number] = {
            "t": now, "map": self.map_open, "card": self.card_open, "docked": self.docked(),
            "dialog": within(self.cfg.get("dialog", ()), now), "rammed": now < self.rammed_until,
            "fingerprint": self.fingerprint(), "bright": view.get("bright", False) and not self.turning,
            "rocks": [dict(rock) for rock in self.visible() if rock["scanned"]],
            "selected": dict(selected) if selected and selected["alive"] else None,
            "lasers": dict(self.lasers), "view": view, "spot": self.spot,
            "enemies": [{**e, "distance": int(e["distance"] - e.get("closing", 0) * (now - e["from"]))}
                        for e in self.cfg.get("enemies", ())
                        if e["from"] <= now < e.get("to", 1e12) and self.turned_away < e.get("turns", 99)
                        and e.get("spot", self.spot) == self.spot],
        }
        self.call("frame", [], number)
        return image

    # Inputs.
    def deliver(self, record, outcome):
        self.inputs.append([record.kind, record.key, record.x, record.y, record.button, record.reason, outcome, self.clock.now])
        if outcome != "injected" or record.kind == "key_up":
            return
        self.advance()
        now = self.clock.now
        if record.kind == "key_down":
            key = record.key
            if key == "PageUp":
                self.throttle = "up"
            elif key == "PageDown":
                self.throttle = "idle"
            elif key == "G":
                self.g_on = not self.g_on
            elif key == "C":
                self.selected = None
            elif key == "N":
                if self.map_open and not self.cfg.get("map_sticks"):
                    self.map_open = self.card_open = False
                elif not self.map_open and self.cfg.get("map", True):
                    self.map_open = True
            elif key == "Escape" and not self.cfg.get("escape_fails"):
                self.map_open = self.card_open = False
            elif key.isdigit():
                slot = int(key)
                rock = self.rocks.get(self.selected)
                if slot in self.lasers:
                    del self.lasers[slot]
                elif rock and rock["alive"] and slot in rock["reach"]:
                    self.lasers[slot] = rock["id"]
            return
        point, reason = (record.x, record.y), record.reason
        if reason in ("mining_select", "mining_reselect", "mining_transit_select"):
            hit = self.at(point)
            if hit is None and self.cfg.get("miss_selects_station"):
                hit = "station"
            self.selected = hit
        elif reason == "mining_face":
            hit = self.at(point)
            if hit:
                self.heading = ("rock", hit)
            if self.cfg.get("face_drops"):
                self.selected = None
        elif reason == "mining_turn":
            if self.cfg.get("turn_moves"):
                self.speed = 4.
            if not self.view_cfg().get("stuck"):
                self.turning = ((self.view + 1) % len(self.views()), now + 1.)
            self.heading = None
        elif reason == "mining_retreat_turn":
            self.turned_away += 1
            self.heading = None
        elif reason == "mining_roam_heading":
            self.heading = ("roam", self.view_cfg().get("roam_to", (self.spot + 1) % len(self.cfg["spots"])))
            self.roamed = 0.
        elif reason == "galaxy_own_sector":
            self.card_open = self.map_open and self.cfg.get("card", True)
            if self.cfg.get("click_closes_map"):
                self.map_open = False
        elif reason == "galaxy_jump_beacon":
            self.jump_at = now + 10.

    # Readers.
    def frame_of(self, image):
        return self.frames[fid(image)]

    def install(self):
        scene = self

        def reader(name, args, result):
            return scene.call(name, args, result)

        def read_sector(image, font=None):
            if image is None:
                raise AttributeError("no image")
            sector = scene.cfg.get("sector", "HATIR")
            if sector == "raise":
                reader("read_sector", [fid(image)], {"raise": "RuntimeError: unreadable"})
                raise RuntimeError("unreadable")
            return reader("read_sector", [fid(image)], sector)

        def read_selected_marker(image, *, selected_asteroid_verified=False, hud_scale=None):
            if image is None:
                raise AttributeError("no image")
            rock = scene.frame_of(image)["selected"]
            box = None
            if rock and not rock.get("no_box"):
                x, y = rock["point"]
                box = [x - 21, y - 21, x + 22, y + 22]
            reader("read_selected_marker", [fid(image), hud_scale], box)
            return (tuple(box) if box else None), None, "fake"

        def enemy_markers(image, scale, font=None):
            frame = scene.frame_of(image)
            return reader("enemy_markers", [fid(image), scale],
                          [{"x": e["x"], "y": e["y"], "distance": e["distance"], "colour": e["colour"]} for e in frame["enemies"]])

        def rammed(image, scale=None):
            return reader("rammed", [fid(image), scale], scene.frame_of(image)["rammed"])

        def dialog_shown(image, scale=None):
            return reader("dialog_shown", [fid(image), scale], scene.frame_of(image)["dialog"])

        def map_shown(image):
            return reader("map_shown", [fid(image)], bool(image is not None and scene.frame_of(image)["map"]))

        def sector_point(image, sector):
            found = image is not None and scene.frame_of(image)["map"] and scene.cfg.get("sector_point", True)
            return reader("sector_point", [fid(image), sector], [1200, 700] if found else None)

        def card_shown(image, point, scale):
            shown = image is not None and point is not None and bool(scale) and scene.frame_of(image)["card"]
            return reader("card_shown", [fid(image), list(point) if point else None, scale], shown)

        def beacon_point(image, point, scale):
            row = scene.cfg.get("beacon_row", True)
            return reader("beacon_point", [fid(image), list(point) if point else None, scale],
                          [point[0] + 180, point[1] + 96] if row else None)

        def docked(image, scale=None):
            return reader("docked", [fid(image)], bool(image is not None and scene.frame_of(image)["docked"]))

        def scanned_rocks(image, resources=None, *, minimum_area=60):
            frame = scene.frame_of(image)
            rows = [{"x": r["point"][0], "y": r["point"][1], "box": [r["point"][0] - 20, r["point"][1] - 20, 40, 40],
                     "area": r.get("area", 400), "resource": r.get("tint", r["resource"])}
                    for r in frame["rocks"] if r.get("tint", r["resource"]) in resources and not r.get("no_tint")]
            rows.sort(key=lambda row: -row["area"])
            return reader("scanned_rocks", [fid(image), list(resources)], rows)

        def dense_heading(image, *, radius=350, minimum=3, choose=None, straight=False):
            frame = scene.frame_of(image)
            key = (frame["spot"], id(frame["view"]))
            options = frame["view"].get("headings", ())
            index = scene.headings.get(key, 0)
            scene.headings[key] = index + 1
            heading = options[index] if index < len(options) else (options[-1] if options else None)
            return reader("dense_heading", [fid(image)], heading)

        def point_reader(name, key):
            def read(image):
                return reader(name, [fid(image)], scene.frame_of(image)["view"].get(key, {"x": 2400, "y": 520}))
            return read

        def pitch_point(image, up=True):
            point = scene.frame_of(image)["view"].get("pitch", {"x": 1280, "y": 140 if up else 1300})
            return reader("pitch_point", [fid(image), up], point)

        def view_fingerprint(image):
            return reader("view_fingerprint", [fid(image)], None if image is None else scene.frame_of(image)["fingerprint"])

        def same_view(first, current):
            return reader("same_view", [first, current], isinstance(first, str) and first == current)

        def too_bright(image):
            return reader("too_bright", [fid(image)], scene.frame_of(image)["bright"])

        def view_brightness(image):
            return reader("view_brightness", [fid(image)], 180 if scene.frame_of(image)["bright"] else 40)

        def card_brightness(image):
            return reader("card_brightness", [fid(image)], 150 if scene.frame_of(image)["bright"] else 30)

        patches = {
            "time": types.SimpleNamespace(monotonic=scene.clock.monotonic, time=scene.clock.time, sleep=scene.clock.sleep),
            "read_sector": read_sector, "read_selected_marker": read_selected_marker, "enemy_markers": enemy_markers,
            "rammed": rammed, "dialog_shown": dialog_shown, "map_shown": map_shown, "sector_point": sector_point,
            "card_shown": card_shown, "beacon_point": beacon_point, "station": types.SimpleNamespace(docked=docked),
            "scanned_rocks": scanned_rocks, "dense_heading": dense_heading, "turn_point": point_reader("turn_point", "turn"),
            "darkest_turn_point": point_reader("darkest_turn_point", "dark"), "pitch_point": pitch_point,
            "view_fingerprint": view_fingerprint, "same_view": same_view, "too_bright": too_bright,
            "view_brightness": view_brightness, "card_brightness": card_brightness,
            "RewardLog": lambda directory: Rewards(scene),
        }
        saved = {name: getattr(mining, name) for name in patches}
        for name, value in patches.items():
            setattr(mining, name, value)
        return saved

    def read_slots(self, image, scale):
        frame = self.frame_of(image)
        rock = frame["selected"]
        states = {}
        for slot in range(1, 9):
            active = slot in frame["lasers"]
            reach = bool(rock) and slot in rock["reach"]
            states[slot] = {"active": active, "in_arc": reach, "reach": reach}
        self.call("read_slots", [fid(image), scale], {str(k): [v["active"], v["in_arc"], v["reach"]] for k, v in states.items()})
        return states

    def focused(self):
        return self.call("focused", [], not within(self.cfg.get("unfocused", ()), self.clock.now))

    def resources_now(self):
        names = None
        for at, value in self.cfg.get("resources_now", ()):
            if at <= self.clock.now:
                names = value
        if names == "raise":
            self.call("resources_now", [], {"raise": "RuntimeError: panel"})
            raise RuntimeError("panel")
        return self.call("resources_now", [], names)

    def pass_runner(self, directory, *, colour_within, skip, scan_within, stop_when, on_image):
        entry = self.call("pass", [Path(directory).name, colour_within, [list(p) for p in skip], scan_within], None)
        index = len(self.tape) - 1
        self.advance()
        key = (self.spot, self.view)
        script = self.view_cfg().get("passes", [{}])
        done = self.passes.get(key, 0)
        self.passes[key] = done + 1
        step = copy.deepcopy(script[min(done, len(script) - 1)])
        rows, stops = [], []
        for row in step.get("rows", ()):
            if "rock" in row:
                rock = self.rocks[row["rock"]]
                if not rock["alive"]:
                    continue
                rock["scanned"] = True
                row = {"status": row.get("status", "scan_color_observed"), "point": list(rock["point"]),
                       "resource": rock["resource"], "distance": int(round(rock["distance"])), **{k: v for k, v in row.items() if k not in ("rock",)}}
            rows.append(row)
            stop = bool(stop_when(row))
            stops.append([row, stop])
            if stop:
                if row.get("point") and self.at(row["point"]):
                    self.selected = self.at(row["point"])
                break
        on_image(None, self.clock.now)
        self.clock.sleep(step.get("seconds", 6.))
        outcome = {"state": "recorded", "reason": step.get("reason", "pass_complete"), "visible_scan": {"rows": rows}}
        self.tape[index][2] = {"outcome": outcome, "stops": stops, "seconds": step.get("seconds", 6.)}
        return outcome


class Rewards:
    """The reward log at the run's edge: what the run hands it and what it answers."""

    def __init__(self, scene):
        self.scene, self.pending, self.unclaimed, self.read_to = scene, False, [], -1.

    def tapped(self, frame):
        if frame is None:
            return None

        def tap():
            taken = self.scene.clock.monotonic()
            image = frame()
            self.offer(image, taken)
            return image
        return tap

    def absorb(self, image):
        if image is None:
            return
        t = self.scene.frame_of(image)["t"]
        for line in self.scene.lines:
            if self.read_to < line[0] <= t:
                self.unclaimed.append({"amount": line[1], "item": line[2]})
        self.read_to = max(self.read_to, t)

    def offer(self, image, taken):
        self.scene.call("offer", [fid(image), taken], None)
        self.absorb(image)

    def see(self, image, taken=None):
        self.scene.call("see", [fid(image)], None)
        self.absorb(image)

    def claim(self, item, within=120.):
        line = None
        for candidate in self.unclaimed:
            if candidate["item"] in (item, None):
                line = candidate
                break
        if line is None and self.unclaimed:
            line = self.unclaimed[0]
        if line is not None:
            self.unclaimed.remove(line)
        return self.scene.call("claim", [item], line)

    def switch(self, capture, click, settle=.5):
        try:
            image = capture()
        except Exception as exc:
            self.scene.call("switch", [{"raise": f"{type(exc).__name__}: {exc}"}], {"click": None, "pending": False})
            return
        tab = self.scene.cfg.get("tab", "combat_log")
        answer = {"click": [700, 1390] if tab == "other" else None, "pending": tab == "unread"}
        self.scene.call("switch", [fid(image)], answer)
        self.pending, self.click = answer["pending"], click
        if answer["click"]:
            # As RewardLog.switch: the click, then (settled) a second capture of the tab row.
            try:
                click(*answer["click"])
                image = capture()
            except Exception as exc:
                self.scene.call("switched", [{"raise": f"{type(exc).__name__}: {exc}"}], None)
                return
            self.scene.call("switched", [fid(image)], None)

    def ensure(self, capture):
        if not self.pending:
            return
        try:
            image = capture()
        except Exception as exc:
            self.scene.call("ensure", [{"raise": f"{type(exc).__name__}: {exc}"}], {"click": None, "pending": True})
            return
        reads = self.scene.clock.now >= self.scene.cfg.get("tab_reads_at", 1e12)
        answer = {"click": [700, 1390] if reads else None, "pending": not reads}
        self.scene.call("ensure", [fid(image)], answer)
        self.pending = answer["pending"]
        if answer["click"]:
            try:
                self.click(*answer["click"])
            except Exception as exc:
                self.scene.call("ensure_click", [{"raise": f"{type(exc).__name__}: {exc}"}], None)

    def summary(self, frame=None):
        image = None
        if frame is not None:
            try:
                image = frame()
            except Exception as exc:
                return self.scene.call("summary", [{"raise": f"{type(exc).__name__}: {exc}"}],
                                       {"totals": {}, "lines": 0, "note": "no_last_look"})
        return self.scene.call("summary", [fid(image)], {"totals": {}, "lines": len(self.scene.lines), "tab_at_start": "combat_log"})


class Dispatcher:
    """Delivers what the run's gate allows, on the run's own thread (the status sampler only reads)."""

    def __init__(self, scene, backend):
        self.scene, self.backend = scene, backend
        self.thread = threading.get_ident()
        self.held, self.records = set(), []

    def start(self):
        pass

    def stop(self, timeout):
        if self.scene.cfg.get("stop_raises"):
            raise RuntimeError("dispatcher_stop_failed")
        return True

    @property
    def error(self):
        at = self.scene.cfg.get("dispatcher_error_at")
        return "receiver_failed" if at is not None and self.scene.clock.now >= at else None

    def deliveries(self):
        if threading.get_ident() == self.thread:
            while True:
                request = self.backend.get_action(timeout=0)
                if request is None:
                    break
                permitted = request.kind == "key_up" and request.key in self.held
                permitted = permitted or self.backend.delivery_allowed(request)
                outcome = "injected" if permitted else "skipped_dependency"
                if permitted and request.kind == "key_down":
                    self.held.add(request.key)
                elif permitted and request.kind == "key_up":
                    self.held.discard(request.key)
                self.records.append(DeliveryRecord(request.sequence, self.scene.clock.now, request.kind, outcome,
                                                   1, 1 if permitted else 0, 0))
                self.backend.report_delivery(request, outcome)
                self.scene.deliver(request, outcome)
        return tuple(self.records)


def run(name, cfg):
    scratch = Path(tempfile.mkdtemp(prefix="mining-parity-"))
    clock = Clock()
    scene = Scene(clock, cfg, scratch)
    saved = scene.install()
    events = scratch / "events.jsonl"
    event_log.start(events)
    options = dict(cfg.get("options", {}))
    for key in ("laser_slots",):
        if key in options:
            options[key] = tuple(options[key])
    try:
        result = mining.run_mining(
            scratch / "out", resources=cfg.get("resources", ("Tylium", "Water", "Titanium")),
            dispatcher_factory=lambda backend, journal: Dispatcher(scene, backend),
            resources_now=scene.resources_now if "resources_now" in cfg else None,
            observe=scene.observe, frame=scene.frame, pass_runner=scene.pass_runner,
            configuration={"scenario": name}, profile="2560x1440", frame_size=SIZE,
            cancel_file=scratch / "cancel.txt", focused=scene.focused if cfg.get("focus", True) else None,
            choose=lambda clusters: clusters[0], read_slots=scene.read_slots, **options)
    except Exception as exc:  # what run_mining raised is the result to match
        result = {"raise": f"{type(exc).__name__}: {exc}", "run_id": None, "complete_diagnostics": None}
    finally:
        event_log.stop()
        for key, value in saved.items():
            setattr(mining, key, value)
    timeline_file = scratch / "out" / "mining" / "timeline.jsonl"
    timeline = [json.loads(line) for line in timeline_file.read_text(encoding="utf-8").splitlines()] \
        if timeline_file.exists() else []
    rows = []
    for line in (events.read_text(encoding="utf-8").splitlines() if events.exists() else ()):
        row = json.loads(line)
        detail = row["detail"]
        detail.pop("traceback", None)
        rows.append([row["source"], row["kind"], detail])
    result.pop("run_id")
    result.pop("complete_diagnostics")
    shutil.rmtree(scratch, ignore_errors=True)
    return {"scenario": name, "config": cfg, "snapshots": scene.snapshots, "tape": scene.tape, "inputs": scene.inputs,
            "timeline": timeline, "events": rows, "result": result}


# Scenarios ------------------------------------------------------------------------------------

PRODUCTION = {"fire_from": 1355.8, "fire_on": 717.8, "stop_at": 506.7, "laser_slots": list(LASERS), "brake_at": 1000.,
              "cruise_speed": 15.}


def rock(rid, resource, distance, point, **extra):
    return {"id": rid, "resource": resource, "distance": float(distance), "point": list(point), **extra}


SCENARIOS = {
    # Production settings: three rocks in reach, lasers split by their arcs, one misread, one unpaid,
    # a scan while mining finds a fourth; then an empty view, turns all around and a cancel.
    "lasers_volley": {
        "options": {**PRODUCTION, "scan_every": 6.},
        "spots": [{"views": [
            {"rocks": [rock("a", "Water", 900, (1000, 600), reach=[2, 3], hp=1500, amount=2834),
                       rock("b", "Tylium", 1100, (1400, 700), reach=[4, 5], hp=2400, pays="Water", amount=1526),
                       rock("c", "Titanium", 1250, (1700, 500), reach=[6], hp=900, pays="nothing"),
                       rock("d", "Water", 1000, (600, 900), reach=[7, 2], hp=1200, scanned=False, amount=777)],
             "passes": [{"rows": [{"rock": "d"}]}, {"rows": []}]},
            {"passes": [{"rows": []}]},
            {"passes": [{"rows": []}]},
        ]}],
        "cancel_at": 1400.,
    },
    # G mode (no laser slots): an approach at full throttle, G on at fire_on while moving, a kill read off
    # the log; a rock whose HP does not fall; one that flickers its marker; the target limit.
    # Validation: the ranges out of order end before anything runs.
    "bad_ranges": {"options": {"fire_on": 1300.}, "spots": [{"views": [{}]}]},
    "g_mode_approach": {
        "options": {"targets": 3},
        "spots": [{"views": [
            {"rocks": [rock("far", "Tylium", 1800, (1300, 650), hp=900, amount=4100),
                       rock("rock", "Water", 800, (900, 500), hp=500, dps_scale=0., marker="flicker"),
                       rock("near", "Titanium", 700, (1800, 800), hp=600, pays="Tylium", amount=900)]}]}],
    },
    # A moving ship at the start brakes; the galaxy map left open closes first; the chat on another
    # tab is switched to the log, which reads only later; the panel's toggles change mid-run.
    "start_states": {
        "speed": 12, "map_open": True, "tab": "other", "tab_reads_at": 1030.,
        "resources_now": [[0, ["Water", "Tylium"]], [1020, "raise"], [1025, ["Water"]]],
        "options": {"targets": 2},
        "spots": [{"views": [
            {"rocks": [rock("w1", "Water", 900, (1000, 600), hp=600),
                       rock("t1", "Tylium", 950, (1500, 600), hp=600),
                       rock("w2", "Water", 1000, (800, 900), hp=700)]}]}],
    },
    # The chat's tab row does not read at the start: the log clicks its tab once it reads.
    "tab_unread": {
        "tab": "unread", "tab_reads_at": 1015., "options": {"targets": 2},
        "spots": [{"views": [
            {"rocks": [rock("w1", "Water", 900, (1000, 600), hp=1200),
                       rock("w2", "Water", 1000, (800, 900), hp=700)]}]}],
    },
    # The speed does not read at the start (one PageDown); the game loses the focus for a while;
    # captures fail for a few seconds; a dialog opens and goes during a pass.
    "focus_and_capture": {
        "speed_unread": [[1000, 1001]], "unfocused": [[1003, 1009]], "frame_fail": [[1012, 1014]],
        "dialog": [[1016, 1022]], "options": {"targets": 1},
        "spots": [{"views": [
            {"rocks": [rock("w", "Water", 900, (1000, 600), hp=500, scanned=False)],
             "passes": [{"reason": "game window not foreground", "seconds": 2.},
                        {"reason": "dialog_open", "seconds": 1.},
                        {"reason": "view_changed_restart_scan", "seconds": 1.},
                        {"rows": [{"rock": "w"}]}]}]}],
    },
    # G mode: an approach that flies away (re-aims, not closing), a rock that does not break, a rock
    # whose marker reads another resource, one past the pick range, one lost mid-approach.
    "g_mode_misses": {
        "options": {"targets": 6, "max_reaims": 1, "stall_seconds": 6.},
        "spots": [{"views": [
            {"rocks": [rock("away", "Water", 1500, (900, 500), away=True),
                       rock("stuck", "Tylium", 800, (1300, 500), dps_scale=0.),
                       rock("other", "Water", 700, (1600, 600), reads_as="Cobalt"),
                       rock("far", "Titanium", 2600, (1900, 700)),
                       rock("ok", "Titanium", 900, (700, 900), hp=400)]}]}],
    },
    # Cruise speed on an approach; the hull below full holds the flight; a ram on the way.
    "cruise_approach": {
        "hull": 4700, "regen": 50., "hull_events": [{"at": 1030, "hull": 4300, "ram": True}],
        "options": {**PRODUCTION, "targets": 2},
        "spots": [{"views": [
            {"rocks": [rock("r1", "Water", 1800, (1000, 600), hp=800, reach=[2, 3, 4]),
                       rock("r2", "Tylium", 1700, (1400, 650), hp=800, reach=[5, 6, 7])]}]}],
    },
    # The hull under half at the start: mend first, then mine; later a slow drain ends the run.
    "mend_then_drain": {
        "hull": 2000, "regen": 60., "hull_events": [{"at": 1080, "hull": 4000}, {"at": 1084, "hull": 3500}],
        "options": {"hull_drain": 400},
        "spots": [{"views": [
            {"rocks": [rock("a", "Water", 900, (1000, 600), hp=3000, dps_scale=.05)]}]}],
    },
    # A yellow platform in range: retreat, turn away, mine on (yellow_resumes); then a blue player
    # near twice in a row ends the run.
    "threats": {
        "enemies": [{"from": 1010, "to": 1060, "x": 1900, "y": 500, "distance": 1500, "colour": "yellow", "turns": 2},
                    {"from": 1100, "x": 600, "y": 400, "distance": 700, "colour": "blue"}],
        "options": {"retreat_calm": 4., "retreat_seconds": 40.},
        "spots": [{"views": [
            {"rocks": [rock("a", "Water", 900, (1000, 600), hp=9000, dps_scale=.02)]}]}],
    },
    # A fast hull fall with no ram: under attack, retreat; the ship is destroyed in the retreat.
    "destroyed": {
        "hull_events": [{"at": 1020, "hull": 4500}], "docked_at": 1030.,
        "spots": [{"views": [
            {"rocks": [rock("a", "Water", 900, (1000, 600), hp=9000, dps_scale=.02)]}]}],
    },
    # Nothing in reach: turns all around (a bright view first, a view that holds, a view with no
    # clear space), then a far rock flown to (transit), mined there.
    "turns_and_transit": {
        "options": {"turn_views": 4},
        "spots": [{"views": [
            {"bright": True, "passes": [{"rows": []}]},
            {"passes": [{"rows": [{"rock": "far"}]}],
             "rocks": [rock("far", "Water", 3000, (1400, 600), hp=600, scanned=False)]},
            {"stuck": True, "passes": [{"rows": []}]},
        ]}],
    },
    # A dry field: a beacon jump (map, own sector, card, beacon row), the jump waited out; the new
    # place is dry too, and the second jump is refused (no rock since the last).
    "beacon_jump": {
        "options": {"dry_seconds": 30., "turn_views": 2, "roam_moves": 0},
        "jump_spot": 1,
        "spots": [{"views": [{"passes": [{"rows": []}]}, {"passes": [{"rows": []}]}]},
                  {"views": [{"passes": [{"rows": []}]}, {"passes": [{"rows": []}]}]}],
    },
    # Map steps that fail: no card for the sector (twice), a map that will not close.
    "map_fails": {
        "card": False, "map_sticks": True, "options": {"dry_seconds": 20., "turn_views": 1, "roam_moves": 0},
        "spots": [{"views": [{"passes": [{"rows": []}]}]}],
    },
    # Moves on: dense rocks to fly toward, a platform on the first heading, three moves without a
    # rock end the run.
    "move_on": {
        "options": {"dry_seconds": 20., "turn_views": 1, "roam_moves": 0, "beacon_jumps": 0, "move_ons": 2},
        "enemies": [{"from": 0, "x": 1300, "y": 650, "distance": 4000, "colour": "yellow", "spot": 0}],
        "spots": [{"views": [{"headings": [{"x": 1300, "y": 640, "count": 5}, {"x": 700, "y": 700, "count": 4}],
                              "passes": [{"rows": []}], "roam_to": 1}]},
                  {"views": [{"headings": [{"x": 900, "y": 600, "count": 4}], "passes": [{"rows": []}], "roam_to": 2}]},
                  {"views": [{"headings": [], "passes": [{"rows": []}]}]}],
    },
    # Roaming between views when no scanned rock is near: pitches, roams, a stop that only shows by
    # the held distance, the scan pass statuses learn() keeps.
    "roam_and_learn": {
        "options": {"turn_views": 1, "roam_moves": 1, "beacon_jumps": 0, "galaxy_look": False},
        "speed_unread": [[1060, 1200]],
        "spots": [{"views": [{"headings": [{"x": 1000, "y": 600}], "roam_to": 1,
                              "passes": [{"rows": [{"status": "selection_unverified", "point": [500, 500]},
                                                   {"status": "outside_scanner_range", "point": [2000, 300], "distance": 5200},
                                                   {"status": "beyond_reach", "point": [300, 300]},
                                                   {"status": "already_scanned", "point": [900, 900], "resource": "Cobalt", "distance": 800}]}]}]},
                  {"views": [{"rocks": [rock("x", "Tylium", 1100, (1000, 700), hp=500)], "passes": [{"rows": []}]}]}],
    },
    # The stop never shows: speed unread and no target distance.
    "stop_unseen": {
        "speed": 20, "speed_unread": [[1000, 2000]],
        "spots": [{"views": [{}]}],
    },
    # A dialog shows when the pass would start, and goes; later one stays: dialog_left_open ends the
    # run blocked, and the cleanup's stop of the dispatcher fails too.
    "dialog": {
        "dialog": [[1001, 1007], [1030, 2000]], "stop_raises": True, "options": {"dialog_seconds": 10.},
        "spots": [{"views": [{"passes": [{"rows": []}]}, {"passes": [{"reason": "dialog_open"}]}]}],
    },
    # The start reads a moving ship, then its speed goes unread: the stop shows by the selected
    # rock's distance holding.
    "stop_by_distance": {
        "speed": 20, "selected": "a", "speed_unread": [[1000.3, 1200]], "options": {"targets": 1},
        "spots": [{"views": [{"rocks": [rock("a", "Water", 900, (1000, 600), hp=400, still=True)]}]}],
    },
    # The start reads a moving ship, then nothing shows its stop: stop_not_observed (kept frame),
    # and the cleanup's stop fails the same way.
    "stop_not_observed": {
        "speed": 20, "speed_unread": [[1000.3, 2000]], "options": {"stop_timeout": 6.},
        "spots": [{"views": [{}]}],
    },
    # Dry fields: moves on toward dense rocks, mines there (the count starts over), dry again, the
    # moves run out; the sector does not read.
    "field_dry": {
        "sector": "raise", "options": {"dry_seconds": 12., "beacon_jumps": 0, "move_ons": 1, "turn_views": 1,
                                       "move_on_distance": 700.},
        "spots": [{"views": [{"headings": [{"x": 1000, "y": 600}], "roam_to": 1, "passes": [{"rows": []}]}]},
                  {"views": [{"rocks": [rock("m", "Tylium", 900, (1100, 600), hp=300)],
                              "headings": [{"x": 900, "y": 500}], "roam_to": 2, "passes": [{"rows": []}]}]},
                  {"views": [{"headings": [{"x": 900, "y": 500}], "roam_to": 0, "passes": [{"rows": []}]}]}],
    },
    # Lasers: a rock no laser reaches (out of arcs), one that does not break (rock_seconds), the
    # idle lasers' rocks: one reading another resource, one none reaches; a stop between presses.
    "lasers_edges": {
        "options": {**PRODUCTION, "rock_seconds": 25., "scan_while_mining": False},
        "cancel_at": 1075.,
        "spots": [{"views": [
            {"rocks": [rock("noarc", "Water", 900, (1000, 600), reach=[]),
                       rock("hard", "Tylium", 1000, (1400, 700), reach=[2, 3], dps_scale=0.),
                       rock("cob", "Water", 950, (700, 800), reach=[4], reads_as="Cobalt"),
                       rock("none", "Titanium", 1100, (1700, 500), reach=[]),
                       rock("soft", "Water", 1150, (500, 400), reach=[5, 6, 7], hp=6000)]}]}],
    },
    # G mode approaches: the face click drops the selection (reselected), a rock passed by (in
    # range all the same), one lost from the HUD, readings lost, the approach time out.
    "approach_edges": {
        "face_drops": True, "blind": [[1062, 1066]],
        "hull_events": [{"at": 1033, "deselect": True}],
        "options": {"approach_seconds": 40., "targets": 5},
        "spots": [{"views": [
            {"rocks": [rock("pass", "Water", 1290, (1000, 600), still=True, hp=300),
                       rock("lose", "Tylium", 1500, (1400, 650)),
                       rock("blind", "Titanium", 1600, (700, 800)),
                       rock("slow", "Water", 1950, (1800, 500), still=True)]}]}],
    },
    # Hull falls the HUD does not flag as an attack (hull_drop high): under half mid-approach ends
    # the run blocked.
    "hull_lost_approach": {
        "hull_events": [{"at": 1012, "hull": 2000}], "options": {"hull_drop": 5000, "hull_drain": 5000},
        "spots": [{"views": [{"rocks": [rock("a", "Water", 1800, (1000, 600))]}]}],
    },
    # A blue player closing on a stopped ship (50 m nearer each look) ends the run; the dispatcher
    # fails before.
    "closing_player": {
        "enemies": [{"from": 1004, "x": 600, "y": 400, "distance": 2900, "colour": "blue", "closing": 40}],
        "spots": [{"views": [{"rocks": [rock("a", "Water", 900, (1000, 600), hp=9000, dps_scale=.02)]}]}],
    },
    # The dispatcher reports an error: the next input ends the run blocked.
    "dispatcher_error": {
        "dispatcher_error_at": 1006., "options": {"targets": 3},
        "spots": [{"views": [{"rocks": [rock("a", "Water", 900, (1000, 600), hp=600),
                                        rock("b", "Water", 950, (1300, 600), hp=600)]}]}],
    },
    # Captures fail longer than clear_wait: the run ends blocked.
    "capture_lost": {
        "frame_fail": [[1000, 2000]], "options": {"clear_wait": 4.},
        "spots": [{"views": [{"rocks": [rock("a", "Water", 900, (1000, 600), hp=9000, dps_scale=.02)]}]}],
    },
    # The game stays out of front past focus_wait: game_window_not_in_front.
    "focus_lost": {
        "unfocused": [[1000, 2000]], "options": {"focus_wait": 6.},
        "spots": [{"views": [{"rocks": [rock("a", "Water", 900, (1000, 600), hp=9000, dps_scale=.02)]}]}],
    },
    # The beacon row does not read; then Escape does not close the map either.
    "beacon_row_missing": {
        "beacon_row": False, "map_sticks": True, "escape_fails": True,
        "options": {"turn_views": 1, "roam_moves": 0},
        "spots": [{"views": [{"passes": [{"rows": []}]}]}],
    },
    # Destroyed as the retreat turns away: the retreat returns at once.
    "destroyed_turning": {
        "hull_events": [{"at": 1020, "hull": 4500}], "docked_at": 1022.5,
        "spots": [{"views": [{"rocks": [rock("a", "Water", 900, (1000, 600), hp=9000, dps_scale=.02)]}]}],
    },
    # Stopped while mining in G mode.
    "stopped_mining": {
        "cancel_at": 1012.,
        "spots": [{"views": [{"rocks": [rock("a", "Water", 900, (1000, 600), hp=9000, dps_scale=.02)]}]}],
    },
    # The hull stays under half: the mend gives up (hull_below_half).
    "mend_timeout": {
        "hull": 2000, "regen": 0., "options": {"mend_seconds": 8.},
        "spots": [{"views": [{"rocks": [rock("a", "Water", 900, (1000, 600))]}]}],
    },
    # The hull falls under half between the step's check and the select click: the gate refuses the
    # click, the run mends and clicks again.
    "gated_click": {
        "hull_events": [{"at": 1000.6, "hull": 2400}], "regen": 100.,
        "options": {"hull_drop": 5000, "hull_drain": 5000, "targets": 1},
        "spots": [{"views": [{"rocks": [rock("a", "Water", 900, (1000, 600), hp=400)]}]}],
    },
    # Turns: a rock of another resource selected holds the camera (C, then once more); the turn
    # click sets the ship moving (stopped before the pass); a view with no clear space to click.
    "turn_edges": {
        "selected": "cob", "turn_moves": True, "options": {"turn_views": 3, "beacon_jumps": 0, "galaxy_look": False},
        "spots": [{"views": [
            {"stuck": True, "rocks": [rock("cob", "Cobalt", 900, (1000, 600), tint="Cobalt")], "passes": [{"rows": []}]},
            {"turn": None, "passes": [{"rows": []}]}]}],
    },
    # Roams: the hull not full first (regenerating), readings lost on the way, a ram that stops the
    # flight; under half while moving ends the run.
    "roam_edges": {
        "hull": 4900, "regen": 25., "blind": [[1031, 1032.5]],
        "hull_events": [{"at": 1040, "hull": 4600, "ram": True}, {"at": 1075, "hull": 2000}],
        "options": {"turn_views": 1, "roam_moves": 3, "beacon_jumps": 0, "galaxy_look": False},
        "spots": [{"views": [{"headings": [{"x": 1000, "y": 600}], "roam_to": 1, "passes": [{"rows": []}]}]},
                  {"views": [{"headings": [{"x": 1000, "y": 600}], "roam_to": 0, "passes": [{"rows": []}]}]}],
    },
    # A rock passed by at 1290 m: in range all the same.
    "approach_pass": {
        "options": {"targets": 1},
        "spots": [{"views": [{"rocks": [rock("a", "Water", 1290, (1000, 600), still=True, hp=300)]}]}],
    },
    # The approach runs out of time.
    "approach_timeout": {
        "options": {"targets": 1, "approach_seconds": 8.},
        "spots": [{"views": [{"rocks": [rock("a", "Water", 1900, (1000, 600), hp=300)]}]}],
    },
    # Stopped mid-approach.
    "approach_cancel": {
        "cancel_at": 1008.,
        "spots": [{"views": [{"rocks": [rock("a", "Water", 1900, (1000, 600), hp=300)]}]}],
    },
    # A marker that never reads (the tint's resource kept), and a rock that pays nothing.
    "marker_unread": {
        "options": {"targets": 1},
        "spots": [{"views": [{"rocks": [rock("a", "Water", 900, (1000, 600), marker="none", hp=300, pays="nothing")]}]}],
    },
    # G mode: readings lost while mining, then the hull under half (no threat at these limits).
    "mine_edges": {
        "blind": [[1004, 1005.5]], "hull_events": [{"at": 1012, "hull": 2000}],
        "options": {"hull_drop": 5000, "hull_drain": 5000},
        "spots": [{"views": [{"rocks": [rock("a", "Water", 900, (1000, 600), hp=9000, dps_scale=.02)]}]}],
    },
    # The selected rock is far: not flown to before the hull is full; then not toward a platform.
    "pick_edges": {
        "selected": "far", "hull": 4950, "regen": 10.,
        "enemies": [{"from": 0, "x": 1250, "y": 600, "distance": 2600, "colour": "yellow"}],
        "options": {"targets": 2, "turn_views": 1, "beacon_jumps": 0, "galaxy_look": False},
        "spots": [{"views": [{"rocks": [rock("far", "Water", 1500, (1200, 600)),
                                        rock("far2", "Tylium", 1700, (1300, 640))],
                              "passes": [{"rows": []}]}]}],
    },
    # A pass ended by the stop request.
    "pass_canceled": {
        "options": {},
        "spots": [{"views": [{"passes": [{"reason": "cancel_requested"}]}]}],
    },
    # A yellow platform: retreat, destroyed on the flight out.
    "retreat_destroyed": {
        "enemies": [{"from": 1006, "x": 1900, "y": 500, "distance": 1500, "colour": "yellow"}],
        "docked_at": 1030.,
        "spots": [{"views": [{"rocks": [rock("a", "Water", 900, (1000, 600), hp=9000, dps_scale=.02)]}]}],
    },
}


def coverage_run(scenarios):
    """Branch coverage of mining.py over the scenarios: each conditional jump's two ways, by
    sys.monitoring BRANCH events."""
    path = mining.__file__
    codes = []

    def walk(code):
        codes.append(code)
        for const in code.co_consts:
            if isinstance(const, types.CodeType):
                walk(const)
    walk(compile(Path(path).read_text(encoding="utf-8"), path, "exec"))
    possible = {}
    for code in codes:
        for ins in dis.get_instructions(code):
            if ins.opname.startswith("POP_JUMP_IF") or ins.opname in ("FOR_ITER",):
                line = ins.positions.lineno if ins.positions else None
                possible[(code.co_qualname, code.co_firstlineno, ins.offset)] = line
    taken = set()
    lines = set()
    mon = sys.monitoring
    tool = mon.COVERAGE_ID
    mon.use_tool_id(tool, "mining-parity")

    def on_branch(code, offset, dest):
        if code.co_filename == path:
            taken.add((code.co_qualname, code.co_firstlineno, offset, dest))
        return None

    def on_line(code, line):
        if code.co_filename == path:
            lines.add(line)
        return None
    mon.register_callback(tool, mon.events.BRANCH, on_branch)
    mon.register_callback(tool, mon.events.LINE, on_line)
    mon.set_events(tool, mon.events.BRANCH | mon.events.LINE)
    try:
        goldens = {name: run(name, cfg) for name, cfg in scenarios.items()}
    finally:
        mon.set_events(tool, 0)
        mon.free_tool_id(tool)
    ways = {}
    for qual, first, offset, dest in taken:
        ways.setdefault((qual, first, offset), set()).add(dest)
    run_mining_start = next(i for i, l in enumerate(Path(path).read_text(encoding="utf-8").splitlines(), 1) if l.startswith("def run_mining"))
    inside = {k: v for k, v in possible.items() if v and v >= run_mining_start}
    both = sum(1 for k in inside if len(ways.get(k, ())) >= 2)
    one = sum(1 for k in inside if len(ways.get(k, ())) == 1)
    report = {"branch_points": len(inside), "both_ways": both, "one_way": one, "never": len(inside) - both - one,
              "branch_coverage": round((2 * both + one) / (2 * len(inside)), 3) if inside else None,
              "partial_lines": sorted({v for k, v in inside.items() if len(ways.get(k, ())) < 2})}
    source = Path(path).read_text(encoding="utf-8").splitlines()
    executable = {ins.positions.lineno for code in codes for ins in dis.get_instructions(code)
                  if ins.positions and ins.positions.lineno and ins.positions.lineno >= run_mining_start}
    report["line_coverage"] = round(len(lines & executable) / len(executable), 3)
    report["unrun_lines"] = sorted(executable - lines)
    del source
    return goldens, report


def main():
    only = sys.argv[1:]
    scenarios = {k: v for k, v in SCENARIOS.items() if not only or k in only}
    goldens, report = coverage_run(scenarios)
    OUT.mkdir(parents=True, exist_ok=True)
    for name, golden in goldens.items():
        text = json.dumps(golden, separators=(",", ":"))
        (OUT / f"{name}.json").write_text(text, encoding="utf-8")
        print(f"{name}: {len(golden['tape'])} calls, {len(golden['inputs'])} inputs, {len(text) // 1024} KB, "
              f"reason {golden['result'].get('reason', golden['result'].get('raise'))!r}")
    print(json.dumps({k: v for k, v in report.items() if k not in ("partial_lines", "unrun_lines")}))
    (OUT.parent / "mining-coverage.json").write_text(json.dumps(report, indent=1), encoding="utf-8")


if __name__ == "__main__":
    main()
