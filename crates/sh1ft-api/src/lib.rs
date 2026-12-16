//! Wire format and blocking client of the sh1ft local API.
//!
//! The app serves it on a Unix socket, one JSON line per request and per response.

mod client;
mod wire;

pub use client::{ClientError, call};
pub use wire::{
    ApiError, Call, DiffGetResult, DiffShowResult, ENV_SOCKET, ENV_TOKEN, ErrorCode, FileStat,
    HelloResult, MrOpenResult, PROTOCOL_VERSION, Request, Response,
};
