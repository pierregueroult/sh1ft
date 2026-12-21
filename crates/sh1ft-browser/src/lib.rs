//! The task browser: headless Chromium driven over `--remote-debugging-pipe`.

mod base64;
mod browser;
mod cdp;
pub mod cert;
mod dialogs;
mod error;
pub mod launch;
mod page;

pub use browser::Browser;
pub use cdp::{Cdp, Event};
pub use error::BrowserError;
pub use page::{Page, PageInfo, Viewport};
