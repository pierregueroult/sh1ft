//! The workspace window against a real, isolated herdr-core.

mod support;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures::FutureExt;
use futures::executor::block_on;
use gpui::{Entity, TestAppContext, VisualTestContext};
use sh1ft::api::handlers::UiRequest;
use sh1ft::core::ensure_core;
use sh1ft::window::{
    ClosePane, CloseTab, CoreLaunch, MinimizePane, NewTab, Quit, ResizeDown, ResizeUp, RestorePane,
    SplitDown, SplitRight, ToggleControl, ToggleSidebar, WindowSettings, WorkspaceWindow, Zoom,
};
use sh1ft::workspace::{ViewState, Workspace};
use sh1ft_api::{BrowserCommand, Call};
use sh1ft_browser::fleet::profile_dir;
use sh1ft_browser::{Browser, BrowserError};
use support::{Isolated, chromium, hc_bin, processes_on};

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
        core: None,
    };
    let (window, cx) = cx.add_window_view(|window, cx| {
        WorkspaceWindow::new(client, Workspace::default(), settings, window, cx)
    });
    cx.dispatch_action(NewTab);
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
    // Every frame drawn at rest: the assertions read where the layout puts things.
    sh1ft::motion::hold_still();
    cx.executor().allow_parking();
    cx.update(sh1ft::window::bind_keys);
    let iso = Isolated::new();
    let client = block_on(ensure_core(&hc_bin(), &iso.paths, &iso.env)).unwrap();
    let settings = WindowSettings {
        shell: "/bin/sh".into(),
        home: iso.dir.path().to_path_buf(),
        ui_path: None,
        first_shell: false,
        core: None,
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
    sh1ft::motion::hold_still();
    let client = block_on(ensure_core(&hc_bin(), &iso.paths, &iso.env)).unwrap();
    let ui_path = iso.dir.path().join("ui.json");
    let settings = WindowSettings {
        shell: "/bin/sh".into(),
        home: iso.dir.path().to_path_buf(),
        ui_path: Some(ui_path.clone()),
        first_shell: false,
        core: None,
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
        core: None,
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

/// The selected tab's panes, in layout order.
fn leaves(w: &WorkspaceWindow) -> Vec<String> {
    w.workspace()
        .selected_tab()
        .map(|t| t.layout.leaves().into_iter().map(str::to_owned).collect())
        .unwrap_or_default()
}

/// Opens a tab, splits it right, and waits for both panes to have a view: (first, second).
fn tab_split_right(
    cx: &mut VisualTestContext,
    window: &Entity<WorkspaceWindow>,
) -> (String, String) {
    cx.dispatch_action(NewTab);
    wait_until(cx, window, "a first pane", |w, _| {
        w.selected_view().is_some()
    });
    cx.dispatch_action(SplitRight);
    wait_until(cx, window, "two panes with views", |w, _| {
        let panes = leaves(w);
        panes.len() == 2 && panes.iter().all(|a| w.has_view(a))
    });
    let panes = window.read_with(cx, |w, _| leaves(w));
    (panes[0].clone(), panes[1].clone())
}

fn screen(w: &WorkspaceWindow, cx: &gpui::App, address: &str) -> String {
    w.view(address)
        .map(|v| v.read(cx).screen_text())
        .unwrap_or_default()
}

#[gpui::test]
fn split_right_runs_a_shell_beside_and_both_take_input(cx: &mut TestAppContext) {
    let (iso, window, cx) = open(cx);
    let (first, second) = tab_split_right(cx, &window);
    assert_eq!(
        window.read_with(cx, |w, _| w
            .workspace()
            .focused_address()
            .map(str::to_owned)),
        Some(second.clone()),
        "the new pane takes the focus"
    );
    assert!(
        iso.hc(&["send", &first, "echo left-$((1 + 1))"])
            .status
            .success()
    );
    assert!(
        iso.hc(&["send", &second, "echo right-$((2 + 2))"])
            .status
            .success()
    );
    wait_until(cx, &window, "each pane shows its own output", |w, cx| {
        let (a, b) = (screen(w, cx, &first), screen(w, cx, &second));
        a.contains("left-2") && b.contains("right-4") && !a.contains("right-4")
    });
}

#[gpui::test]
fn split_opens_in_the_focused_pane_folder(cx: &mut TestAppContext) {
    let (iso, window, cx) = open(cx);
    let work = iso.dir.path().join("work");
    std::fs::create_dir(&work).unwrap();
    let work = work.canonicalize().unwrap();
    cx.dispatch_action(NewTab);
    wait_until(cx, &window, "a first pane", |w, _| {
        w.selected_view().is_some()
    });
    let first = window.read_with(cx, |w, _| {
        w.workspace().focused_address().unwrap().to_owned()
    });
    let cd = format!("cd '{}'", work.display());
    assert!(iso.hc(&["send", &first, &cd]).status.success());
    wait_until(cx, &window, "the shell in the folder", |w, _| {
        w.workspace()
            .pane(&first)
            .and_then(|p| p.cwd.as_ref())
            .and_then(|c| c.canonicalize().ok())
            .is_some_and(|c| c == work)
    });
    cx.dispatch_action(SplitRight);
    wait_until(cx, &window, "the second pane", |w, _| leaves(w).len() == 2);
    let cwd = window.read_with(cx, |w, _| {
        let second = leaves(w)[1].clone();
        w.workspace().pane(&second).and_then(|p| p.cwd.clone())
    });
    assert_eq!(cwd.and_then(|c| c.canonicalize().ok()), Some(work));
}

/// Three panes in two tasks: the sidebar draws one row per task, in tab order.
#[gpui::test]
fn the_sidebar_lists_tasks_not_panes(cx: &mut TestAppContext) {
    let (_iso, window, cx) = open(cx);
    tab_split_right(cx, &window);
    cx.dispatch_action(NewTab);
    wait_until(cx, &window, "a second task", |w, _| {
        w.workspace().tabs.len() == 2 && w.selected_view().is_some()
    });
    let (rows, tabs, panes) = window.read_with(cx, |w, _| {
        let ws = w.workspace();
        let tabs: Vec<u64> = ws.tabs.iter().map(|t| t.id).collect();
        (w.sidebar_rows(), tabs, ws.panes.len())
    });
    assert_eq!(panes, 3);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows, tabs);
}

#[gpui::test]
fn close_pane_keeps_the_sibling_focused(cx: &mut TestAppContext) {
    let (_iso, window, cx) = open(cx);
    let (first, _second) = tab_split_right(cx, &window);
    cx.dispatch_action(ClosePane);
    wait_until(
        cx,
        &window,
        "one pane left, focused, with its view",
        |w, _| {
            leaves(w) == [first.clone()]
                && w.workspace().focused_address() == Some(first.as_str())
                && w.selected_view().is_some()
        },
    );
}

/// A child lands on its task's shelf with a view of its own; its chip brings it beside its
/// parent; `cmd-w` on its pane asks while it runs, then stops it for good: it leaves the task,
/// its record stays readable, its view goes.
#[gpui::test]
fn closing_a_child_pane_stops_it_for_good(cx: &mut TestAppContext) {
    let (iso, window, cx) = open(cx);
    cx.dispatch_action(NewTab);
    wait_until(cx, &window, "a first tab", |w, _| {
        w.selected_view().is_some()
    });
    let parent = window.read_with(cx, |w, _| {
        w.workspace().focused_address().unwrap().to_owned()
    });
    let out = iso.hc(&["run", "--bg", "--parent", &parent, "--", "/bin/sh"]);
    assert!(out.status.success(), "{out:?}");
    wait_until(
        cx,
        &window,
        "a child on the task's shelf, attached",
        |w, _| {
            let ws = w.workspace();
            let tab = &ws.tabs[0];
            tab.shelf.len() == 1 && w.has_view(&tab.shelf[0].leaf)
        },
    );
    let child = window.read_with(cx, |w, _| w.workspace().tabs[0].shelf[0].leaf.clone());
    window.read_with(cx, |w, _| {
        assert_eq!(
            leaves(w),
            std::slice::from_ref(&parent),
            "never in the tree"
        );
        assert_eq!(w.workspace().focused_address(), Some(parent.as_str()));
    });
    window.update_in(cx, |w, window, cx| w.show_child(&child, window, cx));
    wait_until(cx, &window, "the child open, focused", |w, _| {
        leaves(w) == [parent.clone(), child.clone()]
            && w.workspace().focused_address() == Some(child.as_str())
            && w.has_view(&child)
    });
    cx.dispatch_action(ClosePane);
    assert!(
        window.read_with(cx, |w, _| w.close_pending()),
        "a running command asks first"
    );
    cx.simulate_keystrokes("enter");
    wait_until(cx, &window, "the child stopped, out of its task", |w, _| {
        let ws = w.workspace();
        leaves(w) == [parent.clone()]
            && ws.tabs[0].shelf.is_empty()
            && ws.pane(&child).is_some_and(|p| p.finished)
            && !w.has_view(&child)
    });
    window.read_with(cx, |w, _| {
        let ws = w.workspace();
        assert_eq!(ws.children_of(ws.tabs[0].id).len(), 1, "still readable");
        assert!(!w.close_pending());
    });
}

/// A first task, then a child shell of its pane on its shelf reporting `state` as an agent:
/// the parent's address and the child's.
fn task_with_a_child_agent(
    iso: &Isolated,
    window: &Entity<WorkspaceWindow>,
    cx: &mut VisualTestContext,
    state: &str,
) -> (String, String) {
    cx.dispatch_action(NewTab);
    wait_until(cx, window, "a first tab", |w, _| {
        w.selected_view().is_some()
    });
    let parent = window.read_with(cx, |w, _| {
        w.workspace().focused_address().unwrap().to_owned()
    });
    let out = iso.hc(&["run", "--bg", "--parent", &parent, "--", "/bin/sh"]);
    assert!(out.status.success(), "{out:?}");
    wait_until(cx, window, "a child on the task's shelf", |w, _| {
        w.workspace().tabs[0].shelf.len() == 1
    });
    let child = window.read_with(cx, |w, _| w.workspace().tabs[0].shelf[0].leaf.clone());
    let status = format!("printf '\\033]7501;state={state}:app=test\\033\\\\'");
    assert!(iso.hc(&["send", &child, &status]).status.success());
    wait_until(cx, window, "the child reporting as an agent", |w, _| {
        w.workspace()
            .pane(&child)
            .is_some_and(|p| p.agent && p.status.as_ref().is_some_and(|s| s.state == state))
    });
    (parent, child)
}

/// cmd-w on an idle child agent stops it at once: nothing is lost, nothing to ask.
#[gpui::test]
fn closing_an_idle_child_agent_asks_nothing(cx: &mut TestAppContext) {
    let (iso, window, cx) = open(cx);
    let (parent, child) = task_with_a_child_agent(&iso, &window, cx, "idle");
    window.update_in(cx, |w, window, cx| w.show_child(&child, window, cx));
    wait_until(cx, &window, "the child open, focused", |w, _| {
        w.workspace().focused_address() == Some(child.as_str())
    });
    cx.dispatch_action(ClosePane);
    assert!(
        !window.read_with(cx, |w, _| w.close_pending()),
        "an idle agent goes without a question"
    );
    wait_until(cx, &window, "the child stopped, out of its task", |w, _| {
        let ws = w.workspace();
        leaves(w) == [parent.clone()]
            && ws.tabs[0].shelf.is_empty()
            && ws.pane(&child).is_some_and(|p| p.finished)
    });
}

/// Closing a task stops its working children with it: the task's question is about unsent
/// comments only, and there are none.
#[gpui::test]
fn closing_a_task_stops_its_working_children_without_asking(cx: &mut TestAppContext) {
    let (iso, window, cx) = open(cx);
    let (parent, child) = task_with_a_child_agent(&iso, &window, cx, "working");
    cx.dispatch_action(CloseTab);
    assert!(
        !window.read_with(cx, |w, _| w.close_pending()),
        "a working child asks nothing when its task closes"
    );
    wait_until(cx, &window, "the task and its child gone", |w, _| {
        let ws = w.workspace();
        ws.tabs.is_empty()
            && ws.pane(&parent).is_none_or(|p| p.finished)
            && ws.pane(&child).is_none_or(|p| p.finished)
    });
}

/// A child command that fails stays on its task's shelf with the last screen its view saw;
/// one that ends well leaves on its own.
#[gpui::test]
fn a_failed_child_command_keeps_its_chip_and_its_screen(cx: &mut TestAppContext) {
    let (iso, window, cx) = open(cx);
    cx.dispatch_action(NewTab);
    wait_until(cx, &window, "a first tab", |w, _| {
        w.selected_view().is_some()
    });
    let parent = window.read_with(cx, |w, _| {
        w.workspace().focused_address().unwrap().to_owned()
    });
    for code in [3, 0] {
        let script = format!("sleep 1; exit {code}");
        let out = iso.hc(&[
            "run", "--bg", "--parent", &parent, "--", "/bin/sh", "-c", &script,
        ]);
        assert!(out.status.success(), "{out:?}");
    }
    wait_until(cx, &window, "both children ended", |w, _| {
        let ws = w.workspace();
        let kids = ws.children_of(ws.tabs[0].id);
        kids.len() == 2 && kids.iter().all(|p| p.finished)
    });
    window.read_with(cx, |w, _| {
        let ws = w.workspace();
        let kids = ws.children_of(ws.tabs[0].id);
        let failed = kids.iter().find(|p| p.exit_code == Some(3)).unwrap();
        let fine = kids.iter().find(|p| p.exit_code == Some(0)).unwrap();
        let shelf: Vec<&str> = ws.tabs[0].shelf.iter().map(|s| s.leaf.as_str()).collect();
        assert_eq!(shelf, [failed.address.as_str()], "only the failure stays");
        assert!(w.has_view(&failed.address), "its last screen");
        assert!(!w.has_view(&fine.address));
        assert_eq!(leaves(w), std::slice::from_ref(&parent));
    });
}

/// Reads `stty size` from a pane through a file: (rows, cols).
fn stty_size(
    iso: &Isolated,
    cx: &mut VisualTestContext,
    window: &Entity<WorkspaceWindow>,
    address: &str,
    file: &std::path::Path,
    accept: impl Fn(u16) -> bool,
) -> (u16, u16) {
    let parse = |text: String| {
        let mut parts = text.split_whitespace().map(|n| n.parse::<u16>().ok());
        Some((parts.next()??, parts.next()??))
    };
    let start = Instant::now();
    loop {
        let _ = std::fs::remove_file(file);
        let send = format!("stty size > '{}'", file.display());
        assert!(iso.hc(&["send", address, &send]).status.success());
        let asked = Instant::now();
        while asked.elapsed() < Duration::from_secs(2) {
            cx.run_until_parked();
            if let Some(size) = std::fs::read_to_string(file).ok().and_then(parse)
                && accept(size.1)
            {
                return size;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = window;
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "no stty size from {address}"
        );
    }
}

#[gpui::test]
fn each_pane_gets_its_own_grid(cx: &mut TestAppContext) {
    let (iso, window, cx) = open(cx);
    let file = iso.dir.path().join("size");
    cx.dispatch_action(NewTab);
    wait_until(cx, &window, "a first pane", |w, _| {
        w.selected_view().is_some()
    });
    let first = window.read_with(cx, |w, _| {
        w.workspace().focused_address().unwrap().to_owned()
    });
    let (_, whole) = stty_size(&iso, cx, &window, &first, &file, |_| true);
    assert!(whole > 40, "a wide single pane: {whole}");
    cx.dispatch_action(SplitRight);
    wait_until(cx, &window, "two panes with views", |w, _| {
        leaves(w).len() == 2 && leaves(w).iter().all(|a| w.has_view(a))
    });
    let second = window.read_with(cx, |w, _| leaves(w)[1].clone());
    let half = |cols: u16| cols + 4 >= whole / 2 && cols <= whole / 2 + 1;
    let (_, left) = stty_size(&iso, cx, &window, &first, &file, half);
    let (_, right) = stty_size(&iso, cx, &window, &second, &file, half);
    assert!(half(left) && half(right), "{whole} -> {left} + {right}");
    let (a, b) = window.read_with(cx, |w, _| (w.pane_rect(&first), w.pane_rect(&second)));
    let (a, b) = (a.unwrap(), b.unwrap());
    assert!((a.size.width - b.size.width).abs() <= gpui::px(2.));
    assert!(a.origin.x < b.origin.x);
}

/// The pane's bar sits on top of its card: the terminal gets the rest, its last row whole.
#[gpui::test]
fn the_terminal_area_leaves_room_for_the_bar(cx: &mut TestAppContext) {
    let (iso, window, cx) = open(cx);
    let file = iso.dir.path().join("size");
    cx.dispatch_action(NewTab);
    wait_until(cx, &window, "a first pane", |w, _| {
        w.selected_view().is_some()
    });
    let address = window.read_with(cx, |w, _| {
        w.workspace().focused_address().unwrap().to_owned()
    });
    let card = window.read_with(cx, |w, _| w.pane_rect(&address)).unwrap();
    // Right of the 272 px sidebar; under the main area's padding, the top bar and a gap.
    use sh1ft::theme::{GAP, MAIN_PAD, TOP_BAR};
    assert_eq!(card.origin.x, gpui::px(272.));
    assert_eq!(card.origin.y, gpui::px(MAIN_PAD + TOP_BAR + GAP));
    // The main area's padding on the right and at the bottom, none on the left.
    let viewport = cx.update(|window, _| window.viewport_size());
    assert_eq!(card.size.width, viewport.width - gpui::px(272. + MAIN_PAD));
    assert_eq!(
        card.size.height,
        viewport.height - gpui::px(2. * MAIN_PAD + TOP_BAR + GAP)
    );
    let (_, line_h) = cx.update(|window, cx| sh1ft_term::cell_size(window, cx));
    let expected =
        ((f32::from(card.size.height) - sh1ft::theme::PANE_BAR) / f32::from(line_h)).floor();
    let (rows, _) = stty_size(&iso, cx, &window, &address, &file, |_| true);
    assert_eq!(f32::from(rows), expected, "card {card:?}, line {line_h:?}");
}

/// A pane squeezed as far as the keys go still shows its bar and three rows of terminal.
#[gpui::test]
fn a_pane_resized_to_its_limit_keeps_its_rows(cx: &mut TestAppContext) {
    let (iso, window, cx) = open(cx);
    let file = iso.dir.path().join("size");
    cx.dispatch_action(NewTab);
    wait_until(cx, &window, "a first pane", |w, _| {
        w.selected_view().is_some()
    });
    cx.dispatch_action(SplitDown);
    wait_until(cx, &window, "two panes with views", |w, _| {
        leaves(w).len() == 2 && leaves(w).iter().all(|a| w.has_view(a))
    });
    let panes = window.read_with(cx, |w, _| leaves(w));
    let (_, line_h) = cx.update(|window, cx| sh1ft_term::cell_size(window, cx));
    for (direction, steps) in [("up", 30), ("down", 60)] {
        for _ in 0..steps {
            match direction {
                "up" => cx.dispatch_action(ResizeUp),
                _ => cx.dispatch_action(ResizeDown),
            }
        }
        cx.run_until_parked();
        for pane in &panes {
            let card = window.read_with(cx, |w, _| w.pane_rect(pane)).unwrap();
            let fit = (f32::from(card.size.height) - sh1ft::theme::PANE_BAR) / f32::from(line_h);
            // The grid never asks for fewer than two rows: the rows that really fit say more.
            let shown = fit.floor().max(0.) as u16;
            let (rows, _) = stty_size(&iso, cx, &window, pane, &file, |_| true);
            assert!(
                shown >= 3 && rows >= 3,
                "{direction}: {pane} card {card:?}, {shown} rows fit, {rows} asked"
            );
        }
    }
}

#[gpui::test]
fn relaunch_keeps_the_layout(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    cx.update(sh1ft::window::bind_keys);
    let iso = Isolated::new();
    let (window, vcx) = open_on(cx, &iso);
    let (first, second) = tab_split_right(vcx, &window);
    let (again, vcx) = open_on(cx, &iso);
    wait_until(vcx, &again, "the same split with both views", |w, _| {
        leaves(w) == [first.clone(), second.clone()] && w.has_view(&first) && w.has_view(&second)
    });
}

#[gpui::test]
fn exit_in_a_pane_removes_it(cx: &mut TestAppContext) {
    let (iso, window, cx) = open(cx);
    let (first, second) = tab_split_right(cx, &window);
    assert!(iso.hc(&["send", &second, "exit"]).status.success());
    wait_until(cx, &window, "one pane left", |w, _| {
        leaves(w) == [first.clone()] && !w.has_view(&second)
    });
}

fn prefix_config() -> sh1ft_config::Config {
    sh1ft_config::Config {
        keymap: sh1ft_config::KeymapMode::Prefix,
        ..sh1ft_config::Config::default()
    }
}

/// One pane running `cat -v` with `setup` printed first; returns its address.
fn cat_pane(
    iso: &Isolated,
    cx: &mut VisualTestContext,
    window: &Entity<WorkspaceWindow>,
    setup: &str,
) -> String {
    cx.dispatch_action(NewTab);
    wait_until(cx, window, "a first pane", |w, _| {
        w.selected_view().is_some()
    });
    let address = window.read_with(cx, |w, _| {
        w.workspace().focused_address().unwrap().to_owned()
    });
    let run = format!("{setup}exec cat -v");
    assert!(iso.hc(&["send", &address, &run]).status.success());
    wait_until(cx, window, "cat in the foreground", |w, _| {
        w.workspace()
            .pane(&address)
            .is_some_and(|p| p.program.as_deref() == Some("cat"))
    });
    address
}

#[gpui::test]
fn prefix_split_in_a_real_window(cx: &mut TestAppContext) {
    let (_iso, window, cx) = open(cx);
    window.update(cx, |w, _| w.set_keymap(&prefix_config()));
    cx.dispatch_action(NewTab);
    wait_until(cx, &window, "a first pane", |w, _| {
        w.selected_view().is_some()
    });
    cx.simulate_keystrokes("ctrl-a");
    assert!(window.read_with(cx, |w, _| w.prefix_pending()));
    cx.simulate_keystrokes("-");
    wait_until(cx, &window, "two panes", |w, _| leaves(w).len() == 2);
    assert!(!window.read_with(cx, |w, _| w.prefix_pending()));
}

/// Review Focus 3: the prefix twice reaches a program in kitty keyboard mode in its own form.
#[gpui::test]
fn prefix_twice_reaches_the_program_under_kitty_keys(cx: &mut TestAppContext) {
    let (iso, window, cx) = open(cx);
    window.update(cx, |w, _| w.set_keymap(&prefix_config()));
    let address = cat_pane(&iso, cx, &window, "printf '\\033[>1u'; ");
    cx.simulate_keystrokes("ctrl-a ctrl-a");
    wait_until(cx, &window, "the kitty form of ctrl+a", |w, cx| {
        screen(w, cx, &address).contains("^[[97;5u")
    });
}

/// The owner's `"shift-enter": ["send_text", "\\\n\r"]`.
#[gpui::test]
fn shift_enter_text_binding_sends_its_text(cx: &mut TestAppContext) {
    let (iso, window, cx) = open(cx);
    let mut config = sh1ft_config::Config::default();
    config.keybinds.push((
        sh1ft_config::Trigger::parse("shift-enter").unwrap(),
        sh1ft_config::BindAction::Text("\\\n\r".into()),
    ));
    cx.update(|_, cx| sh1ft::keymap::install(cx, &config));
    let address = cat_pane(&iso, cx, &window, "");
    cx.simulate_keystrokes("shift-enter");
    wait_until(
        cx,
        &window,
        "a backslash echoed then printed by cat",
        |w, cx| {
            let text = screen(w, cx, &address);
            text.lines().filter(|l| l.trim_end() == "\\").count() >= 2
        },
    );
}

/// A printable prefix (tmux users often pick a backtick) pressed twice types it, in the legacy
/// keyboard mode too.
#[gpui::test]
fn printable_prefix_twice_types_it(cx: &mut TestAppContext) {
    let (iso, window, cx) = open(cx);
    let config = sh1ft_config::Config {
        prefix: sh1ft_config::Trigger::parse("`").unwrap(),
        ..prefix_config()
    };
    window.update(cx, |w, _| w.set_keymap(&config));
    let address = cat_pane(&iso, cx, &window, "");
    cx.simulate_keystrokes("`->` `->`");
    wait_until(cx, &window, "the backtick reaches the program", |w, cx| {
        screen(w, cx, &address).lines().any(|l| l.contains('`'))
    });
}

/// A multi-line paste into `cat` (no bracketed paste) waits for enter; escape drops it.
#[gpui::test]
fn risky_paste_waits_for_confirmation(cx: &mut TestAppContext) {
    let (iso, window, cx) = open(cx);
    let address = cat_pane(&iso, cx, &window, "");
    let paste = |cx: &mut VisualTestContext, text: &str| {
        cx.update(|_, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.into())));
        cx.dispatch_action(sh1ft_term::Paste);
    };
    paste(cx, "dropped-1\ndropped-2");
    wait_until(cx, &window, "the paste asks first", |w, _| {
        w.paste_pending()
    });
    cx.simulate_keystrokes("escape");
    assert!(!window.read_with(cx, |w, _| w.paste_pending()));
    paste(cx, "kept-1\nkept-2");
    wait_until(cx, &window, "the paste asks again", |w, _| {
        w.paste_pending()
    });
    cx.simulate_keystrokes("enter");
    wait_until(cx, &window, "both lines reach cat", |w, cx| {
        let text = screen(w, cx, &address);
        text.contains("kept-1") && text.contains("kept-2")
    });
    let text = window.read_with(cx, |w, cx| screen(w, cx, &address));
    assert!(!text.contains("dropped"), "{text}");
    assert!(!window.read_with(cx, |w, _| w.paste_pending()));
}

