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
        first_shell: false,
    };
    let (window, cx) = cx.add_window_view(|window, cx| {
        WorkspaceWindow::new(client, Workspace::default(), settings, window, cx)
    });
    cx.dispatch_action(NewTerminal);
    wait_until(cx, &window, "a selected tab with a view", |w, _| {
        w.selected_view().is_some()
    });
    let address = window.read_with(cx, |w, _| {
        w.workspace().focused_address().unwrap().to_owned()
    });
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
        first_shell: false,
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
    let address = window.read_with(cx, |w, _| w.workspace().panes[0].address.clone());
    window.update_in(cx, |w, window, cx| w.adopt(&address, window, cx));
    // Adopting attaches at once, without waiting for another core event.
    let view = window.read_with(cx, |w, _| w.workspace().panes[0].view);
    assert_eq!(view, ViewState::Attached);
    wait_until(cx, &window, "selected with a view", |w, _| {
        w.workspace().focused_address() == Some(address.as_str()) && w.selected_view().is_some()
    });
}

fn open_on<'a>(
    cx: &'a mut TestAppContext,
    iso: &Isolated,
) -> (Entity<WorkspaceWindow>, &'a mut VisualTestContext) {
    let client = block_on(ensure_core(&hc_bin(), &iso.paths, &iso.env)).unwrap();
    let ui_path = iso.dir.path().join("ui.json");
    let settings = WindowSettings {
        shell: "/bin/sh".into(),
        home: iso.dir.path().to_path_buf(),
        ui_path: Some(ui_path.clone()),
        first_shell: false,
    };
    let workspace = Workspace::load(&ui_path);
    cx.add_window_view(|window, cx| WorkspaceWindow::new(client, workspace, settings, window, cx))
}

/// Opening sh1ft again attaches each terminal at the window's size: the program is never
/// squeezed to 80x24 and back (a flicker and a redraw for every agent).
#[gpui::test]
fn reattach_keeps_the_terminal_size(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    cx.update(sh1ft::window::bind_keys);
    let iso = Isolated::new();
    let winches = iso.dir.path().join("winch");
    let (window, vcx) = open_on(cx, &iso);
    vcx.simulate_keystrokes("cmd-t");
    wait_until(vcx, &window, "a first tab", |w, _| {
        w.selected_view().is_some()
    });
    let address = window.read_with(vcx, |w, _| {
        w.workspace().focused_address().unwrap().to_owned()
    });
    let trap = format!(
        "trap 'stty size >> {}' WINCH; echo trap-$((1 + 1))",
        winches.display()
    );
    assert!(iso.hc(&["send", &address, &trap]).status.success());
    wait_until(vcx, &window, "the trap set", |w, cx| {
        w.selected_view()
            .is_some_and(|v| v.read(cx).screen_text().contains("trap-2"))
    });
    // A second window on the same core stands for sh1ft opened again.
    let (again, vcx) = open_on(cx, &iso);
    wait_until(vcx, &again, "the tab attached again", |w, _| {
        w.selected_view().is_some()
    });
    std::thread::sleep(Duration::from_millis(300));
    vcx.run_until_parked();
    let seen = std::fs::read_to_string(&winches).unwrap_or_default();
    assert!(!seen.contains("24 80"), "squeezed to 80x24: {seen:?}");
}

/// Acceptance 1: the first launch, with no terminal yet, opens a shell by itself.
#[gpui::test]
fn first_open_starts_a_shell(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let iso = Isolated::new();
    let client = block_on(ensure_core(&hc_bin(), &iso.paths, &iso.env)).unwrap();
    let settings = WindowSettings {
        shell: "/bin/sh".into(),
        home: iso.dir.path().to_path_buf(),
        ui_path: None,
        first_shell: true,
    };
    let (window, cx) = cx.add_window_view(|window, cx| {
        WorkspaceWindow::new(client, Workspace::default(), settings, window, cx)
    });
    wait_until(cx, &window, "a shell without a key", |w, _| {
        w.selected_view().is_some()
    });
    std::thread::sleep(Duration::from_millis(300));
    cx.run_until_parked();
    assert_eq!(window.read_with(cx, |w, _| w.workspace().tabs.len()), 1);
}

/// A tab the core drops (here a terminal sh1ft did not start, finishing) takes its view along.
#[gpui::test]
fn a_dropped_tab_frees_its_view(cx: &mut TestAppContext) {
    let (iso, window, cx) = open(cx);
    let out = iso.hc(&[
        "run",
        "--bg",
        "--no-parent",
        "--name",
        "other",
        "--",
        "/bin/sh",
    ]);
    assert!(out.status.success(), "{out:?}");
    wait_until(cx, &window, "its tab", |w, _| w.workspace().tabs.len() == 1);
    let address = window.read_with(cx, |w, _| w.workspace().panes[0].address.clone());
    window.update_in(cx, |w, window, cx| w.adopt(&address, window, cx));
    wait_until(cx, &window, "its view", |w, _| w.has_view(&address));
    assert!(iso.hc(&["kill", &address]).status.success());
    wait_until(cx, &window, "tab and view gone", |w, _| {
        w.workspace().tabs.is_empty() && !w.has_view(&address)
    });
}

/// The terminals sh1ft starts carry its label, so only those are removed once finished.
#[gpui::test]
fn new_terminals_carry_the_sh1ft_label(cx: &mut TestAppContext) {
    let (_iso, window, cx) = open(cx);
    cx.simulate_keystrokes("cmd-t");
    wait_until(cx, &window, "a tab", |w, _| w.selected_view().is_some());
    let owned = window.read_with(cx, |w, _| w.workspace().panes[0].owned);
    assert!(owned);
}
