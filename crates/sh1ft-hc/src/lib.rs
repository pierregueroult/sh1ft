//! herdr-core protocol client: framed connection, JSON-RPC calls, attached streams, events.

mod client;
mod error;
mod events;
mod stream;
mod types;
pub mod wire;

pub use client::Client;
pub use error::HcError;
pub use events::{CoreEvent, EventStream, SubscribeFilter};
pub use stream::{Stream, StreamEvent};
pub use types::{
    AttachRequest, Foreground, Hello, RunRequest, ServerStatus, Status, TerminalInfo, WaitOutcome,
};
