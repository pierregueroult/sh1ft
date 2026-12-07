//! The workspace window against a real, isolated herdr-core.

mod support;

use std::time::{Duration, Instant};

use futures::executor::block_on;
use gpui::{Entity, TestAppContext, VisualTestContext};
use sh1ft::core::ensure_core;
use sh1ft::window::{NewTerminal, WindowSettings, WorkspaceWindow};
use sh1ft::workspace::{ViewState, Workspace};
use support::{Isolated, hc_bin};

/// Runs the app's tasks until `done` holds, letting the core's threads deliver meanwhile.
fn wait_until(
    cx: &mut VisualTestContext,
    window: &Entity<WorkspaceWindow>,
    what: &str,
    done: impl Fn(&WorkspaceWindow, &gpui::App) -> bool,
) {
    let start = Instant::now();
    loop {
        cx.run_until_parked();
        if window.read_with(cx, |w, cx| done(w, cx)) {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "timed out: {what}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[gpui::test]
fn new_terminal_appears_selected_and_attached(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let iso = Isolated::new();
    let client = block_on(ensure_core(&hc_bin(), &iso.paths, &iso.env)).unwrap();
    let settings = WindowSettings {
        shell: "/bin/sh".into(),
        home: iso.dir.path().to_path_buf(),
        ui_path: Some(iso.dir.path().join("ui.json")),
    };
    let (window, cx) = cx.add_window_view(|window, cx| {
        WorkspaceWindow::new(client, Workspace::default(), settings, window, cx)
    });
    cx.dispatch_action(NewTerminal);
    wait_until(cx, &window, "a selected tab with a view", |w, _| {
        w.selected_view().is_some()
    });
    let address = window.read_with(cx, |w, _| w.workspace().selected.clone().unwrap());
    let sent = iso.hc(&["send", &address, "echo ok-$((40 + 2))"]);
    assert!(sent.status.success(), "{sent:?}");
    wait_until(cx, &window, "ok-42 on screen", |w, cx| {
        w.selected_view()
            .is_some_and(|view| view.read(cx).screen_text().contains("ok-42"))
    });
}

fn open(cx: &mut TestAppContext) -> (Isolated, Entity<WorkspaceWindow>, &mut VisualTestContext) {
    cx.executor().allow_parking();
    cx.update(sh1ft::window::bind_keys);
    let iso = Isolated::new();
    let client = block_on(ensure_core(&hc_bin(), &iso.paths, &iso.env)).unwrap();
    let settings = WindowSettings {
        shell: "/bin/sh".into(),
        home: iso.dir.path().to_path_buf(),
        ui_path: None,
    };
    let (window, cx) = cx.add_window_view(|window, cx| {
        WorkspaceWindow::new(client, Workspace::default(), settings, window, cx)
    });
    (iso, window, cx)
}

/// Closing the last tab drops the focused view: the window's keys must still work.
#[gpui::test]
fn keys_work_after_the_last_tab_closes(cx: &mut TestAppContext) {
    let (_iso, window, cx) = open(cx);
    cx.simulate_keystrokes("cmd-t");
    wait_until(cx, &window, "a first tab", |w, _| {
        w.selected_view().is_some()
    });
    cx.simulate_keystrokes("cmd-w");
    wait_until(cx, &window, "no tab left", |w, _| {
        w.workspace().tabs.is_empty()
    });
    cx.simulate_keystrokes("cmd-t");
    wait_until(cx, &window, "a new tab from the keyboard", |w, _| {
        w.selected_view().is_some()
    });
}

/// The `created` event can be handled before the `terminal.run` reply.
#[gpui::test]
fn run_reply_after_created_still_attaches(cx: &mut TestAppContext) {
    let (iso, window, cx) = open(cx);
    let out = iso.hc(&[
        "run",
        "--bg",
        "--no-parent",
        "--name",
        "early",
        "--",
        "/bin/sh",
    ]);
    assert!(out.status.success(), "{out:?}");
    wait_until(cx, &window, "the tab from created", |w, _| {
        w.workspace().tabs.len() == 1
    });
    let address = window.read_with(cx, |w, _| w.workspace().tabs[0].address.clone());
    window.update_in(cx, |w, window, cx| w.adopt(&address, window, cx));
    // Adopting attaches at once, without waiting for another core event.
    let view = window.read_with(cx, |w, _| w.workspace().tabs[0].view);
    assert_eq!(view, ViewState::Attached);
    wait_until(cx, &window, "selected with a view", |w, _| {
        w.workspace().selected.as_deref() == Some(address.as_str()) && w.selected_view().is_some()
    });
}
