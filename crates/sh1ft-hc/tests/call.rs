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