fn paste_into_focused(cx: &mut VisualTestContext, text: &str) {
    cx.update(|_, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.into())));
    cx.dispatch_action(sh1ft_term::Paste);
}

/// The dialog is modal: a click over a pane behind it neither moves the focus nor reaches it.
#[gpui::test]
fn paste_dialog_blocks_clicks_to_the_panes_behind(cx: &mut TestAppContext) {
    let (_iso, window, cx) = open(cx);
    let (_left, right) = tab_split_right(cx, &window);
    paste_into_focused(cx, "one\ntwo");
    wait_until(cx, &window, "the paste asks first", |w, _| {
        w.paste_pending()
    });
    // The left pane's top-left corner, past the sidebar and the header.
    cx.simulate_click(
        gpui::point(gpui::px(260.), gpui::px(80.)),
        gpui::Modifiers::default(),
    );
    cx.run_until_parked();
    let focused = window.read_with(cx, |w, _| {
        w.workspace().focused_address().map(str::to_owned)
    });
    assert_eq!(focused, Some(right));
    assert!(window.read_with(cx, |w, _| w.paste_pending()));
}

/// Leaving the tab drops the held paste and the keyboard follows the new tab.
#[gpui::test]
fn switching_tabs_drops_the_held_paste(cx: &mut TestAppContext) {
    let (iso, window, cx) = open(cx);
    let address = cat_pane(&iso, cx, &window, "");
    cx.dispatch_action(NewTab);
    wait_until(cx, &window, "a second tab", |w, _| {
        w.workspace().tabs.len() == 2 && w.selected_view().is_some()
    });
    cx.dispatch_action(sh1ft::window::PrevTab);
    wait_until(cx, &window, "back on cat", |w, _| {
        w.workspace().focused_address() == Some(address.as_str())
    });
    paste_into_focused(cx, "gone-1\ngone-2");
    wait_until(cx, &window, "the paste asks first", |w, _| {
        w.paste_pending()
    });
    cx.dispatch_action(sh1ft::window::NextTab);
    cx.run_until_parked();
    assert!(!window.read_with(cx, |w, _| w.paste_pending()));
    let focused = cx.update(|window_cx, cx| {
        window
            .read(cx)
            .selected_view()
            .map(|v| v.read(cx).focus_handle().is_focused(window_cx))
    });
    assert_eq!(
        focused,
        Some(true),
        "the new tab's terminal has the keyboard"
    );
    cx.simulate_keystrokes("enter");
    cx.dispatch_action(sh1ft::window::PrevTab);
    cx.run_until_parked();
    let text = window.read_with(cx, |w, cx| screen(w, cx, &address));
    assert!(!text.contains("gone"), "{text}");
}

/// `cmd-shift-c` and `cmd-f` (or the prefix's `[` and `/`) reach the focused terminal.
#[gpui::test]
fn copy_mode_and_search_reach_the_focused_pane(cx: &mut TestAppContext) {
    let (iso, window, cx) = open(cx);
    let address = cat_pane(&iso, cx, &window, "");
    let view = window
        .read_with(cx, |w, _| w.view(&address).cloned())
        .unwrap();
    cx.dispatch_action(sh1ft::window::CopyMode);
    assert!(view.read_with(cx, |v, _| v.copy_cursor().is_some()));
    cx.simulate_keystrokes("q");
    assert!(view.read_with(cx, |v, _| v.copy_cursor().is_none()));
    cx.dispatch_action(sh1ft::window::Search);
    assert_eq!(
        view.read_with(cx, |v, _| v.search_query().map(str::to_owned)),
        Some(String::new())
    );
    cx.simulate_keystrokes("c a t");
    assert_eq!(
        view.read_with(cx, |v, _| v.search_query().map(str::to_owned)),
        Some("cat".into())
    );
    cx.simulate_keystrokes("escape");
    assert!(view.read_with(cx, |v, _| v.search_query().is_none()));
}

/// Minimize takes the focused pane to the shelf, never the last one; `cmd-alt-1` brings the
/// first chip back, focused. While a pane fills the task, the others show as chips too.
#[gpui::test]
fn minimize_then_restore_brings_the_pane_back(cx: &mut TestAppContext) {
    let (_iso, window, cx) = open(cx);
    let (first, second) = tab_split_right(cx, &window);
    let chips = |w: &WorkspaceWindow| w.workspace().shelf_chips();
    let focused = |w: &WorkspaceWindow| w.workspace().focused_leaf().map(str::to_owned);
    cx.dispatch_action(MinimizePane);
    cx.run_until_parked();
    window.read_with(cx, |w, _| {
        assert_eq!(leaves(w), std::slice::from_ref(&first));
        assert_eq!(chips(w), std::slice::from_ref(&second));
        assert_eq!(focused(w), Some(first.clone()));
    });
    cx.dispatch_action(MinimizePane);
    cx.run_until_parked();
    assert_eq!(
        window.read_with(cx, |w, _| leaves(w)),
        std::slice::from_ref(&first),
        "the last pane stays"
    );
    cx.simulate_keystrokes("cmd-alt-1");
    cx.run_until_parked();
    window.read_with(cx, |w, _| {
        assert_eq!(leaves(w), [first.clone(), second.clone()]);
        assert!(chips(w).is_empty());
        assert_eq!(focused(w), Some(second.clone()));
        assert!(w.has_view(&second));
    });
    cx.dispatch_action(Zoom);
    cx.run_until_parked();
    assert_eq!(
        window.read_with(cx, |w, _| chips(w)),
        std::slice::from_ref(&first)
    );
    cx.dispatch_action(RestorePane(0));
    cx.run_until_parked();
    window.read_with(cx, |w, _| {
        assert!(!w.workspace().selected_tab().unwrap().zoomed);
        assert!(chips(w).is_empty());
        assert_eq!(focused(w), Some(first.clone()));
    });
}

/// `+ Add` lists the diff, nvim and a shell, then the other tasks' panes: picking one moves it
/// here, and its task, left empty, goes.
#[gpui::test]
fn add_moves_another_tasks_pane_here(cx: &mut TestAppContext) {
    let (_iso, window, cx) = open(cx);
    cx.dispatch_action(NewTab);
    wait_until(cx, &window, "a first task", |w, _| {
        w.selected_view().is_some()
    });
    cx.dispatch_action(NewTab);
    wait_until(cx, &window, "a second task, selected", |w, _| {
        w.workspace().tabs.len() == 2
            && w.workspace().selected_index() == Some(1)
            && w.selected_view().is_some()
    });
    let (moved, here) = window.read_with(cx, |w, _| {
        let tabs = &w.workspace().tabs;
        (tabs[0].focused.clone(), tabs[1].focused.clone())
    });
    cx.simulate_keystrokes("cmd-alt-s");
    assert_eq!(
        window.read_with(cx, |w, _| w.palette_query().map(str::to_owned)),
        Some(String::new())
    );
    cx.simulate_keystrokes("down down down down enter");
    cx.run_until_parked();
    window.read_with(cx, |w, _| {
        assert!(!w.palette_open());
        assert_eq!(w.workspace().tabs.len(), 1);
        assert_eq!(leaves(w), [here.clone(), moved.clone()]);
        assert_eq!(w.workspace().focused_leaf(), Some(moved.as_str()));
    });
}

/// `+ Add` with a diff pane focused splits inside the task, never a new one.
#[gpui::test]
fn add_beside_a_focused_diff_stays_in_the_task(cx: &mut TestAppContext) {
    let (iso, window, cx) = open(cx);
    cx.dispatch_action(NewTab);
    wait_until(cx, &window, "a first pane", |w, _| {
        w.selected_view().is_some()
    });
    let address = window.read_with(cx, |w, _| {
        w.workspace().focused_address().unwrap().to_owned()
    });
    let dir = iso.dir.path().to_path_buf();
    let opened =
        cx.update(|win, cx| window.update(cx, |w, cx| w.show_diff(&address, dir.clone(), win, cx)));
    assert_eq!(opened, Some(true));
    let diff = sh1ft::diff::diff_leaf(&address);
    assert_eq!(
        window.read_with(cx, |w, _| w.workspace().focused_leaf().map(str::to_owned)),
        Some(diff.clone())
    );
    cx.dispatch_action(sh1ft::window::AddPane);
    cx.simulate_keystrokes("s h e l l enter");
    wait_until(cx, &window, "a third pane in the task", |w, _| {
        leaves(w).len() == 3 && leaves(w).iter().all(|l| *l == diff || w.has_view(l))
    });
    window.read_with(cx, |w, _| {
        assert_eq!(w.workspace().tabs.len(), 1, "no new task");
        assert_eq!(leaves(w)[..2], [address.clone(), diff.clone()]);
    });
}

