"""Write tests/goldens/{policy,tracking,readiness,scan_catalog,npc_farm}.json: seeded
random inputs and what those Python modules decide on them (one golden per module,
one script because they share the snapshot builder and the seed).

Run with PYTHONPATH=<repo>/tools/offline-bot from the dashboard folder.
"""
import json
import random
from pathlib import Path

from bsgo_offline.execution import SYNTHETIC_BINDINGS, DEFAULT_BINDINGS
from bsgo_offline.mission import RouteAssessment
from bsgo_offline.npc_farm import NpcFarm, Observation, Target
from bsgo_offline.policy import ApproachPolicy, PolicyError
from bsgo_offline.readiness import CYCLE_FIELDS, assess_preflight
from bsgo_offline.scan_catalog import CandidateObservation, ScanCatalog
from bsgo_offline.state import FieldValue, ObservationContext, Snapshot
from bsgo_offline.tracking import SelectionTracker
from dataclasses import asdict

rng = random.Random(20261212)


def snapshot(spec):
    fields = {name: FieldValue(value, at, valid, reason) for name, (value, at, valid, reason) in spec["fields"].items()}
    return Snapshot(spec["sequence"], spec["session_epoch"], spec["acquisition_sequence"], spec["acquired_at"],
                    spec["published_at"], spec["layout"], tuple(spec["frame_size"]), fields,
                    healthy=spec["healthy"], reason=spec["reason"], window_id=spec["window_id"])


def spec(sequence, at, fields, *, epoch=1, layout="original", healthy=True, window="synthetic:1", published=None):
    return {"sequence": sequence, "session_epoch": epoch, "acquisition_sequence": sequence, "acquired_at": at,
            "published_at": at if published is None else published, "layout": layout, "frame_size": [2560, 1440],
            "healthy": healthy, "reason": None if healthy else "capture_failed", "window_id": window,
            "fields": {name: list(value) for name, value in fields.items()}}


def portrait(cell, noise=0):
    cells = [cell] * 144
    for index in rng.sample(range(144), noise):
        cells[index] = rng.randint(0, 7)
    return cells


def approach_trace():
    distance = rng.choice([1000, 1149.5, 1150, 1400, 1800, 2400.25])
    speed, at, seq, braking = 0, 0.0, 1, False
    rows = []
    fault = rng.choice([None, None, None, "identity", "portrait", "stale", "jump", "speedup", "unhealthy", "layout",
                        "repeat", "nostop", "unselected"])
    fault_at = rng.randint(1, 16)
    for step in range(24):
        fields = {"distance": (round(distance, 2), at, True, None), "speed": (speed, at, True, None),
                  "asteroid_selected": (True, at, True, None), "target_identity": ("asteroid:a", at, True, None),
                  "target_portrait": (portrait(3, rng.choice([0, 0, 0, 3, 20])), at, True, None)}
        kwargs = {}
        now = at + rng.choice([0, 0.5, 1.0])
        if step == fault_at:
            if fault == "identity":
                fields["target_identity"] = ("asteroid:b", at, True, None)
            elif fault == "portrait":
                fields["target_portrait"] = (portrait(7), at, True, None)
            elif fault == "stale":
                now = at + 2.5
            elif fault == "jump":
                fields["distance"] = (max(0, distance - 400), at, True, None)
            elif fault == "unhealthy":
                kwargs["healthy"] = False
            elif fault == "layout":
                kwargs["layout"] = "large"
            elif fault == "repeat":
                seq -= 1
            elif fault == "unselected":
                fields["asteroid_selected"] = (False, at, True, None)
        rows.append({"snapshot": spec(seq, at, fields, **kwargs), "now": now})
        braking = braking or (step > 0 and distance <= 900)
        dt = rng.choice([1.5, 2.0, 2.0, 2.5])
        if step == 0:
            speed = 20
        elif braking:
            speed = max(0, speed - rng.choice([15, 15.5, 44]))
            if fault == "nostop" and step >= fault_at:
                speed = 30
            if fault == "speedup" and step >= fault_at:
                speed = 44
        else:
            speed = min(44, speed + 20)
        distance = max(0.0, round(distance - speed * dt, 2))
        seq += 1
        at += dt
    return rows


def run_policy(rows):
    policy = ApproachPolicy()
    out = []
    for row in rows:
        try:
            out.append(policy.decide(snapshot(row["snapshot"]), row["now"]))
        except PolicyError as error:
            out.append("error: " + str(error))
            break
    return out


