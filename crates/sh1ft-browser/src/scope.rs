//! The remote objects of one command. Every element a command brings back (`objectId`) is made
//! in the command's object group, and dropping the scope releases the group in each session it
//! touched: on success, on error, at the timeout and when the command's future is dropped.
//! Without it each `objectId` keeps its node alive for the document's life.

use crate::Cdp;
use serde_json::json;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

/// Numbers the groups of the process.
static NEXT: AtomicU64 = AtomicU64::new(1);

/// The group by-value calls run in: they bring back no object, save an exception's, released
/// as soon as it is read (`inject::call`).
pub(crate) const THROWN: &str = "sh1ft-thrown";

pub struct Scope {
    cdp: Arc<Cdp>,
    group: String,
    sessions: Mutex<Vec<String>>,
}

impl Scope {
    pub(crate) fn new(cdp: Arc<Cdp>) -> Scope {
        Scope {
            cdp,
            group: format!("sh1ft-{}", NEXT.fetch_add(1, Ordering::Relaxed)),
            sessions: Mutex::default(),
        }
    }

    /// The group's name, `session` noted for the release.
    pub(crate) fn group(&self, session: &str) -> &str {
        let mut sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        if !sessions.iter().any(|known| known == session) {
            sessions.push(session.to_owned());
        }
        &self.group
    }
}

impl Drop for Scope {
    /// Sent outside the page's queue: a release changes nothing the page shows.
    fn drop(&mut self) {
        let sessions = self
            .sessions
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner);
        for session in sessions.drain(..) {
            release(&self.cdp, &session, &self.group);
        }
    }
}

/// Releases `group` in `session`; a session gone since answers an error nobody reads.
pub(crate) fn release(cdp: &Cdp, session: &str, group: &str) {
    cdp.fire(
        Some(session),
        "Runtime.releaseObjectGroup",
        json!({"objectGroup": group}),
    );
}
