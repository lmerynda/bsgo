"""Write tests/goldens/execution.json: one scripted InputExecutor session against the
Python RecordingInputBackend, with every status, guard answer and history record.

Run with PYTHONPATH=<repo>/tools/offline-bot from the dashboard folder.
"""
import json
from pathlib import Path

from bsgo_offline.artifacts import plain
from bsgo_offline.execution import ActionIntent, InputExecutor, SYNTHETIC_BINDINGS
from bsgo_offline.input import RecordingInputBackend
from bsgo_offline.state import FieldValue, Snapshot, SnapshotStore
from bsgo_offline.tracking import SelectionTracker

clock_now = [10.0]


def clock():
    return clock_now[0]


def snapshot(sequence, at, *, speed=0, identity="asteroid:a", cell=2, owned=True, window="synthetic:1"):
    fields = {"speed": FieldValue(speed, at), "distance": FieldValue(1500.5, at), "asteroid_selected": FieldValue(True, at),
              "target_identity": FieldValue(identity, at), "target_portrait": FieldValue([cell] * 144, at),
              "selection_revision": FieldValue(3, at)}
    if owned is not None:
        fields["owned"] = FieldValue(owned, at)
    return Snapshot(sequence, 1, sequence, at, at, "original", (2560, 1440), fields, window_id=window)


def main():
    store = SnapshotStore()
    tracker = SelectionTracker()
    backend = RecordingInputBackend(clock=clock)
    denied = {"op": None}
    executor = InputExecutor(store, backend, tracker, clock, bindings=SYNTHETIC_BINDINGS,
                             permission=lambda intent, snap, now: denied["op"] if intent.operation == denied["op"] else None)
    steps = []

    def publish(snap):
        store.publish(snap)
        tracker.update(snap, clock())

    def intent(action_id, operation, *, track=None, created=None, expires=None, generation=1, parameters=None):
        return ActionIntent(action_id, generation, store.latest().context, track, operation,
                            clock() if created is None else created, (clock() + 5.0) if expires is None else expires,
                            0, parameters or {})

    def submit(label, row):
        status = executor.submit(row)
        steps.append({"step": label, "at": clock(), "status": plain(status)})
        return status

    def deliver(label, sequence, outcome):
        record = next(r for r in backend.records() if r.sequence == sequence)
        allowed = backend.delivery_allowed(record)
        if allowed:
            backend.report_delivery(record, outcome)
        steps.append({"step": label, "at": clock(), "allowed": allowed, "sequence": sequence, "kind": record.kind,
                      "key": record.key, "outcome": outcome if allowed else None})

    publish(snapshot(1, 10.0))
    clock_now[0] = 10.25
    approach = intent("1:approach", "maximum_throttle", parameters={"minimum_distance": 1200})
    status = submit("approach", approach)
    deliver("approach down", status.request_sequences[0], "injected")
    clock_now[0] = 10.5
    deliver("approach up", status.request_sequences[1], "received")
    deliver("approach down again", status.request_sequences[0], "injected")
    submit("approach repeated", approach)
    submit("approach collision", intent("1:approach", "idle_throttle"))
    submit("bad prefix", intent("2:idle", "idle_throttle"))
    submit("too far", intent("1:far", "maximum_throttle", parameters={"minimum_distance": 2000}))
    submit("expired", intent("1:old", "idle_throttle", created=1.0, expires=2.0))
    submit("permission", (denied.update(op="idle_throttle"), intent("1:denied", "idle_throttle"))[1])
    denied["op"] = None
    track = tracker.track.track_id
    scan = submit("scan on track", intent("1:scan", "scan", track=track))
    clock_now[0] = 10.75
    publish(snapshot(2, 10.75, identity="asteroid:b"))
    deliver("scan down after selection changed", scan.request_sequences[0], "injected")
    submit("wrong track", intent("1:scan2", "scan", track=track + 5))
    clock_now[0] = 11.0
    publish(snapshot(3, 11.0, speed=3, identity="asteroid:b"))
    submit("mining while moving", intent("1:mine-moving", "start_mining"))
    submit("scan while moving", intent("1:scan-moving", "scan"))
    submit("throttle while moving", intent("1:go-moving", "maximum_throttle"))
    clock_now[0] = 11.25
    publish(snapshot(4, 11.25, owned=False))
    submit("ownership lost", intent("1:owned", "idle_throttle"))
    clock_now[0] = 11.5
    publish(snapshot(5, 11.5, owned=None, window="hwnd:9"))
    submit("legacy without owned", intent("1:legacy", "idle_throttle"))
    submit("synthetic key on a real window", intent("1:scan-real", "scan"))
    submit("missing binding", intent("1:none", "fire"))
    clock_now[0] = 11.75
    publish(snapshot(6, 11.75))
    mine = submit("mine", intent("1:mine", "start_mining"))
    hold = submit("idle", intent("1:idle", "idle_throttle"))
    deliver("idle down dropped", hold.request_sequences[0], "dropped")
    clock_now[0] = 12.0
    executor.cancel("operator")
    steps.append({"step": "cancel", "at": clock(), "statuses": plain(executor.statuses())})
    submit("after cancel", intent("1:late", "idle_throttle"))
    try:
        executor.new_generation()
        steps.append({"step": "new generation", "error": None})
    except RuntimeError as error:
        steps.append({"step": "new generation", "error": str(error)})
    golden = {"steps": steps, "history": plain(executor.history()), "telemetry": executor.telemetry_stats(),
              "mine": plain(mine)}
    out = Path(__file__).resolve().parent.parent / "tests" / "goldens" / "execution.json"
    out.write_text(json.dumps(golden, indent=1), encoding="utf-8")
    print(out.name, out.stat().st_size)


main()
