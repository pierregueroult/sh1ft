//! `sh1ft` typed in a real pane: the window, the API server and the app's handler against an
//! isolated herdr-core, with a temporary repository as the pane's spawn folder.

#[path = "../../sh1ft/tests/support/mod.rs"]
mod support;

use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Once};
use std::time::{Duration, Instant};

use futures::executor::block_on;
use gpui::{Entity, TestAppContext, VisualTestContext};
use sh1ft::api::handlers::{AppHandler, UI_QUEUE};
use sh1ft::api::server::serve;
use sh1ft::api::shell_env::ShellEnv;
use sh1ft::api::tokens::{ApiTokens, FILE, Tokens};
use sh1ft::core::ensure_core;
use sh1ft::window::{CoreLaunch, NewTab, WindowSettings, WorkspaceWindow};
use sh1ft::workspace::Workspace;
use support::{Isolated, hc_bin};

/// Variables a git hook exports that would redirect `git -C` to the hook's repository.
const REPO_VARS: [&str; 3] = ["GIT_DIR", "GIT_INDEX_FILE", "GIT_WORK_TREE"];

/// Keeps the owner's git config out of the handler's `git` calls, made in this process.
fn isolate() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // SAFETY: runs once, before this file's test starts a thread or a process.
        unsafe {
            std::env::set_var("GIT_CONFIG_GLOBAL", "/dev/null");
            std::env::set_var("GIT_CONFIG_NOSYSTEM", "1");
            for var in REPO_VARS {
                std::env::remove_var(var);
            }
        }
    });
}

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=Hôtel Vaulnaire",
            "-c",
            "user.email=vaulnaire@example.invalid",
            "-c",
            "init.defaultBranch=main",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}");
}

/// A repository with one commit and an uncommitted edit.
fn repo(path: &Path) {
    std::fs::create_dir(path).unwrap();
    git(path, &["init", "-q", "-b", "main"]);
    std::fs::write(path.join("rooms.txt"), "Chambre 11\n").unwrap();
    git(path, &["add", "-A"]);
    git(path, &["commit", "-q", "-m", "list the rooms"]);
    std::fs::write(path.join("rooms.txt"), "Chambre 11\nChambre 12\n").unwrap();
}

fn screen(w: &WorkspaceWindow, cx: &gpui::App, address: &str) -> String {
    w.view(address)
        .map(|v| v.read(cx).screen_text())
        .unwrap_or_default()
}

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
        if start.elapsed() > Duration::from_secs(20) {
            let text = window.read_with(cx, |w, cx| {
                w.workspace()
                    .focused_address()
                    .map(|a| screen(w, cx, a))
                    .unwrap_or_default()
            });
            panic!("timed out: {what}\n{text}");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Types `line` in the pane, then waits for `marker` on its screen.
fn type_and_wait(
    iso: &Isolated,
    cx: &mut VisualTestContext,
    window: &Entity<WorkspaceWindow>,
    address: &str,
    line: &str,
    marker: &str,
) {
    assert!(iso.hc(&["send", address, line]).status.success());
    wait_until(cx, window, marker, |w, cx| {
        screen(w, cx, address).contains(marker)
    });
}

#[gpui::test]
fn sh1ft_answers_in_a_pane(cx: &mut TestAppContext) {
    isolate();
    cx.executor().allow_parking();
    cx.update(sh1ft::window::bind_keys);
    let iso = Isolated::new();
    let task = iso.dir.path().join("hotel-vaulnaire-demo");
    repo(&task);
    let other = iso.dir.path().join("auberge-marnegrise-demo");
    repo(&other);

    let client = block_on(ensure_core(&hc_bin(), &iso.paths, &iso.env)).unwrap();
    let run = sh1ft::core::run_dir(&iso.paths);
    let shell_env = ShellEnv::new(&run, iso.env["PATH"].clone());
    std::fs::create_dir_all(&shell_env.bin_dir).unwrap();
    std::os::unix::fs::symlink(
        env!("CARGO_BIN_EXE_sh1ft-cli"),
        shell_env.bin_dir.join("sh1ft"),
    )
    .unwrap();
    let tokens = ApiTokens::new(Tokens::load(run.join(FILE)));
    let (ui, requests) = smol::channel::bounded(UI_QUEUE);
    let _server = serve(
        shell_env.socket.clone(),
        tokens.0.clone(),
        Arc::new(AppHandler::new(ui, tokens.0.clone())),
    )
    .unwrap();
    let settings = WindowSettings {
        shell: "/bin/sh".into(),
        // New tabs start here: the pane's spawn folder is the task's repository.
        home: task.clone(),
        ui_path: None,
        first_shell: false,
        core: Some(CoreLaunch {
            bin: hc_bin(),
            paths: iso.paths.clone(),
            env: iso.env.clone(),
        }),
    };
    let (window, cx) = cx.add_window_view(|window, cx| {
        let mut w = WorkspaceWindow::new(client, Workspace::default(), settings, window, cx);
        w.listen_api(requests, cx);
        w
    });
    cx.update(|_, cx| {
        cx.set_global(shell_env.clone());
        cx.set_global(tokens.clone());
    });

    cx.dispatch_action(NewTab);
    wait_until(cx, &window, "a pane", |w, _| w.selected_view().is_some());
    let address = window.read_with(cx, |w, _| {
        w.workspace().focused_address().unwrap().to_owned()
    });

    type_and_wait(
        &iso,
        cx,
        &window,
        &address,
        "clear; sh1ft hello; echo hello=$?",
        "hello=0",
    );
    let text = window.read_with(cx, |w, cx| screen(w, cx, &address));
    assert!(
        text.contains(&format!("sh1ft API version 1, terminal {address}")),
        "{text}"
    );

    // The first request naming a folder comes from another repository: refused, so the
    // binding is the spawn folder's, which the window got from the core.
    let line = format!(
        "clear; cd '{}'; sh1ft diff --print 2>&1 | grep -o outside_task; sh1ft diff --print; echo outside=$?",
        other.display()
    );
    type_and_wait(&iso, cx, &window, &address, &line, "outside=1");
    let text = window.read_with(cx, |w, cx| screen(w, cx, &address));
    assert!(text.lines().any(|l| l.trim() == "outside_task"), "{text}");

    type_and_wait(
        &iso,
        cx,
        &window,
        &address,
        &format!(
            "clear; cd '{}'; sh1ft diff --print; echo print=$?",
            task.display()
        ),
        "print=0",
    );
    let text = window.read_with(cx, |w, cx| screen(w, cx, &address));
    assert!(text.contains("+Chambre 12"), "{text}");
    assert!(
        text.contains("diff --git a/rooms.txt b/rooms.txt"),
        "{text}"
    );

    type_and_wait(
        &iso,
        cx,
        &window,
        &address,
        "clear; sh1ft diff --print --json | grep -q '\"path\":\"rooms.txt\"' && echo json-ok",
        "json-ok",
    );
}