/// The palette finds an action by a few letters and runs it on enter.
#[gpui::test]
fn palette_runs_split_right(cx: &mut TestAppContext) {
    let (_iso, window, cx) = open(cx);
    cx.dispatch_action(NewTab);
    wait_until(cx, &window, "a first pane", |w, _| {
        w.selected_view().is_some()
    });
    cx.dispatch_action(sh1ft::window::Palette);
    assert!(window.read_with(cx, |w, _| w.palette_open()));
    cx.simulate_keystrokes("s p l i t space r");
    assert_eq!(
        window.read_with(cx, |w, _| w.palette_query().map(str::to_owned)),
        Some("split r".into())
    );
    cx.simulate_keystrokes("enter");
    assert!(!window.read_with(cx, |w, _| w.palette_open()));
    wait_until(cx, &window, "two panes", |w, _| leaves(w).len() == 2);
}

#[gpui::test]
fn palette_escape_closes_without_typing_into_the_pane(cx: &mut TestAppContext) {
    let (iso, window, cx) = open(cx);
    let address = cat_pane(&iso, cx, &window, "");
    cx.dispatch_action(sh1ft::window::Palette);
    cx.simulate_keystrokes("z z z escape");
    assert!(!window.read_with(cx, |w, _| w.palette_open()));
    cx.simulate_keystrokes("o k enter");
    wait_until(cx, &window, "ok reaches cat", |w, cx| {
        screen(w, cx, &address).contains("ok")
    });
    assert!(!window.read_with(cx, |w, cx| screen(w, cx, &address).contains("zzz")));
}

/// `Tab` on a task scopes the palette to it; `escape` leaves the scope first, then closes.
#[gpui::test]
fn palette_tab_scopes_and_escape_unscopes(cx: &mut TestAppContext) {
    let (_iso, window, cx) = open(cx);
    cx.dispatch_action(NewTab);
    wait_until(cx, &window, "a first task", |w, _| {
        w.selected_view().is_some()
    });
    let task = window.read_with(cx, |w, _| w.workspace().tabs[0].id);
    cx.dispatch_action(sh1ft::window::Palette);
    cx.simulate_keystrokes("tab");
    window.read_with(cx, |w, _| {
        assert!(w.palette_open());
        assert_eq!(w.palette_scope(), Some(task));
    });
    cx.simulate_keystrokes("escape");
    window.read_with(cx, |w, _| {
        assert!(w.palette_open(), "escape leaves the scope, not the palette");
        assert_eq!(w.palette_scope(), None);
    });
    cx.simulate_keystrokes("escape");
    assert!(!window.read_with(cx, |w, _| w.palette_open()));
}

/// `backspace` edits a scoped query, and on an empty one goes back to everything.
#[gpui::test]
fn palette_backspace_leaves_the_scope_on_an_empty_query(cx: &mut TestAppContext) {
    let (_iso, window, cx) = open(cx);
    cx.dispatch_action(NewTab);
    wait_until(cx, &window, "a first task", |w, _| {
        w.selected_view().is_some()
    });
    let task = window.read_with(cx, |w, _| w.workspace().tabs[0].id);
    cx.dispatch_action(sh1ft::window::Palette);
    cx.simulate_keystrokes("tab d backspace");
    window.read_with(cx, |w, _| {
        assert_eq!(w.palette_query(), Some(""));
        assert_eq!(w.palette_scope(), Some(task), "a typed letter goes first");
    });
    cx.simulate_keystrokes("backspace");
    window.read_with(cx, |w, _| {
        assert!(w.palette_open());
        assert_eq!(w.palette_scope(), None);
    });
}

/// `cmd-enter` starts a task from the query wherever the selection is.
#[gpui::test]
fn palette_cmd_enter_starts_a_task_from_anywhere(cx: &mut TestAppContext) {
    let (_iso, window, cx) = open(cx);
    cx.dispatch_action(NewTab);
    wait_until(cx, &window, "a first task", |w, _| {
        w.selected_view().is_some()
    });
    cx.dispatch_action(sh1ft::window::Palette);
    cx.simulate_keystrokes("s p l i t");
    cx.simulate_keystrokes("cmd-enter");
    assert!(!window.read_with(cx, |w, _| w.palette_open()));
    wait_until(cx, &window, "a second task", |w, _| {
        w.workspace().tabs.len() == 2
    });
    assert_eq!(window.read_with(cx, |w, _| leaves(w).len()), 1, "no split");
}

/// While the palette is open, bound keys do nothing behind it: no paste, no closed pane.
#[gpui::test]
fn palette_blocks_bound_keys_behind_it(cx: &mut TestAppContext) {
    let (iso, window, cx) = open(cx);
    let address = cat_pane(&iso, cx, &window, "");
    cx.update(|_, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string("leaked".into())));
    cx.dispatch_action(sh1ft::window::Palette);
    cx.simulate_keystrokes("cmd-v cmd-w");
    cx.run_until_parked();
    assert!(window.read_with(cx, |w, _| w.palette_open()));
    assert_eq!(
        window.read_with(cx, |w, _| leaves(w)),
        std::slice::from_ref(&address)
    );
    cx.simulate_keystrokes("escape o k enter");
    wait_until(cx, &window, "ok reaches cat", |w, cx| {
        screen(w, cx, &address).contains("ok")
    });
    assert!(!window.read_with(cx, |w, cx| screen(w, cx, &address).contains("leaked")));
}

/// A window whose settings say how to start the core again.
fn open_with_core(
    cx: &mut TestAppContext,
) -> (Isolated, Entity<WorkspaceWindow>, &mut VisualTestContext) {
    cx.executor().allow_parking();
    cx.update(sh1ft::window::bind_keys);
    let iso = Isolated::new();
    let client = block_on(ensure_core(&hc_bin(), &iso.paths, &iso.env)).unwrap();
    let settings = WindowSettings {
        shell: "/bin/sh".into(),
        home: iso.dir.path().to_path_buf(),
        ui_path: None,
        first_shell: false,
        core: Some(CoreLaunch {
            bin: hc_bin(),
            paths: iso.paths.clone(),
            env: iso.env.clone(),
        }),
    };
    let (window, cx) = cx.add_window_view(|window, cx| {
        WorkspaceWindow::new(client, Workspace::default(), settings, window, cx)
    });
    (iso, window, cx)
}

/// Two new tabs asked for back to back: both open, the second ends up in front.
#[gpui::test]
fn two_fast_new_tabs_both_get_selected_in_turn(cx: &mut TestAppContext) {
    let (_iso, window, cx) = open(cx);
    cx.dispatch_action(NewTab);
    cx.dispatch_action(NewTab);
    wait_until(cx, &window, "two tabs, the second selected", |w, _| {
        let ws = w.workspace();
        ws.tabs.len() == 2 && ws.selected_index() == Some(1)
    });
}

/// The core goes away: the window says so, starts a new core and goes on working.
#[gpui::test]
fn window_reconnects_after_the_core_stops(cx: &mut TestAppContext) {
    let (iso, window, cx) = open_with_core(cx);
    cx.dispatch_action(NewTab);
    wait_until(cx, &window, "a first pane", |w, _| {
        w.selected_view().is_some()
    });
    let stopped = iso.hc(&["server", "stop"]);
    assert!(stopped.status.success(), "{stopped:?}");
    wait_until(cx, &window, "the notice shows", |w, cx| {
        w.notice(cx).is_some()
    });
    // The retry waits on the app's clock: move it on while the core starts again.
    let start = Instant::now();
    while window.read_with(cx, |w, cx| w.notice(cx).is_some()) {
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "timed out: connected again"
        );
        cx.executor().advance_clock(Duration::from_millis(500));
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(20));
    }
    let tabs = window.read_with(cx, |w, _| w.workspace().tabs.len());
    cx.dispatch_action(NewTab);
    wait_until(cx, &window, "a new tab with a view", |w, _| {
        w.workspace().tabs.len() == tabs + 1 && w.selected_view().is_some()
    });
    let address = window.read_with(cx, |w, _| {
        w.workspace().focused_address().unwrap().to_owned()
    });
    assert!(
        iso.hc(&["send", &address, "echo back-$((20 + 1))"])
            .status
            .success()
    );
    wait_until(cx, &window, "the new shell answers", |w, cx| {
        screen(w, cx, &address).contains("back-21")
    });
}

/// The waits between attempts to start the core again: 0.5 s, doubling, capped at 5 s.
#[test]
fn reconnect_waits_grow_to_five_seconds() {
    use sh1ft::window::retry_delay;
    let ms = |n| retry_delay(n).as_millis();
    assert_eq!(
        [ms(0), ms(1), ms(2), ms(3), ms(4)],
        [500, 1000, 2000, 4000, 5000]
    );
    assert_eq!(ms(40), 5000);
    assert_eq!(ms(u32::MAX), 5000);
}

/// The spec's window notice: config problems show as one line with their count.
#[gpui::test]
fn config_problems_show_a_notice_with_a_count(cx: &mut TestAppContext) {
    let (iso, window, cx) = open(cx);
    assert_eq!(window.read_with(cx, |w, cx| w.notice(cx)), None);
    let problem = |message: &str| sh1ft_config::Problem {
        file: None,
        message: message.into(),
    };
    cx.update(|_, cx| {
        cx.set_global(sh1ft::appearance::ConfigState {
            config: sh1ft_config::Config::default(),
            sources: sh1ft_config::Sources::for_home(iso.dir.path(), None),
            dark: std::cell::Cell::new(true),
            problems: vec![problem("theme not found: nope"), problem("font-size: big")],
        });
    });
    cx.run_until_parked();
    let notice = window.read_with(cx, |w, cx| w.notice(cx).map(|n| n.to_string()));
    assert_eq!(notice.as_deref(), Some("2 config problems"));
}

