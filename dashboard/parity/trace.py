"""Write tests/goldens/trace/ (a fresh folder holding a small Python TraceJournal run: two
sealed ZIP packages and an active raw segment) and tests/goldens/trace.json (what Python
reads back from it).

Run with PYTHONPATH=<repo>/tools/offline-bot from the dashboard folder.
"""
import json
import zipfile
from pathlib import Path

from bsgo_offline.trace import TraceJournal, iter_trace_events

root = Path(__file__).resolve().parent.parent / "tests" / "goldens"
folder = root / "trace"
if folder.exists():
    raise SystemExit(f"Delete {folder} first: a journal run never reuses old files")
journal = TraceJournal(folder, package_capacity=5, max_file_bytes=300, max_event_bytes=200)
for index in range(12):
    journal.submit({"event": "tick", "index": index, "name": "Ärger ok", "at": index / 4})
journal.submit([1])
journal.submit({"blob": "x" * 300})
journal.submit({"event": "last", "nested": {"list": [1, 2.5, None, True]}})
assert journal.close(5.0)
manifests = {}
for path in sorted(folder.glob("*.zip")):
    with zipfile.ZipFile(path) as archive:
        manifests[path.name] = json.loads(archive.read("manifest.json"))
golden = {"run_id": journal.run_id, "events": list(iter_trace_events(folder, journal.run_id)), "manifests": manifests,
          "files": sorted(p.name for p in folder.iterdir()), "stats": journal.stats()}
(root / "trace.json").write_text(json.dumps(golden, indent=1, ensure_ascii=False), encoding="utf-8")
print(golden["files"])
