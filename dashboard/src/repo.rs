//! The checkout the app runs from, found at run time (Python used each module's `__file__`).
//!
//! The release binary lives in `<repo>/dashboard/target/release`, so the repo is the nearest
//! ancestor of the executable that holds `dashboard/Cargo.toml`. Test and `cargo run` binaries
//! may be built into a target folder outside the repo (`CARGO_TARGET_DIR`); cargo then names
//! the crate folder in the process environment (`CARGO_MANIFEST_DIR`, read at run time).

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// The nearest ancestor of `start` (itself included) that holds `dashboard/Cargo.toml`.
pub fn find_root(start: &Path) -> Option<PathBuf> {
    start.ancestors().find(|folder| folder.join("dashboard").join("Cargo.toml").is_file()).map(Path::to_path_buf)
}

/// The repo root; panics when neither the executable nor cargo's environment lies in a checkout.
pub fn root() -> PathBuf {
    static ROOT: OnceLock<PathBuf> = OnceLock::new();
    ROOT.get_or_init(|| {
        let from_exe = std::env::current_exe().ok().and_then(|exe| find_root(&exe));
        let from_cargo = || std::env::var_os("CARGO_MANIFEST_DIR").and_then(|dir| find_root(Path::new(&dir)));
        from_exe.or_else(from_cargo)
            .expect("bsgo-dashboard must run from a checkout: no ancestor of the executable holds dashboard/Cargo.toml")
    }).clone()
}

/// The release build the launcher scripts start (`start-dashboard.ps1`); its `wingman`
/// subcommand is the Wingman CLI.
pub fn dashboard_exe() -> PathBuf {
    root().join("dashboard").join("target").join("release").join("bsgo-dashboard.exe")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_root_is_the_nearest_folder_holding_the_crate() {
        let root = root();
        assert!(root.join("dashboard").join("Cargo.toml").is_file());
        assert_eq!(find_root(&root.join("dashboard").join("src").join("repo.rs")), Some(root.clone()));
        assert_eq!(find_root(&root.join("dashboard")), Some(root));
        assert_eq!(find_root(Path::new("Z:\\nowhere\\at\\all")), None);
    }
}