/// Runs the app's tasks, with the core's threads delivering, until `done` holds.
fn wait_for(cx: &mut VisualTestContext, what: &str, done: impl Fn() -> bool) {
    let start = Instant::now();
    loop {
        cx.run_until_parked();
        if done() {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "timed out: {what}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The core answers on its socket.
fn core_answers(iso: &Isolated) -> bool {
    sh1ft_hc::Client::connect(&iso.paths.socket).is_ok()
}

/// Quitting stops every terminal and the core, leaves the clean-quit marker, and the window
/// does not start the core again.
#[gpui::test]
fn quit_stops_every_terminal(cx: &mut TestAppContext) {
    let (iso, window, cx) = open_with_core(cx);
    let (_first, _second) = tab_split_right(cx, &window);
    let run = sh1ft::core::run_dir(&iso.paths);
    cx.dispatch_action(Quit);
    assert!(
        !window.read_with(cx, |w, _| w.quit_pending()),
        "nothing to ask"
    );
    wait_for(cx, "the clean-quit marker", || {
        run.join("clean-quit").exists()
    });
    assert!(!core_answers(&iso), "the core stopped");
    // The reconnect waits on the app's clock: move it past a few attempts.
    for _ in 0..10 {
        cx.executor().advance_clock(Duration::from_millis(500));
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!core_answers(&iso), "no core started again after the quit");
    // The next start finds nothing to reattach.
    let client = block_on(ensure_core(&hc_bin(), &iso.paths, &iso.env)).unwrap();
    let left = block_on(client.list(true)).unwrap();
    assert!(left.is_empty(), "{left:?}");
}

/// Quitting ends every task's browser, profile deleted, before the clean-quit marker says the
/// quit is done. One Chromium is stopped, so its end takes the 5 s grace and the kill, far
/// longer than the terminals take.
#[gpui::test]
fn quit_ends_every_browser(cx: &mut TestAppContext) {
    let (iso, window, cx) = open_with_browsers(cx);
    cx.dispatch_action(NewTab);
    cx.dispatch_action(NewTab);
    wait_until(cx, &window, "two tasks with a view", |w, _| {
        let ws = w.workspace();
        ws.tabs.len() == 2 && ws.panes.iter().all(|p| w.has_view(&p.address))
    });
    let tasks: Vec<String> = window.read_with(cx, |w, _| {
        w.workspace().tabs.iter().map(|t| t.key.clone()).collect()
    });
    let profiles: Vec<_> = tasks.iter().map(|t| profile_of(&iso, t)).collect();
    let browsers: Vec<_> = tasks
        .iter()
        .map(|task| start_browser(cx, &window, task))
        .collect();
    stop_process(browsers[0].pid());
    for profile in &profiles {
        assert!(!processes_on(profile).is_empty(), "{}", profile.display());
    }
    let run = sh1ft::core::run_dir(&iso.paths);
    cx.dispatch_action(Quit);
    // The marker follows the terminals alone, not the stopped Chromium.
    wait_for(cx, "the clean-quit marker", || {
        run.join("clean-quit").exists()
    });
    wait_for(cx, "every profile deleted", || {
        profiles
            .iter()
            .all(|profile| std::fs::symlink_metadata(profile).is_err())
    });
    for profile in &profiles {
        assert_eq!(processes_on(profile), "", "{}", profile.display());
    }
}

/// The cap holds when starts run side by side: with four browsers live, two more started back
/// to back stop the two idle the longest, and no more than four Chromium run once they settle.
#[gpui::test]
fn two_starts_at_the_cap_leave_four_browsers(cx: &mut TestAppContext) {
    let (iso, window, cx) = open_with_browsers(cx);
    for _ in 0..6 {
        cx.dispatch_action(NewTab);
    }
    wait_until(cx, &window, "six tasks", |w, _| {
        w.workspace().tabs.len() == 6
    });
    let tasks: Vec<String> = window.read_with(cx, |w, _| {
        w.workspace().tabs.iter().map(|t| t.key.clone()).collect()
    });
    let profiles: Vec<_> = tasks.iter().map(|t| profile_of(&iso, t)).collect();
    for task in &tasks[..4] {
        start_browser(cx, &window, task);
    }

    let out = Arc::new(Mutex::new(Vec::new()));
    window.update(cx, |w, cx| {
        for task in &tasks[4..] {
            let start = w.browser_for(task, cx);
            let out = out.clone();
            cx.spawn(async move |_, _| {
                let started = start.await.is_ok();
                out.lock().unwrap().push(started);
            })
            .detach();
        }
    });
    wait_for(cx, "both starts", || out.lock().unwrap().len() == 2);
    assert_eq!(*out.lock().unwrap(), [true, true]);
    let running = || {
        profiles
            .iter()
            .filter(|p| !processes_on(p).is_empty())
            .count()
    };
    wait_for(cx, "back to four Chromium", || running() <= 4);
    assert_eq!(running(), 4);
    for (profile, expected) in profiles.iter().zip([false, false, true, true, true, true]) {
        assert_eq!(
            !processes_on(profile).is_empty(),
            expected,
            "{}",
            profile.display()
        );
    }
    assert!(profiles[0].is_dir(), "a stopped browser keeps its profile");

    cx.dispatch_action(Quit);
    wait_for(cx, "every Chromium gone", || running() == 0);
}

/// An agent at work: quitting asks first. Escape keeps everything, enter quits.
#[gpui::test]
fn quit_with_a_working_agent_asks_first(cx: &mut TestAppContext) {
    let (iso, window, cx) = open_with_core(cx);
    cx.dispatch_action(NewTab);
    wait_until(cx, &window, "a first pane", |w, _| {
        w.selected_view().is_some()
    });
    let address = window.read_with(cx, |w, _| {
        w.workspace().focused_address().unwrap().to_owned()
    });
    let status = "printf '\\033]7501;state=working:app=test\\033\\\\'";
    assert!(iso.hc(&["send", &address, status]).status.success());
    wait_until(cx, &window, "one agent working", |w, _| {
        w.busy_agents() == 1
    });
    cx.dispatch_action(Quit);
    wait_until(cx, &window, "the quit asks first", |w, _| w.quit_pending());
    cx.simulate_keystrokes("escape");
    assert!(!window.read_with(cx, |w, _| w.quit_pending()));
    cx.run_until_parked();
    assert!(core_answers(&iso), "escape keeps the core");
    assert!(window.read_with(cx, |w, _| w.workspace().pane(&address).is_some()));
    cx.dispatch_action(Quit);
    wait_until(cx, &window, "the quit asks again", |w, _| w.quit_pending());
    cx.simulate_keystrokes("enter");
    let run = sh1ft::core::run_dir(&iso.paths);
    wait_for(cx, "the clean-quit marker", || {
        run.join("clean-quit").exists()
    });
    assert!(!core_answers(&iso), "the core stopped");
}

#[test]
fn quit_question_counts_the_agents() {
    use sh1ft::window::quit_question;
    assert_eq!(
        quit_question(1, 0),
        "1 agent is still working. Quit anyway?"
    );
    assert_eq!(
        quit_question(2, 0),
        "2 agents are still working. Quit anyway?"
    );
}

#[test]
fn quit_question_counts_the_unsent_comments() {
    use sh1ft::window::quit_question;
    assert_eq!(
        quit_question(0, 1),
        "1 unsent comment will be discarded. Quit anyway?"
    );
    assert_eq!(
        quit_question(2, 3),
        "2 agents are still working and 3 unsent comments will be discarded. Quit anyway?"
    );
}

/// A new tab asked for while the quit stops the terminals starts nothing: a kept terminal
/// created after the stop listed them would come back at the next start.
#[gpui::test]
fn new_tab_while_quitting_starts_nothing(cx: &mut TestAppContext) {
    let (iso, window, cx) = open_with_core(cx);
    cx.dispatch_action(NewTab);
    wait_until(cx, &window, "a first pane", |w, _| {
        w.selected_view().is_some()
    });
    let address = window.read_with(cx, |w, _| {
        w.workspace().focused_address().unwrap().to_owned()
    });
    // Slow to die: the kill has to go past hangup and terminate, which keeps the quit busy.
    let stubborn = "trap '' HUP TERM; while :; do /bin/sleep 1; done";
    assert!(iso.hc(&["send", &address, stubborn]).status.success());
    std::thread::sleep(Duration::from_millis(300));
    cx.dispatch_action(Quit);
    assert!(window.read_with(cx, |w, _| w.quitting()));
    cx.dispatch_action(NewTab);
    let run = sh1ft::core::run_dir(&iso.paths);
    wait_for(cx, "the clean-quit marker", || {
        run.join("clean-quit").exists()
    });
    let client = block_on(ensure_core(&hc_bin(), &iso.paths, &iso.env)).unwrap();
    let left = block_on(client.list(true)).unwrap();
    assert!(left.is_empty(), "{left:?}");
}

/// The app's global `Quit` handler (what GPUI calls with nothing focused) goes through the
/// workspace's quit: it asks while agents work, it never quits behind the terminals' back.
#[gpui::test]
fn global_quit_goes_through_the_workspace(cx: &mut TestAppContext) {
    let (iso, window, cx) = open_with_core(cx);
    cx.dispatch_action(NewTab);
    wait_until(cx, &window, "a first pane", |w, _| {
        w.selected_view().is_some()
    });
    let address = window.read_with(cx, |w, _| {
        w.workspace().focused_address().unwrap().to_owned()
    });
    let status = "printf '\\033]7501;state=working:app=test\\033\\\\'";
    assert!(iso.hc(&["send", &address, status]).status.success());
    wait_until(cx, &window, "one agent working", |w, _| {
        w.busy_agents() == 1
    });
    cx.cx.update(sh1ft::app::quit);
    cx.run_until_parked();
    assert!(
        window.read_with(cx, |w, _| w.quit_pending()),
        "it asks first"
    );
    assert!(!window.read_with(cx, |w, _| w.quitting()));
    cx.simulate_keystrokes("enter");
    let run = sh1ft::core::run_dir(&iso.paths);
    wait_for(cx, "the clean-quit marker", || {
        run.join("clean-quit").exists()
    });
}

/// With nothing focused GPUI gives `Quit` to the app's global handler only, while the window is
/// still held: the handler must still reach the workspace's quit, not quit behind its back.
#[gpui::test]
fn unfocused_quit_goes_through_the_workspace(cx: &mut TestAppContext) {
    use gpui::AppContext as _;
    cx.executor().allow_parking();
    cx.update(sh1ft::window::bind_keys);
    cx.update(sh1ft::app::install_quit);
    let iso = Isolated::new();
    let client = block_on(ensure_core(&hc_bin(), &iso.paths, &iso.env)).unwrap();
    let settings = WindowSettings {
        shell: "/bin/sh".into(),
        home: iso.dir.path().to_path_buf(),
        ui_path: None,
        first_shell: false,
        core: Some(CoreLaunch {
            bin: hc_bin(),
            paths: iso.paths.clone(),
            env: iso.env.clone(),
        }),
    };
    let (root, cx) = cx.add_window_view(|window, cx| {
        let workspace =
            cx.new(|cx| WorkspaceWindow::new(client, Workspace::default(), settings, window, cx));
        sh1ft::app::Root::ready(workspace)
    });
    let window = root.read_with(cx, |root, _| root.workspace().unwrap());
    cx.update(|window, _| window.blur());
    cx.run_until_parked();
    cx.dispatch_action(Quit);
    assert!(
        window.read_with(cx, |w, _| w.quitting()),
        "the workspace's quit ran"
    );
    let run = sh1ft::core::run_dir(&iso.paths);
    wait_for(cx, "the clean-quit marker", || {
        run.join("clean-quit").exists()
    });
}

/// The token bound to `address` in the tokens file.
fn token_of(file: &std::path::Path, address: &str) -> Option<String> {
    let text = std::fs::read_to_string(file).ok()?;
    let map: std::collections::BTreeMap<String, String> = serde_json::from_str(&text).ok()?;
    map.into_iter().find(|(_, t)| t == address).map(|(k, _)| k)
}

/// Each shell sh1ft opens reaches the API: its socket, its own token (bound to its terminal,
/// dropped with its pane, cleared by a clean quit) and the `sh1ft` command first on its `PATH`,
/// still after the login shell's `path_helper`.
#[gpui::test]
fn each_pane_gets_its_api_token(cx: &mut TestAppContext) {
    use sh1ft::api::shell_env::ShellEnv;
    use sh1ft::api::tokens::{ApiTokens, FILE, Tokens};
    use std::os::unix::fs::PermissionsExt;

    let (iso, window, cx) = open_with_core(cx);
    let run = sh1ft::core::run_dir(&iso.paths);
    let file = run.join(FILE);
    let shell_env = ShellEnv::new(&run, iso.env["PATH"].clone());
    std::fs::create_dir_all(&shell_env.bin_dir).unwrap();
    let command = shell_env.bin_dir.join("sh1ft");
    std::fs::write(&command, "#!/bin/sh\necho fake-cli-ran\n").unwrap();
    std::fs::set_permissions(&command, std::fs::Permissions::from_mode(0o755)).unwrap();
    cx.update(|_, cx| {
        cx.set_global(shell_env.clone());
        cx.set_global(ApiTokens::new(Tokens::load(file.clone())));
    });

    cx.dispatch_action(NewTab);
    wait_until(cx, &window, "a first pane", |w, _| {
        w.selected_view().is_some()
    });
    let address = window.read_with(cx, |w, _| {
        w.workspace().focused_address().unwrap().to_owned()
    });
    let token = token_of(&file, &address).expect("a token bound to the pane");
    let line = format!(
        "[ \"$SH1FT_SOCKET\" = '{}' ] && echo sock-ok; \
         [ \"$SH1FT_TOKEN\" = '{token}' ] && echo token-ok; \
         [ \"$(command -v sh1ft)\" = '{}' ] && echo path-ok; sh1ft",
        shell_env.socket.display(),
        command.display(),
    );
    assert!(iso.hc(&["send", &address, &line]).status.success());
    wait_until(cx, &window, "the pane sees the API", |w, cx| {
        let s = screen(w, cx, &address);
        ["sock-ok", "token-ok", "path-ok", "fake-cli-ran"]
            .iter()
            .all(|m| s.contains(m))
    });

    cx.dispatch_action(ClosePane);
    wait_until(cx, &window, "the pane is gone", |w, _| {
        w.workspace().pane(&address).is_none()
    });
    assert_eq!(token_of(&file, &address), None, "its token went with it");

    cx.dispatch_action(NewTab);
    wait_until(cx, &window, "a second pane", |w, _| {
        w.selected_view().is_some()
    });
    let second = window.read_with(cx, |w, _| {
        w.workspace().focused_address().unwrap().to_owned()
    });
    assert!(token_of(&file, &second).is_some());
    // A token whose terminal no pane shows (it ended before its pane appeared): only the clean
    // quit's clear drops it.
    cx.update(|_, cx| {
        let issued = cx.global::<ApiTokens>().issue();
        issued.bind("t-without-pane", None).unwrap();
    });
    assert!(token_of(&file, "t-without-pane").is_some());
    cx.dispatch_action(Quit);
    wait_for(cx, "the clean-quit marker", || {
        run.join("clean-quit").exists()
    });
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "{}");
}

/// A repository named like a client's demo, its one file edited since the commit.
fn edited_repo(iso: &Isolated) -> std::path::PathBuf {
    let path = iso.dir.path().join("hotel-vaulnaire-demo");
    std::fs::create_dir(&path).unwrap();
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(&path)
            .args(["-c", "user.name=Hôtel Vaulnaire"])
            .args(["-c", "user.email=vaulnaire@example.invalid"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
    };
    git(&["init", "-q", "-b", "main"]);
    std::fs::write(path.join("rooms.txt"), "Chambre 11\n").unwrap();
    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "list the rooms"]);
    std::fs::write(path.join("rooms.txt"), "Chambre 11\nChambre 12\n").unwrap();
    path
}

/// Types `text` into the open comment input, then adds it.
fn type_comment(cx: &mut VisualTestContext, text: &str) {
    cx.dispatch_action(sh1ft::diff::Comment);
    let keys: Vec<String> = text
        .chars()
        .map(|c| match c {
            ' ' => "space".to_owned(),
            c => c.to_string(),
        })
        .collect();
    cx.simulate_keystrokes(&keys.join(" "));
    cx.simulate_keystrokes("enter");
}

/// A program that waits on a question refuses the comments: the refusal shows in the diff
/// pane's header and the comments stay, nothing typed into the program.
#[gpui::test]
fn blocked_send_keeps_comments(cx: &mut TestAppContext) {
    let (iso, window, cx) = open(cx);
    let repo = edited_repo(&iso);
    let address = cat_pane(
        &iso,
        cx,
        &window,
        "printf '\\033]7501;state=blocked:kind=question\\033\\\\'; ",
    );
    wait_until(cx, &window, "the program reports blocked", |w, _| {
        w.workspace()
            .pane(&address)
            .and_then(|p| p.status.as_ref())
            .is_some_and(|s| s.state == "blocked")
    });
    let opened = cx
        .update(|win, cx| window.update(cx, |w, cx| w.show_diff(&address, repo.clone(), win, cx)));
    assert_eq!(opened, Some(true));
    let diff_leaf = sh1ft::diff::diff_leaf(&address);
    wait_until(cx, &window, "the diff of rooms.txt", |w, cx| {
        w.diff_view(&address).is_some_and(|v| {
            let v = v.read(cx);
            !v.loading() && v.state().current_line().is_some()
        })
    });
    assert_eq!(
        window.read_with(cx, |w, _| leaves(w)),
        vec![address.clone(), diff_leaf.clone()]
    );
    assert_eq!(
        window.read_with(cx, |w, _| w.workspace().focused_leaf().map(str::to_owned)),
        Some(diff_leaf)
    );
    // A second show focuses the one open.
    let again = cx
        .update(|win, cx| window.update(cx, |w, cx| w.show_diff(&address, repo.clone(), win, cx)));
    assert_eq!(again, Some(false));

    type_comment(cx, "keep 11");
    cx.dispatch_action(sh1ft::diff::NextLine);
    type_comment(cx, "number the new room");
    let comments = |w: &WorkspaceWindow, cx: &gpui::App| {
        w.diff_view(&address)
            .map(|v| v.read(cx).comments().to_vec())
            .unwrap_or_default()
    };
    let added = window.read_with(cx, |w, cx| comments(w, cx));
    assert_eq!(added.len(), 2, "{added:?}");
    assert_eq!(added[1].quoted, "+ Chambre 12");
    assert_eq!(added[1].line_no, Some(2));

    // A read error stays from an earlier refresh: the refusal still shows, first.
    std::fs::rename(repo.join(".git"), repo.join("git-away")).unwrap();
    cx.dispatch_action(sh1ft::diff::Refresh);
    let notices = |w: &WorkspaceWindow, cx: &gpui::App| {
        w.diff_view(&address)
            .map(|v| v.read(cx).notices())
            .unwrap_or_default()
    };
    wait_until(cx, &window, "the read error in the header", |w, cx| {
        w.diff_view(&address).is_some_and(|v| !v.read(cx).loading()) && !notices(w, cx).is_empty()
    });
    assert_eq!(window.read_with(cx, |w, cx| comments(w, cx)), added);

    cx.dispatch_action(sh1ft::diff::Send);
    wait_until(cx, &window, "the refusal in the header", |w, cx| {
        notices(w, cx)
            .first()
            .is_some_and(|n| n.contains("blocked"))
    });
    assert_eq!(window.read_with(cx, |w, cx| notices(w, cx)).len(), 2);
    assert_eq!(window.read_with(cx, |w, cx| comments(w, cx)), added);
    let text = window.read_with(cx, |w, cx| screen(w, cx, &address));
    assert!(!text.contains("Review comments"), "{text}");

    // Escape with unsent comments asks first; escape again keeps the pane and its comments.
    let leaf = sh1ft::diff::diff_leaf(&address);
    cx.dispatch_action(sh1ft::diff::Close);
    assert!(window.read_with(cx, |w, _| w.close_pending()));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(!window.read_with(cx, |w, _| w.close_pending()));
    assert!(window.read_with(cx, |w, _| leaves(w).contains(&leaf)));
    assert_eq!(window.read_with(cx, |w, cx| comments(w, cx)), added);
    // Enter discards them with the pane.
    cx.dispatch_action(sh1ft::diff::Close);
    assert!(window.read_with(cx, |w, _| w.close_pending()));
    cx.simulate_keystrokes("enter");
    wait_until(cx, &window, "the diff pane closed", |w, _| {
        leaves(w) == [address.clone()] && w.diff_view(&address).is_none()
    });
}

/// A diff pane without comments closes at once.
#[gpui::test]
fn closing_a_diff_without_comments_asks_nothing(cx: &mut TestAppContext) {
    let (iso, window, cx) = open(cx);
    let repo = edited_repo(&iso);
    let address = cat_pane(&iso, cx, &window, "");
    let opened = cx
        .update(|win, cx| window.update(cx, |w, cx| w.show_diff(&address, repo.clone(), win, cx)));
    assert_eq!(opened, Some(true));
    cx.run_until_parked();
    cx.dispatch_action(sh1ft::diff::Close);
    assert!(!window.read_with(cx, |w, _| w.close_pending()));
    wait_until(cx, &window, "the diff pane closed", |w, _| {
        leaves(w) == [address.clone()]
    });
}

/// Unsent comments are asked about on every way out: the quit (folded into its question) and
/// the tab's close, asked once before any of its leaves closes: escape keeps the whole tab (the
/// terminal alive, the diff pane open), enter closes both.
#[gpui::test]
fn unsent_comments_ask_before_quit_and_tab_close(cx: &mut TestAppContext) {
    let (iso, window, cx) = open(cx);
    let repo = edited_repo(&iso);
    let address = cat_pane(&iso, cx, &window, "");
    cx.update(|win, cx| window.update(cx, |w, cx| w.show_diff(&address, repo.clone(), win, cx)));
    wait_until(cx, &window, "the diff of rooms.txt", |w, cx| {
        w.diff_view(&address).is_some_and(|v| {
            let v = v.read(cx);
            !v.loading() && v.state().current_line().is_some()
        })
    });
    type_comment(cx, "keep 11");
    assert_eq!(window.read_with(cx, |w, cx| w.unsent_comments(cx)), 1);

    // Quit: no agent works, the comment alone asks; escape keeps everything.
    cx.dispatch_action(Quit);
    assert!(window.read_with(cx, |w, _| w.quit_pending()));
    assert!(!window.read_with(cx, |w, _| w.quitting()));
    cx.simulate_keystrokes("escape");
    assert!(!window.read_with(cx, |w, _| w.quit_pending()));

    // Closing the tab asks before anything closes; escape keeps the whole tab.
    let leaf = sh1ft::diff::diff_leaf(&address);
    let both = vec![address.clone(), leaf.clone()];
    cx.dispatch_action(sh1ft::window::CloseTab);
    assert!(window.read_with(cx, |w, _| w.close_pending()));
    cx.simulate_keystrokes("escape");
    assert!(!window.read_with(cx, |w, _| w.close_pending()));
    // Time for a kill, had one been sent, to end the terminal and reach the window.
    for _ in 0..15 {
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(40));
    }
    assert_eq!(window.read_with(cx, |w, _| leaves(w)), both);
    assert!(window.read_with(cx, |w, _| w.workspace().pane(&address).is_some()));
    assert!(iso.hc(&["send", &address, "still-here"]).status.success());
    wait_until(cx, &window, "the terminal still answers", |w, cx| {
        screen(w, cx, &address).contains("still-here")
    });
    assert_eq!(window.read_with(cx, |w, cx| w.unsent_comments(cx)), 1);

    // Asked again, enter closes the terminal and the diff pane.
    cx.dispatch_action(sh1ft::window::CloseTab);
    assert!(window.read_with(cx, |w, _| w.close_pending()));
    cx.simulate_keystrokes("enter");
    wait_until(cx, &window, "the tab closed", |w, _| {
        !leaves(w).iter().any(|l| both.contains(l))
            && w.diff_view(&address).is_none()
            && w.workspace().pane(&address).is_none()
    });
}

/// A merge request at work when the owner quits: the window says the quit waits for its push,
/// then quits once it ends.
#[gpui::test]
fn quit_says_it_waits_for_the_merge_request(cx: &mut TestAppContext) {
    use std::sync::atomic::Ordering;
    use std::sync::{Arc, Mutex};

    use sh1ft::api::handlers::{ApiHandler, AppHandler, UI_QUEUE};
    use sh1ft::api::mr::ForgeAccess;
    use sh1ft::api::tokens::{FILE, Tokens};
    use sh1ft::window::MR_WAIT_NOTICE;

    let (iso, window, cx) = open_with_core(cx);
    let forge = ForgeAccess {
        store: Arc::new(sh1ft_forge::MemoryStore::new()),
        connect: Arc::new(|_, _| Err(sh1ft_forge::ForgeError::Network)),
    };
    let (ui, _requests) = smol::channel::bounded(UI_QUEUE);
    let tokens = Arc::new(Mutex::new(Tokens::load(iso.dir.path().join(FILE))));
    let handler = AppHandler::new(ui, tokens, forge);
    let jobs = handler.mr_jobs();
    cx.update(|_, cx| cx.set_global(ApiHandler(handler)));
    // A merge request's blocking job, as `open_mr` counts it.
    jobs.store(1, Ordering::SeqCst);
    cx.dispatch_action(Quit);
    assert!(window.read_with(cx, |w, _| w.quitting()));
    wait_until(cx, &window, "the notice", |w, _| {
        w.banner().map(|b| b.text.as_str()) == Some(MR_WAIT_NOTICE)
    });
    let run = sh1ft::core::run_dir(&iso.paths);
    cx.run_until_parked();
    assert!(!run.join("clean-quit").exists(), "the quit waits");
    jobs.store(0, Ordering::SeqCst);
    wait_for(cx, "the clean-quit marker", || {
        run.join("clean-quit").exists()
    });
}

