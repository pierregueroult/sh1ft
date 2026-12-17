//! Which agents are installed and whether they report their status. No UI.

mod detect;
pub mod hooks;
mod registry;
mod state;

pub use detect::{Detection, detect};
pub use registry::{AgentId, AgentSpec, registry};
pub use state::{IntegrationState, state};
