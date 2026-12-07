//! `cargo xtask core`: build herdr-core at the pinned commit into `target/herdr-core`.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::zig;

pub const REPO: &str = "https://github.com/herdrdev/herdr-core";
/// The commit of tag `v0.1.23`, pinned by rev so a moved tag cannot change the build.
pub const REV: &str = "d21484342a1431b018f41e753b328ad049983649";
pub const VERSION_LINE: &str = "hc 0.1.23";

/// Path of the built binary under the workspace target directory.
pub fn binary(root: &Path) -> PathBuf {
    root.join("target/herdr-core/bin/herdr-core")
}

pub fn run(root: &Path) -> Result<PathBuf, String> {
    let bin = binary(root);
    if version_of(&bin).as_deref() == Some(VERSION_LINE) {
        return Ok(bin);
    }
    let zig_dir = zig::zig_bin_dir("0.16")?;
    let install_root = root.join("target/herdr-core");
    // Run outside the workspace so its `.cargo/config.toml` (GHOSTTY_SOURCE_DIR pointing at the
    // client's ghostty) does not leak into herdr-core's own build.
    let status = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
        .current_dir(std::env::temp_dir())
        .env("PATH", zig::path_with(&zig_dir))
        .env_remove("GHOSTTY_SOURCE_DIR")
        .args(["install", "--git", REPO, "--rev", REV, "--locked", "--force", "--root"])
        .arg(&install_root)
        .arg("herdr-core")
        .status()
        .map_err(|e| format!("cargo install failed to start: {e}"))?;
    if !status.success() {
        return Err(format!("cargo install herdr-core failed: {status}"));
    }
    match version_of(&bin) {
        Some(line) if line == VERSION_LINE => Ok(bin),
        other => Err(format!("built herdr-core reports {other:?}, expected {VERSION_LINE:?}")),
    }
}

fn version_of(bin: &Path) -> Option<String> {
    let output = Command::new(bin).arg("--version").output().ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}