/// A GitLab on 127.0.0.1 that answers every request with the project, its default branch
/// `main`. Returns its API base.
fn gitlab_project_stub() -> String {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}/api/v4", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf);
            let body = r#"{"id":1,"default_branch":"main"}"#;
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(reply.as_bytes());
        }
    });
    base
}

/// `m` on a diff pane whose tree has uncommitted changes: refused in the header. While the
/// owner types a token, no question takes the palette; else one question, and yes sends exactly
/// "Please commit your changes." to the agent. GitLab is a stub, the token in memory.
#[gpui::test]
fn open_mr_on_a_dirty_tree_asks_the_agent_to_commit(cx: &mut TestAppContext) {
    use std::sync::{Arc, Mutex};

    use sh1ft::api::handlers::{ApiHandler, AppHandler, UI_QUEUE};
    use sh1ft::api::mr::{ForgeAccess, ForgeTokens};
    use sh1ft::api::tokens::{FILE, Tokens};
    use sh1ft::diff::mr::{COMMIT_REQUEST, Offer};
    use sh1ft_forge::{GitLab, MemoryStore, TokenStore};

    let (iso, window, cx) = open(cx);
    let repo = edited_repo(&iso);
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
    };
    git(&["checkout", "-q", "-b", "fix-rooms"]);
    git(&[
        "remote",
        "add",
        "origin",
        "https://gitlab.example.invalid/hotel-vaulnaire/demo.git",
    ]);
    let store = Arc::new(MemoryStore::new());
    store
        .set("gitlab.example.invalid", "glpat-vaulnaire-test")
        .unwrap();
    let forge = ForgeAccess {
        store: store.clone(),
        connect: {
            let base = gitlab_project_stub();
            Arc::new(move |_, token| GitLab::with_base(&base, token))
        },
    };
    let (ui, _requests) = smol::channel::bounded(UI_QUEUE);
    let tokens = Arc::new(Mutex::new(Tokens::load(iso.dir.path().join(FILE))));
    let handler = AppHandler::new(ui, tokens, forge);
    cx.update(|_, cx| {
        cx.set_global(ApiHandler(handler));
        cx.set_global(ForgeTokens(store));
    });

    let address = cat_pane(&iso, cx, &window, "");
    cx.update(|win, cx| window.update(cx, |w, cx| w.show_diff(&address, repo.clone(), win, cx)));
    wait_until(cx, &window, "the diff read", |w, cx| {
        w.diff_view(&address).is_some_and(|v| !v.read(cx).loading())
    });
    let notices = |w: &WorkspaceWindow, cx: &gpui::App| {
        w.diff_view(&address)
            .map(|v| v.read(cx).notices())
            .unwrap_or_default()
    };
    // The token input open: refused in the header, no question, the input kept.
    window.update(cx, |w, cx| w.open_token_input(cx));
    cx.dispatch_action(sh1ft::diff::OpenMr);
    wait_until(cx, &window, "the refusal in the header", |w, cx| {
        notices(w, cx)
            .first()
            .is_some_and(|n| n.contains("uncommitted"))
    });
    cx.run_until_parked();
    assert!(window.read_with(cx, |w, _| w.mr_offer().is_none()));
    assert!(window.read_with(cx, |w, _| w.palette_open()));
    cx.simulate_keystrokes("escape");
    assert!(!window.read_with(cx, |w, _| w.palette_open()));

    cx.dispatch_action(sh1ft::diff::OpenMr);
    wait_until(cx, &window, "the commit question", |w, _| {
        w.mr_offer().is_some()
    });
    assert_eq!(
        window.read_with(cx, |w, _| w.mr_offer().cloned()),
        Some(Offer::AskCommit {
            terminal: address.clone()
        })
    );
    let shown = window.read_with(cx, |w, cx| notices(w, cx));
    assert!(
        shown.first().is_some_and(|n| n.contains("uncommitted")),
        "{shown:?}"
    );
    cx.simulate_keystrokes("enter");
    wait_until(cx, &window, "the request on the agent's screen", |w, cx| {
        screen(w, cx, &address).contains(COMMIT_REQUEST)
    });
    assert!(window.read_with(cx, |w, _| w.mr_offer().is_none()));
    assert!(window.read_with(cx, |w, _| w.banner().is_none()));
}

/// The quit waits for a merge request at work even without an API server, and returns at once
/// when nothing is.
#[test]
fn quit_waits_for_merge_requests_without_a_server() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let jobs = Arc::new(AtomicUsize::new(0));
    let start = Instant::now();
    block_on(sh1ft::window::api_work_settled(
        None,
        Some(jobs.clone()),
        || {},
    ));
    assert!(start.elapsed() < Duration::from_millis(200));

    jobs.store(1, Ordering::SeqCst);
    let ending = jobs.clone();
    let worker = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(400));
        ending.store(0, Ordering::SeqCst);
    });
    let start = Instant::now();
    block_on(sh1ft::window::api_work_settled(None, Some(jobs), || {}));
    assert!(
        start.elapsed() >= Duration::from_millis(350),
        "{:?}",
        start.elapsed()
    );
    worker.join().unwrap();
}

/// With no task, the sidebar still shows "Needs you" and "Working", each with its empty line,
/// and the app's mark and name sit right of the traffic lights, centered on them, inside the band.
#[gpui::test]
fn an_empty_sidebar_keeps_its_sections_and_names_the_app(cx: &mut TestAppContext) {
    use gpui::px;
    use sh1ft::theme;

    let (_iso, _window, cx) = open(cx);
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("empty-section:attention").is_some(),
        "Nothing needs you"
    );
    assert!(
        cx.debug_bounds("empty-section:working").is_some(),
        "No agent working"
    );
    // The tile first, 20 px square at whole pixels, then the name 8 px after it.
    let mark = cx.debug_bounds("brand-mark").expect("the app's mark");
    let left = theme::TRAFFIC_LIGHTS_RIGHT + theme::BRAND_GAP;
    assert_eq!(mark.left(), px(left), "{mark:?}");
    assert_eq!(mark.size.width, px(theme::BRAND_TILE), "{mark:?}");
    assert_eq!(mark.size.height, px(theme::BRAND_TILE), "{mark:?}");
    assert_eq!(f32::from(mark.top()).fract(), 0., "{mark:?}");
    let name = cx.debug_bounds("brand-name").expect("the app's name");
    assert_eq!(
        name.left(),
        px(left + theme::BRAND_TILE + theme::BRAND_NAME_GAP),
        "{name:?}"
    );
    for part in [mark, name] {
        let middle = (part.top() + part.bottom()) / 2.;
        assert!(
            (middle - px(theme::TRAFFIC_LIGHTS_MIDDLE)).abs() < px(0.5),
            "{part:?}"
        );
        assert!(part.bottom() <= px(theme::TRAFFIC_BAND), "{part:?}");
    }
}

/// Keep Awake sits in the top bar, a 30 px square right before `+ Add`, out of the sidebar.
#[gpui::test]
fn keep_awake_sits_before_add_in_the_top_bar(cx: &mut TestAppContext) {
    use gpui::px;

    let (_iso, _window, cx) = open(cx);
    cx.run_until_parked();
    let cup = cx.debug_bounds("keep-awake").expect("Keep Awake");
    let add = cx.debug_bounds("add-pane").expect("+ Add");
    assert_eq!(cup.size.width, px(30.), "{cup:?}");
    assert_eq!(cup.size.height, px(30.), "{cup:?}");
    assert_eq!(cup.right() + px(6.), add.left(), "{cup:?} {add:?}");
    assert_eq!(cup.center().y, add.center().y, "{cup:?} {add:?}");
    assert!(cup.left() > px(272.), "{cup:?}");
}

/// Opens a window on a `ui.json` that holds a 300 px sidebar.
fn open_at_300(
    cx: &mut TestAppContext,
) -> (Isolated, Entity<WorkspaceWindow>, &mut VisualTestContext) {
    cx.executor().allow_parking();
    cx.update(sh1ft::window::bind_keys);
    let iso = Isolated::new();
    let mut saved = Workspace::default();
    saved.sidebar.set_width(300.);
    saved.save(&iso.dir.path().join("ui.json")).unwrap();
    let (window, cx) = open_on(cx, &iso);
    cx.run_until_parked();
    (iso, window, cx)
}

/// `cmd-b` hides the sidebar: the top bar then starts right of the lights with the show button,
/// and `ui.json` keeps the state. Again, the sidebar comes back at the width it had. GPUI's
/// test frames keep every debug bound ever drawn, so "not drawn" is checked on a window opened
/// afresh on the saved state.
#[gpui::test]
fn toggling_the_sidebar_hides_it_and_brings_it_back(cx: &mut TestAppContext) {
    use gpui::px;
    use sh1ft::theme;

    let (iso, window, vcx) = open_at_300(cx);
    let ui_path = iso.dir.path().join("ui.json");
    let sidebar = vcx.debug_bounds("sidebar").expect("the sidebar");
    assert_eq!(sidebar.size.width, px(300.), "{sidebar:?}");
    let collapse = vcx
        .debug_bounds("sidebar-collapse")
        .expect("the collapse button");
    assert_eq!(collapse.size.width, px(28.), "{collapse:?}");
    assert_eq!(collapse.size.height, px(28.), "{collapse:?}");
    assert_eq!(
        collapse.right(),
        px(300. - theme::SIDEBAR_INSET),
        "{collapse:?}"
    );
    assert!(collapse.bottom() <= px(theme::TRAFFIC_BAND), "{collapse:?}");
    let name = vcx.debug_bounds("brand-name").expect("the app's name");
    assert!(name.right() <= collapse.left(), "{name:?} {collapse:?}");
    assert!(vcx.debug_bounds("sidebar-show").is_none());

    vcx.dispatch_action(ToggleSidebar);
    vcx.run_until_parked();
    assert_eq!(window.read_with(vcx, |w, _| w.sidebar_width()), 0.);
    let show = vcx.debug_bounds("sidebar-show").expect("the show button");
    assert_eq!(
        show.left(),
        px(theme::TRAFFIC_LIGHTS_RIGHT + 10.),
        "{show:?}"
    );
    assert_eq!(show.size.width, px(28.), "{show:?}");
    assert_eq!(show.size.height, px(28.), "{show:?}");
    assert!(
        vcx.debug_bounds("sidebar-show-dot").is_none(),
        "nothing needs you"
    );
    // The top bar keeps its height and place: only its left edge moves.
    let add = vcx.debug_bounds("add-pane").expect("+ Add");
    assert_eq!(show.center().y, add.center().y, "{show:?} {add:?}");
    assert!(Workspace::load(&ui_path).sidebar.collapsed, "saved");

    vcx.dispatch_action(ToggleSidebar);
    vcx.run_until_parked();
    assert_eq!(
        window.read_with(vcx, |w, _| w.sidebar_width()),
        300.,
        "the width it had"
    );
    let saved = Workspace::load(&ui_path).sidebar;
    assert!(!saved.collapsed, "saved");
    assert_eq!(saved.width(), 300.);

    vcx.dispatch_action(ToggleSidebar);
    vcx.run_until_parked();
    let (_again, vcx) = open_on(cx, &iso);
    vcx.run_until_parked();
    assert!(vcx.debug_bounds("sidebar").is_none(), "no sidebar drawn");
    assert!(vcx.debug_bounds("sidebar-collapse").is_none());
    let show = vcx.debug_bounds("sidebar-show").expect("the show button");
    assert_eq!(show.left(), px(theme::TRAFFIC_LIGHTS_RIGHT + 10.));
}

/// A collapsed sidebar still says that an agent waits: a dot on the show button.
#[gpui::test]
fn a_collapsed_sidebar_still_shows_who_needs_you(cx: &mut TestAppContext) {
    let (iso, window, cx) = open(cx);
    cx.dispatch_action(ToggleSidebar);
    cx.run_until_parked();
    assert!(cx.debug_bounds("sidebar-show-dot").is_none());
    let address = cat_pane(
        &iso,
        cx,
        &window,
        "printf '\\033]7501;state=blocked:kind=question\\033\\\\'; ",
    );
    wait_until(cx, &window, "the program reports blocked", |w, _| {
        w.workspace()
            .pane(&address)
            .and_then(|p| p.status.as_ref())
            .is_some_and(|s| s.state == "blocked")
    });
    cx.run_until_parked();
    let dot = cx
        .debug_bounds("sidebar-show-dot")
        .expect("the Needs you dot");
    let show = cx.debug_bounds("sidebar-show").expect("the show button");
    assert!(show.contains(&dot.center()), "{dot:?} {show:?}");
}

/// The cards are drawn where the hit tests look for them, shown at 300 px and collapsed.
#[gpui::test]
fn cards_lie_where_the_hit_tests_look_shown_and_collapsed(cx: &mut TestAppContext) {
    use gpui::px;
    use sh1ft::theme::{GAP, MAIN_PAD};

    let (_iso, window, cx) = open_at_300(cx);
    cx.dispatch_action(NewTab);
    wait_until(cx, &window, "a first pane", |w, _| {
        w.selected_view().is_some()
    });
    let address = window.read_with(cx, |w, _| {
        w.workspace().focused_address().unwrap().to_owned()
    });
    // Shown, collapsed, then shown again.
    for (step, (collapsed, x)) in [(false, 300.), (true, MAIN_PAD), (false, 300.)]
        .into_iter()
        .enumerate()
    {
        if step > 0 {
            cx.dispatch_action(ToggleSidebar);
        }
        cx.run_until_parked();
        let origin = window.read_with(cx, |w, _| w.center_origin());
        assert_eq!(origin.0, x, "collapsed {collapsed}");
        // The terminals' layout starts half a gap left of the origin; a card is inset by half
        // a gap from its layout rect (`panes::card`).
        let card_left = origin.0 - GAP / 2. + GAP / 2.;
        let drawn = cx.debug_bounds("pane-card").expect("the card");
        let hit = window.read_with(cx, |w, _| w.pane_rect(&address)).unwrap();
        assert_eq!(
            drawn.left(),
            px(card_left),
            "collapsed {collapsed}: {drawn:?}"
        );
        assert_eq!(hit.origin, drawn.origin, "collapsed {collapsed}");
        assert_eq!(hit.size, drawn.size, "collapsed {collapsed}");
    }
}

/// Presses the left button on the sidebar's drag handle, `clicks` being the click count.
fn press_handle(cx: &mut VisualTestContext, clicks: usize) -> gpui::Point<gpui::Pixels> {
    let handle = cx.debug_bounds("sidebar-handle").expect("the drag handle");
    let at = handle.center();
    cx.simulate_event(gpui::MouseDownEvent {
        button: gpui::MouseButton::Left,
        position: at,
        modifiers: gpui::Modifiers::default(),
        click_count: clicks,
        first_mouse: false,
    });
    at
}

/// Moves the held pointer so the edge lands at `x`, keeping where the press grabbed the handle.
fn drag_handle_to(cx: &mut VisualTestContext, from: gpui::Point<gpui::Pixels>, x: f32) {
    let to = gpui::point(gpui::px(x) + (from.x - gpui::px(300.)), from.y);
    cx.simulate_mouse_move(to, gpui::MouseButton::Left, gpui::Modifiers::default());
}

