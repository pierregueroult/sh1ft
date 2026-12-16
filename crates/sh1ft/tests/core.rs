//! The app's core lifecycle against a real, isolated herdr-core.

mod support;

use std::time::{Duration, Instant};

use futures::StreamExt;
use futures::executor::block_on;
use sh1ft::core::{ensure_core, stop_everything};
use sh1ft_hc::{AttachRequest, Client, RunRequest, StreamEvent};
use support::{Isolated, hc_bin};

fn pid(client: &Client) -> u32 {
    block_on(client.server_status()).unwrap().pid
}

/// Attaches and reads until `marker` shows up on screen.
fn screen_shows(client: &Client, terminal: &str, marker: &str) {
    let req = AttachRequest {
        terminal: terminal.into(),
        cols: 80,
        rows: 24,
        history: 0,
    };
    let mut stream = block_on(client.attach(req)).unwrap();
    let start = Instant::now();
    let mut seen = Vec::new();
    while !String::from_utf8_lossy(&seen).contains(marker) {
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "no {marker}: {:?}",
            String::from_utf8_lossy(&seen)
        );
        match block_on(stream.output.next()) {
            Some(StreamEvent::Data(bytes)) => {
                stream.credit(bytes.len());
                seen.extend_from_slice(&bytes);
            }
            other => panic!("stream ended: {other:?}"),
        }
    }
}

#[test]
fn ensure_core_starts_then_reuses() {
    let iso = Isolated::new();
    let first = block_on(ensure_core(&hc_bin(), &iso.paths, &iso.env)).unwrap();
    let started = pid(&first);
    drop(first);
    let again = block_on(ensure_core(&hc_bin(), &iso.paths, &iso.env)).unwrap();
    assert_eq!(pid(&again), started);
}

#[test]
fn version_mismatch_adopts_terminals() {
    let iso = Isolated::new();
    let old = block_on(ensure_core(&hc_bin(), &iso.paths, &iso.env)).unwrap();
    let before = pid(&old);
    let req = RunRequest {
        // Computed, so the marker never appears as typed text.
        argv: vec![
            "/bin/sh".into(),
            "-c".into(),
            "echo adopt-$((6 * 7)); exec /bin/cat".into(),
        ],
        name: Some("adopt".into()),
        ..RunRequest::default()
    };
    let terminal = block_on(old.run(req)).unwrap().address;
    screen_shows(&old, &terminal, "adopt-42");
    drop(old);

    let real = String::from_utf8(
        std::process::Command::new(hc_bin())
            .arg("--version")
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    let bin = iso.wrapper(&["hc 0.0.0", real.trim_end()]);
    let client = block_on(ensure_core(&bin, &iso.paths, &iso.env)).unwrap();
    assert_ne!(pid(&client), before, "a new core took over");
    let live = block_on(client.list(false)).unwrap();
    assert!(
        live.iter()
            .any(|t| t.address == terminal && t.state == "live"),
        "{live:?}"
    );
    screen_shows(&client, &terminal, "adopt-42");
}

#[test]
fn version_still_different_is_an_error() {
    let iso = Isolated::new();
    drop(block_on(ensure_core(&hc_bin(), &iso.paths, &iso.env)).unwrap());
    let bin = iso.wrapper(&["hc 0.0.0"]);
    let start = Instant::now();
    let result = block_on(ensure_core(&bin, &iso.paths, &iso.env));
    assert!(result.is_err(), "a core that stays different is an error");
    assert!(start.elapsed() < Duration::from_secs(60), "no restart loop");
}

/// The core and its shells never inherit another core's address or herdr's own settings.
#[test]
fn core_env_drops_hc_and_herdr_vars() {
    let env: std::collections::HashMap<String, String> = [
        ("PATH", "/usr/bin"),
        ("HC_SOCKET", "/tmp/other.sock"),
        ("HC_SESSION", "other"),
        ("HERDR_ENV", "1"),
        ("HERDR_PANE", "3"),
        ("HOME", "/Users/someone"),
        ("SHC_KEEP", "x"),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v.to_owned()))
    .collect();
    let mut kept: Vec<String> = sh1ft::core::core_env(&env).into_keys().collect();
    kept.sort();
    assert_eq!(kept, ["HOME", "PATH", "SHC_KEEP"]);
}

/// Two kept shells, as sh1ft runs them.
fn two_kept_shells(client: &Client) -> Vec<String> {
    (0..2)
        .map(|i| {
            let req = RunRequest {
                argv: vec!["/bin/sh".into()],
                name: Some(format!("kept-{i}")),
                keep: true,
                ..RunRequest::default()
            };
            block_on(client.run(req)).unwrap().address
        })
        .collect()
}

/// A clean quit leaves nothing for the next start: kept terminals would get new shells.
#[test]
fn stop_everything_leaves_nothing() {
    let iso = Isolated::new();
    let client = block_on(ensure_core(&hc_bin(), &iso.paths, &iso.env)).unwrap();
    two_kept_shells(&client);
    block_on(stop_everything(&client)).unwrap();
    assert!(
        sh1ft_hc::Client::connect(&iso.paths.socket).is_err(),
        "the core exited"
    );
    drop(client);
    let again = block_on(ensure_core(&hc_bin(), &iso.paths, &iso.env)).unwrap();
    let left = block_on(again.list(true)).unwrap();
    assert!(left.is_empty(), "{left:?}");
}

/// A client that goes away without a clean quit (a crash, `kill -9`) leaves its terminals
/// running for the next one.
#[test]
fn killed_client_keeps_terminals() {
    let iso = Isolated::new();
    let client = block_on(ensure_core(&hc_bin(), &iso.paths, &iso.env)).unwrap();
    let mut started = two_kept_shells(&client);
    drop(client);
    let again = block_on(ensure_core(&hc_bin(), &iso.paths, &iso.env)).unwrap();
    let mut live: Vec<String> = block_on(again.list(false))
        .unwrap()
        .into_iter()
        .map(|t| t.address)
        .collect();
    started.sort();
    live.sort();
    assert_eq!(live, started);
}
