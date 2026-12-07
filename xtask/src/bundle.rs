//! `cargo xtask bundle`: `target/sh1ft.app`, the release client with herdr-core as a helper app.
//!
//! ```text
//! sh1ft.app/Contents/
//!   Info.plist                       dev.sh1ft.app
//!   MacOS/sh1ft
//!   Helpers/Herdr Core.app/Contents/
//!     Info.plist                     dev.sh1ft.herdr-core, LSUIElement (no Dock icon)
//!     MacOS/herdr-core
//! ```

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::{core, zig};

pub fn app_path(root: &Path) -> PathBuf {
    root.join("target/sh1ft.app")
}

pub fn run(root: &Path) -> Result<PathBuf, String> {
    let core_bin = core::run(root)?;
    let client = build_client(root)?;
    let app = app_path(root);
    if app.exists() {
        fs::remove_dir_all(&app).map_err(|e| format!("remove {}: {e}", app.display()))?;
    }
    let contents = app.join("Contents");
    let helper = contents.join("Helpers/Herdr Core.app/Contents");
    let resources = root.join("crates/sh1ft/resources");
    place(&client, &contents.join("MacOS/sh1ft"))?;
    place(&resources.join("Info.plist"), &contents.join("Info.plist"))?;
    place(&core_bin, &helper.join("MacOS/herdr-core"))?;
    place(
        &resources.join("HerdrCore-Info.plist"),
        &helper.join("Info.plist"),
    )?;
    for plist in [contents.join("Info.plist"), helper.join("Info.plist")] {
        run_tool(Command::new("plutil").arg("-lint").arg(&plist))?;
    }
    Ok(app)
}

/// Builds the release client with Zig 0.15 first in `PATH` (its ghostty needs it).
fn build_client(root: &Path) -> Result<PathBuf, String> {
    let zig_dir = zig::zig_bin_dir("0.15")?;
    run_tool(
        Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
            .current_dir(root)
            .env("PATH", zig::path_with(&zig_dir))
            .args(["build", "--release", "-p", "sh1ft", "--bin", "sh1ft"]),
    )?;
    Ok(root.join("target/release/sh1ft"))
}

fn place(from: &Path, to: &Path) -> Result<(), String> {
    let dir = to.parent().expect("bundle paths have a folder");
    fs::create_dir_all(dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
    fs::copy(from, to).map_err(|e| format!("copy {} to {}: {e}", from.display(), to.display()))?;
    Ok(())
}

pub fn run_tool(command: &mut Command) -> Result<(), String> {
    let status = command
        .status()
        .map_err(|e| format!("run {:?}: {e}", command.get_program()))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{:?} failed: {status}", command.get_program()))
    }
}