/// Lets the button go at `x` on the handle's line.
fn release_handle(cx: &mut VisualTestContext, x: f32, y: gpui::Pixels) {
    cx.simulate_mouse_up(
        gpui::point(gpui::px(x), y),
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
}

/// The handle straddles the sidebar's edge under the band; dragging it moves the edge live,
/// shows the width chip, and `ui.json` takes the width once, on release.
#[gpui::test]
fn dragging_the_sidebar_handle_sets_its_width(cx: &mut TestAppContext) {
    use gpui::px;
    use sh1ft::theme;

    let (iso, window, cx) = open_at_300(cx);
    let ui_path = iso.dir.path().join("ui.json");
    cx.dispatch_action(NewTab);
    wait_until(cx, &window, "a first pane", |w, _| {
        w.selected_view().is_some()
    });
    let handle = cx.debug_bounds("sidebar-handle").expect("the drag handle");
    assert_eq!(handle.size.width, px(6.), "{handle:?}");
    assert_eq!(handle.left(), px(292.), "{handle:?}");
    assert_eq!(handle.right(), px(298.), "{handle:?}");
    let card = cx.debug_bounds("pane-card").expect("the first card");
    assert!(
        handle.right() <= card.left() - px(theme::FOCUS_RING),
        "{handle:?} over {card:?} or its focus ring"
    );
    assert_eq!(handle.top(), px(theme::TRAFFIC_BAND), "{handle:?}");

    let at = press_handle(cx, 1);
    drag_handle_to(cx, at, 330.);
    assert_eq!(window.read_with(cx, |w, _| w.sidebar_width()), 330., "live");
    assert_eq!(window.read_with(cx, |w, _| w.center_origin()).0, 330.);
    let sidebar = cx.debug_bounds("sidebar").expect("the sidebar");
    assert_eq!(sidebar.size.width, px(330.), "{sidebar:?}");
    assert!(cx.debug_bounds("sidebar-width-chip").is_some(), "the chip");
    assert_eq!(
        Workspace::load(&ui_path).sidebar.width(),
        300.,
        "nothing saved while held"
    );

    release_handle(cx, 330., at.y);
    assert_eq!(window.read_with(cx, |w, _| w.sidebar_width()), 330.);
    assert_eq!(
        window.read_with(cx, |w, _| w.workspace().sidebar.width()),
        330.
    );
    assert_eq!(Workspace::load(&ui_path).sidebar.width(), 330., "saved");
}

/// Under 160 px the drag hides the sidebar: it draws at 220 while held, collapses on release,
/// and keeps the width it had.
#[gpui::test]
fn dragging_the_handle_far_left_hides_the_sidebar(cx: &mut TestAppContext) {
    let (iso, window, cx) = open_at_300(cx);
    let ui_path = iso.dir.path().join("ui.json");
    let at = press_handle(cx, 1);
    drag_handle_to(cx, at, 100.);
    assert_eq!(
        window.read_with(cx, |w, _| w.sidebar_width()),
        220.,
        "never under 220"
    );
    release_handle(cx, 100., at.y);
    assert_eq!(window.read_with(cx, |w, _| w.sidebar_width()), 0.);
    let saved = Workspace::load(&ui_path).sidebar;
    assert!(saved.collapsed, "saved collapsed");
    assert_eq!(saved.width(), 300., "the width it had");
    assert_eq!(
        window.read_with(cx, |w, _| w.workspace().sidebar.width()),
        300.
    );
}

/// Collapsing with `cmd-b` mid-drag drops the drag: no chip, and the release keeps the width.
#[gpui::test]
fn toggling_the_sidebar_mid_drag_keeps_the_stored_width(cx: &mut TestAppContext) {
    let (iso, window, cx) = open_at_300(cx);
    let ui_path = iso.dir.path().join("ui.json");
    let at = press_handle(cx, 1);
    drag_handle_to(cx, at, 330.);
    cx.dispatch_action(ToggleSidebar);
    cx.run_until_parked();
    drag_handle_to(cx, at, 350.);
    release_handle(cx, 350., at.y);
    assert_eq!(window.read_with(cx, |w, _| w.sidebar_width()), 0.);
    assert!(
        window.read_with(cx, |w, _| w.workspace().sidebar.collapsed),
        "still collapsed"
    );
    assert_eq!(Workspace::load(&ui_path).sidebar.width(), 300., "unchanged");
}

/// A double-click on the handle brings the default width back.
#[gpui::test]
fn double_clicking_the_handle_resets_the_width(cx: &mut TestAppContext) {
    let (iso, window, cx) = open_at_300(cx);
    let ui_path = iso.dir.path().join("ui.json");
    let at = press_handle(cx, 1);
    release_handle(cx, f32::from(at.x), at.y);
    assert_eq!(
        window.read_with(cx, |w, _| w.sidebar_width()),
        300.,
        "a click alone changes nothing"
    );
    let at = press_handle(cx, 2);
    release_handle(cx, f32::from(at.x), at.y);
    assert_eq!(window.read_with(cx, |w, _| w.sidebar_width()), 272.);
    assert_eq!(Workspace::load(&ui_path).sidebar.width(), 272., "saved");
}

/// The focus ring lies outside the focused card: both cards keep their content at the same place
/// in their card, and the ring is the card grown by its 2 px on every side, inside the window.
#[gpui::test]
fn the_focus_ring_lies_outside_the_card(cx: &mut TestAppContext) {
    use gpui::{point, px, size};
    use sh1ft::theme::{MAIN_PAD, PANE_BAR};
    const RING: f32 = 2.;

    let (_iso, window, cx) = open(cx);
    let (first, second) = tab_split_right(cx, &window);
    cx.run_until_parked();
    let focused = window.read_with(cx, |w, _| {
        w.workspace().focused_address().map(str::to_owned)
    });
    assert_eq!(focused.as_deref(), Some(second.as_str()));
    // `debug_bounds` takes a static name: two leaked strings, once per test.
    for address in [&first, &second] {
        let card = window.read_with(cx, |w, _| w.pane_rect(address)).unwrap();
        let body = cx
            .debug_bounds(format!("pane-body:{address}").leak())
            .unwrap_or_else(|| panic!("the body of {address}"));
        assert_eq!(
            body.origin,
            card.origin + point(px(0.), px(PANE_BAR)),
            "{address}: card {card:?}, body {body:?}"
        );
        assert_eq!(body.size.width, card.size.width, "{address}");
    }
    let card = window.read_with(cx, |w, _| w.pane_rect(&second)).unwrap();
    let ring = cx.debug_bounds("focus-ring").expect("the focus ring");
    assert_eq!(
        ring,
        gpui::Bounds::new(
            card.origin - point(px(RING), px(RING)),
            card.size + size(px(2. * RING), px(2. * RING)),
        )
    );
    // At the main area's edge, the ring keeps clear of the window's.
    let viewport = cx.update(|window, _| window.viewport_size());
    assert_eq!(ring.right(), viewport.width - px(MAIN_PAD - RING));
    assert_eq!(ring.bottom(), viewport.height - px(MAIN_PAD - RING));
}

#[gpui::test]
fn a_row_drop_moves_the_tasks_focused_pane_beside_the_target(cx: &mut TestAppContext) {
    let (_iso, window, cx) = open(cx);
    let (first, second) = tab_split_right(cx, &window);
    cx.dispatch_action(NewTab);
    wait_until(cx, &window, "a second task", |w, _| {
        w.workspace().tabs.len() == 2 && w.selected_view().is_some()
    });
    let (task, moved) = window.read_with(cx, |w, _| {
        let ws = w.workspace();
        (
            ws.selected_tab().unwrap().id,
            ws.focused_leaf().unwrap().to_owned(),
        )
    });
    window.update_in(cx, |w, window, cx| {
        w.drop_row(task, &first, sh1ft::layout::Direction::Right, window, cx)
    });
    let (panes, tabs, focused) = window.read_with(cx, |w, _| {
        let ws = w.workspace();
        (
            leaves(w),
            ws.tabs.len(),
            ws.focused_leaf().map(str::to_owned),
        )
    });
    assert_eq!(panes, [first.clone(), moved.clone(), second.clone()]);
    assert_eq!(tabs, 1, "the emptied task is gone");
    assert_eq!(focused, Some(moved));

    // The task left with its pane: dropping its row again changes nothing.
    window.update_in(cx, |w, window, cx| {
        w.drop_row(task, &second, sh1ft::layout::Direction::Left, window, cx)
    });
    assert_eq!(window.read_with(cx, |w, _| leaves(w)), panes);
}

#[gpui::test]
fn a_title_change_moves_no_pane(cx: &mut TestAppContext) {
    let (iso, window, cx) = open(cx);
    let (first, _second) = tab_split_right(cx, &window);
    cx.run_until_parked();
    let fades = window.read_with(cx, |w, _| w.pane_fades());
    assert!(
        iso.hc(&["send", &first, "printf '\\033]0;renamed-pane\\007'"])
            .status
            .success()
    );
    wait_until(cx, &window, "the pane takes its new title", |w, _| {
        w.workspace()
            .pane(&first)
            .is_some_and(|p| p.title.contains("renamed-pane"))
    });
    cx.run_until_parked();
    assert_eq!(
        window.read_with(cx, |w, _| w.pane_fades()),
        fades,
        "an event that leaves the layout as it was neither moves nor fades the panes"
    );
}

/// A window whose core stops at the quit, its task browsers on the test Chromium.
fn open_with_browsers(
    cx: &mut TestAppContext,
) -> (Isolated, Entity<WorkspaceWindow>, &mut VisualTestContext) {
    let (iso, window, cx) = open_with_core(cx);
    window.update(cx, |w, _| w.set_chromium(chromium()));
    (iso, window, cx)
}

/// `open_on` with the core's paths: the window has a run folder, so it sweeps the browser
/// folders at launch.
fn open_on_with_core<'a>(
    cx: &'a mut TestAppContext,
    iso: &Isolated,
) -> (Entity<WorkspaceWindow>, &'a mut VisualTestContext) {
    sh1ft::motion::hold_still();
    let client = block_on(ensure_core(&hc_bin(), &iso.paths, &iso.env)).unwrap();
    let ui_path = iso.dir.path().join("ui.json");
    let settings = WindowSettings {
        shell: "/bin/sh".into(),
        home: iso.dir.path().to_path_buf(),
        ui_path: Some(ui_path.clone()),
        first_shell: false,
        core: Some(CoreLaunch {
            bin: hc_bin(),
            paths: iso.paths.clone(),
            env: iso.env.clone(),
        }),
    };
    let workspace = Workspace::load(&ui_path);
    cx.add_window_view(|window, cx| WorkspaceWindow::new(client, workspace, settings, window, cx))
}

fn selected_task(cx: &mut VisualTestContext, window: &Entity<WorkspaceWindow>) -> String {
    window.read_with(cx, |w, _| w.workspace().selected_tab().unwrap().key.clone())
}

fn profile_of(iso: &Isolated, task: &str) -> PathBuf {
    profile_dir(&sh1ft::core::run_dir(&iso.paths), task).unwrap()
}

/// Asks the window for `task`'s browser and waits until it runs.
fn start_browser(
    cx: &mut VisualTestContext,
    window: &Entity<WorkspaceWindow>,
    task: &str,
) -> Arc<Browser> {
    let out = Arc::new(Mutex::new(None));
    window.update(cx, |w, cx| {
        let start = w.browser_for(task, cx);
        let out = out.clone();
        cx.spawn(async move |_, _| {
            *out.lock().unwrap() = Some(start.await);
        })
        .detach();
    });
    wait_for(cx, "the browser started", || out.lock().unwrap().is_some());
    let started = out.lock().unwrap().take().unwrap();
    started.expect("the task's browser")
}

/// Stops a process of the test's own (`SIGSTOP`): it answers nothing until killed.
fn stop_process(pid: u32) {
    let stopped = std::process::Command::new("kill")
        .args(["-STOP", &pid.to_string()])
        .status()
        .unwrap();
    assert!(stopped.success());
}

/// Waits until no Chromium runs on `profile` and the folder is gone.
fn wait_until_ended(cx: &mut VisualTestContext, profile: &Path) {
    wait_for(cx, "the browser gone with its profile", || {
        processes_on(profile).is_empty() && std::fs::symlink_metadata(profile).is_err()
    });
}

/// Closing a task ends its browser as a normal end: Chromium gone, profile deleted.
#[gpui::test]
fn closing_a_task_ends_its_browser(cx: &mut TestAppContext) {
    let (iso, window, cx) = open_with_browsers(cx);
    cx.dispatch_action(NewTab);
    wait_until(cx, &window, "a first pane", |w, _| {
        w.selected_view().is_some()
    });
    let task = selected_task(cx, &window);
    let profile = profile_of(&iso, &task);
    let browser = start_browser(cx, &window, &task);
    assert!(!browser.exited());
    assert!(!processes_on(&profile).is_empty(), "Chromium runs");
    assert!(profile.is_dir());

    cx.dispatch_action(CloseTab);
    wait_until_ended(cx, &profile);
    assert!(browser.exited());
}

/// A task whose last terminal ends closes even with its browser pane open: its browser ends
/// as a normal end, profile deleted.
#[gpui::test]
fn a_task_closes_with_its_last_terminal_and_ends_its_browser(cx: &mut TestAppContext) {
    let (iso, window, cx) = open_with_browsers(cx);
    cx.dispatch_action(NewTab);
    wait_until(cx, &window, "a first pane", |w, _| {
        w.selected_view().is_some()
    });
    let task = selected_task(cx, &window);
    let profile = profile_of(&iso, &task);
    let browser = start_browser(cx, &window, &task);
    let terminal = window.read_with(cx, |w, _| w.workspace().panes[0].address.clone());
    window.update_in(cx, |w, window, cx| {
        w.show_browser_pane(&task, &terminal, false, window, cx);
    });
    assert_eq!(window.read_with(cx, |w, _| leaves(w).len()), 2);

    assert!(iso.hc(&["kill", &terminal]).status.success());
    wait_until(cx, &window, "the task gone", |w, _| {
        w.workspace().tabs.is_empty()
    });
    wait_until_ended(cx, &profile);
    assert!(browser.exited());
}

/// Review Focus 4: a `goto` that waits on its retry against a port nobody listens on answers
/// "closed" at once when its task closes, and Chromium goes with the profile.
#[gpui::test]
fn a_close_during_a_waiting_goto_answers_at_once(cx: &mut TestAppContext) {
    let (iso, window, cx) = open_with_browsers(cx);
    cx.dispatch_action(NewTab);
    wait_until(cx, &window, "a first pane", |w, _| {
        w.selected_view().is_some()
    });
    let task = selected_task(cx, &window);
    let profile = profile_of(&iso, &task);
    let browser = start_browser(cx, &window, &task);
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .unwrap()
        .port();
    let url = format!("http://127.0.0.1:{port}/");
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let answer = smol::block_on(browser.page().goto(&url, Duration::from_secs(10)));
        let _ = tx.send((answer, Instant::now()));
    });
    std::thread::sleep(Duration::from_secs(1));
    assert!(rx.try_recv().is_err(), "the goto still retries");

    let closed_at = Instant::now();
    cx.dispatch_action(CloseTab);
    let answer = Mutex::new(None);
    wait_for(cx, "the goto answers", || {
        let mut answer = answer.lock().unwrap();
        if answer.is_none() {
            *answer = rx.try_recv().ok();
        }
        answer.is_some()
    });
    let (answer, at) = answer.into_inner().unwrap().unwrap();
    assert_eq!(answer, Err(BrowserError::Closed));
    let waited = at.duration_since(closed_at);
    assert!(waited < Duration::from_secs(2), "answered after {waited:?}");
    wait_until_ended(cx, &profile);
}

/// At launch, the browser folders of tasks `ui.json` no longer holds are deleted; a live
/// task's and a name that is no task key stay.
#[gpui::test]
fn launch_sweeps_profiles_of_gone_tasks(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    cx.update(sh1ft::window::bind_keys);
    let iso = Isolated::new();
    let (window, vcx) = open_on_with_core(cx, &iso);
    vcx.dispatch_action(NewTab);
    wait_until(vcx, &window, "a first pane", |w, _| {
        w.selected_view().is_some()
    });
    let live = selected_task(vcx, &window);
    let live_profile = profile_of(&iso, &live);
    let gone = sh1ft::core::run_dir(&iso.paths).join("browser/00000000deadbeef");
    let not_a_key = sh1ft::core::run_dir(&iso.paths).join("browser/Hôtel Brumelonde");
    for dir in [&live_profile, &gone.join("profile"), &not_a_key] {
        std::fs::create_dir_all(dir).unwrap();
    }

    // sh1ft opened again on the same core.
    let (_again, vcx) = open_on_with_core(cx, &iso);
    wait_for(vcx, "the gone task's folder swept", || {
        std::fs::symlink_metadata(&gone).is_err()
    });
    assert!(live_profile.is_dir(), "the live task's profile stays");
    assert!(not_a_key.is_dir(), "a name that is no key stays");
}

/// A close followed at once by a new start on the same task: the start waits for the end, so
/// the end never deletes the new browser's fresh profile. The first Chromium is stopped, so its
/// end takes the 5 s grace and the kill, far longer than a start.
#[gpui::test]
fn a_start_right_after_a_close_keeps_its_fresh_profile(cx: &mut TestAppContext) {
    let (iso, window, cx) = open_with_browsers(cx);
    cx.dispatch_action(NewTab);
    wait_until(cx, &window, "a first pane", |w, _| {
        w.selected_view().is_some()
    });
    let task = selected_task(cx, &window);
    let profile = profile_of(&iso, &task);
    let first = start_browser(cx, &window, &task);
    stop_process(first.pid());

    let out = Arc::new(Mutex::new(None));
    let closed = window.update(cx, |w, cx| {
        let closed = w.close_browser(&task, cx);
        let start = w.browser_for(&task, cx);
        let out = out.clone();
        cx.spawn(async move |_, _| {
            *out.lock().unwrap() = Some(start.await);
        })
        .detach();
        closed
    });
    wait_for(cx, "the second browser started", || {
        out.lock().unwrap().is_some()
    });
    let second = out.lock().unwrap().take().unwrap().expect("a new browser");
    assert!(
        first.exited(),
        "the first one ended before the second started"
    );
    assert!(!Arc::ptr_eq(&first, &second));
    let marker = profile.join("Brumelonde");
    std::fs::write(&marker, "fresh").unwrap();
    // An end still under way when the second started would delete the marker once over.
    wait_for(cx, "the close over", || {
        closed.clone().now_or_never().is_some()
    });
    assert!(!second.exited());
    assert!(marker.is_file(), "the new profile stays");
    for held in ["SingletonSocket", "SingletonLock", "Local State"] {
        let path = profile.join(held);
        assert!(std::fs::symlink_metadata(&path).is_ok(), "{held} stays");
    }
    assert!(!processes_on(&profile).is_empty(), "the new Chromium runs");

    cx.dispatch_action(CloseTab);
    wait_until_ended(cx, &profile);
}

