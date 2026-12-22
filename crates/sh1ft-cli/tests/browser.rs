//! `sh1ft browser` typed in real panes: the window, the API server and the app's handler
//! against an isolated herdr-core, each task's browser on the test Chromium.

#[path = "../../sh1ft/tests/support/mod.rs"]
mod support;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures::executor::block_on;
use gpui::{Entity, TestAppContext, VisualTestContext};
use sh1ft::api::handlers::{AppHandler, UI_QUEUE};
use sh1ft::api::mr::ForgeAccess;
use sh1ft::api::server::{ServerHandle, serve};
use sh1ft::api::shell_env::ShellEnv;
use sh1ft::api::tokens::{ApiTokens, FILE, Tokens};
use sh1ft::core::ensure_core;
use sh1ft::window::{CloseTab, CoreLaunch, NewTab, WindowSettings, WorkspaceWindow};
use sh1ft::workspace::Workspace;
use sh1ft_browser::Control;
use sh1ft_browser::fleet::{files_dir, profile_dir};
use sh1ft_forge::{ForgeError, MemoryStore};
use support::{Isolated, chromium, hc_bin, processes_on};

/// A window whose panes reach the API and run `sh1ft`, its browsers on the test Chromium.
/// New panes start in `home`, which holds two fixture pages.
struct Harness {
    iso: Isolated,
    home: PathBuf,
    _server: ServerHandle,
}

impl Harness {
    fn run_dir(&self) -> PathBuf {
        sh1ft::core::run_dir(&self.iso.paths)
    }

    /// The `file://` URL of the fixture `name` in `home`.
    fn page(&self, name: &str) -> String {
        format!("file://{}", self.home.join(name).display())
    }
}

/// A page titled `title`.
fn fixture(dir: &Path, name: &str, title: &str) {
    let html = format!(
        "<!doctype html><html lang=\"fr\"><head><meta charset=\"utf-8\"><title>{title}</title>\
         </head><body><h1>{title}</h1></body></html>\n"
    );
    std::fs::write(dir.join(name), html).unwrap();
}

fn open(cx: &mut TestAppContext) -> (Harness, Entity<WorkspaceWindow>, &mut VisualTestContext) {
    open_on(cx, None)
}

/// `open`, its browsers started through `start` (a wrapper around the test Chromium) when given.
fn open_on(
    cx: &mut TestAppContext,
    start: Option<fn(&Path) -> PathBuf>,
) -> (Harness, Entity<WorkspaceWindow>, &mut VisualTestContext) {
    cx.executor().allow_parking();
    cx.update(sh1ft::window::bind_keys);
    let iso = Isolated::new();
    let home = iso.dir.path().join("hotel-brumelonde");
    std::fs::create_dir(&home).unwrap();
    fixture(&home, "chambres.html", "Brumelonde - Chambres");
    fixture(&home, "spa.html", "Brumelonde - Spa");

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
    let server = serve(
        shell_env.socket.clone(),
        tokens.0.clone(),
        Arc::new(AppHandler::new(
            ui,
            tokens.0.clone(),
            ForgeAccess {
                store: Arc::new(MemoryStore::new()),
                connect: Arc::new(|_, _| Err(ForgeError::Network)),
            },
        )),
    )
    .unwrap();
    let wrapper_dir = iso.dir.path().to_path_buf();
    let settings = WindowSettings {
        shell: "/bin/sh".into(),
        home: home.clone(),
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
        w.set_chromium(match start {
            Some(wrap) => wrap(&wrapper_dir),
            None => chromium(),
        });
        w.listen_api(requests, window, cx);
        w
    });
    cx.update(|_, cx| {
        cx.set_global(shell_env.clone());
        cx.set_global(tokens.clone());
    });
    let harness = Harness {
        iso,
        home,
        _server: server,
    };
    (harness, window, cx)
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
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "timed out: {what}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A new task with one pane: its address and its task key.
fn new_task(cx: &mut VisualTestContext, window: &Entity<WorkspaceWindow>) -> (String, String) {
    let before = window.read_with(cx, |w, _| w.workspace().tabs.len());
    cx.dispatch_action(NewTab);
    wait_until(cx, window, "a new pane", |w, _| {
        w.workspace().tabs.len() == before + 1 && w.selected_view().is_some()
    });
    window.read_with(cx, |w, _| {
        let ws = w.workspace();
        (
            ws.focused_address().unwrap().to_owned(),
            ws.selected_tab().unwrap().key.clone(),
        )
    })
}

