use std::collections::BTreeMap;
use std::sync::Mutex;

use crate::ForgeError;

/// Keychain service that holds one generic password per GitLab host.
pub const KEYCHAIN_SERVICE: &str = "dev.sh1ft.gitlab";

/// Where GitLab tokens live, keyed by host.
pub trait TokenStore: Send + Sync {
    fn get(&self, host: &str) -> Option<String>;
    fn set(&self, host: &str, token: &str) -> Result<(), ForgeError>;
    fn remove(&self, host: &str) -> Result<(), ForgeError>;
    /// Hosts that currently have a token. Never returns a secret.
    fn hosts(&self) -> Vec<String>;
}

/// Refuses a token that is empty or holds whitespace or control characters.
pub(crate) fn check_token(token: &str) -> Result<(), ForgeError> {
    if token.is_empty() || token.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(ForgeError::InvalidInput("token"));
    }
    Ok(())
}

/// In-memory store, for tests and for callers that must not touch the Keychain.
#[derive(Default)]
pub struct MemoryStore {
    tokens: Mutex<BTreeMap<String, String>>,
}

// Hand-written so a debug print never shows the tokens.
impl std::fmt::Debug for MemoryStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MemoryStore")
            .field("hosts", &self.hosts())
            .finish_non_exhaustive()
    }
}

impl MemoryStore {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, String>> {
        self.tokens.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl TokenStore for MemoryStore {
    fn get(&self, host: &str) -> Option<String> {
        self.lock().get(host).cloned()
    }

    fn set(&self, host: &str, token: &str) -> Result<(), ForgeError> {
        self.lock().insert(host.to_string(), token.to_string());
        Ok(())
    }

    fn remove(&self, host: &str) -> Result<(), ForgeError> {
        self.lock().remove(host);
        Ok(())
    }

    fn hosts(&self) -> Vec<String> {
        self.lock().keys().cloned().collect()
    }
}

/// macOS Keychain store: service `dev.sh1ft.gitlab`, account = host.
#[derive(Debug, Default, Clone, Copy)]
pub struct KeychainStore;

impl KeychainStore {
    pub fn new() -> Self {
        Self
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use std::collections::BTreeSet;

    use security_framework::item::{ItemClass, ItemSearchOptions, Limit, SearchResult};
    use security_framework::passwords::{
        delete_generic_password, get_generic_password, set_generic_password,
    };

    use super::{KEYCHAIN_SERVICE, KeychainStore, TokenStore, check_token};
    use crate::ForgeError;

    /// errSecItemNotFound
    const NOT_FOUND: i32 = -25300;

    fn store_error(e: &security_framework::base::Error) -> ForgeError {
        ForgeError::Store(format!("Keychain status {}", e.code()))
    }

    impl TokenStore for KeychainStore {
        fn get(&self, host: &str) -> Option<String> {
            let bytes = get_generic_password(KEYCHAIN_SERVICE, host).ok()?;
            String::from_utf8(bytes).ok().filter(|t| !t.is_empty())
        }

        fn set(&self, host: &str, token: &str) -> Result<(), ForgeError> {
            check_token(token)?;
            set_generic_password(KEYCHAIN_SERVICE, host, token.as_bytes())
                .map_err(|e| store_error(&e))
        }

        fn remove(&self, host: &str) -> Result<(), ForgeError> {
            match delete_generic_password(KEYCHAIN_SERVICE, host) {
                Err(e) if e.code() != NOT_FOUND => Err(store_error(&e)),
                _ => Ok(()),
            }
        }

        /// Lists accounts through an attributes-only query: the secret data is
        /// never requested, so no access prompt is raised.
        fn hosts(&self) -> Vec<String> {
            let results = ItemSearchOptions::new()
                .class(ItemClass::generic_password())
                .service(KEYCHAIN_SERVICE)
                .load_attributes(true)
                .limit(Limit::All)
                .search()
                .unwrap_or_default();
            let hosts: BTreeSet<String> = results
                .iter()
                .filter_map(|r| match r {
                    SearchResult::Dict(_) => r.simplify_dict()?.remove("acct"),
                    _ => None,
                })
                .collect();
            hosts.into_iter().collect()
        }
    }
}

#[cfg(not(target_os = "macos"))]
impl TokenStore for KeychainStore {
    fn get(&self, _host: &str) -> Option<String> {
        None
    }

    fn set(&self, _host: &str, token: &str) -> Result<(), ForgeError> {
        check_token(token)?;
        Err(ForgeError::Store(
            "Keychain is only available on macOS".into(),
        ))
    }

    fn remove(&self, _host: &str) -> Result<(), ForgeError> {
        Ok(())
    }

    fn hosts(&self) -> Vec<String> {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_store_round_trips() {
        let store = MemoryStore::new();
        assert_eq!(store.get("gitlab.example.invalid"), None);
        store.set("gitlab.example.invalid", "tok").unwrap();
        assert_eq!(store.get("gitlab.example.invalid").as_deref(), Some("tok"));
        assert_eq!(store.hosts(), vec!["gitlab.example.invalid".to_string()]);
        store.remove("gitlab.example.invalid").unwrap();
        assert!(store.hosts().is_empty());
    }

    #[test]
    fn memory_store_debug_hides_tokens() {
        let store = MemoryStore::new();
        store.set("h.example.invalid", "glpat-SECRET").unwrap();
        assert!(!format!("{store:?}").contains("SECRET"));
    }

    #[test]
    fn keychain_refuses_bad_tokens_before_any_write() {
        // Validation fails first, so the Keychain is never touched.
        for bad in ["", " ", "a b", "a\nb", "tab\t"] {
            assert_eq!(
                KeychainStore::new().set("h.example.invalid", bad),
                Err(ForgeError::InvalidInput("token")),
                "{bad:?}"
            );
        }
    }

    // Writes to the real login Keychain: never run in automated passes.
    #[test]
    #[ignore = "writes to the user's real Keychain"]
    fn keychain_round_trips() {
        let store = KeychainStore::new();
        let host = "sh1ft-test.example.invalid";
        store.set(host, "tok").unwrap();
        assert_eq!(store.get(host).as_deref(), Some("tok"));
        assert!(store.hosts().iter().any(|h| h == host));
        store.remove(host).unwrap();
        assert_eq!(store.get(host), None);
    }
}
