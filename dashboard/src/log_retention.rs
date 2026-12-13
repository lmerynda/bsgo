//! Rolling cleanup of the images runs leave in their folders (`log_retention.py`).
//!
//! Each run folder under the runs root keeps its JSON for good; only the newest
//! `keep_runs` runs keep their images (frames/, failed-recognition/, scan passes'
//! frames), and those only within `keep_bytes` in all; the newest run always keeps its
//! own. `threat.png` is kept with the JSON. Wingman prunes once at dashboard start.

use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

pub const IMAGES: [&str; 2] = ["png", "source"];
pub const KEEP: [&str; 1] = ["threat.png"];

fn walk(folder: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(folder) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            walk(&path, out);
        } else if path.is_file() {
            out.push(path);
        }
    }
}

fn images(run: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    walk(run, &mut files);
    files.into_iter().filter(|path| {
        let suffix_ok = path.extension().and_then(|e| e.to_str()).is_some_and(|e| IMAGES.contains(&e));
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        suffix_ok && !KEEP.contains(&name)
    }).collect()
}

fn size(path: &Path) -> u64 {
    std::fs::metadata(path).map(|m| m.len()).unwrap_or(0)
}

/// Delete the images of runs past the newest `keep_runs` or past `keep_bytes`, newest kept
/// first. Returns {"runs", "deleted_files", "freed_bytes", "kept_bytes", "dry_run"}.
pub fn prune_images(runs_root: impl AsRef<Path>, keep_runs: usize, keep_bytes: u64, dry_run: bool) -> Value {
    let runs_root = runs_root.as_ref();
    let mut runs: Vec<(SystemTime, PathBuf)> = match std::fs::read_dir(runs_root) {
        Ok(entries) => entries.flatten().map(|e| e.path()).filter(|p| p.is_dir())
            .map(|p| (std::fs::metadata(&p).and_then(|m| m.modified()).unwrap_or(SystemTime::UNIX_EPOCH), p)).collect(),
        Err(_) => Vec::new(),
    };
    // sorted(..., reverse=True) is stable: ties keep their listing order.
    runs.sort_by(|a, b| b.0.cmp(&a.0));
    let (mut kept, mut deleted, mut freed) = (0u64, 0u64, 0u64);
    for (index, (_, run)) in runs.iter().enumerate() {
        let images = images(run);
        let bytes: u64 = images.iter().map(|p| size(p)).sum();
        if index < keep_runs && (index == 0 || kept + bytes <= keep_bytes) {
            kept += bytes;
            continue;
        }
        for path in images {
            freed += size(&path);
            deleted += 1;
            if !dry_run {
                let _ = std::fs::remove_file(&path);
            }
        }
    }
    json!({"runs": runs.len(), "deleted_files": deleted, "freed_bytes": freed, "kept_bytes": kept, "dry_run": dry_run})
}

/// `python -m bsgo_offline.log_retention [--runs-root DIR] [--keep-runs N] [--keep-gb G] [--dry-run]`.
pub fn main(args: &[String], default_runs_root: &Path) -> Result<String, String> {
    let (mut root, mut keep_runs, mut keep_gb, mut dry_run) = (default_runs_root.to_path_buf(), 10usize, 5.0f64, false);
    let mut items = args.iter();
    while let Some(arg) = items.next() {
        let mut value = || items.next().cloned().ok_or(format!("argument {arg}: expected one argument"));
        match arg.as_str() {
            "--runs-root" => root = PathBuf::from(value()?),
            "--keep-runs" => keep_runs = value()?.parse().map_err(|_| "argument --keep-runs: invalid int value".to_string())?,
            "--keep-gb" => keep_gb = value()?.parse().map_err(|_| "argument --keep-gb: invalid float value".to_string())?,
            "--dry-run" => dry_run = true,
            other => return Err(format!("unrecognized arguments: {other}")),
        }
    }
    let result = prune_images(&root, keep_runs, (keep_gb * 1e9) as u64, dry_run);
    let gb = |key: &str| result[key].as_f64().unwrap() / 1e9;
    Ok(format!("{} {:.1} GB ({} images) across {} runs; kept {:.1} GB of the newest runs' images.",
               if dry_run { "Would free" } else { "Freed" }, gb("freed_bytes"), result["deleted_files"], result["runs"], gb("kept_bytes")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn file(path: &Path, bytes: usize) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, vec![0u8; bytes]).unwrap();
    }

    #[test]
    fn only_the_newest_runs_within_the_budget_keep_their_images() {
        let root = std::env::temp_dir().join(format!("bsgo-retention-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let base = SystemTime::now() - Duration::from_secs(3600);
        for (index, name) in ["old", "middle", "new"].iter().enumerate() {
            let run = root.join(name);
            file(&run.join("frames").join("a.png"), 100);
            file(&run.join("scan-1").join("frames").join("b.source"), 50);
            file(&run.join("threat.png"), 7);
            file(&run.join("report.json"), 3);
            let mut options = std::fs::OpenOptions::new();
            options.write(true);
            #[cfg(windows)]
            std::os::windows::fs::OpenOptionsExt::custom_flags(&mut options, 0x0200_0000); // FILE_FLAG_BACKUP_SEMANTICS
            let dir = options.open(&run).unwrap();
            dir.set_modified(base + Duration::from_secs(index as u64 * 60)).unwrap();
        }
        let out = prune_images(&root, 2, 400, true);
        assert_eq!(out, json!({"runs": 3, "deleted_files": 2, "freed_bytes": 150, "kept_bytes": 300, "dry_run": true}));
        assert!(root.join("old").join("frames").join("a.png").exists(), "a dry run deletes nothing");
        // Budget 200: the newest keeps its 150 anyway, the middle one would pass it.
        let out = prune_images(&root, 10, 200, false);
        assert_eq!(out["deleted_files"], 4);
        assert_eq!(out["kept_bytes"], 150);
        assert!(root.join("new").join("frames").join("a.png").exists());
        assert!(!root.join("middle").join("frames").join("a.png").exists());
        assert!(root.join("old").join("threat.png").exists() && root.join("old").join("report.json").exists());
        assert_eq!(prune_images(root.join("missing"), 10, 0, false)["runs"], 0);
        let _ = std::fs::remove_dir_all(&root);
    }
}
