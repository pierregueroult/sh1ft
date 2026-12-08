mod support;

use futures::executor::block_on;
use serde_json::{Value, json};
use sh1ft_hc::{Client, HcError};
use support::IsolatedCore;

#[test]
fn hello_reports_framed_and_version() {
    let core = IsolatedCore::start();
    let client = Client::connect(&core.socket()).unwrap();
    let hello = client.hello();
    assert!(
        hello.features.iter().any(|f| f == "framed"),
        "{:?}",
        hello.features
    );
    assert!(
        hello.features.iter().any(|f| f == "attach"),
        "{:?}",
        hello.features
    );
    assert_eq!(hello.version, "0.1.23");
}

#[test]
fn server_status_answers() {
    let core = IsolatedCore::start();
    let client = Client::connect(&core.socket()).unwrap();
    let status = block_on(client.server_status()).unwrap();
    assert!(status.pid > 0);
}

#[test]
fn unknown_method_is_rpc_error() {
    let core = IsolatedCore::start();
    let client = Client::connect(&core.socket()).unwrap();
    match block_on(client.call::<_, Value>("nope", json!({}))) {
        Err(HcError::Rpc { kind, .. }) => assert!(!kind.is_empty()),
        other => panic!("expected an rpc error, got {other:?}"),
    }
}

/// A socket that takes the connection and never answers fails the hello instead of hanging.
#[test]
fn hello_times_out_on_a_silent_socket() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("silent.sock");
    let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
    let holder = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        std::thread::sleep(std::time::Duration::from_secs(2));
        drop(stream);
    });
    let start = std::time::Instant::now();
    let result = Client::connect_timeout(&path, std::time::Duration::from_millis(200));
    assert!(start.elapsed() < std::time::Duration::from_secs(1));
    match result {
        Err(e @ HcError::Timeout(_)) => {
            assert_eq!(e.to_string(), "the core did not answer in 0.2 s");
        }
        Err(other) => panic!("expected a timeout, got {other:?}"),
        Ok(_) => panic!("expected a timeout"),
    }
    holder.join().unwrap();
}

/// A core that greets, then never answers: a restart gives up instead of waiting forever.
#[test]
fn restart_times_out_on_a_core_that_stops_answering() {
    use std::io::{BufRead, BufReader, Write};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mute.sock");
    let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
    let holder = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut line = String::new();
        BufReader::new(stream.try_clone().unwrap())
            .read_line(&mut line)
            .unwrap();
        let hello = r#"{"jsonrpc":"2.0","id":0,"result":{"framed":true,"generation":1,"version":"0.1.23"}}"#;
        stream.write_all(format!("{hello}\n").as_bytes()).unwrap();
        std::thread::sleep(std::time::Duration::from_secs(2));
    });
    let client = Client::connect(&path).unwrap();
    let start = std::time::Instant::now();
    let result = block_on(client.server_restart_within(std::time::Duration::from_millis(200)));
    assert!(start.elapsed() < std::time::Duration::from_secs(1));
    assert!(matches!(result, Err(HcError::Timeout(_))), "{result:?}");
    holder.join().unwrap();
}
