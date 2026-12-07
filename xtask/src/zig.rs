//! Locate a Homebrew Zig of a given version (keg-only formulae `zig@0.15`, `zig@0.16`).

use std::path::PathBuf;
use std::process::Command;

/// Directory holding the `zig` binary of `zig@<version>`.
pub fn zig_bin_dir(version: &str) -> Result<PathBuf, String> {
    let formula = format!("zig@{version}");
    let hint = format!("Zig {version} not found: run `brew install {formula}`");
    let output = Command::new("brew")
        .args(["--prefix", &formula])
        .output()
        .map_err(|e| format!("{hint} ({e})"))?;
    if !output.status.success() {
        return Err(hint);
    }
    let prefix = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    let bin = PathBuf::from(prefix).join("bin");
    if bin.join("zig").is_file() { Ok(bin) } else { Err(hint) }
}

/// `PATH` with `dir` first.
pub fn path_with(dir: &std::path::Path) -> std::ffi::OsString {
    let mut paths = vec![dir.to_path_buf()];
    if let Some(current) = std::env::var_os("PATH") {
        paths.extend(std::env::split_paths(&current));
    }
    std::env::join_paths(paths).expect("PATH entries contain no separator")
}