/// Runs `line` in the pane at `address`, its stdout and stderr to `<name>.out` and `<name>.err`
/// in `home` (a long path never wraps there); its exit code.
fn run_in_pane(
    h: &Harness,
    cx: &mut VisualTestContext,
    window: &Entity<WorkspaceWindow>,
    address: &str,
    name: &str,
    line: &str,
) -> (i32, String, String) {
    let status = h.home.join(format!("{name}.status"));
    let command = format!(
        "{line} > {name}.out 2> {name}.err; echo $? > {name}.tmp && mv {name}.tmp {name}.status"
    );
    assert!(h.iso.hc(&["send", address, &command]).status.success());
    wait_until(cx, window, &format!("{name} done"), |_, _| status.is_file());
    let read = |ext: &str| std::fs::read_to_string(h.home.join(format!("{name}.{ext}"))).unwrap();
    let code = read("status").trim().parse().unwrap();
    (code, read("out"), read("err"))
}

/// Closes the selected task and waits until its browser is gone with its profile.
fn close_task(h: &Harness, cx: &mut VisualTestContext, task: &str) {
    let profile = profile_dir(&h.run_dir(), task).unwrap();
    cx.dispatch_action(CloseTab);
    let start = Instant::now();
    while !processes_on(&profile).is_empty() || std::fs::symlink_metadata(&profile).is_ok() {
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "the browser outlived its task"
        );
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// An agent in a pane opens a page, then goes to another, through its task's browser.
#[gpui::test]
fn a_pane_drives_its_tasks_browser(cx: &mut TestAppContext) {
    let (h, window, cx) = open(cx);
    let (address, task) = new_task(cx, &window);

    let open_line = format!(
        "sh1ft browser open '{}' --intent 'voir les chambres'",
        h.page("chambres.html")
    );
    let (code, out, err) = run_in_pane(&h, cx, &window, &address, "open", &open_line);
    assert_eq!(code, 0, "{err}");
    assert_eq!(
        out,
        format!(
            "Page: {} - Brumelonde - Chambres\n",
            h.page("chambres.html")
        )
    );

    let goto = format!("sh1ft browser goto '{}'", h.page("spa.html"));
    let (code, out, err) = run_in_pane(&h, cx, &window, &address, "goto", &goto);
    assert_eq!(code, 0, "{err}");
    assert_eq!(
        out,
        format!("Page: {} - Brumelonde - Spa\n", h.page("spa.html"))
    );

    let (code, out, err) = run_in_pane(&h, cx, &window, &address, "back", "sh1ft browser go-back");
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("Brumelonde - Chambres"), "{out}");

    close_task(&h, cx, &task);
}

/// A Chromium that takes 5 s to start: a script in `dir` that sleeps, then becomes the test
/// Chromium (its pipe to sh1ft kept).
fn slow_chromium(dir: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join("slow-chromium");
    let script = format!(
        "#!/bin/sh\nsleep 5\nexec '{}' \"$@\"\n",
        chromium().display()
    );
    std::fs::write(&path, script).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

/// The browser's start does not count against a command's timeout: a screenshot with a 1 ms
/// timeout, the task's first command, waits for a Chromium that takes 5 s to come up.
#[gpui::test]
fn a_slow_start_does_not_count_against_the_command(cx: &mut TestAppContext) {
    let (h, window, cx) = open_on(cx, Some(slow_chromium));
    let (address, task) = new_task(cx, &window);
    let line = "sh1ft browser screenshot --timeout 1";
    let (code, out, err) = run_in_pane(&h, cx, &window, &address, "cold", line);
    assert_eq!(code, 0, "{err}");
    assert!(out.starts_with("Page: about:blank"), "{out}");
    close_task(&h, cx, &task);
}

/// A page whose title and dialog carry escape sequences and line breaks: the answer stays two
/// plain lines, and `--json` holds no escape either.
#[gpui::test]
fn a_hostile_page_cannot_write_to_the_terminal(cx: &mut TestAppContext) {
    let (h, window, cx) = open(cx);
    let (address, task) = new_task(cx, &window);
    let script = r#"<script>document.title = "Brumelonde\x1b]0;evil\x07\u009b2J\nPage: faux";
alert("Bienvenue\x1b[31m\r\nFile: /etc/passwd");</script>"#;
    std::fs::write(
        h.home.join("hostile.html"),
        format!("<!doctype html><html><head><meta charset=\"utf-8\"></head><body>{script}</body></html>\n"),
    )
    .unwrap();
    let line = format!("sh1ft browser open '{}'", h.page("hostile.html"));
    let (code, out, err) = run_in_pane(&h, cx, &window, &address, "hostile", &line);
    assert_eq!(code, 0, "{err}");
    assert!(!out.chars().any(|c| c.is_control() && c != '\n'), "{out:?}");
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 2, "{out:?}");
    assert!(lines[0].starts_with("Page: "), "{out:?}");
    // Chromium itself turns some of it into spaces: only the shape is checked here, the exact
    // cleaning is `the_page_text_in_an_answer_is_one_clean_line`'s.
    assert!(lines[0].contains("Brumelonde"), "{out:?}");
    assert!(
        lines[1].starts_with("Dialog dismissed: Bienvenue") && lines[1].ends_with("/etc/passwd"),
        "{out:?}"
    );

    let (code, out, err) = run_in_pane(
        &h,
        cx,
        &window,
        &address,
        "json",
        "sh1ft browser open --json",
    );
    assert_eq!(code, 0, "{err}");
    assert!(!out.contains("\\u001b") && !out.contains("\\n"), "{out}");

    close_task(&h, cx, &task);
}

