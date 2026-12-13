"""Dump Pillow/cv2/numpy results on seeded inputs for tests/pil_cv_parity.rs.

Run with the dashboard's Python environment from the repo root:
    python dashboard/parity/pil_cv.py
"""
import json
from pathlib import Path

import cv2
import numpy as np
from PIL import Image, ImageFilter

OUT = Path(__file__).resolve().parents[1] / "tests" / "goldens" / "pil_cv.json"
rng = np.random.default_rng(20261212)


def plane(w, h, kind):
    if kind == "noise":
        return rng.integers(0, 256, (h, w), dtype=np.uint8)
    if kind == "mask":
        return ((rng.random((h, w)) > 0.55) * 255).astype(np.uint8)
    yy, xx = np.mgrid[0:h, 0:w]
    return ((xx * 7 + yy * 13) % 256).astype(np.uint8)


def flat(a):
    return [int(v) for v in np.asarray(a).ravel()]


cases = {"resize": [], "filters": [], "luma": [], "components": [], "dilate": [], "match": [], "stats": []}
filters = {"nearest": Image.Resampling.NEAREST, "box": Image.Resampling.BOX,
           "bilinear": Image.Resampling.BILINEAR, "bicubic": Image.Resampling.BICUBIC}
for (w, h), kind in [((37, 23), "noise"), ((16, 9), "mask"), ((60, 41), "ramp"), ((5, 7), "noise")]:
    src = plane(w, h, kind)
    for name, f in filters.items():
        for size in [(12, 10), (w * 2 + 1, h + 3), (max(1, w // 3), max(1, h // 2)), (w, h // 2 + 1), (24, 24)]:
            out = Image.fromarray(src).resize(size, f)
            cases["resize"].append({"w": w, "h": h, "src": flat(src), "filter": name, "size": size, "out": flat(out)})
    for name, filt in [("box1", ImageFilter.BoxBlur(1)), ("box2", ImageFilter.BoxBlur(2)), ("box5", ImageFilter.BoxBlur(5)),
                       ("median3", ImageFilter.MedianFilter(3)), ("median7", ImageFilter.MedianFilter(7)),
                       ("min3", ImageFilter.MinFilter(3)), ("max3", ImageFilter.MaxFilter(3))]:
        out = Image.fromarray(src).filter(filt)
        cases["filters"].append({"w": w, "h": h, "src": flat(src), "filter": name, "out": flat(out)})
rgb = rng.integers(0, 256, (13, 17, 3), dtype=np.uint8)
cases["luma"].append({"w": 17, "h": 13, "src": flat(rgb), "out": flat(Image.fromarray(rgb).convert("L"))})
for (w, h) in [(40, 30), (7, 5), (64, 3), (33, 47)]:
    for density in (0.5, 0.65, 0.8):
        mask = (rng.random((h, w)) > density).astype(np.uint8)
        for connectivity in (4, 8):
            count, labels, stats, _ = cv2.connectedComponentsWithStats(mask, connectivity=connectivity)
            plain_count, plain_labels = cv2.connectedComponents(mask, connectivity=connectivity)
            cases["components"].append({"w": w, "h": h, "mask": flat(mask), "connectivity": connectivity,
                                        "count": int(count), "labels": flat(labels), "stats": stats.tolist(),
                                        "plain_count": int(plain_count), "plain_labels": flat(plain_labels)})
        for kw, kh in [(3, 3), (5, 5), (1, 4), (4, 1), (15, 1), (2, 2)]:
            out = cv2.dilate(mask, np.ones((kh, kw), np.uint8))
            cases["dilate"].append({"w": w, "h": h, "mask": flat(mask), "kw": kw, "kh": kh, "out": flat(out)})
for (w, h, tw, th) in [(20, 15, 5, 4), (12, 12, 12, 12), (30, 9, 7, 9)]:
    image = rng.integers(0, 256, (h, w, 3)).astype(np.float32)
    template = image[3:3 + th, 2:2 + tw].copy() if th + 3 <= h and tw + 2 <= w else rng.integers(0, 256, (th, tw, 3)).astype(np.float32)
    result = cv2.matchTemplate(image, template, cv2.TM_CCOEFF_NORMED)
    cases["match"].append({"w": w, "h": h, "tw": tw, "th": th, "image": [float(v) for v in image.ravel()],
                           "template": [float(v) for v in template.ravel()], "out": [float(v) for v in result.ravel()],
                           "max": float(result.max())})
for n in (1, 2, 5, 10, 11, 100):
    values = rng.normal(50, 20, n)
    cases["stats"].append({"values": values.tolist(), "median": float(np.median(values)),
                           "percentiles": {str(q): float(np.percentile(values, q)) for q in (5, 10, 50, 90, 95)}})
# Pillow runs the vertical pass first when the height shrinks by more than twice
# the width's shrink (23x62 -> 12x12 is a visible_scan signature crop).
for (w, h) in [(23, 62), (5, 40)]:
    src = plane(w, h, "noise")
    for name, f in filters.items():
        for size in [(12, 12), (w - 1, 9), (w + 4, 20), (3, h - 1)]:
            out = Image.fromarray(src).resize(size, f)
            cases["resize"].append({"w": w, "h": h, "src": flat(src), "filter": name, "size": size, "out": flat(out)})
OUT.parent.mkdir(parents=True, exist_ok=True)
OUT.write_text(json.dumps(cases), encoding="utf-8")
print(OUT, OUT.stat().st_size)