def tracker_case():
    tracker = SelectionTracker()
    rows, out = [], []
    at, seq = 10.0, 1
    for _ in range(12):
        fields = {}
        choice = rng.random()
        identity = rng.choice(["asteroid:a", "asteroid:a", "asteroid:a", "asteroid:b", "", 7])
        cells = rng.choice([portrait(2), portrait(2), portrait(2, 30), portrait(5), [1, 2], [8] * 144, [True] * 144])
        fields["asteroid_selected"] = (choice > 0.1, at, True, None)
        fields["target_identity"] = (identity, at, True, None)
        fields["target_portrait"] = (cells, at, True, None)
        revision = rng.choice(["absent", 3, 3, 4, -1, None, 2.0])
        if revision != "absent":
            fields["selection_revision"] = (revision, at, revision is not None, None)
        now = at + rng.choice([0, 0.5, 0.5, 1.9, 2.5])
        control = rng.choice([[], [], [], ["explicit_reselection"]])
        if rng.random() < 0.15:
            seq -= 1
        row = {"snapshot": spec(seq, at, fields), "now": now, "control": control}
        rows.append(row)
        track = tracker.update(snapshot(row["snapshot"]), now, tuple(control))
        out.append(None if track is None else {
            "track_id": track.track_id, "established_at": track.established_at, "last_evidence_at": track.last_evidence_at,
            "signature": track.signature, "selection_revision": track.selection_revision,
            "continuity": track.continuity, "reason": track.reason})
        seq += 1
        at += rng.choice([0.5, 1.0, 1.0, 3.0])
    return {"rows": rows, "tracks": out}


def readiness_case():
    at = 10.0
    fields = {}
    good = {"speed": 0, "owned": True, "asteroid_selected": True, "target_identity": "asteroid:a",
            "target_portrait": portrait(1), "distance": 1500.5, "selection_revision": 2, "scan_result": {},
            "mining_active": False, "inventory": {"Water": 1}, "inventory_conflict": False}
    bad = {"speed": rng.choice([0.0, 3, -1, "x"]), "owned": rng.choice([False, "yes"]),
           "asteroid_selected": False, "target_identity": "", "target_portrait": [9] * 144,
           "distance": rng.choice([-2, 0]), "selection_revision": rng.choice([-1, 1.5, 3]), "scan_result": None,
           "mining_active": None, "inventory": None, "inventory_conflict": None}
    for name in CYCLE_FIELDS:
        roll = rng.random()
        if roll < 0.03:
            continue
        if roll < 0.06:
            fields[name] = (None, at, False, rng.choice([None, "glyphs_unread"]))
        elif roll < 0.08:
            fields[name] = (good[name], at - 3, True, None)
        elif roll < 0.13:
            fields[name] = (bad[name], at, True, None)
        else:
            fields[name] = (good[name], at, True, None)
    if rng.random() < 0.3:
        fields["extra_field"] = (1, at, rng.random() < 0.5, None)
    row = spec(4, at, fields, window=rng.choice(["synthetic:1", "synthetic:1", "hwnd:7"]), healthy=rng.random() > 0.05)
    now = at + rng.choice([0, 0.5, 0.5, 2.5])
    route = rng.choice([None, {"selection_revision": rng.choice([2, 2, 2, 3]), "assessed_at": 9.5, "expires_at": 20.0,
                               "source": rng.choice(["synthetic", "vision"]), "clear": rng.random() > 0.2}])
    equipment = rng.choice([None, {"configured": True, "resource": "Water"}, {"configured": True, "resource": "Tylium"},
                            {"configured": True, "resource": "Titanium"}])
    bindings = rng.choice(["synthetic", "synthetic", "default", None])
    capabilities = rng.choice([None, {name: True for name in CYCLE_FIELDS}, {name: True for name in CYCLE_FIELDS},
                               {name: rng.choice([True, False, None]) for name in CYCLE_FIELDS}])
    gap = rng.random() < 0.05
    present = rng.random() < 0.95
    snap = snapshot(row) if present else None
    context = ObservationContext(1, "original", (2560, 1440), row["window_id"], 0)
    route_value = None if route is None else RouteAssessment(context, route["selection_revision"], route["assessed_at"],
                                                             route["expires_at"], route["source"], route["clear"])
    binding_value = {"synthetic": SYNTHETIC_BINDINGS, "default": DEFAULT_BINDINGS, None: None}[bindings]
    report = assess_preflight(snap, now, route=route_value, equipment=equipment, bindings=binding_value,
                              capabilities=capabilities, event_gap=gap)
    return {"snapshot": row if present else None, "window_id": row["window_id"], "now": now, "route": route, "equipment": equipment, "bindings": bindings,
            "capabilities": capabilities, "event_gap": gap,
            "report": {"observation_sequence": report.observation_sequence, "ready": report.ready,
                       "checks": [[c.name, c.state, c.reason] for c in report.checks]}}