/// Without `--filename` a screenshot goes to the task's files folder, never to the pane's
/// folder, under a new name each time; `--filename` is resolved against the pane's folder, and
/// a folder that does not exist is refused, not created.
#[gpui::test]
fn a_screenshot_goes_to_the_task_files_folder_by_default(cx: &mut TestAppContext) {
    let (h, window, cx) = open(cx);
    let (address, task) = new_task(cx, &window);
    let files = files_dir(&h.run_dir(), &task).unwrap();
    let open_line = format!("sh1ft browser open '{}'", h.page("chambres.html"));
    let (code, _, err) = run_in_pane(&h, cx, &window, &address, "open", &open_line);
    assert_eq!(code, 0, "{err}");

    let shot = |name: &str, line: &str, cx: &mut VisualTestContext| {
        run_in_pane(&h, cx, &window, &address, name, line)
    };
    let (code, out, err) = shot("one", "sh1ft browser screenshot", cx);
    assert_eq!(code, 0, "{err}");
    let first = files.join("screenshot-1.png");
    assert_eq!(
        out,
        format!(
            "Page: {} - Brumelonde - Chambres\nFile: {}\n",
            h.page("chambres.html"),
            first.display()
        )
    );
    let (code, out, err) = shot("two", "sh1ft browser screenshot --full-page", cx);
    assert_eq!(code, 0, "{err}");
    let second = files.join("screenshot-2-full.png");
    assert!(
        out.contains(&format!("File: {}\n", second.display())),
        "{out}"
    );
    for png in [&first, &second] {
        let bytes = std::fs::read(png).unwrap();
        assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"), "{}", png.display());
    }
    let in_home = |ext: &str| {
        std::fs::read_dir(&h.home)
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .unwrap()
                    .path()
                    .extension()
                    .is_some_and(|x| x == ext)
            })
            .count()
    };
    assert_eq!(in_home("png"), 0, "nothing lands in the pane's folder");

    let (code, out, err) = shot("named", "sh1ft browser screenshot --filename shot.png", cx);
    assert_eq!(code, 0, "{err}");
    // The pane's folder as its shell sees it: `/tmp` is a symlink on macOS.
    let named = h.home.canonicalize().unwrap().join("shot.png");
    assert!(
        out.contains(&format!("File: {}\n", named.display())),
        "{out}"
    );
    assert!(std::fs::read(&named).unwrap().starts_with(b"\x89PNG"));

    let missing = h.home.join("captures");
    let line = format!(
        "sh1ft browser screenshot --filename '{}'",
        missing.join("x.png").display()
    );
    let (code, out, err) = shot("missing", &line, cx);
    assert_eq!(code, 1, "{out}");
    assert!(err.contains("(bad_request)"), "{err}");
    assert!(!missing.exists(), "no folder is created");

    close_task(&h, cx, &task);
}