/// `browser.close` from a pane, through the window's API requests: the caller's task's
/// browser ends and the call answers once it has.
#[gpui::test]
fn browser_close_from_a_pane_ends_its_tasks_browser(cx: &mut TestAppContext) {
    let (iso, window, cx) = open_with_browsers(cx);
    cx.dispatch_action(NewTab);
    wait_until(cx, &window, "a first pane", |w, _| {
        w.selected_view().is_some()
    });
    let task = selected_task(cx, &window);
    let address = window.read_with(cx, |w, _| {
        w.workspace().focused_address().unwrap().to_owned()
    });
    let profile = profile_of(&iso, &task);
    start_browser(cx, &window, &task);
    let (requests, received) = smol::channel::bounded(1);
    window.update_in(cx, |w, window, cx| w.listen_api(received, window, cx));

    let (reply, answer) = futures::channel::oneshot::channel();
    let call = Call::Browser {
        command: BrowserCommand::Close,
        intent: None,
        timeout_ms: None,
    };
    block_on(requests.send(UiRequest::Browser {
        caller: address,
        call,
        reply,
    }))
    .unwrap();
    let answer = Mutex::new(answer);
    let got = Mutex::new(None);
    wait_for(cx, "the close answers", || {
        let mut got = got.lock().unwrap();
        if got.is_none() {
            *got = answer.lock().unwrap().try_recv().unwrap();
        }
        got.is_some()
    });
    // A close names no page, and carries the bug counts like every answer.
    let closed = serde_json::json!({
        "url": "",
        "title": "",
        "file": null,
        "restarted": false,
        "dismissed_dialogs": [],
        "more_dialogs": 0,
        "text": null,
        "new": {
            "console_errors": 0,
            "console_warnings": 0,
            "exceptions": 0,
            "failed_requests": 0,
            "dialogs": 0,
        },
    });
    assert_eq!(got.into_inner().unwrap(), Some(Ok(closed)));
    assert_eq!(
        processes_on(&profile),
        "",
        "Chromium gone before the answer"
    );
    assert!(
        std::fs::symlink_metadata(&profile).is_err(),
        "profile deleted"
    );
    assert_eq!(
        window.read_with(cx, |w, _| w.workspace().tabs.len()),
        1,
        "the task stays"
    );
}

/// A page that repaints every frame, so the screencast sends frames all the time, with a text
/// field over its top half and a button over its bottom half.
fn animated_page() -> String {
    let html = "<!doctype html><html><head><meta charset='utf-8'><title>Brumelonde</title>\
        <style>body{margin:0}#nom{position:absolute;left:0;top:0;width:100%;height:50%}\
        #reserver{position:absolute;left:0;top:50%;width:100%;height:50%}\
        #bateau{position:absolute;top:10px;width:20px;height:20px;background:teal}</style>\
        </head><body><input id='nom'><button id='reserver' \
        onclick=\"document.title='clicked'\">Réserver</button><div id='bateau'></div>\
        <script>const b=document.getElementById('bateau');\
        function avance(t){b.style.left=(100+400*Math.abs(Math.sin(t/500)))+'px';\
        requestAnimationFrame(avance)}requestAnimationFrame(avance)</script></body></html>";
    let encoded = percent_encoding::utf8_percent_encode(html, percent_encoding::NON_ALPHANUMERIC);
    format!("data:text/html;charset=utf-8,{encoded}")
}

/// Evaluates `expression` in the page, its value.
fn evaluate(browser: &Browser, expression: &str) -> serde_json::Value {
    let page = browser.page();
    let reply = block_on(browser.cdp().call(
        Some(page.session()),
        "Runtime.evaluate",
        serde_json::json!({"expression": expression, "returnByValue": true}),
    ))
    .expect("Runtime.evaluate");
    reply["result"]["value"].clone()
}

/// Sends `command` as the terminal `caller`'s `sh1ft browser` call, and waits for the answer.
fn browser_command(
    cx: &mut VisualTestContext,
    requests: &smol::channel::Sender<UiRequest>,
    caller: &str,
    command: BrowserCommand,
) -> Result<serde_json::Value, sh1ft_api::ApiError> {
    let (reply, answer) = futures::channel::oneshot::channel();
    let call = Call::Browser {
        command,
        intent: None,
        timeout_ms: None,
    };
    block_on(requests.send(UiRequest::Browser {
        caller: caller.to_owned(),
        call,
        reply,
    }))
    .unwrap();
    let answer = Mutex::new(answer);
    let got = Mutex::new(None);
    wait_for(cx, "the browser call answers", || {
        let mut got = got.lock().unwrap();
        if got.is_none() {
            *got = answer.lock().unwrap().try_recv().unwrap();
        }
        got.is_some()
    });
    got.into_inner().unwrap().unwrap()
}

/// A task whose agent ran `sh1ft browser open` on the animated page: the task's key, the
/// caller's address, the API's request channel.
fn task_with_an_open_browser(
    cx: &mut VisualTestContext,
    window: &Entity<WorkspaceWindow>,
) -> (String, String, smol::channel::Sender<UiRequest>) {
    cx.dispatch_action(NewTab);
    wait_until(cx, window, "a first pane", |w, _| {
        w.selected_view().is_some()
    });
    let task = selected_task(cx, window);
    let address = window.read_with(cx, |w, _| {
        w.workspace().focused_address().unwrap().to_owned()
    });
    let (requests, received) = smol::channel::bounded(1);
    window.update_in(cx, |w, window, cx| w.listen_api(received, window, cx));
    let open = BrowserCommand::Open {
        url: Some(animated_page()),
    };
    browser_command(cx, &requests, &address, open).expect("open");
    (task, address, requests)
}

/// The frames the task's browser pane has read.
fn frames(cx: &mut VisualTestContext, window: &Entity<WorkspaceWindow>, task: &str) -> u64 {
    window.read_with(cx, |w, cx| {
        w.browser_view(task).map_or(0, |v| v.read(cx).frames())
    })
}

/// Waits until the pane has read `more` frames past what it had.
fn wait_for_frames(
    cx: &mut VisualTestContext,
    window: &Entity<WorkspaceWindow>,
    task: &str,
    more: u64,
) {
    let from = frames(cx, window, task);
    wait_until(cx, window, "frames come", |w, cx| {
        w.browser_view(task)
            .is_some_and(|v| v.read(cx).frames() >= from + more)
    });
}

/// No frame comes for a second.
fn assert_no_frame_for_a_second(
    cx: &mut VisualTestContext,
    window: &Entity<WorkspaceWindow>,
    task: &str,
) {
    // What was on its way when the pane went is read, or not, at once.
    cx.run_until_parked();
    let before = frames(cx, window, task);
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(1) {
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(frames(cx, window, task), before, "no frame while not shown");
}

fn browser_leaf_of(task: &str) -> String {
    sh1ft::browser::browser_leaf(task)
}

#[gpui::test]
fn open_shows_the_pane_beside_without_focus(cx: &mut TestAppContext) {
    let (iso, window, cx) = open_with_browsers(cx);
    let (task, address, requests) = task_with_an_open_browser(cx, &window);
    let leaf = browser_leaf_of(&task);
    window.read_with(cx, |w, _| {
        let tab = w.workspace().selected_tab().unwrap();
        assert_eq!(tab.visible(), [address.as_str(), leaf.as_str()]);
        assert_eq!(tab.focused, address, "the caller keeps the focus");
    });
    wait_for_frames(cx, &window, &task, 3);
    // Minimized, a later `open` leaves it on the shelf.
    window.update_in(cx, |w, window, cx| w.minimize_leaf(&leaf, window, cx));
    let open = BrowserCommand::Open { url: None };
    browser_command(cx, &requests, &address, open).expect("open again");
    window.read_with(cx, |w, _| {
        let tab = w.workspace().selected_tab().unwrap();
        assert_eq!(tab.visible(), [address.as_str()]);
        assert_eq!(w.workspace().shelf_chips(), std::slice::from_ref(&leaf));
    });
    cx.dispatch_action(CloseTab);
    wait_until_ended(cx, &profile_of(&iso, &task));
}

#[gpui::test]
fn a_minimized_pane_stops_the_screencast(cx: &mut TestAppContext) {
    let (iso, window, cx) = open_with_browsers(cx);
    let (task, _, _requests) = task_with_an_open_browser(cx, &window);
    let leaf = browser_leaf_of(&task);
    wait_for_frames(cx, &window, &task, 3);
    window.update_in(cx, |w, window, cx| w.minimize_leaf(&leaf, window, cx));
    assert_no_frame_for_a_second(cx, &window, &task);
    window.update_in(cx, |w, window, cx| w.restore_chip(0, window, cx));
    wait_for_frames(cx, &window, &task, 3);
    cx.dispatch_action(CloseTab);
    wait_until_ended(cx, &profile_of(&iso, &task));
}

#[gpui::test]
fn a_task_not_shown_stops_the_screencast(cx: &mut TestAppContext) {
    let (iso, window, cx) = open_with_browsers(cx);
    let (task, _, _requests) = task_with_an_open_browser(cx, &window);
    wait_for_frames(cx, &window, &task, 3);
    let first = window.read_with(cx, |w, _| w.workspace().selected_tab().unwrap().id);
    cx.dispatch_action(NewTab);
    wait_until(cx, &window, "a second task", |w, _| {
        w.workspace().tabs.len() == 2 && w.workspace().selected_tab().unwrap().id != first
    });
    assert_no_frame_for_a_second(cx, &window, &task);
    window.update_in(cx, |w, window, cx| w.select_tab(first, window, cx));
    wait_for_frames(cx, &window, &task, 3);
    // A window in the background still shows its panes.
    cx.deactivate_window();
    wait_for_frames(cx, &window, &task, 3);
    cx.dispatch_action(CloseTab);
    wait_until_ended(cx, &profile_of(&iso, &task));
}

/// An app that cannot be seen (hidden, minimized, covered) shows no browser pane: the
/// screencast stops and the browser counts as off screen, for the idle stop.
#[gpui::test]
fn a_hidden_app_stops_the_screencast(cx: &mut TestAppContext) {
    let (iso, window, cx) = open_with_browsers(cx);
    let (task, _, _requests) = task_with_an_open_browser(cx, &window);
    wait_for_frames(cx, &window, &task, 3);
    assert!(window.read_with(cx, |w, _| w.browser_on_screen(&task)));
    // The idle clock starts when the pane leaves the screen, not at the last command.
    let hidden_at = Instant::now();
    window.update(cx, |w, cx| w.set_app_seen(false, cx));
    let since = window.read_with(cx, |w, _| w.browser_last_used(&task));
    assert!(since.is_some_and(|t| t >= hidden_at), "idle since the hide");
    assert_no_frame_for_a_second(cx, &window, &task);
    assert!(
        !window.read_with(cx, |w, _| w.browser_on_screen(&task)),
        "a hidden app shows no browser"
    );
    window.update(cx, |w, cx| w.set_app_seen(true, cx));
    wait_for_frames(cx, &window, &task, 3);
    assert!(window.read_with(cx, |w, _| w.browser_on_screen(&task)));
    cx.dispatch_action(CloseTab);
    wait_until_ended(cx, &profile_of(&iso, &task));
}

#[gpui::test]
fn closing_the_pane_keeps_the_browser_on_the_shelf(cx: &mut TestAppContext) {
    let (iso, window, cx) = open_with_browsers(cx);
    let (task, address, _requests) = task_with_an_open_browser(cx, &window);
    let leaf = browser_leaf_of(&task);
    let profile = profile_of(&iso, &task);
    window.update_in(cx, |w, window, cx| w.close_from_bar(&leaf, window, cx));
    cx.run_until_parked();
    window.read_with(cx, |w, _| {
        let tab = w.workspace().selected_tab().unwrap();
        assert_eq!(tab.visible(), [address.as_str()]);
        assert_eq!(w.workspace().shelf_chips(), std::slice::from_ref(&leaf));
        assert!(!w.close_pending(), "the bar's close asks nothing");
    });
    assert!(!processes_on(&profile).is_empty(), "the browser lives");
    cx.dispatch_action(CloseTab);
    wait_until_ended(cx, &profile);
}

#[gpui::test]
fn the_shelf_keeps_a_chip_for_a_live_browser(cx: &mut TestAppContext) {
    let (iso, window, cx) = open_with_browsers(cx);
    let (task, address, requests) = task_with_an_open_browser(cx, &window);
    let leaf = browser_leaf_of(&task);
    let profile = profile_of(&iso, &task);
    window.update_in(cx, |w, window, cx| w.minimize_leaf(&leaf, window, cx));
    assert_eq!(
        window.read_with(cx, |w, _| w.workspace().shelf_chips()),
        std::slice::from_ref(&leaf)
    );
    browser_command(cx, &requests, &address, BrowserCommand::Close).expect("close");
    wait_until(cx, &window, "the chip gone with the browser", |w, _| {
        w.workspace().shelf_chips().is_empty() && w.browser_view(&task).is_none()
    });
    wait_until_ended(cx, &profile);
}

#[gpui::test]
fn cmd_w_on_the_pane_asks_then_ends_the_browser(cx: &mut TestAppContext) {
    let (iso, window, cx) = open_with_browsers(cx);
    let (task, address, _requests) = task_with_an_open_browser(cx, &window);
    let leaf = browser_leaf_of(&task);
    let profile = profile_of(&iso, &task);
    window.update_in(cx, |w, window, cx| w.select_address(&leaf, window, cx));
    cx.simulate_keystrokes("cmd-w");
    assert!(window.read_with(cx, |w, _| w.close_pending()), "it asks");
    cx.simulate_keystrokes("escape");
    assert!(!processes_on(&profile).is_empty(), "kept");
    cx.simulate_keystrokes("cmd-w");
    cx.simulate_keystrokes("enter");
    wait_until_ended(cx, &profile);
    window.read_with(cx, |w, _| {
        let tab = w.workspace().selected_tab().unwrap();
        assert_eq!(tab.leaves(), [address.as_str()]);
    });
}

#[gpui::test]
fn only_one_frame_image_lives(cx: &mut TestAppContext) {
    let (iso, window, cx) = open_with_browsers(cx);
    let (task, _, _requests) = task_with_an_open_browser(cx, &window);
    let from = frames(cx, &window, &task);
    // A debug build decodes a frame in tenths of a second, slower still beside other tests.
    wait_until(cx, &window, "20 frames painted", |w, cx| {
        let view = w.browser_view(&task).unwrap().read(cx);
        assert!(view.live_images() <= 1, "{} images", view.live_images());
        view.frames() >= from + 20
    });
    window.read_with(cx, |w, cx| {
        assert_eq!(w.browser_view(&task).unwrap().read(cx).live_images(), 1);
    });
    cx.dispatch_action(CloseTab);
    wait_until_ended(cx, &profile_of(&iso, &task));
}

#[gpui::test]
fn resizing_the_pane_never_resizes_the_page(cx: &mut TestAppContext) {
    let (iso, window, cx) = open_with_browsers(cx);
    let (task, _, _requests) = task_with_an_open_browser(cx, &window);
    let browser = start_browser(cx, &window, &task);
    wait_for_frames(cx, &window, &task, 3);
    assert_eq!(evaluate(&browser, "window.innerWidth"), 1280);
    cx.simulate_resize(gpui::size(gpui::px(700.), gpui::px(500.)));
    wait_for_frames(cx, &window, &task, 3);
    assert_eq!(evaluate(&browser, "window.innerWidth"), 1280);
    assert_eq!(evaluate(&browser, "window.innerHeight"), 800);
    cx.dispatch_action(CloseTab);
    wait_until_ended(cx, &profile_of(&iso, &task));
}

/// The owner's click and keys reach the page, mapped back through the letterbox, and `cmd-v`
/// types the clipboard.
#[gpui::test]
fn the_owner_clicks_and_types_in_the_page(cx: &mut TestAppContext) {
    let (iso, window, cx) = open_with_browsers(cx);
    let (task, _, _requests) = task_with_an_open_browser(cx, &window);
    let browser = start_browser(cx, &window, &task);
    wait_for_frames(cx, &window, &task, 3);
    // The page's area: the history strip under it is not the page.
    let body = cx.debug_bounds("browser-page").expect("the page's area");
    let at = |fraction: f32| {
        gpui::point(
            body.origin.x + body.size.width / 2.,
            body.origin.y + body.size.height * fraction,
        )
    };
    cx.simulate_click(at(0.25), gpui::Modifiers::default());
    wait_for(cx, "the field focused", || {
        evaluate(&browser, "document.activeElement.id") == "nom"
    });
    cx.simulate_keystrokes("a b");
    cx.update(|_, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string("Marnegrise".into())));
    cx.simulate_keystrokes("cmd-v");
    wait_for(cx, "the text typed", || {
        evaluate(&browser, "document.getElementById('nom').value") == "abMarnegrise"
    });
    cx.simulate_click(at(0.75), gpui::Modifiers::default());
    wait_for(cx, "the button clicked", || {
        evaluate(&browser, "document.title") == "clicked"
    });
    cx.dispatch_action(CloseTab);
    wait_until_ended(cx, &profile_of(&iso, &task));
}

