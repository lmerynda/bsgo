"""Write tests/goldens/replay.json: a frozen-corpus manifest and what Python's
ReplaySource hands out from it under several settings (order, epochs, times, errors).

Run with PYTHONPATH=<repo>/tools/offline-bot from the dashboard folder.
"""
import json
import tempfile
from pathlib import Path
from threading import Event

from bsgo_offline.replay import ReplaySource

rows = []
for run, names in [("run-b", ["shot-10.png", "shot-9.png", "shot-009b.png", "Shot-1.png"]),
                   ("run-a", ["frame-2x10.png", "frame-2x9.png", "frame-.png", "frame-09.png"]),
                   ("run-c", ["only.png"])]:
    for index, name in enumerate(names):
        rows.append({"id": f"{run}-{index:02d}", "kind": "real_capture", "source_run": run, "source": name,
                     "file": f"frames/{run}/{name}", "expected": {"speed": 3} if index % 2 else {}})
rows.append({"id": "synthetic-1", "kind": "synthetic", "source_run": "run-a", "source": "x.png", "file": "x.png"})
rows.append({"id": "run-d-00", "kind": "real_capture", "source_run": "run-d", "source": "escape.png", "file": "../outside.png",
             "expected": None})
rows.append({"id": "run-a-dup", "kind": "real_capture", "source_run": "run-a", "source": "frame-9.png",
             "file": "frames/./run-a/sub/../frame-9.png", "expected": 0})
manifest = {"version": 1, "rows": rows}

settings = [{"source_run": None, "limit": None, "labeled_only": False},
            {"source_run": "run-a", "limit": None, "labeled_only": False},
            {"source_run": None, "limit": 3, "labeled_only": False},
            {"source_run": None, "limit": None, "labeled_only": True},
            {"source_run": "missing", "limit": None, "labeled_only": False}]
cases = []
with tempfile.TemporaryDirectory() as folder:
    path = Path(folder) / "corpus" / "manifest.json"
    path.parent.mkdir()
    path.write_text(json.dumps(manifest), encoding="utf-8")
    base = path.parent.resolve()
    for setting in settings:
        ticks = [100.0]

        def clock():
            ticks[0] += 1.0
            return ticks[0]
        try:
            source = ReplaySource(path, setting["source_run"], interval=.05, session_epoch=4, clock=clock,
                                  limit=setting["limit"], labeled_only=setting["labeled_only"])
        except ValueError as error:
            cases.append({**setting, "error": str(error)})
            continue
        samples, stop = [], Event()
        while True:
            try:
                sample = source.next_sample(stop)
            except ValueError as error:
                samples.append({"error": str(error)})
                break
            if sample is None:
                break
            samples.append({"file": sample.path.relative_to(base).as_posix(), "acquisition_sequence": sample.acquisition_sequence,
                            "session_epoch": sample.session_epoch, "layout": sample.layout, "acquired_at": sample.acquired_at,
                            "source_id": sample.source_id, "window_id": sample.window_id})
        stop.set()
        cases.append({**setting, "samples": samples})
out = Path(__file__).resolve().parent.parent / "tests" / "goldens" / "replay.json"
out.write_text(json.dumps({"manifest": manifest, "cases": cases}, indent=1), encoding="utf-8")
print(out.name, [len(c.get("samples", [])) for c in cases])