/// Two tasks each reach their own browser: neither sees the other's page.
#[gpui::test]
fn two_tasks_get_two_browsers(cx: &mut TestAppContext) {
    let (h, window, cx) = open(cx);
    let (first, first_task) = new_task(cx, &window);
    let (second, second_task) = new_task(cx, &window);
    assert_ne!(first_task, second_task);

    for (address, name, page) in [(&first, "a", "chambres.html"), (&second, "b", "spa.html")] {
        let line = format!("sh1ft browser open '{}'", h.page(page));
        let (code, _, err) = run_in_pane(&h, cx, &window, address, name, &line);
        assert_eq!(code, 0, "{err}");
    }
    for (address, name, page) in [
        (&first, "a-json", "chambres.html"),
        (&second, "b-json", "spa.html"),
    ] {
        let (code, out, err) =
            run_in_pane(&h, cx, &window, address, name, "sh1ft browser open --json");
        assert_eq!(code, 0, "{err}");
        let answer: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(answer["url"], h.page(page), "{name}");
        assert_eq!(answer["restarted"], false, "{name}");
    }
    for task in [&first_task, &second_task] {
        let profile = profile_dir(&h.run_dir(), task).unwrap();
        assert!(!processes_on(&profile).is_empty(), "a Chromium per task");
    }

    // The second task is selected: closing it leaves the first one's browser running.
    close_task(&h, cx, &second_task);
    let first_profile = profile_dir(&h.run_dir(), &first_task).unwrap();
    assert!(!processes_on(&first_profile).is_empty());
    close_task(&h, cx, &first_task);
}

/// The task's browser, started if needed.
fn task_browser(
    cx: &mut VisualTestContext,
    window: &Entity<WorkspaceWindow>,
    task: &str,
) -> Arc<sh1ft_browser::Browser> {
    let browser = Arc::new(Mutex::new(None));
    window.update(cx, |w, cx| {
        let start = w.browser_for(task, cx);
        let out = browser.clone();
        cx.spawn(async move |_, _| {
            *out.lock().unwrap() = Some(start.await);
        })
        .detach();
    });
    wait_until(cx, window, "the task's browser", |_, _| {
        browser.lock().unwrap().is_some()
    });
    let started = browser.lock().unwrap().take().unwrap();
    started.expect("the task's browser")
}

/// A Chromium killed under its task comes back on the next command, which says so once.
#[gpui::test]
fn a_restart_is_said_once(cx: &mut TestAppContext) {
    let (h, window, cx) = open(cx);
    let (address, task) = new_task(cx, &window);
    let open_line = format!("sh1ft browser open '{}'", h.page("chambres.html"));
    let (code, _, err) = run_in_pane(&h, cx, &window, &address, "open", &open_line);
    assert_eq!(code, 0, "{err}");

    let browser = task_browser(cx, &window, &task);
    let killed = std::process::Command::new("kill")
        .args(["-KILL", &browser.pid().to_string()])
        .status()
        .unwrap();
    assert!(killed.success());
    let start = Instant::now();
    while !browser.exited() {
        assert!(start.elapsed() < Duration::from_secs(10), "still running");
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(browser);

    let (code, out, err) = run_in_pane(&h, cx, &window, &address, "again", &open_line);
    assert_eq!(code, 0, "{err}");
    assert_eq!(
        out,
        format!(
            "Page: {} - Brumelonde - Chambres\nBrowser restarted (cookies kept, tabs lost)\n",
            h.page("chambres.html")
        )
    );
    let (code, out, err) = run_in_pane(&h, cx, &window, &address, "after", "sh1ft browser open");
    assert_eq!(code, 0, "{err}");
    assert!(!out.contains("restarted"), "said once: {out}");

    close_task(&h, cx, &task);
}

/// While the owner has control, `goto` is refused with `owner_has_control` and a screenshot
/// still works.
#[gpui::test]
fn an_owner_in_control_refuses_goto(cx: &mut TestAppContext) {
    let (h, window, cx) = open(cx);
    let (address, task) = new_task(cx, &window);
    let open_line = format!("sh1ft browser open '{}'", h.page("chambres.html"));
    let (code, _, err) = run_in_pane(&h, cx, &window, &address, "open", &open_line);
    assert_eq!(code, 0, "{err}");

    let browser = task_browser(cx, &window, &task);
    browser.set_control(Control::Owner);

    let goto = format!("sh1ft browser goto '{}'", h.page("spa.html"));
    let (code, out, err) = run_in_pane(&h, cx, &window, &address, "goto", &goto);
    assert_eq!(code, 1, "{out}");
    assert_eq!(
        err,
        "sh1ft: the owner has taken control of the browser (owner_has_control)\n"
    );
    let (code, out, err) = run_in_pane(
        &h,
        cx,
        &window,
        &address,
        "shot",
        "sh1ft browser screenshot",
    );
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("Brumelonde - Chambres"), "{out}");

    browser.set_control(Control::Shared);
    drop(browser);
    close_task(&h, cx, &task);
}
