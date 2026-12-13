"""Dump escalate.prompt() for tests in src/escalate.rs: the hand-over text, word for word.

The Python interpreter's path (a machine path) is stored as {PYTHON}.
    PYTHONPATH=tools/offline-bot python dashboard/parity/escalate.py
"""
import json
from pathlib import Path

from bsgo_offline.escalate import PYTHON, prompt

OUT = Path(__file__).resolve().parents[1] / "tests" / "goldens" / "escalate.json"

ENDS = [
    {"routine": "auto_mine", "stop": "auto", "cause": "ValueError: assessed_native_stopped_view_required",
     "run_id": "manual-assist-abc123", "routine_reason": "no_rocks_in_view", "error": None},
    {"routine": "travel", "cause": None, "run_id": None, "routine_reason": 3, "error": "RuntimeError: x"},
    {"routine": "spectris_farm", "run_id": "", "cause": "zaż\u00f3łć \"quoted\"", "error": 1.5},
    {},
]

rows = [{"end": end, "prompt": prompt(end).replace(str(PYTHON), "{PYTHON}")} for end in ENDS]
OUT.write_text(json.dumps({"prompts": rows}, ensure_ascii=False, indent=1) + "\n", encoding="utf-8")
print(OUT, len(rows))
