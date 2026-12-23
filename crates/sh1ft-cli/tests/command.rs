//! The built `sh1ft-cli` binary: where it runs, its exit codes and what it prints.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixListener;
use std::process::{Command, Output};

fn sh1ft(args: &[&str], socket: Option<&std::path::Path>) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_sh1ft-cli"));
    command
        .args(args)
        .env_remove("SH1FT_SOCKET")
        .env_remove("SH1FT_TOKEN");
    if let Some(socket) = socket {
        command.env("SH1FT_SOCKET", socket).env("SH1FT_TOKEN", "t");
    }
    command.output().unwrap()
}

#[test]
fn outside_a_pane_exits_3() {
    for args in [&["hello"][..], &["diff", "--print"], &["mr", "open"]] {
        let out = sh1ft(args, None);
        assert_eq!(out.status.code(), Some(3), "{args:?}");
        assert_eq!(
            String::from_utf8_lossy(&out.stderr),
            "sh1ft: run this inside a sh1ft pane\n"
        );
        assert!(out.stdout.is_empty());
    }
}

#[test]
fn usage_errors_exit_2() {
    let out = sh1ft(&["diff", "--colour"], None);
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.starts_with("sh1ft: unknown option '--colour'"),
        "{stderr}"
    );
    assert!(stderr.contains("usage: sh1ft"), "{stderr}");
}

#[test]
fn help_exits_0() {
    let out = sh1ft(&["help"], None);
    assert_eq!(out.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&out.stdout).starts_with("usage: sh1ft"));
}

/// `sh1ft browser help` prints the reference with no socket and no token: it never calls the app.
#[test]
fn browser_help_needs_no_app() {
    for args in [&["browser", "help"][..], &["browser", "goto", "--help"]] {
        let out = sh1ft(args, None);
        assert_eq!(out.status.code(), Some(0), "{args:?}");
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(text.starts_with("usage: sh1ft browser"), "{text}");
        for command in [
            "open",
            "goto",
            "reload",
            "go-back",
            "go-forward",
            "close",
            "screenshot",
            "resize",
        ] {
            assert!(
                text.lines().any(|l| l.trim_start().starts_with(command)),
                "{command}: {text}"
            );
        }
        assert!(out.stderr.is_empty());
    }
    let out = sh1ft(&["browser"], None);
    assert_eq!(out.status.code(), Some(2), "no command is a usage error");
}

/// A refusal: its rule on stderr, exit 1. The request carries the command's own folder.
#[test]
fn refusal_exits_1() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("api.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let app = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut line = String::new();
        BufReader::new(&stream).read_line(&mut line).unwrap();
        let answer = r#"{"result":null,"error":{"code":"outside_task","message":"elsewhere"}}"#;
        (&stream)
            .write_all(format!("{answer}\n").as_bytes())
            .unwrap();
        line
    });
    let out = sh1ft(&["diff", "--print"], Some(&socket));
    let request: serde_json::Value = serde_json::from_str(&app.join().unwrap()).unwrap();
    assert_eq!(request["method"], "diff.get");
    assert_eq!(
        request["params"]["cwd"],
        std::env::current_dir().unwrap().to_str().unwrap()
    );
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        "sh1ft: elsewhere (outside_task)\n"
    );
    assert!(out.stdout.is_empty());
}

/// One answer from a fake app on a fresh socket, for the command `args`.
fn answered(args: &[&str], answer: &str) -> Output {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("api.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let answer = format!("{answer}\n");
    let app = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut line = String::new();
        BufReader::new(&stream).read_line(&mut line).unwrap();
        (&stream).write_all(answer.as_bytes()).unwrap();
    });
    let out = sh1ft(args, Some(&socket));
    app.join().unwrap();
    out
}

/// A wait passes on the code of a child whose program ended; `--json` exits 0.
#[test]
fn a_wait_exits_with_the_child_code() {
    let reply = r#"{"working":false,"state":"exit","exit_code":7,"output":"failed"}"#;
    let answer = format!(r#"{{"result":{reply},"error":null}}"#);
    let out = answered(&["wait", "web"], &answer);
    assert_eq!(out.status.code(), Some(7));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "failed\n");
    let out = answered(&["wait", "--json", "web"], &answer);
    assert_eq!(out.status.code(), Some(0));
    let turn = r#"{"working":false,"state":"done","exit_code":null,"output":"ok"}"#;
    let out = answered(
        &["wait", "web"],
        &format!(r#"{{"result":{turn},"error":null}}"#),
    );
    assert_eq!(out.status.code(), Some(0));
}

#[test]
fn no_app_listening_exits_1() {
    let dir = tempfile::tempdir().unwrap();
    let out = sh1ft(&["hello"], Some(&dir.path().join("api.sock")));
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.starts_with("sh1ft: cannot connect"), "{stderr}");
}

/// `sh1ft context` with the pane's variables (no server: it never calls the API).
fn context(args: &[&str], in_pane: bool) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_sh1ft-cli"));
    command
        .arg("context")
        .args(args)
        .env_remove("SH1FT_SOCKET")
        .env_remove("SH1FT_TOKEN")
        .stdin(std::process::Stdio::null());
    if in_pane {
        command
            .env("SH1FT_SOCKET", "/nonexistent/api.sock")
            .env("SH1FT_TOKEN", "t");
    }
    command.output().unwrap()
}

/// The step 2 commands and the three target forms, printed by the command alone.
#[test]
fn browser_help_lists_step_2() {
    let out = sh1ft(&["browser", "help"], None);
    assert_eq!(out.status.code(), Some(0));
    let text = String::from_utf8_lossy(&out.stdout);
    for command in ["snapshot", "find", "console", "requests", "request", "eval"] {
        assert!(
            text.lines().any(|l| l.trim_start().starts_with(command)),
            "{command}: {text}"
        );
    }
    for form in ["e5", "getByRole(", "CSS selector"] {
        assert!(text.contains(form), "{form}: {text}");
    }
    assert!(out.stderr.is_empty());
}

#[test]
fn context_prints_the_text_in_a_pane() {
    let out = context(&[], true);
    assert_eq!(out.status.code(), Some(0));
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("sh1ft diff"), "{text}");
    assert!(text.contains("sh1ft mr open"), "{text}");
    assert!(
        text.contains("`snapshot` (elements get refs like e5)"),
        "{text}"
    );
    assert!(
        text.chars().count() < 2000,
        "{} characters",
        text.chars().count()
    );
    assert!(out.stderr.is_empty());
}

#[test]
fn context_is_silent_outside_a_pane() {
    let out = context(&[], false);
    assert_eq!(out.status.code(), Some(0));
    assert!(out.stdout.is_empty());
    assert!(out.stderr.is_empty());
}

#[test]
fn context_with_agent_prints_the_same_text() {
    let plain = context(&[], true).stdout;
    for agent in ["claude", "codex"] {
        let out = context(&["--agent", agent], true);
        assert_eq!(out.status.code(), Some(0), "{agent}");
        assert_eq!(out.stdout, plain, "{agent}");
    }
}

/// Hooks send their JSON on stdin and may keep it open: the command must not wait for it.
#[test]
fn context_ignores_stdin() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_sh1ft-cli"))
        .arg("context")
        .env("SH1FT_SOCKET", "/nonexistent/api.sock")
        .env("SH1FT_TOKEN", "t")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let _stdin = child.stdin.take();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while child.try_wait().unwrap().is_none() {
        assert!(std::time::Instant::now() < deadline, "waited on stdin");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(child.wait().unwrap().success());
}
