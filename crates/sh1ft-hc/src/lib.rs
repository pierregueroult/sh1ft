//! herdr-core protocol client: framed connection, JSON-RPC calls, attached streams, events.

mod client;
mod error;
mod types;
pub mod wire;

pub use client::Client;
pub use error::HcError;
pub use types::{Hello, ServerStatus};
