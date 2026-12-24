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
use sh1ft_browser::fleet::{counters_path, files_dir, profile_dir};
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

/// A page of `body` under `head` (a title, a script), in `home`.
fn page_of(h: &Harness, name: &str, head: &str, body: &str) {
    let html = format!(
        "<!doctype html><html lang=\"fr\"><head><meta charset=\"utf-8\">{head}</head>\
         <body>{body}</body></html>\n"
    );
    std::fs::write(h.home.join(name), html).unwrap();
}

/// The reference of the first line of `snapshot` that holds `role "name"`.
fn reference(snapshot: &str, role_and_name: &str) -> String {
    let line = snapshot
        .lines()
        .find(|l| l.contains(role_and_name))
        .unwrap_or_else(|| panic!("no {role_and_name} in {snapshot}"));
    let start = line.find("[ref=").unwrap() + "[ref=".len();
    let end = start + line[start..].find(']').unwrap();
    line[start..end].to_owned()
}

/// The numbers of every `[ref=eN]` of the main frame in `snapshot`.
fn reference_numbers(snapshot: &str) -> Vec<u64> {
    snapshot
        .split("[ref=e")
        .skip(1)
        .filter_map(|rest| rest.split(']').next()?.parse().ok())
        .collect()
}

/// Waits until the folder of `task` is gone: closing a task deletes it, files included.
fn wait_folder_gone(h: &Harness, cx: &mut VisualTestContext, task: &str) {
    let folder = h.run_dir().join("browser").join(task);
    let start = Instant::now();
    while std::fs::symlink_metadata(&folder).is_ok() {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "{} outlived its task",
            folder.display()
        );
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(50));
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
    let (before, previous) = window.read_with(cx, |w, _| {
        let ws = w.workspace();
        (ws.tabs.len(), ws.focused_address().map(str::to_owned))
    });
    cx.dispatch_action(NewTab);
    // The focus moves to the new pane a little after the tab shows: until then the address
    // would still be the previous task's pane.
    wait_until(cx, window, "a new pane", |w, _| {
        let ws = w.workspace();
        ws.tabs.len() == before + 1
            && w.selected_view().is_some()
            && ws
                .focused_address()
                .is_some_and(|a| Some(a) != previous.as_deref())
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
/// plain lines, with no bug line for the dialog its own line names, and `--json` holds no
/// escape either.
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
    let (code, out, _) = run_in_pane(
        &h,
        cx,
        &window,
        &address,
        "eval",
        "sh1ft browser eval document.title",
    );
    assert_eq!(code, 1, "{out}");
    // Reading still works: a snapshot and the logs.
    for (name, line) in [
        ("snapshot", "sh1ft browser snapshot"),
        ("console", "sh1ft browser console"),
    ] {
        let (code, _, err) = run_in_pane(&h, cx, &window, &address, name, line);
        assert_eq!(code, 0, "{name}: {err}");
    }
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

/// A snapshot prints the page's tree with its references and writes it whole to the task's
/// files folder; closing the task deletes that folder.
#[gpui::test]
fn a_pane_snapshots_its_page(cx: &mut TestAppContext) {
    let (h, window, cx) = open(cx);
    let (address, task) = new_task(cx, &window);
    let files = files_dir(&h.run_dir(), &task).unwrap();
    let open_line = format!("sh1ft browser open '{}'", h.page("chambres.html"));
    let (code, _, err) = run_in_pane(&h, cx, &window, &address, "open", &open_line);
    assert_eq!(code, 0, "{err}");

    let line = "sh1ft browser snapshot --intent 'lire la page'";
    let (code, out, err) = run_in_pane(&h, cx, &window, &address, "snapshot", line);
    assert_eq!(code, 0, "{err}");
    let file = files.join("snapshot-r1.yml");
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(
        lines[0],
        format!("Page: {} - Brumelonde - Chambres", h.page("chambres.html"))
    );
    assert!(
        lines[1].starts_with("- heading \"Brumelonde - Chambres\" [level=1] [ref=e"),
        "{out}"
    );
    assert_eq!(
        lines.last(),
        Some(&format!("File: {}", file.display()).as_str())
    );
    let written = std::fs::read_to_string(&file).unwrap();
    assert!(written.contains("Brumelonde - Chambres"), "{written}");

    close_task(&h, cx, &task);
    wait_folder_gone(&h, cx, &task);
}

/// A tiny HTTP server on 127.0.0.1: `/` is a page that fetches `/api/bookings` once loaded,
/// which answers 500. Its port.
fn server_with_a_500() -> u16 {
    use std::io::{BufRead, BufReader, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(&stream);
            let mut request = String::new();
            if reader.read_line(&mut request).is_err() {
                continue;
            }
            // The headers, up to the blank line.
            let mut header = String::new();
            while reader.read_line(&mut header).is_ok_and(|n| n > 2) {
                header.clear();
            }
            let (status, body) = if request.starts_with("GET /api/") {
                (
                    "500 Internal Server Error",
                    "{\"error\":\"Brumelonde\"}".to_owned(),
                )
            } else {
                (
                    "200 OK",
                    "<!doctype html><html><head><meta charset=\"utf-8\">\
                     <title>Brumelonde - Réservations</title></head><body><h1>Réservations</h1>\
                     <script>addEventListener('load', () => fetch('/api/bookings'))</script>\
                     </body></html>"
                        .to_owned(),
                )
            };
            let mut stream = &stream;
            let _ = write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    port
}

/// A request that answers 500 is said once, on the first answer after it arrived, whichever
/// command that is; `requests` lists it.
#[gpui::test]
fn a_500_shows_in_the_next_answers_bug_line(cx: &mut TestAppContext) {
    let (h, window, cx) = open(cx);
    let (address, task) = new_task(cx, &window);
    let port = server_with_a_500();
    let open_line = format!("sh1ft browser open http://127.0.0.1:{port}/");
    let (code, out, err) = run_in_pane(&h, cx, &window, &address, "open", &open_line);
    assert_eq!(code, 0, "{err}");
    let bug = "New since last command: 1 failed request (run sh1ft browser requests)\n";
    let mut answers = vec![out];
    let start = Instant::now();
    while !answers.iter().any(|a| a.ends_with(bug)) {
        assert!(start.elapsed() < Duration::from_secs(20), "{answers:?}");
        let name = format!("snapshot-{}", answers.len());
        let (code, out, err) =
            run_in_pane(&h, cx, &window, &address, &name, "sh1ft browser snapshot");
        assert_eq!(code, 0, "{err}");
        answers.push(out);
    }
    let said: Vec<&String> = answers.iter().filter(|a| a.contains("New since")).collect();
    assert_eq!(said.len(), 1, "said once: {answers:?}");
    let (code, out, err) =
        run_in_pane(&h, cx, &window, &address, "after", "sh1ft browser requests");
    assert_eq!(code, 0, "{err}");
    assert!(!out.contains("New since"), "said once: {out}");
    assert!(
        out.lines()
            .any(|l| l.contains(" GET 500 ") && l.contains("/api/bookings")),
        "{out}"
    );
    close_task(&h, cx, &task);
}

/// A reference whose element went fails with `stale_ref`, the page's new snapshot in the
/// detail, written like any snapshot.
#[gpui::test]
fn a_stale_ref_carries_the_snapshot(cx: &mut TestAppContext) {
    let (h, window, cx) = open(cx);
    let (address, task) = new_task(cx, &window);
    let files = files_dir(&h.run_dir(), &task).unwrap();
    page_of(
        &h,
        "reserver.html",
        "<title>Brumelonde - Réserver</title>",
        "<h1>Réserver</h1><button>Réserver</button><button>Annuler</button>",
    );
    let open_line = format!("sh1ft browser open '{}'", h.page("reserver.html"));
    let (code, _, err) = run_in_pane(&h, cx, &window, &address, "open", &open_line);
    assert_eq!(code, 0, "{err}");
    let (code, out, err) = run_in_pane(
        &h,
        cx,
        &window,
        &address,
        "snapshot",
        "sh1ft browser snapshot",
    );
    assert_eq!(code, 0, "{err}");
    let book = reference(&out, "button \"Réserver\"");
    let line = "sh1ft browser eval \"document.querySelector('button').remove()\"";
    let (code, _, err) = run_in_pane(&h, cx, &window, &address, "remove", line);
    assert_eq!(code, 0, "{err}");

    let line = format!("sh1ft browser screenshot {book}");
    let (code, out, err) = run_in_pane(&h, cx, &window, &address, "stale", &line);
    assert_eq!(code, 1, "{out}");
    let mut lines = err.lines();
    assert_eq!(
        lines.next(),
        Some(
            format!("sh1ft: {book} is not in the page any more: take a new snapshot (stale_ref)")
                .as_str()
        ),
        "{err}"
    );
    assert!(err.contains("button \"Annuler\" [ref=e"), "{err}");
    assert!(!err.contains("button \"Réserver\""), "{err}");
    let file = files.join("snapshot-r2.yml");
    assert!(err.contains(&format!("File: {}", file.display())), "{err}");
    assert!(std::fs::read_to_string(&file).unwrap().contains("Annuler"));
    close_task(&h, cx, &task);
}

/// A browser closed then opened again never hands out a reference number given before: the
/// task's counters outlive its browsers.
#[gpui::test]
fn references_survive_a_close_and_open(cx: &mut TestAppContext) {
    let (h, window, cx) = open(cx);
    let (address, task) = new_task(cx, &window);
    let counters = counters_path(&h.run_dir(), &task).unwrap();
    let open_line = format!("sh1ft browser open '{}'", h.page("chambres.html"));
    let (code, _, err) = run_in_pane(&h, cx, &window, &address, "open", &open_line);
    assert_eq!(code, 0, "{err}");
    let (code, out, err) =
        run_in_pane(&h, cx, &window, &address, "first", "sh1ft browser snapshot");
    assert_eq!(code, 0, "{err}");
    let first = reference_numbers(&out);
    assert!(!first.is_empty(), "{out}");
    let saved: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&counters).unwrap()).unwrap();
    let highest = saved["highest"].as_u64().unwrap();
    assert!(first.iter().all(|&n| n <= highest), "{first:?} {saved}");

    // An error logged after the last answer is said by the close's answer.
    let line = "sh1ft browser eval \"setTimeout(() => console.error('Brumelonde'), 300)\"";
    let (code, _, err) = run_in_pane(&h, cx, &window, &address, "later", line);
    assert_eq!(code, 0, "{err}");
    // Wide margin over the 300 ms timer: a loaded machine or a page Chromium counts as hidden
    // (timers aligned to 1 s) logs it late.
    std::thread::sleep(Duration::from_millis(2500));
    let (code, out, err) = run_in_pane(&h, cx, &window, &address, "close", "sh1ft browser close");
    assert_eq!(code, 0, "{err}");
    assert_eq!(
        out,
        "Browser closed\nNew since last command: 1 console error (run sh1ft browser console)\n"
    );
    // Its logs ended with it: the log readers have nothing to read.
    let (code, _, err) = run_in_pane(&h, cx, &window, &address, "gone", "sh1ft browser console");
    assert_eq!(code, 1);
    assert!(err.contains("(no_browser)"), "{err}");

    let (code, _, err) = run_in_pane(&h, cx, &window, &address, "reopen", &open_line);
    assert_eq!(code, 0, "{err}");
    let (code, out, err) = run_in_pane(
        &h,
        cx,
        &window,
        &address,
        "second",
        "sh1ft browser snapshot",
    );
    assert_eq!(code, 0, "{err}");
    let second = reference_numbers(&out);
    assert!(!second.is_empty(), "{out}");
    assert!(
        second.iter().all(|&n| n > highest),
        "{second:?} after {highest}"
    );
    close_task(&h, cx, &task);
}

/// Each task reads its own console only; a task that never opened a page has none, and its
/// `console` starts no browser.
#[gpui::test]
fn two_tasks_never_see_each_others_logs(cx: &mut TestAppContext) {
    let (h, window, cx) = open(cx);
    // The task without a page comes first: each close below takes the selected task, the last
    // one made.
    let (third, third_task) = new_task(cx, &window);
    let (first, first_task) = new_task(cx, &window);
    let (second, second_task) = new_task(cx, &window);
    for (name, said) in [("a.html", "Brumelonde A"), ("b.html", "Brumelonde B")] {
        page_of(
            &h,
            name,
            &format!("<title>{said}</title><script>console.error('{said}')</script>"),
            "",
        );
    }
    for (address, name, page) in [(&first, "a", "a.html"), (&second, "b", "b.html")] {
        let line = format!("sh1ft browser open '{}'", h.page(page));
        let (code, _, err) = run_in_pane(&h, cx, &window, address, name, &line);
        assert_eq!(code, 0, "{err}");
    }
    for (address, name, own, other) in [
        (&first, "a-console", "Brumelonde A", "Brumelonde B"),
        (&second, "b-console", "Brumelonde B", "Brumelonde A"),
    ] {
        // The console event may land just after `open` answered: read again until it shows.
        let start = Instant::now();
        let mut reads = 0;
        let out = loop {
            reads += 1;
            let (code, out, err) = run_in_pane(
                &h,
                cx,
                &window,
                address,
                &format!("{name}-{reads}"),
                "sh1ft browser console error",
            );
            assert_eq!(code, 0, "{err}");
            if out.contains(own) {
                break out;
            }
            assert!(start.elapsed() < Duration::from_secs(10), "{name}: {out}");
        };
        assert!(!out.contains(other), "{name}: {out}");
    }
    let (code, out, err) = run_in_pane(&h, cx, &window, &third, "c", "sh1ft browser console");
    assert_eq!(code, 1, "{out}");
    assert_eq!(
        err,
        "sh1ft: this task has no browser: open a page first with 'sh1ft browser open <url>' \
         (no_browser)\n"
    );
    let third_profile = profile_dir(&h.run_dir(), &third_task).unwrap();
    assert!(
        processes_on(&third_profile).is_empty(),
        "no browser started"
    );
    assert!(!third_profile.exists(), "no profile made");

    close_task(&h, cx, &second_task);
    close_task(&h, cx, &first_task);
    close_task(&h, cx, &third_task);
}

/// A page's title, a button's name, a console message and an `eval` value holding a bidi
/// override and a bell: every answer and the snapshot's file show them as escapes.
#[gpui::test]
fn page_text_is_cleaned_everywhere(cx: &mut TestAppContext) {
    let (h, window, cx) = open(cx);
    let (address, task) = new_task(cx, &window);
    let files = files_dir(&h.run_dir(), &task).unwrap();
    page_of(
        &h,
        "bidi.html",
        "<script>document.title = 'Brumelonde \\u202Egpj.exe\\x07';\
         console.log('Spa \\u202E\\x07 ouvert');</script>",
        "<button>R\u{202E}server\u{7}</button>",
    );
    let raw = |text: &str| text.contains('\u{202e}') || text.contains('\u{7}');
    let open_line = format!("sh1ft browser open '{}'", h.page("bidi.html"));
    let (code, out, err) = run_in_pane(&h, cx, &window, &address, "open", &open_line);
    assert_eq!(code, 0, "{err}");
    assert!(!raw(&out), "{out:?}");
    assert!(
        out.starts_with("Page: ") && out.contains("Brumelonde \\u{202e}gpj.exe"),
        "{out}"
    );

    let (code, out, err) = run_in_pane(
        &h,
        cx,
        &window,
        &address,
        "snapshot",
        "sh1ft browser snapshot",
    );
    assert_eq!(code, 0, "{err}");
    assert!(!raw(&out), "{out:?}");
    assert!(out.contains("R\\u{202e}server"), "{out}");
    let written = std::fs::read_to_string(files.join("snapshot-r1.yml")).unwrap();
    assert!(!raw(&written), "{written:?}");
    assert!(written.contains("R\\u{202e}server"), "{written}");

    let (code, out, err) = run_in_pane(
        &h,
        cx,
        &window,
        &address,
        "console",
        "sh1ft browser console",
    );
    assert_eq!(code, 0, "{err}");
    assert!(!raw(&out), "{out:?}");
    assert!(out.contains("Spa \\u{202e}"), "{out}");

    let line = "sh1ft browser eval \"'Hôtel \\u202E' + String.fromCharCode(7)\"";
    let (code, out, err) = run_in_pane(&h, cx, &window, &address, "eval", line);
    assert_eq!(code, 0, "{err}");
    assert!(!raw(&out), "{out:?}");
    assert!(out.contains("Hôtel \\u{202e}"), "{out}");
    // The bell, as JSON escapes it in the page or as sh1ft does.
    assert!(out.contains("\\u0007") || out.contains("\\u{7}"), "{out}");

    let (code, out, err) = run_in_pane(
        &h,
        cx,
        &window,
        &address,
        "json",
        "sh1ft browser snapshot --json",
    );
    assert_eq!(code, 0, "{err}");
    assert!(!raw(&out), "{out:?}");
    close_task(&h, cx, &task);
}
