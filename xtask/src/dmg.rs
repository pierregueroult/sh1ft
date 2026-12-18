//! `cargo xtask dmg`: `target/sh1ft.dmg`, a compressed image holding `sh1ft.app` only.
//!
//! The bundle is signed ad hoc first, inside-out: `Chromium.app` component by component, then the
//! `sh1ft` command, the core's helper app and `sh1ft.app` itself. Chromium keeps the entitlements
//! of its own signing scripts (`chrome/installer/mac/signing/parts.py`, `chrome/app/*.plist`) with
//! the hardened runtime, plus `disable-library-validation` and without the `restrict` flag: ad-hoc
//! code has no Team ID, and spike 03 showed that is the only way such a copy launches.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::bundle::{self, run_tool};

/// Ad hoc until sh1ft has a Developer ID (decision 0003).
const IDENTITY: &str = "-";
/// `parts.py` uses `restrict,library,runtime,kill`; ad hoc drops `restrict` and `library`.
const CHROMIUM_OPTIONS: &str = "runtime,kill";
const DISABLE_LIBRARY_VALIDATION: &str = "com.apple.security.cs.disable-library-validation";
/// `chrome/app/app-entitlements.plist` of a non-branded build.
const APP_ENTITLEMENTS: [&str; 7] = [
    "com.apple.security.device.audio-input",
    "com.apple.security.device.bluetooth",
    "com.apple.security.device.camera",
    "com.apple.security.device.print",
    "com.apple.security.device.usb",
    "com.apple.security.personal-information.location",
    "com.apple.security.personal-information.photos-library",
];
/// `chrome/app/helper-renderer-entitlements.plist` and `helper-gpu-entitlements.plist`.
const JIT_ENTITLEMENTS: [&str; 1] = ["com.apple.security.cs.allow-jit"];

pub fn run(root: &Path) -> Result<PathBuf, String> {
    let app = bundle::run(root)?;
    sign(root, &app)?;
    let dmg = root.join("target/sh1ft.dmg");
    run_tool(
        Command::new("hdiutil")
            .args(["create", "-volname", "sh1ft", "-srcfolder"])
            .arg(&app)
            .args(["-ov", "-format", "UDZO"])
            .arg(&dmg),
    )?;
    Ok(dmg)
}

/// The entitlement files Chromium's components are signed with.
struct Entitlements {
    app: PathBuf,
    jit: PathBuf,
    plain: PathBuf,
}

fn sign(root: &Path, app: &Path) -> Result<(), String> {
    let entitlements = write_entitlements(&root.join("target/chromium/entitlements"))?;
    let contents = app.join("Contents");
    sign_chromium(&contents.join("Helpers/Chromium.app"), &entitlements)?;
    codesign(&contents.join("Helpers/bin/sh1ft-cli"), &[])?;
    codesign(&contents.join("Helpers/Herdr Core.app"), &[])?;
    codesign(app, &[])?;
    run_tool(
        Command::new("codesign")
            .args(["--verify", "--deep", "--strict"])
            .arg(app),
    )
}

/// Libraries, helper tools, helper apps, the framework, then the app.
fn sign_chromium(chromium: &Path, entitlements: &Entitlements) -> Result<(), String> {
    let framework = chromium.join("Contents/Frameworks/Chromium Framework.framework");
    for lib in sorted_entries(&framework.join("Libraries"))? {
        if lib.extension().is_some_and(|ext| ext == "dylib") {
            codesign(&lib, &[])?;
        }
    }
    let helpers = sorted_entries(&framework.join("Helpers"))?;
    let (apps, tools): (Vec<_>, Vec<_>) = helpers
        .into_iter()
        .partition(|path| path.extension().is_some_and(|ext| ext == "app"));
    for tool in tools {
        codesign(&tool, &chromium_args(&entitlements.plain))?;
    }
    for helper in apps {
        let name = helper.file_name().unwrap_or_default().to_string_lossy();
        let plist = if needs_jit(&name) {
            &entitlements.jit
        } else {
            &entitlements.plain
        };
        codesign(&helper, &chromium_args(plist))?;
    }
    codesign(&framework, &[])?;
    codesign(chromium, &chromium_args(&entitlements.app))
}

/// The Renderer and GPU helpers, their Aperitif twins included, run JavaScript and shaders.
fn needs_jit(helper: &str) -> bool {
    helper.ends_with("Renderer).app") || helper.ends_with("GPU).app")
}

fn chromium_args(entitlements: &Path) -> Vec<String> {
    vec![
        "--options".to_owned(),
        CHROMIUM_OPTIONS.to_owned(),
        "--entitlements".to_owned(),
        entitlements.display().to_string(),
    ]
}

fn codesign(path: &Path, args: &[String]) -> Result<(), String> {
    run_tool(
        Command::new("codesign")
            .args(["--force", "--timestamp=none", "--sign", IDENTITY])
            .args(args)
            .arg(path),
    )
}

fn sorted_entries(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let read = fs::read_dir(dir).map_err(|e| format!("read {}: {e}", dir.display()))?;
    let mut entries = read
        .map(|entry| entry.map(|e| e.path()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("read {}: {e}", dir.display()))?;
    entries.sort();
    Ok(entries)
}

fn write_entitlements(dir: &Path) -> Result<Entitlements, String> {
    fs::create_dir_all(dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
    let files = Entitlements {
        app: dir.join("app.plist"),
        jit: dir.join("jit.plist"),
        plain: dir.join("plain.plist"),
    };
    for (path, keys) in [
        (&files.app, &APP_ENTITLEMENTS[..]),
        (&files.jit, &JIT_ENTITLEMENTS[..]),
        (&files.plain, &[][..]),
    ] {
        fs::write(path, plist(keys)).map_err(|e| format!("write {}: {e}", path.display()))?;
        run_tool(Command::new("plutil").args(["-lint", "-s"]).arg(path))?;
    }
    Ok(files)
}

/// An entitlements plist granting `keys`, plus `disable-library-validation`.
fn plist(keys: &[&str]) -> String {
    let mut text = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
         \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n<dict>\n",
    );
    for key in keys.iter().chain([&DISABLE_LIBRARY_VALIDATION]) {
        text.push_str(&format!("\t<key>{key}</key>\n\t<true/>\n"));
    }
    text.push_str("</dict>\n</plist>\n");
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renderer_and_gpu_helpers_get_jit() {
        for helper in [
            "Chromium Helper (Renderer).app",
            "Chromium Helper (GPU).app",
            "Chromium Helper (Aperitif Renderer).app",
            "Chromium Helper (Aperitif GPU).app",
        ] {
            assert!(needs_jit(helper), "{helper}");
        }
        for helper in [
            "Chromium Helper.app",
            "Chromium Helper (Alerts).app",
            "Chromium Helper (Aperitif).app",
            "Chromium Helper (Aperitif Alerts).app",
        ] {
            assert!(!needs_jit(helper), "{helper}");
        }
    }

    #[test]
    fn every_entitlements_file_disables_library_validation() {
        for keys in [&APP_ENTITLEMENTS[..], &JIT_ENTITLEMENTS[..], &[][..]] {
            let text = plist(keys);
            assert!(text.contains(DISABLE_LIBRARY_VALIDATION), "{text}");
            for key in keys {
                assert!(text.contains(&format!("<key>{key}</key>")), "{text}");
            }
        }
        assert!(!CHROMIUM_OPTIONS.contains("restrict"));
        assert!(!CHROMIUM_OPTIONS.contains("library"));
    }
}
