//! Test images, rebuilt from the packed sheets in `tools/test-fixtures`.
//!
//! The Rust port of `tools/test-fixtures/restore.py`: the same index, the same output
//! paths and the same `.restored` stamp, so Python and Rust tests share one restore.

use image::{ImageReader, RgbImage};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// The repository root (the folder holding `dashboard/`).
pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_path_buf()
}

fn fixtures_dir() -> PathBuf {
    repo_root().join("tools").join("test-fixtures")
}

static RESTORE: Mutex<()> = Mutex::new(());

fn digest(index: &[u8], sheets: &[PathBuf]) -> String {
    let mut data = index.to_vec();
    for sheet in sheets {
        data.extend_from_slice(sheet.file_name().unwrap().to_string_lossy().as_bytes());
        data.extend_from_slice(&Sha256::digest(std::fs::read(sheet).unwrap()));
    }
    format!("{:x}", Sha256::digest(&data))
}

/// Restore every fixture image and file to its original path. Idempotent and cheap
/// once restored; call it from every test that reads fixtures.
pub fn ensure() {
    let _guard = RESTORE.lock().unwrap_or_else(|e| e.into_inner());
    let here = fixtures_dir();
    let index_bytes = std::fs::read(here.join("index.json")).expect("tools/test-fixtures/index.json");
    let index: Value = serde_json::from_slice(&index_bytes).unwrap();
    let mut sheets: Vec<PathBuf> = std::fs::read_dir(here.join("sheets"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "png"))
        .collect();
    // Python sorts Path objects; on Windows that compares case-insensitively.
    sheets.sort_by_key(|p| p.file_name().unwrap().to_string_lossy().to_lowercase());
    let digest = digest(&index_bytes, &sheets);
    let root = repo_root();
    let images = index["images"].as_object().unwrap();
    let files = index["files"].as_array().unwrap();
    let stamp = here.join(".restored");
    let all_exist = images.keys().all(|name| root.join(name).exists())
        && files.iter().all(|name| root.join(name.as_str().unwrap()).exists());
    if std::fs::read_to_string(&stamp).is_ok_and(|s| s == digest) && all_exist {
        return;
    }
    let mut loaded: HashMap<String, RgbImage> = HashMap::new();
    for (name, row) in images {
        let size = &row["size"];
        let mut canvas = RgbImage::new(size[0].as_u64().unwrap() as u32, size[1].as_u64().unwrap() as u32);
        for part in row["parts"].as_array().unwrap() {
            let sheet_name = part["sheet"].as_str().unwrap().to_string();
            let sheet = loaded.entry(sheet_name.clone()).or_insert_with(|| {
                ImageReader::open(here.join("sheets").join(&sheet_name)).unwrap().decode().unwrap().to_rgb8()
            });
            let at: Vec<u32> = part["at"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap() as u32).collect();
            let at_box: Vec<i64> = part["box"].as_array().unwrap().iter().map(|v| v.as_i64().unwrap()).collect();
            for dy in 0..at[3] {
                for dx in 0..at[2] {
                    let (tx, ty) = (at_box[0] + dx as i64, at_box[1] + dy as i64);
                    if tx < 0 || ty < 0 || tx >= canvas.width() as i64 || ty >= canvas.height() as i64 {
                        continue;
                    }
                    let (sx, sy) = (at[0] + dx, at[1] + dy);
                    // PIL's crop pads outside the sheet with black.
                    let pixel = if sx < sheet.width() && sy < sheet.height() { *sheet.get_pixel(sx, sy) } else { image::Rgb([0, 0, 0]) };
                    canvas.put_pixel(tx as u32, ty as u32, pixel);
                }
            }
        }
        let path = root.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let temp = path.with_extension(format!("{}.rust-tmp", std::process::id()));
        canvas.save_with_format(&temp, image::ImageFormat::Png).unwrap();
        std::fs::rename(&temp, &path).unwrap();
    }
    for name in files {
        let name = name.as_str().unwrap();
        let path = root.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::copy(here.join("files").join(name), &path).unwrap();
    }
    std::fs::write(&stamp, digest).unwrap();
}

/// A restored fixture image (repo-relative path, either separator), as RGB.
pub fn image(relative: &str) -> RgbImage {
    ensure();
    let path = repo_root().join(relative.replace('\\', "/"));
    ImageReader::open(&path)
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
        .decode()
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
        .to_rgb8()
}

/// A JSON file under the repo root.
pub fn json(relative: &str) -> Value {
    ensure();
    let path = repo_root().join(relative.replace('\\', "/"));
    serde_json::from_slice(&std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))).unwrap()
}

/// A golden file written by `dashboard/parity/*.py` from the Python implementation.
pub fn golden(name: &str) -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("goldens").join(name);
    serde_json::from_slice(&std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))).unwrap()
}