def catalog_case():
    catalog = ScanCatalog()
    context = ObservationContext(1, "original", (2560, 1440), "synthetic:1", 0)
    batches, out = [], []
    at, seq = 10.0, 1
    for _ in range(10):
        rows = []
        for _ in range(rng.choice([0, 1, 1, 1, 2, 2, 3])):
            left, top = rng.choice([100, 102, 300, 300, 2550]), rng.choice([100, 101, 300])
            size = rng.choice([40, 40, 20])
            state = rng.choice(["unknown", "unknown", "unscanned", "scanned"])
            rows.append({"view_revision": rng.choice([0, 0, 0, 1]), "acquisition_sequence": seq, "acquired_at": at,
                         "image_reference": f"frame-{seq}.png", "box": [left, top, left + size, top + size],
                         "visual_signature": rng.choice(["rock-a", "rock-a", "rock-b", "rock-b", "asteroid:hp:9"]),
                         "distance": rng.choice([None, 900.5, 900.5, 0]), "scan_state": state,
                         "resource": rng.choice([None, "Water"]) if state == "scanned" else rng.choice([None] * 8 + ["Water"])})
        if rows and rng.random() < 0.2:
            rows[-1]["acquired_at"] = at - 0.5
        now = at + rng.choice([0, 0.5, 2.5])
        batches.append({"rows": rows, "now": now})
        try:
            observations = [CandidateObservation(context, **row) for row in rows]
            result = catalog.observe(observations, now)
            out.append([[e.candidate_id, e.scan_state, e.resource, e.scan_image_reference, list(e.click)] for e in result])
        except ValueError as error:
            out.append("error: " + str(error))
        entries = catalog.entries(now)
        out.append([e.candidate_id for e in entries])
        seq += rng.choice([1, 1, 0, -1]) if seq > 1 else 1
        at += rng.choice([0.5, 1.0, 2.5])
    return {"batches": batches, "results": out}


def farm_case():
    farm = NpcFarm(uniform=lambda a, b: a)
    names = [("a", 1800, 640, True), ("b", 950, 640, True), ("p", 300, 1200, False), ("c", 950, 880, True)]
    cycle = [Target(i, "T " + i, d, hp, npc, True) for i, d, hp, npc in names[:rng.randint(1, 4)]]
    if rng.random() < 0.2:
        cycle[-1] = Target(cycle[-1].identity, "x", None, 10, True, True)
    farm.start(0.0, repeat=rng.random() < 0.5)
    index, ack, delivery, seq, at = 0, None, None, 0, 0.0
    steps = []
    for _ in range(30):
        at = round(at + 0.25, 2)
        if delivery and at >= delivery[1]:
            if rng.random() < 0.9:
                index = (index + 1) % len(cycle)
                ack = delivery[0]
            delivery = None
        seq += 1
        target = cycle[index] if rng.random() > 0.03 else None
        obs = Observation(seq, at, "s", target, readable=rng.random() > 0.05, selection_ack=ack)
        intent = farm.tick(obs, at)
        if intent:
            delivery = (intent["id"], at + 0.5)
        steps.append({"observation": {"sequence": seq, "at": at, "target": None if target is None else asdict(target),
                                      "readable": obs.readable, "selection_ack": ack},
                      "intent": intent, "phase": farm.phase, "reason": farm.reason})
    return {"repeat": farm.repeat, "steps": steps, "snapshot": farm.snapshot(at)}


def main():
    golden = {"policy": [], "tracking": [], "readiness": [], "scan_catalog": [], "npc_farm": []}
    for _ in range(80):
        rows = approach_trace()
        decisions = run_policy(rows)
        golden["policy"].append({"rows": rows[:len(decisions)], "decisions": decisions})
    golden["tracking"] = [tracker_case() for _ in range(40)]
    golden["readiness"] = [readiness_case() for _ in range(150)]
    golden["scan_catalog"] = [catalog_case() for _ in range(60)]
    golden["npc_farm"] = [farm_case() for _ in range(40)]
    for name, cases in golden.items():
        out = Path(__file__).resolve().parent.parent / "tests" / "goldens" / f"{name}.json"
        out.write_text(json.dumps(cases, separators=(",", ":")), encoding="utf-8")
        print(out.name, out.stat().st_size)


main()
