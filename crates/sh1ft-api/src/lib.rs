//! Wire format and blocking client of the sh1ft local API.
//!
//! The app serves it on a Unix socket, one JSON line per request and per response.

mod client;
pub mod text;
mod wire;

pub use client::{ClientError, call};
pub use wire::{
    ApiError, BROWSER_START, BROWSER_TIMEOUT_MAX_MS, BROWSER_TIMEOUT_MS, BrowserCommand,
    BrowserResult, BugCounts, CONSOLE_LEVELS, Call, ChildInfo, DiffGetResult, DiffShowResult,
    ENV_SOCKET, ENV_TOKEN, ErrorCode, FileStat, HelloResult, LsResult, MrOpenResult,
    PROTOCOL_VERSION, ReadResult, Request, Response, RunResult, WaitReply,
};
