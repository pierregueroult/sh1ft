//! `cargo xtask dmg`: `target/sh1ft.dmg`, a compressed image holding `sh1ft.app` only.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::bundle;

pub fn run(root: &Path) -> Result<PathBuf, String> {
    let app = bundle::run(root)?;
    let dmg = root.join("target/sh1ft.dmg");
    bundle::run_tool(
        Command::new("hdiutil")
            .args(["create", "-volname", "sh1ft", "-srcfolder"])
            .arg(&app)
            .args(["-ov", "-format", "UDZO"])
            .arg(&dmg),
    )?;
    Ok(dmg)
}
