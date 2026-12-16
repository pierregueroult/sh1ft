//! GitLab merge requests, git remote parsing and token storage for sh1ft.

mod error;
mod gitlab;
mod glab;
mod remote;
mod store;

pub use error::ForgeError;
pub use gitlab::GitLab;
pub use glab::{default_glab_files, glab_token};
pub use remote::{Remote, parse_remote};
pub use store::{KeychainStore, MemoryStore, TokenStore};
