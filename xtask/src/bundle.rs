//! `cargo xtask bundle`: `target/sh1ft.app`, the release client with herdr-core as a helper app.
//!
//! ```text
//! sh1ft.app/Contents/
//!   Info.plist                       dev.sh1ft.app
//!   MacOS/sh1ft
//!   Resources/AppIcon.icns           the app icon, drawn from resources/AppIcon.svg
//!   Helpers/bin/sh1ft-cli            the `sh1ft` command, linked into each pane's PATH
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
    let built = build_client(root)?;
    let app = app_path(root);
    if app.exists() {
        fs::remove_dir_all(&app).map_err(|e| format!("remove {}: {e}", app.display()))?;
    }
    let contents = app.join("Contents");
    for (from, to) in layout(root, &built, &core_bin, &contents) {
        place(&from, &to)?;
    }
    let helper = contents.join("Helpers/Herdr Core.app/Contents");
    for plist in [contents.join("Info.plist"), helper.join("Info.plist")] {
        run_tool(Command::new("plutil").arg("-lint").arg(&plist))?;
    }
    Ok(app)
}

/// The release binaries `build_client` makes.
struct Built {
    client: PathBuf,
    cli: PathBuf,
}

/// Each file of the bundle: where it comes from, where it goes under `contents`.
fn layout(root: &Path, built: &Built, core_bin: &Path, contents: &Path) -> Vec<(PathBuf, PathBuf)> {
    let resources = root.join("crates/sh1ft/resources");
    let helper = contents.join("Helpers/Herdr Core.app/Contents");
    vec![
        (built.client.clone(), contents.join("MacOS/sh1ft")),
        (resources.join("Info.plist"), contents.join("Info.plist")),
        (
            resources.join("AppIcon.icns"),
            contents.join("Resources/AppIcon.icns"),
        ),
        (built.cli.clone(), contents.join("Helpers/bin/sh1ft-cli")),
        (core_bin.to_path_buf(), helper.join("MacOS/herdr-core")),
        (
            resources.join("HerdrCore-Info.plist"),
            helper.join("Info.plist"),
        ),
    ]
}

/// Builds the release client and the `sh1ft` command with Zig 0.15 first in `PATH` (the
/// client's ghostty needs it).
fn build_client(root: &Path) -> Result<Built, String> {
    let zig_dir = zig::zig_bin_dir("0.15")?;
    run_tool(
        Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
            .current_dir(root)
            .env("PATH", zig::path_with(&zig_dir))
            .args([
                "build",
                "--release",
                "-p",
                "sh1ft",
                "--bin",
                "sh1ft",
                "-p",
                "sh1ft-cli",
                "--bin",
                "sh1ft-cli",
            ]),
    )?;
    let release = root.join("target/release");
    Ok(Built {
        client: release.join("sh1ft"),
        cli: release.join("sh1ft-cli"),
    })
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_and_the_icon_ship_in_the_bundle() {
        let root = Path::new("/w");
        let built = Built {
            client: root.join("target/release/sh1ft"),
            cli: root.join("target/release/sh1ft-cli"),
        };
        let contents = Path::new("/w/target/sh1ft.app/Contents");
        let files = layout(root, &built, Path::new("/w/core"), contents);
        assert!(files.contains(&(
            root.join("target/release/sh1ft-cli"),
            contents.join("Helpers/bin/sh1ft-cli"),
        )));
        assert!(files.contains(&(
            root.join("target/release/sh1ft"),
            contents.join("MacOS/sh1ft"),
        )));
        assert!(files.contains(&(
            PathBuf::from("/w/core"),
            contents.join("Helpers/Herdr Core.app/Contents/MacOS/herdr-core"),
        )));
        assert!(files.contains(&(
            root.join("crates/sh1ft/resources/AppIcon.icns"),
            contents.join("Resources/AppIcon.icns"),
        )));
        assert_eq!(files.len(), 6);
    }
}
