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

#[test]
fn no_app_listening_exits_1() {
    let dir = tempfile::tempdir().unwrap();
    let out = sh1ft(&["hello"], Some(&dir.path().join("api.sock")));
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.starts_with("sh1ft: cannot connect"), "{stderr}");
}