/// The bar's address field and arrows drive the page as the owner, even while the owner has
/// control and the agents may not.
#[gpui::test]
fn the_bar_navigates_as_the_owner(cx: &mut TestAppContext) {
    let (iso, window, cx) = open_with_browsers(cx);
    let (task, _, _requests) = task_with_an_open_browser(cx, &window);
    let browser = start_browser(cx, &window, &task);
    browser.set_control(sh1ft_browser::Control::Owner);
    let leaf = browser_leaf_of(&task);
    window.update_in(cx, |w, window, cx| w.select_address(&leaf, window, cx));
    window.update_in(cx, |w, window, cx| {
        w.edit_browser_address(&task, window, cx)
    });
    cx.simulate_keystrokes("cmd-backspace");
    for key in "about:blank".chars() {
        cx.simulate_keystrokes(&key.to_string());
    }
    cx.simulate_keystrokes("enter");
    wait_for(cx, "the owner's goto", || {
        evaluate(&browser, "location.href") == "about:blank"
    });
    window.update(cx, |w, cx| {
        w.navigate_browser(&task, sh1ft_browser::Navigation::Back, cx)
    });
    wait_for(cx, "back on the animated page", || {
        evaluate(&browser, "document.title") == "Brumelonde"
    });
    cx.dispatch_action(CloseTab);
    wait_until_ended(cx, &profile_of(&iso, &task));
}

/// An agent's gesture shows over the pane (its chip, the take control pill) and as a
/// thumbnail on its task's row; the key and the pill take the page and give it back, and an
/// agent is refused meanwhile.
#[gpui::test]
fn the_overlay_follows_the_agent_and_the_owner(cx: &mut TestAppContext) {
    let (iso, window, cx) = open_with_browsers(cx);
    let (task, address, requests) = task_with_an_open_browser(cx, &window);
    let browser = start_browser(cx, &window, &task);
    wait_for_frames(cx, &window, &task, 3);
    let id = window.read_with(cx, |w, _| w.workspace().selected_tab().unwrap().id);
    // Leaked: GPUI looks a debug selector up by a static name.
    let thumb: &'static str = Box::leak(format!("browser-thumb-{id}").into_boxed_str());
    wait_for_thumbnail(cx, thumb);
    assert!(cx.debug_bounds("browser-history").is_some(), "the strip");
    let pill = cx
        .debug_bounds("browser-control")
        .expect("the take control pill");

    cx.simulate_keystrokes("cmd-alt-enter");
    assert_eq!(browser.control(), sh1ft_browser::Control::Owner);
    let refused = browser_command(cx, &requests, &address, BrowserCommand::Reload);
    assert_eq!(
        refused.map_err(|e| e.code),
        Err(sh1ft_api::ErrorCode::OwnerHasControl)
    );
    cx.simulate_keystrokes("cmd-alt-enter");
    assert_eq!(browser.control(), sh1ft_browser::Control::Shared);

    cx.simulate_click(pill.center(), gpui::Modifiers::default());
    assert_eq!(browser.control(), sh1ft_browser::Control::Owner);
    cx.dispatch_action(ToggleControl);
    assert_eq!(browser.control(), sh1ft_browser::Control::Shared);
    browser_command(cx, &requests, &address, BrowserCommand::Reload).expect("reload");
    cx.dispatch_action(CloseTab);
    wait_until_ended(cx, &profile_of(&iso, &task));
}

/// A task's one thumbnail: replaced by the next one, hidden once its Chromium crashed, gone
/// from the atlas on the restart and with the browser.
#[gpui::test]
fn a_thumbnail_goes_with_its_browser(cx: &mut TestAppContext) {
    let (iso, window, cx) = open_with_browsers(cx);
    let (task, address, requests) = task_with_an_open_browser(cx, &window);
    let browser = start_browser(cx, &window, &task);
    let id = window.read_with(cx, |w, _| w.workspace().selected_tab().unwrap().id);
    // Leaked: GPUI looks a debug selector up by a static name.
    let thumb: &'static str = Box::leak(format!("browser-thumb-{id}").into_boxed_str());
    wait_for_thumbnail(cx, thumb);
    let held = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        window.read_with(cx, |w, _| w.thumbnails_held())
    };
    assert_eq!(held(cx), 1);
    browser_command(cx, &requests, &address, BrowserCommand::Reload).expect("reload");
    wait_until(cx, &window, "a second thumbnail", |w, _| {
        w.thumbnails_taken() == 2
    });
    assert_eq!(held(cx), 1, "the replaced thumbnail left the atlas");

    let killed = std::process::Command::new("kill")
        .args(["-KILL", &browser.pid().to_string()])
        .status()
        .unwrap();
    assert!(killed.success());
    wait_for(cx, "the crash seen", || browser.exited());
    let shown = window.read_with(cx, |w, _| w.thumbnail_shown(&task));
    assert!(!shown, "a crashed browser's row shows no thumbnail");

    let reload = browser_command(cx, &requests, &address, BrowserCommand::Reload);
    assert_eq!(reload.expect("reload")["restarted"], true);
    wait_until(cx, &window, "the new thumbnail", |w, _| {
        w.thumbnail_shown(&task)
    });
    assert_eq!(
        held(cx),
        1,
        "the crashed browser's thumbnail left the atlas"
    );

    cx.dispatch_action(CloseTab);
    wait_until_ended(cx, &profile_of(&iso, &task));
    assert_eq!(held(cx), 0, "the thumbnail left with its browser");
}

/// Waits until the sidebar row draws the thumbnail `thumb`.
fn wait_for_thumbnail(cx: &mut VisualTestContext, thumb: &'static str) {
    let start = Instant::now();
    while cx.debug_bounds(thumb).is_none() {
        assert!(start.elapsed() < Duration::from_secs(20), "no thumbnail");
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A close while the browser still starts, its wait dropped: the browser ends once up.
#[gpui::test]
fn a_close_during_a_start_ends_the_browser(cx: &mut TestAppContext) {
    let (iso, window, cx) = open_with_browsers(cx);
    cx.dispatch_action(NewTab);
    wait_until(cx, &window, "a first pane", |w, _| {
        w.selected_view().is_some()
    });
    let task = selected_task(cx, &window);
    let profile = profile_of(&iso, &task);
    let out = Arc::new(Mutex::new(None));
    window.update(cx, |w, cx| {
        let start = w.browser_for(&task, cx);
        drop(w.close_browser(&task, cx));
        let out = out.clone();
        cx.spawn(async move |_, _| {
            *out.lock().unwrap() = Some(start.await);
        })
        .detach();
    });
    wait_for(cx, "the start over", || out.lock().unwrap().is_some());
    wait_until_ended(cx, &profile);
    assert_eq!(
        window.read_with(cx, |w, _| w.workspace().tabs.len()),
        1,
        "the task stays"
    );
}

/// `cmd-w` over a browser's chip asks, then ends that browser; the mouse gone, `cmd-w` closes
/// the focused pane again.
#[gpui::test]
fn cmd_w_over_a_browser_chip_ends_its_browser(cx: &mut TestAppContext) {
    let (iso, window, cx) = open_with_browsers(cx);
    let (task, address, _requests) = task_with_an_open_browser(cx, &window);
    let leaf = browser_leaf_of(&task);
    let profile = profile_of(&iso, &task);
    window.update_in(cx, |w, window, cx| w.minimize_leaf(&leaf, window, cx));
    cx.run_until_parked();
    let chip = cx.debug_bounds("shelf-chip-0").expect("the browser's chip");
    cx.simulate_mouse_move(chip.center(), None, gpui::Modifiers::default());
    cx.simulate_keystrokes("cmd-w");
    assert!(window.read_with(cx, |w, _| w.close_pending()), "it asks");
    cx.simulate_keystrokes("enter");
    wait_until_ended(cx, &profile);
    window.read_with(cx, |w, _| {
        assert!(w.workspace().shelf_chips().is_empty());
        let tab = w.workspace().selected_tab().unwrap();
        assert_eq!(tab.leaves(), [address.as_str()], "the terminal stays");
    });
}

/// A chip restored under the mouse no longer takes `cmd-w`: the focused pane does. That pane is
/// the task's last terminal, so the task closes and its browser ends with it; had the chip taken
/// `cmd-w`, the browser pane would have gone and the terminal stayed.
#[gpui::test]
fn cmd_w_after_restoring_a_chip_closes_the_focused_pane(cx: &mut TestAppContext) {
    let (iso, window, cx) = open_with_browsers(cx);
    let (task, address, _requests) = task_with_an_open_browser(cx, &window);
    let leaf = browser_leaf_of(&task);
    let profile = profile_of(&iso, &task);
    window.update_in(cx, |w, window, cx| w.minimize_leaf(&leaf, window, cx));
    cx.run_until_parked();
    let chip = cx.debug_bounds("shelf-chip-0").expect("the browser's chip");
    cx.simulate_mouse_move(chip.center(), None, gpui::Modifiers::default());
    cx.simulate_click(chip.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    window.update_in(cx, |w, window, cx| w.select_address(&address, window, cx));
    cx.simulate_keystrokes("cmd-w");
    // Whatever the question, a yes to it.
    cx.simulate_keystrokes("enter");
    wait_until(cx, &window, "the terminal gone with its task", |w, _| {
        w.workspace().tab_of(&address).is_none() && w.workspace().tab_by_key(&task).is_none()
    });
    wait_until_ended(cx, &profile);
}

/// `+ Add` > Browser starts the task's browser and shows its pane right of the focused pane,
/// focused; the owner's address loads and its frames come.
#[gpui::test]
fn add_browser_shows_the_tasks_browser_focused(cx: &mut TestAppContext) {
    let (iso, window, cx) = open_with_browsers(cx);
    cx.dispatch_action(NewTab);
    wait_until(cx, &window, "a first pane", |w, _| {
        w.selected_view().is_some()
    });
    let task = selected_task(cx, &window);
    let address = window.read_with(cx, |w, _| {
        w.workspace().focused_address().unwrap().to_owned()
    });
    cx.dispatch_action(sh1ft::window::AddPane);
    cx.simulate_keystrokes("b r o w s e r enter");
    let leaf = browser_leaf_of(&task);
    window.read_with(cx, |w, _| {
        let tab = w.workspace().selected_tab().unwrap();
        assert_eq!(tab.visible(), [address.as_str(), leaf.as_str()]);
        assert_eq!(tab.focused, leaf);
    });
    // A blank page may send no frame: the owner opens one that moves.
    let browser = start_browser(cx, &window, &task);
    window.update(cx, |w, cx| {
        w.navigate_browser(&task, sh1ft_browser::Navigation::Goto(animated_page()), cx)
    });
    wait_for(cx, "the owner's page", || {
        evaluate(&browser, "document.title") == "Brumelonde"
    });
    wait_for_frames(cx, &window, &task, 2);
    let focused = window.update_in(cx, |w, window, cx| {
        let view = w.browser_view(&task).unwrap().clone();
        gpui::Focusable::focus_handle(view.read(cx), cx).is_focused(window)
    });
    assert!(focused, "the pane takes the keys");
    cx.dispatch_action(CloseTab);
    wait_until_ended(cx, &profile_of(&iso, &task));
}

/// The point at `fraction` of the height of the pane's page area, in its middle.
fn body_point(cx: &mut VisualTestContext, fraction: f32) -> gpui::Point<gpui::Pixels> {
    let body = cx.debug_bounds("browser-page").expect("the page's area");
    gpui::point(
        body.origin.x + body.size.width / 2.,
        body.origin.y + body.size.height * fraction,
    )
}

/// Whether the pane's address field is open.
fn address_open(cx: &mut VisualTestContext, window: &Entity<WorkspaceWindow>, task: &str) -> bool {
    window.read_with(cx, |w, cx| {
        w.browser_view(task).is_some_and(|v| v.read(cx).address().1)
    })
}

/// A click into the page closes the address field: what is typed then, enter included, goes
/// to the page and never becomes an address.
#[gpui::test]
fn a_click_in_the_page_closes_the_address_field(cx: &mut TestAppContext) {
    let (iso, window, cx) = open_with_browsers(cx);
    let (task, _, _requests) = task_with_an_open_browser(cx, &window);
    let browser = start_browser(cx, &window, &task);
    wait_for_frames(cx, &window, &task, 3);
    window.update_in(cx, |w, window, cx| {
        w.edit_browser_address(&task, window, cx)
    });
    assert!(address_open(cx, &window, &task));
    let field = body_point(cx, 0.25);
    cx.simulate_click(field, gpui::Modifiers::default());
    assert!(!address_open(cx, &window, &task), "closed by the click");
    wait_for(cx, "the field focused", || {
        evaluate(&browser, "document.activeElement.id") == "nom"
    });
    cx.simulate_keystrokes("s e c r e t enter");
    wait_for(cx, "the text typed in the page", || {
        evaluate(&browser, "document.getElementById('nom').value") == "secret"
    });
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(500) {
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        evaluate(&browser, "location.href")
            .as_str()
            .is_some_and(|u| u.starts_with("data:")),
        "no navigation to what was typed"
    );
    cx.dispatch_action(CloseTab);
    wait_until_ended(cx, &profile_of(&iso, &task));
}

/// The address field closes when its pane loses the focus, and when the pane hides.
#[gpui::test]
fn the_address_field_closes_on_blur_and_when_hidden(cx: &mut TestAppContext) {
    let (iso, window, cx) = open_with_browsers(cx);
    let (task, address, _requests) = task_with_an_open_browser(cx, &window);
    let leaf = browser_leaf_of(&task);
    window.update_in(cx, |w, window, cx| {
        w.edit_browser_address(&task, window, cx)
    });
    assert!(address_open(cx, &window, &task));
    window.update_in(cx, |w, window, cx| w.select_address(&address, window, cx));
    cx.run_until_parked();
    assert!(!address_open(cx, &window, &task), "closed on blur");
    window.update_in(cx, |w, window, cx| {
        w.edit_browser_address(&task, window, cx)
    });
    assert!(address_open(cx, &window, &task));
    window.update_in(cx, |w, window, cx| w.minimize_leaf(&leaf, window, cx));
    cx.run_until_parked();
    assert!(!address_open(cx, &window, &task), "closed when hidden");
    cx.dispatch_action(CloseTab);
    wait_until_ended(cx, &profile_of(&iso, &task));
}

/// `cmd-x` in the page puts the cut text on the system clipboard, as `cmd-c` does.
#[gpui::test]
fn cmd_x_in_the_page_fills_the_clipboard(cx: &mut TestAppContext) {
    let (iso, window, cx) = open_with_browsers(cx);
    let (task, _, _requests) = task_with_an_open_browser(cx, &window);
    let browser = start_browser(cx, &window, &task);
    wait_for_frames(cx, &window, &task, 3);
    let field = body_point(cx, 0.25);
    cx.simulate_click(field, gpui::Modifiers::default());
    wait_for(cx, "the field focused", || {
        evaluate(&browser, "document.activeElement.id") == "nom"
    });
    cx.update(|_, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string("avant".into())));
    cx.simulate_keystrokes("V a u l n a i r e");
    wait_for(cx, "the text typed", || {
        evaluate(&browser, "document.getElementById('nom').value") == "Vaulnaire"
    });
    cx.simulate_keystrokes("cmd-a cmd-x");
    wait_for(cx, "the field emptied", || {
        evaluate(&browser, "document.getElementById('nom').value") == ""
    });
    let start = Instant::now();
    loop {
        cx.run_until_parked();
        let text = cx.update(|_, cx| cx.read_from_clipboard().and_then(|i| i.text()));
        if text.as_deref() == Some("Vaulnaire") {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "clipboard: {text:?}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    cx.dispatch_action(CloseTab);
    wait_until_ended(cx, &profile_of(&iso, &task));
}

/// A static page: it repaints once, when it loads.
fn static_page() -> String {
    let html = "<!doctype html><html><head><meta charset='utf-8'><title>Brumelonde</title>\
        </head><body><h1>Hôtel Brumelonde &amp; Spa</h1></body></html>";
    let encoded = percent_encoding::utf8_percent_encode(html, percent_encoding::NON_ALPHANUMERIC);
    format!("data:text/html;charset=utf-8,{encoded}")
}

/// The pane opens on a blank page, its size changes (the stream restarts), then the agent
/// loads a static page: its frame and its title still reach the pane.
#[gpui::test]
fn a_static_page_after_a_restart_reaches_the_pane(cx: &mut TestAppContext) {
    let (iso, window, cx) = open_with_browsers(cx);
    cx.dispatch_action(NewTab);
    wait_until(cx, &window, "a first pane", |w, _| {
        w.selected_view().is_some()
    });
    let task = selected_task(cx, &window);
    let address = window.read_with(cx, |w, _| {
        w.workspace().focused_address().unwrap().to_owned()
    });
    let (requests, received) = smol::channel::bounded(1);
    window.update_in(cx, |w, window, cx| w.listen_api(received, window, cx));
    let open = BrowserCommand::Open { url: None };
    browser_command(cx, &requests, &address, open).expect("open");
    // The blank page's first frames, if any, and the stream's start.
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(800) {
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(20));
    }
    let small = cx.debug_bounds("browser-body").expect("the pane's body");
    cx.simulate_resize(gpui::size(gpui::px(900.), gpui::px(600.)));
    cx.run_until_parked();
    // The test clock: the restart waits for the size to settle.
    cx.executor().advance_clock(Duration::from_secs(1));
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(800) {
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(20));
    }
    let resized = cx.debug_bounds("browser-body").expect("the pane's body");
    assert_ne!(small.size, resized.size, "the pane's size changed");
    let before = frames(cx, &window, &task);
    let goto = BrowserCommand::Goto { url: static_page() };
    browser_command(cx, &requests, &address, goto).expect("goto");
    wait_until(cx, &window, "the static page in the pane", |w, cx| {
        let view = w.browser_view(&task).unwrap().read(cx);
        view.frames() > before && view.title() == "Brumelonde"
    });
    cx.dispatch_action(CloseTab);
    wait_until_ended(cx, &profile_of(&iso, &task));
}
