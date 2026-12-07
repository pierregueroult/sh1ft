//! What the settings page says about one agent.

use crate::detect::at_least;
use crate::{AgentSpec, Detection};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IntegrationState {
    NotInstalled,
    /// Reports status by itself.
    Native {
        version: String,
    },
    /// Reports status from `min` on.
    NeedsUpdate {
        version: String,
        min: String,
    },
}

pub fn state(spec: &AgentSpec, detection: &Detection) -> IntegrationState {
    if detection.binary.is_none() {
        return IntegrationState::NotInstalled;
    }
    let version = detection.version.clone().unwrap_or_default();
    if detection
        .version
        .as_deref()
        .is_some_and(|v| at_least(v, spec.native_since))
    {
        IntegrationState::Native { version }
    } else {
        IntegrationState::NeedsUpdate {
            version,
            min: spec.native_since.to_owned(),
        }
    }
}
