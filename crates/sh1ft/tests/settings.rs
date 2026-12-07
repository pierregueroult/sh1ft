//! The Integrations settings page against fake agent binaries.

use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::{Duration, Instant};

use gpui::{Keystroke, TestAppContext, WindowHandle};
use sh1ft::settings::{AgentPath, SettingsWindow, open_settings};

/// A fake agent binary printing `version_line` for `--version`.
fn fake_bin(dir: &Path, name: &str, version_line: &str) {
    let path = dir.join(name);
    std::fs::write(&path, format!("#!/bin/sh\necho '{version_line}'\n")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn settings_window(cx: &mut TestAppContext) -> WindowHandle<SettingsWindow> {
    let windows = cx.update(|cx| cx.windows());
    assert_eq!(windows.len(), 1, "one settings window");
    windows[0].downcast::<SettingsWindow>().unwrap()
}

/// Runs tasks until no row is still being checked, then returns the rows.
fn checked_rows(cx: &mut TestAppContext) -> Vec<(&'static str, String)> {
    let window = settings_window(cx);
    let start = Instant::now();
    loop {
        cx.run_until_parked();
        let rows = window.read_with(cx, |w, _| w.rows()).unwrap();
        if rows.iter().all(|(_, line)| line != "Checking…") {
            return rows;
        }
        assert!(start.elapsed() < Duration::from_secs(10), "still checking");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn open(cx: &mut TestAppContext, path: &Path) {
    cx.executor().allow_parking();
    let path = OsString::from(path);
    cx.update(|cx| {
        cx.set_global(AgentPath(path));
        open_settings(cx);
    });
}

#[gpui::test]
fn rows_reflect_state(cx: &mut TestAppContext) {
    let bin = tempfile::tempdir().unwrap();
    fake_bin(bin.path(), "claude", "2.1.337 (Claude Code)");
    fake_bin(bin.path(), "vibe", "vibe 2.9.9");
    open(cx, bin.path());
    assert_eq!(
        checked_rows(cx),
        vec![
            (
                "Claude Code",
                "Reports status natively (v2.1.337)".to_string()
            ),
            ("Codex", "Not installed".to_string()),
            (
                "Mistral Vibe",
                "Update to 3.0.0 for status (v2.9.9 installed)".to_string()
            ),
        ]
    );
}

/// Opening again keeps one window and reads the agents again.
#[gpui::test]
fn reopening_keeps_one_window_and_checks_again(cx: &mut TestAppContext) {
    let bin = tempfile::tempdir().unwrap();
    open(cx, bin.path());
    assert_eq!(checked_rows(cx)[1].1, "Not installed");
    fake_bin(bin.path(), "codex", "codex-cli 0.163.0");
    cx.update(open_settings);
    assert_eq!(checked_rows(cx)[1].1, "Reports status natively (v0.163.0)");
}

/// cmd-, pressed in the settings window itself brings it forward, it does not open a second one.
#[gpui::test]
fn settings_key_in_the_settings_window_keeps_one_window(cx: &mut TestAppContext) {
    let bin = tempfile::tempdir().unwrap();
    cx.update(|cx| {
        sh1ft::window::bind_keys(cx);
        sh1ft::settings::init(cx);
    });
    open(cx, bin.path());
    let window = settings_window(cx);
    cx.dispatch_keystroke(window.into(), Keystroke::parse("cmd-,").unwrap());
    cx.run_until_parked();
    settings_window(cx);
}
