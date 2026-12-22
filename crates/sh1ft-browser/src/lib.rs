//! The task browser: headless Chromium driven over `--remote-debugging-pipe`.

mod base64;
mod browser;
mod cdp;
pub mod cert;
mod dialogs;
mod error;
pub mod fleet;
mod frames;
mod group;
mod input;
pub mod launch;
mod page;
mod queue;
mod screencast;

pub use browser::{Browser, Control};
pub use cdp::{Cdp, Event, Recorder};
pub use error::BrowserError;
pub use frames::{FrameInfo, Frames};
pub use input::{MouseButton, OwnerInput};
pub use page::{Navigation, Page, PageInfo, Viewport};
pub use queue::{Queue, QueueGuard};
pub use screencast::Frame;
