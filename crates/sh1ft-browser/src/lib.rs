//! The task browser: headless Chromium driven over `--remote-debugging-pipe`.

mod base64;
mod browser;
mod cdp;
pub mod cert;
mod dialogs;
mod error;
pub mod files;
pub mod find;
pub mod fleet;
mod frames;
mod group;
pub mod inject;
mod input;
pub mod launch;
mod logs;
mod page;
mod queue;
mod record;
mod screencast;
mod snapshot;

pub use browser::{Browser, Control};
pub use cdp::{Cdp, Event, Recorder};
pub use error::BrowserError;
pub use frames::FrameInfo;
pub use input::{MouseButton, OwnerInput};
pub use logs::{ConsoleEntry, ConsoleLog, Level, Mark, RequestEntry};
pub use page::{Navigation, Page, PageInfo, Viewport};
pub use queue::{Queue, QueueGuard};
pub use record::{NewCounts, TaskRecord};
pub use screencast::Frame;
