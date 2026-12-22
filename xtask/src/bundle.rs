//! `cargo xtask bundle`: `target/sh1ft.app`, the release client with herdr-core as a helper app.
//!
//! ```text
//! sh1ft.app/Contents/
//!   Info.plist                       dev.sh1ft.app
//!   MacOS/sh1ft
//!   Resources/AppIcon.icns           the app icon, drawn from resources/AppIcon.svg
//!   Resources/chromium/LICENSE       Chromium's and ungoogled-chromium's licenses
//!   Resources/playwright/LICENSE     Playwright's license and notice, for its injected script
//!   Resources/playwright/NOTICE
//!   Helpers/bin/sh1ft-cli            the `sh1ft` command, linked into each pane's PATH
//!   Helpers/Herdr Core.app/Contents/
//!     Info.plist                     dev.sh1ft.herdr-core, LSUIElement (no Dock icon)
//!     MacOS/herdr-core
//!   Helpers/Chromium.app             the pinned ungoogled-chromium (`cargo xtask chromium`)
//! ```
//!
//! The bundle is not signed here: `cargo xtask dmg` signs it.

use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

use crate::{chromium, core, zig};

pub fn app_path(root: &Path) -> PathBuf {
    root.join("target/sh1ft.app")
}

pub fn run(root: &Path) -> Result<PathBuf, String> {
    let core_bin = core::run(root)?;
    let chromium_app = chromium::run(root)?;
    let built = build_client(root)?;
    let app = app_path(root);
    remove_under_target(root, &app)?;
    let contents = app.join("Contents");
    for (from, to) in layout(root, &built, &core_bin, &chromium_app, &contents) {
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
fn layout(
    root: &Path,
    built: &Built,
    core_bin: &Path,
    chromium_app: &Path,
    contents: &Path,
) -> Vec<(PathBuf, PathBuf)> {
    let resources = root.join("crates/sh1ft/resources");
    let playwright = root.join("crates/sh1ft-browser/vendor/playwright");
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
        (
            chromium_app.to_path_buf(),
            contents.join("Helpers/Chromium.app"),
        ),
        (
            resources.join("chromium/LICENSE"),
            contents.join("Resources/chromium/LICENSE"),
        ),
        (
            playwright.join("LICENSE"),
            contents.join("Resources/playwright/LICENSE"),
        ),
        (
            playwright.join("NOTICE"),
            contents.join("Resources/playwright/NOTICE"),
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

/// Copies a file, or a whole folder with `ditto` (which keeps the framework's symlinks).
fn place(from: &Path, to: &Path) -> Result<(), String> {
    let dir = to.parent().expect("bundle paths have a folder");
    fs::create_dir_all(dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
    if from.is_dir() {
        return run_tool(Command::new("ditto").arg(from).arg(to));
    }
    fs::copy(from, to).map_err(|e| format!("copy {} to {}: {e}", from.display(), to.display()))?;
    Ok(())
}

/// Removes `path` (file, folder or symlink, never what a symlink points to) if it exists, and
/// only when it lies strictly inside `<root>/target` with no `..` along the way.
pub fn remove_under_target(root: &Path, path: &Path) -> Result<(), String> {
    let target = root.join("target");
    let inside = path.strip_prefix(&target).is_ok_and(|rest| {
        rest.components().next().is_some()
            && rest.components().all(|c| matches!(c, Component::Normal(_)))
    });
    if !inside {
        return Err(format!(
            "refusing to remove {}: not inside {}",
            path.display(),
            target.display()
        ));
    }
    let Ok(meta) = fs::symlink_metadata(path) else {
        return Ok(());
    };
    let removed = if meta.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    };
    removed.map_err(|e| format!("remove {}: {e}", path.display()))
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

/// Runs `command` and returns its standard output; standard error goes to the terminal.
pub fn run_tool_output(command: &mut Command) -> Result<String, String> {
    let output = command
        .stderr(Stdio::inherit())
        .output()
        .map_err(|e| format!("run {:?}: {e}", command.get_program()))?;
    if output.status.success() {
        String::from_utf8(output.stdout)
            .map_err(|e| format!("{:?} printed non-UTF-8: {e}", command.get_program()))
    } else {
        Err(format!(
            "{:?} failed: {}",
            command.get_program(),
            output.status
        ))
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
        let files = layout(
            root,
            &built,
            Path::new("/w/core"),
            Path::new("/w/c.app"),
            contents,
        );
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
    }

    #[test]
    fn chromium_and_its_license_ship_in_the_bundle() {
        let root = Path::new("/w");
        let built = Built {
            client: root.join("target/release/sh1ft"),
            cli: root.join("target/release/sh1ft-cli"),
        };
        let contents = Path::new("/w/target/sh1ft.app/Contents");
        let chromium = root.join("target/chromium/159.0.8154.107-1.1/Chromium.app");
        let files = layout(root, &built, Path::new("/w/core"), &chromium, contents);
        assert!(files.contains(&(chromium.clone(), contents.join("Helpers/Chromium.app"))));
        assert!(files.contains(&(
            root.join("crates/sh1ft/resources/chromium/LICENSE"),
            contents.join("Resources/chromium/LICENSE"),
        )));
        assert_eq!(files.len(), 10);
    }

    #[test]
    fn playwright_notices_ship_in_the_bundle() {
        let root = Path::new("/w");
        let built = Built {
            client: root.join("target/release/sh1ft"),
            cli: root.join("target/release/sh1ft-cli"),
        };
        let contents = Path::new("/w/target/sh1ft.app/Contents");
        let files = layout(
            root,
            &built,
            Path::new("/w/core"),
            Path::new("/w/c.app"),
            contents,
        );
        let vendor = root.join("crates/sh1ft-browser/vendor/playwright");
        for name in ["LICENSE", "NOTICE"] {
            assert!(
                files.contains(&(
                    vendor.join(name),
                    contents.join("Resources/playwright").join(name),
                )),
                "{name}"
            );
        }
    }

    #[test]
    fn only_paths_inside_target_are_removed() {
        let root = Path::new("/w");
        for path in [
            "/w/target",
            "/w/repos/ghostty",
            "/w/target/../repos",
            "/elsewhere/target/x",
        ] {
            assert!(
                remove_under_target(root, Path::new(path)).is_err(),
                "{path}"
            );
        }
        assert!(remove_under_target(root, Path::new("/w/target/chromium/absent")).is_ok());
    }

    #[test]
    fn a_path_inside_a_real_target_is_removed() {
        let root = std::env::temp_dir().join(format!("xtask-remove-{}", std::process::id()));
        let inside = root.join("target/chromium/old");
        let outside = root.join("keep");
        fs::create_dir_all(inside.join("Chromium.app")).expect("create inside");
        fs::create_dir_all(&outside).expect("create outside");
        let refused = remove_under_target(&root, &outside);
        let removed = remove_under_target(&root, &inside);
        let (inside_left, outside_left) = (inside.exists(), outside.exists());
        let _ = fs::remove_dir_all(&root);
        assert!(refused.is_err());
        assert!(outside_left, "a path outside target/ stays");
        assert!(removed.is_ok());
        assert!(!inside_left, "a path inside target/ is removed");
    }
}
