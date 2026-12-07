mod support;

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use futures::StreamExt;
use futures::executor::block_on;
use sh1ft_hc::{AttachRequest, Client, CoreEvent, EventStream, RunRequest, SubscribeFilter};
use support::IsolatedCore;

const DEADLINE: Duration = Duration::from_secs(20);

/// Waits for the first event `pick` accepts, skipping the others.
fn wait_for<T>(events: &mut EventStream, mut pick: impl FnMut(CoreEvent) -> Option<T>) -> T {
    let start = Instant::now();
    loop {
        assert!(start.elapsed() < DEADLINE, "timed out waiting for an event");
        let event = block_on(events.events.next()).expect("event stream ended");
        if let Some(found) = pick(event) {
            return found;
        }
    }
}

fn run(client: &Client, argv: &[&str], keep: bool) -> String {
    let req = RunRequest {
        argv: argv.iter().map(|a| a.to_string()).collect(),
        keep,
        ..RunRequest::default()
    };
    block_on(client.run(req)).unwrap().address
}

#[test]
fn snapshot_then_created() {
    let core = IsolatedCore::start();
    let client = Client::connect(&core.socket()).unwrap();
    let mut events = block_on(client.subscribe(SubscribeFilter::default())).unwrap();
    match block_on(events.events.next()) {
        Some(CoreEvent::Snapshot(terminals)) => assert!(terminals.is_empty()),
        other => panic!("expected a snapshot first, got {other:?}"),
    }
    let address = run(&client, &["/bin/sh"], false);
    let created = wait_for(&mut events, |e| match e {
        CoreEvent::Created(info) => Some(info.address),
        _ => None,
    });
    assert_eq!(created, address);
}

#[test]
fn status_event_from_osc7501() {
    let core = IsolatedCore::start();
    let client = Client::connect(&core.socket()).unwrap();
    let mut events = block_on(client.subscribe(SubscribeFilter::default())).unwrap();
    let script = r"printf '\033]7501;state=working:app=t\033\\'; sleep 1; printf '\033]7501;state=done:app=t\033\\'; sleep 5";
    run(&client, &["/bin/sh", "-c", script], false);
    let mut states = Vec::new();
    wait_for(&mut events, |e| {
        if let CoreEvent::Status {
            status: Some(status),
            ..
        } = e
        {
            assert_eq!(status.app, "t");
            states.push(status.state);
        }
        (states.last().map(String::as_str) == Some("done")).then_some(())
    });
    assert_eq!(states, ["working", "done"]);
}

#[test]
fn finished_then_removed() {
    let core = IsolatedCore::start();
    let client = Client::connect(&core.socket()).unwrap();
    let mut events = block_on(client.subscribe(SubscribeFilter::default())).unwrap();
    let address = run(&client, &["/bin/sh"], false);
    block_on(client.kill(&address)).unwrap();
    wait_for(&mut events, |e| {
        matches!(e, CoreEvent::Finished { ref terminal, .. } if *terminal == address).then_some(())
    });
    block_on(client.rm(&address)).unwrap();
    wait_for(&mut events, |e| {
        matches!(e, CoreEvent::Removed { ref terminal } if *terminal == address).then_some(())
    });
}

#[test]
fn kept_terminal_survives_signal() {
    let core = IsolatedCore::start();
    let client = Client::connect(&core.socket()).unwrap();
    let mut events = block_on(client.subscribe(SubscribeFilter::default())).unwrap();
    let address = run(&client, &["/bin/sh"], true);
    let attach = AttachRequest {
        terminal: address.clone(),
        cols: 80,
        rows: 24,
        history: 0,
    };
    let mut stream = block_on(client.attach(attach.clone())).unwrap();
    let list = block_on(client.list(false)).unwrap();
    let shell_pid = list
        .iter()
        .find(|t| t.address == address)
        .and_then(|t| t.pid)
        .expect("shell pid");
    std::process::Command::new("kill")
        .args(["-9", &shell_pid.to_string()])
        .status()
        .unwrap();
    let mut seen = Vec::new();
    wait_for(&mut events, |e| {
        match e {
            CoreEvent::Lost { terminal } if terminal == address => seen.push("lost"),
            CoreEvent::Restarted(info) if info.address == address => seen.push("restarted"),
            CoreEvent::Finished { terminal, .. } if terminal == address => seen.push("finished"),
            _ => {}
        }
        seen.contains(&"restarted").then_some(())
    });
    assert_eq!(seen, ["lost", "restarted"]);
    // The old stream ends; a new attach works.
    let start = Instant::now();
    while let Some(event) = block_on(stream.output.next()) {
        assert!(start.elapsed() < DEADLINE);
        if let sh1ft_hc::StreamEvent::Data(bytes) = event {
            stream.credit(bytes.len());
        }
    }
    block_on(client.attach(attach)).unwrap();
}

#[test]
fn labels_filter_and_env() {
    let core = IsolatedCore::start();
    let client = Client::connect(&core.socket()).unwrap();
    let filter = SubscribeFilter {
        labels: BTreeMap::from([("app".into(), "sh1ft".into())]),
        terminal: None,
    };
    let mut events = block_on(client.subscribe(filter)).unwrap();
    run(&client, &["/bin/sh"], false);
    let req = RunRequest {
        argv: vec!["/bin/sh".into()],
        labels: BTreeMap::from([("app".into(), "sh1ft".into())]),
        ..RunRequest::default()
    };
    let labeled = block_on(client.run(req)).unwrap().address;
    let created = wait_for(&mut events, |e| match e {
        CoreEvent::Created(info) => Some(info.address),
        _ => None,
    });
    assert_eq!(created, labeled, "the unlabeled terminal is filtered out");
}
