//! Wire types. Unknown fields are ignored, missing optional fields default.

use serde::Deserialize;

/// Reply to `hello`.
#[derive(Debug, Clone, Deserialize)]
pub struct Hello {
    pub generation: u64,
    pub version: String,
    #[serde(default)]
    pub features: Vec<String>,
    #[serde(default)]
    pub methods: Vec<String>,
}

/// Reply to `server.status`.
#[derive(Debug, Clone, Deserialize)]
pub struct ServerStatus {
    pub version: String,
    pub pid: u32,
    #[serde(default)]
    pub live: usize,
    #[serde(default)]
    pub finished: usize,
}
