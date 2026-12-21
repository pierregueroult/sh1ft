//! The task browser: headless Chromium driven over `--remote-debugging-pipe`.

mod cdp;
mod error;
pub mod launch;

pub use cdp::{Cdp, Event};
pub use error::BrowserError;
