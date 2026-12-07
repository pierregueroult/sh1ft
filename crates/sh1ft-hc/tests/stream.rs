mod support;

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use futures::StreamExt;
use futures::executor::block_on;
use sh1ft_hc::{AttachRequest, Client, RunRequest, Stream, StreamEvent};
use support::IsolatedCore;

const DEADLINE: Duration = Duration::from_secs(20);

fn shell(client: &Client, name: &str) -> String {
    let req = RunRequest {
        argv: vec!["/bin/sh".into()],
        name: Some(name.into()),
        env: BTreeMap::from([("PS1".into(), "hc$ ".into())]),
        ..RunRequest::default()
    };
    block_on(client.run(req)).unwrap().address
}

fn attach(client: &Client, terminal: &str) -> Stream {
    let req = AttachRequest {
        terminal: terminal.into(),
        cols: 80,
        rows: 24,
        history: 0,
    };
    block_on(client.attach(req)).unwrap()
}

/// Reads output, crediting every chunk, until `done` holds on everything read so far.
fn read_until(stream: &mut Stream, done: impl Fn(&[u8]) -> bool) -> Vec<u8> {
    let start = Instant::now();
    let mut seen = Vec::new();
    while !done(&seen) {
        assert!(
            start.elapsed() < DEADLINE,
            "timed out; got {:?}",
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
    seen
}

fn count(haystack: &[u8], needle: &[u8]) -> usize {
    haystack
        .windows(needle.len())
        .filter(|w| *w == needle)
        .count()
}

#[test]
fn run_attach_echo() {
    let core = IsolatedCore::start();
    let client = Client::connect(&core.socket()).unwrap();
    let address = shell(&client, "echo");
    let mut stream = attach(&client, &address);
    stream.write(b"echo sh1ft-marker\r");
    read_until(&mut stream, |seen| count(seen, b"sh1ft-marker") >= 2);
}

#[test]
fn resize_reaches_program() {
    let core = IsolatedCore::start();
    let client = Client::connect(&core.socket()).unwrap();
    let address = shell(&client, "resize");
    let mut stream = attach(&client, &address);
    stream.resize(100, 30);
    stream.write(b"stty size\r");
    read_until(&mut stream, |seen| count(seen, b"30 100") >= 1);
}

#[test]
fn reattach_repaints() {
    let core = IsolatedCore::start();
    let client = Client::connect(&core.socket()).unwrap();
    let address = shell(&client, "reattach");
    let mut stream = attach(&client, &address);
    stream.write(b"echo sh1ft-marker\r");
    read_until(&mut stream, |seen| count(seen, b"sh1ft-marker") >= 2);
    stream.close();
    let mut again = attach(&client, &address);
    read_until(&mut again, |seen| count(seen, b"sh1ft-marker") >= 1);
}

#[test]
fn flood_arrives_whole() {
    let core = IsolatedCore::start();
    let client = Client::connect(&core.socket()).unwrap();
    let address = shell(&client, "flood");
    let mut stream = attach(&client, &address);
    stream.write(b"head -c 20000000 /dev/zero | tr '\\0' '\\170'; echo; echo END-OF-FLOOD\r");
    let seen = read_until(&mut stream, |seen| {
        count(&seen[seen.len().saturating_sub(4096)..], b"\nEND-OF-FLOOD") >= 1
    });
    assert_eq!(seen.iter().filter(|&&b| b == b'x').count(), 20_000_000);
}

#[test]
fn labels_are_an_object() {
    let core = IsolatedCore::start();
    let client = Client::connect(&core.socket()).unwrap();
    let req = RunRequest {
        argv: vec!["/bin/sh".into()],
        labels: BTreeMap::from([("app".into(), "sh1ft".into())]),
        ..RunRequest::default()
    };
    let address = block_on(client.run(req)).unwrap().address;
    let listed = block_on(client.list(false)).unwrap();
    let info = listed
        .iter()
        .find(|t| t.address == address)
        .expect("listed");
    assert_eq!(info.labels.get("app").map(String::as_str), Some("sh1ft"));
}

#[test]
fn kill_then_rm() {
    let core = IsolatedCore::start();
    let client = Client::connect(&core.socket()).unwrap();
    let address = shell(&client, "gone");
    block_on(client.kill(&address)).unwrap();
    block_on(client.rm(&address)).unwrap();
    assert!(
        block_on(client.list(true))
            .unwrap()
            .iter()
            .all(|t| t.address != address)
    );
}
