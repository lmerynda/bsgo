"""Rolling cleanup of the images runs leave in their folders.

Each run folder under the runs root (logs/mining/live-20261003) keeps its JSON
(manifest, status, report, trace) for good: the stats history and the panel read
those. Its images (frames/, failed-recognition/, scan passes' frames) are only
looked at shortly after the run, so only the newest `keep_runs` runs keep theirs,
and those only within `keep_bytes` in all; the newest run always keeps its own.
`threat.png` (Auto-mine's picture of what stopped it) is kept with the JSON.

Live, three days of runs held 69 GB of PNGs (18,522 files, 53 GB from scan passes)
and the old E: workspace filled its drive. Wingman prunes once at dashboard start;
`python -m bsgo_offline.log_retention --dry-run` shows what a prune would free.
"""
import argparse
from pathlib import Path

IMAGES = (".png", ".source")
KEEP = ("threat.png",)


def _images(run):
    return [path for path in run.rglob("*")
            if path.suffix in IMAGES and path.name not in KEEP and path.is_file()]


def prune_images(runs_root, *, keep_runs=10, keep_bytes=5 * 10 ** 9, dry_run=False):
    """Delete the images of runs past the newest `keep_runs` or past `keep_bytes`, newest
    kept first. Returns {"runs", "deleted_files", "freed_bytes", "kept_bytes", "dry_run"}."""
    runs_root = Path(runs_root)
    runs = sorted((path for path in runs_root.iterdir() if path.is_dir()) if runs_root.is_dir() else (),
                  key=lambda path: path.stat().st_mtime, reverse=True)
    kept = deleted = freed = 0
    for index, run in enumerate(runs):
        images = _images(run)
        size = sum(path.stat().st_size for path in images)
        if index < keep_runs and (index == 0 or kept + size <= keep_bytes):
            kept += size
            continue
        for path in images:
            freed += path.stat().st_size
            deleted += 1
            if not dry_run:
                path.unlink()
    return {"runs": len(runs), "deleted_files": deleted, "freed_bytes": freed, "kept_bytes": kept,
            "dry_run": dry_run}


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--runs-root", type=Path,
                        default=Path(__file__).resolve().parents[3] / "logs/mining/live-20261003")
    parser.add_argument("--keep-runs", type=int, default=10)
    parser.add_argument("--keep-gb", type=float, default=5.)
    parser.add_argument("--dry-run", action="store_true", help="report only; delete nothing")
    args = parser.parse_args()
    result = prune_images(args.runs_root, keep_runs=args.keep_runs, keep_bytes=int(args.keep_gb * 10 ** 9),
                          dry_run=args.dry_run)
    print(f"{'Would free' if args.dry_run else 'Freed'} {result['freed_bytes'] / 1e9:.1f} GB "
          f"({result['deleted_files']} images) across {result['runs']} runs; "
          f"kept {result['kept_bytes'] / 1e9:.1f} GB of the newest runs' images.")


if __name__ == "__main__":
    main()
