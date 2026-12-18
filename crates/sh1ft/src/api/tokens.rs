//! The token each pane's shell holds, and the terminal it stands for.

use std::collections::{BTreeMap, HashSet};
use std::fmt::{self, Write as _};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// The tokens file in the run folder.
pub const FILE: &str = "api-tokens.json";

/// Token to terminal, and to the repository the token acts on once known. Kept in a 0600 file so
/// the shells reattached after a crash, which still hold the token the last run issued, keep
/// working on the same repository.
///
/// A family (a pane and the children it starts through `child.run`, theirs included) acts on one
/// repository, kept in a family record keyed by its root's token: the root's own binding, each
/// member's naming it. The record outlives the root's token (which is then no credential any
/// more) while a member lives, and goes with the last one. A member without its record has no
/// repository to act on.
pub struct Tokens {
    file: PathBuf,
    /// The credentials: each token a caller may present, and what it stands for.
    bound: BTreeMap<String, Binding>,
    /// Family records, by root token: the family's repository (the canonical `git-common-dir`),
    /// once bound.
    families: BTreeMap<String, Option<PathBuf>>,
    /// Issued for a terminal being started: not known to callers until bound.
    issued: HashSet<String>,
}

/// Each token stands for a pane: only their count shows in a log or a panic message.
impl fmt::Debug for Tokens {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Tokens")
            .field("file", &self.file)
            .field("bound", &self.bound.len())
            .field("families", &self.families.len())
            .field("issued", &self.issued.len())
            .finish()
    }
}

/// The app's tokens, shared with the API server.
#[derive(Clone)]
pub struct ApiTokens(pub Arc<Mutex<Tokens>>);

impl gpui::Global for ApiTokens {}

impl ApiTokens {
    pub fn new(tokens: Tokens) -> ApiTokens {
        ApiTokens(Arc::new(Mutex::new(tokens)))
    }

    /// The tokens; a panic while they were held left them whole (each change is one call).
    pub fn lock(&self) -> MutexGuard<'_, Tokens> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A token for a terminal about to start.
    pub fn issue(&self) -> Issued {
        Issued {
            token: self.lock().issue(),
            tokens: self.clone(),
        }
    }
}

/// A token issued for a terminal being started: bound once it runs, else discarded.
pub struct Issued {
    pub token: String,
    tokens: ApiTokens,
}

impl Issued {
    /// The terminal started: the token now stands for it, in the family of the bound token
    /// `family` when given (a child's, its caller's).
    pub fn bind(self, terminal: &str, family: Option<&str>) -> io::Result<()> {
        self.tokens.lock().bind_in(&self.token, terminal, family)
    }

    /// The terminal did not start.
    pub fn discard(self) {
        self.tokens.lock().discard(&self.token);
    }
}

/// What a token stands for.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Binding {
    terminal: String,
    /// A member's root token; `None` for a root.
    root: Option<String>,
}

impl Binding {
    /// The key of the family record `token`, standing for this binding, belongs to.
    fn family<'a>(&'a self, token: &'a str) -> &'a str {
        self.root.as_deref().unwrap_or(token)
    }
}

/// An entry in the file: a root's token with its terminal alone until a repository is bound, as
/// the file was before repositories were; a member's naming its root's token; a family record
/// whose root's token went.
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(untagged)]
enum Stored {
    Terminal(String),
    Bound { terminal: String, repo: PathBuf },
    Member { terminal: String, root: String },
    Family { family: FamilyRecord },
}

/// A family record without its root's token, in the file.
#[derive(serde::Serialize, serde::Deserialize)]
struct FamilyRecord {
    repo: Option<PathBuf>,
}

impl Tokens {
    /// The tokens kept in `file`; a missing or unreadable file holds none.
    pub fn load(file: PathBuf) -> Tokens {
        let stored = std::fs::read(&file)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<BTreeMap<String, Stored>>(&bytes).ok())
            .unwrap_or_default();
        let mut tokens = Tokens {
            file,
            bound: BTreeMap::new(),
            families: BTreeMap::new(),
            issued: HashSet::new(),
        };
        for (token, entry) in stored {
            let (terminal, root) = match entry {
                Stored::Terminal(terminal) => {
                    tokens.families.insert(token.clone(), None);
                    (terminal, None)
                }
                Stored::Bound { terminal, repo } => {
                    tokens.families.insert(token.clone(), Some(repo));
                    (terminal, None)
                }
                Stored::Member { terminal, root } => (terminal, Some(root)),
                Stored::Family { family } => {
                    tokens.families.insert(token, family.repo);
                    continue;
                }
            };
            tokens.bound.insert(token, Binding { terminal, root });
        }
        tokens
    }

    /// A new token, 32 random bytes in hex, for a terminal about to start.
    pub fn issue(&mut self) -> String {
        let token = random_hex();
        self.issued.insert(token.clone());
        token
    }

    /// Binds an issued token to the terminal that started with it, and saves.
    pub fn bind(&mut self, token: &str, terminal: &str) -> io::Result<()> {
        self.bind_in(token, terminal, None)
    }

    /// As [`Tokens::bind`], the token joining the family of the bound token `family` when
    /// given: it acts on that family's repository. A `family` token gone, or whose family's
    /// record is gone, refuses, and the issued token is spent.
    pub fn bind_in(&mut self, token: &str, terminal: &str, family: Option<&str>) -> io::Result<()> {
        if !self.issued.remove(token) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the token was not issued",
            ));
        }
        let root = match family {
            Some(family) => Some(self.family_root(family).map(str::to_owned).ok_or_else(|| {
                io::Error::new(io::ErrorKind::NotFound, "the family's record is gone")
            })?),
            None => {
                self.families.insert(token.to_owned(), None);
                None
            }
        };
        self.bound.insert(
            token.to_owned(),
            Binding {
                terminal: terminal.to_owned(),
                root,
            },
        );
        self.save()
    }

    /// Drops a token issued for a terminal that did not start.
    pub fn discard(&mut self, token: &str) {
        self.issued.remove(token);
    }

    /// The terminal a token stands for.
    pub fn terminal_of(&self, token: &str) -> Option<&str> {
        self.bound.get(token).map(|b| b.terminal.as_str())
    }

    /// The token bound to `terminal`. Each shell starts with a token of its own, so a terminal
    /// has one at most.
    pub fn token_of_terminal(&self, terminal: &str) -> Option<&str> {
        self.bound
            .iter()
            .find(|(_, b)| b.terminal == terminal)
            .map(|(token, _)| token.as_str())
    }

    /// Binds a bound token's family to the repository `common_dir` (canonical), and saves. The
    /// binding is the family record's, shared by every member.
    pub fn bind_repo(&mut self, token: &str, common_dir: &Path) -> io::Result<()> {
        let Some(root) = self.family_root(token).map(str::to_owned) else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the token or its family's record is gone",
            ));
        };
        self.families.insert(root, Some(common_dir.to_path_buf()));
        self.save()
    }

    /// The repository a token's family acts on, once bound; `None` too without its record.
    pub fn repo_of(&self, token: &str) -> Option<&Path> {
        self.families.get(self.family_root(token)?)?.as_deref()
    }

    /// The key of the family record a bound token acts through: `token` itself for a root, its
    /// root's token for a member (whose token may be gone: only the record is left). `None`
    /// when `token` is not bound or its family's record is missing.
    pub fn family_root<'a>(&'a self, token: &'a str) -> Option<&'a str> {
        let family = self.bound.get(token)?.family(token);
        self.families.contains_key(family).then_some(family)
    }

    /// Drops the family records no token stands in any more.
    fn drop_empty_families(&mut self) {
        let alive: HashSet<&str> = self
            .bound
            .iter()
            .map(|(token, binding)| binding.family(token))
            .collect();
        self.families
            .retain(|root, _| alive.contains(root.as_str()));
    }

    /// Drops a gone terminal's tokens, and saves if there were any. Its family's record stays
    /// while a member lives.
    pub fn forget_terminal(&mut self, terminal: &str) {
        let before = self.bound.len();
        self.bound.retain(|_, b| b.terminal != terminal);
        if self.bound.len() != before {
            self.drop_empty_families();
            // Best effort: the token is gone from memory, so this run refuses it already; an
            // unsaved file only keeps it until the next launch drops the terminals not alive.
            let _ = self.save();
        }
    }

    /// Keeps the tokens of the terminals `alive` holds, and saves if any went. At launch: a
    /// terminal the core no longer runs may get its address back on a new one.
    pub fn retain_terminals(&mut self, alive: impl Fn(&str) -> bool) {
        let before = self.bound.len();
        self.bound.retain(|_, b| alive(&b.terminal));
        if self.bound.len() != before {
            self.drop_empty_families();
            // Best effort, as in `forget_terminal`: memory is what the server checks.
            let _ = self.save();
        }
    }

    /// Drops every token, and saves: a clean quit stopped every terminal.
    pub fn clear(&mut self) {
        self.bound.clear();
        self.families.clear();
        self.issued.clear();
        // Best effort: the quit goes on; a file left whole is cleared by the next launch,
        // which finds the clean-quit marker and keeps no terminal.
        let _ = self.save();
    }

    /// `token`'s entry in the file: a root's carries its family's repository.
    fn stored(&self, token: &str, binding: &Binding) -> Stored {
        let terminal = binding.terminal.clone();
        if let Some(root) = &binding.root {
            return Stored::Member {
                terminal,
                root: root.clone(),
            };
        }
        match self.families.get(token).cloned().flatten() {
            Some(repo) => Stored::Bound { terminal, repo },
            None => Stored::Terminal(terminal),
        }
    }

    /// Writes the bindings to a 0600 file beside the tokens file, then renames it over: a
    /// reader never sees half a file.
    fn save(&self) -> io::Result<()> {
        let dir = self.file.parent().unwrap_or(Path::new("."));
        let tmp = dir.join(format!(".{FILE}.tmp"));
        // A file left by a run that died mid-write: `create_new` below refuses it.
        let _ = std::fs::remove_file(&tmp);
        let mut out = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        let mut stored: BTreeMap<&str, Stored> = self
            .bound
            .iter()
            .map(|(token, binding)| (token.as_str(), self.stored(token, binding)))
            .collect();
        for (root, repo) in &self.families {
            stored.entry(root).or_insert_with(|| Stored::Family {
                family: FamilyRecord { repo: repo.clone() },
            });
        }
        let json = serde_json::to_vec(&stored).map_err(io::Error::other)?;
        out.write_all(&json)?;
        out.sync_all()?;
        std::fs::rename(&tmp, &self.file)
    }
}

/// 32 bytes from the system's random source, in lower-case hex.
fn random_hex() -> String {
    let mut bytes = [0u8; 32];
    // The system's random source does not fail on macOS: a token with no randomness would let
    // any process act as a pane, so failing here stops rather than going on.
    getrandom::fill(&mut bytes).expect("the system's random source");
    bytes.iter().fold(String::with_capacity(64), |mut hex, b| {
        let _ = write!(hex, "{b:02x}");
        hex
    })
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[test]
    fn reload_keeps_bindings() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join(FILE);
        let mut tokens = Tokens::load(file.clone());
        let token = tokens.issue();
        tokens.bind(&token, "t1").unwrap();
        let reloaded = Tokens::load(file);
        assert_eq!(reloaded.terminal_of(&token), Some("t1"));
    }

    #[test]
    fn file_is_0600() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join(FILE);
        let mut tokens = Tokens::load(file.clone());
        let token = tokens.issue();
        tokens.bind(&token, "t1").unwrap();
        let mode = std::fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        let leftovers: Vec<_> = std::fs::read_dir(tmp.path()).unwrap().collect();
        assert_eq!(leftovers.len(), 1, "no temporary file left");
    }

    #[test]
    fn unknown_token_is_none() {
        let tmp = tempfile::tempdir().unwrap();
        let mut tokens = Tokens::load(tmp.path().join(FILE));
        let issued = tokens.issue();
        assert_eq!(tokens.terminal_of(&issued), None, "issued is not bound");
        assert_eq!(tokens.terminal_of("owner"), None);
        assert_eq!(tokens.terminal_of(""), None);
    }

    #[test]
    fn tokens_are_64_hex_and_distinct() {
        let tmp = tempfile::tempdir().unwrap();
        let mut tokens = Tokens::load(tmp.path().join(FILE));
        let (a, b) = (tokens.issue(), tokens.issue());
        assert_eq!(a.len(), 64);
        assert!(a.bytes().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, b);
    }

    #[test]
    fn bad_file_is_empty() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join(FILE);
        std::fs::write(&file, "not json").unwrap();
        let mut tokens = Tokens::load(file);
        let token = tokens.issue();
        tokens.bind(&token, "t1").unwrap();
        assert_eq!(tokens.terminal_of(&token), Some("t1"));
    }

    #[test]
    fn debug_hides_the_tokens() {
        let tmp = tempfile::tempdir().unwrap();
        let mut tokens = Tokens::load(tmp.path().join(FILE));
        let (a, b) = (tokens.issue(), tokens.issue());
        tokens.bind(&a, "t1").unwrap();
        let shown = format!("{tokens:?}");
        assert!(!shown.contains(&a) && !shown.contains(&b), "{shown}");
    }

    #[test]
    fn bind_needs_an_issued_token() {
        let tmp = tempfile::tempdir().unwrap();
        let mut tokens = Tokens::load(tmp.path().join(FILE));
        assert!(tokens.bind("made-up", "t1").is_err());
        assert_eq!(tokens.terminal_of("made-up"), None);
        let token = tokens.issue();
        tokens.discard(&token);
        assert!(tokens.bind(&token, "t1").is_err(), "a discarded token");
    }

    #[test]
    fn repo_binding_is_kept_and_goes_with_the_token() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join(FILE);
        let mut tokens = Tokens::load(file.clone());
        let (a, b) = (tokens.issue(), tokens.issue());
        tokens.bind(&a, "t1").unwrap();
        tokens.bind(&b, "t2").unwrap();
        assert_eq!(tokens.repo_of(&a), None);
        assert!(
            tokens.bind_repo("made-up", Path::new("/r/.git")).is_err(),
            "an unknown token binds nothing"
        );
        tokens.bind_repo(&a, Path::new("/r/.git")).unwrap();
        assert_eq!(tokens.repo_of(&a), Some(Path::new("/r/.git")));
        assert_eq!(tokens.token_of_terminal("t1"), Some(a.as_str()));
        assert_eq!(tokens.token_of_terminal("t3"), None);

        let reloaded = Tokens::load(file.clone());
        assert_eq!(reloaded.repo_of(&a), Some(Path::new("/r/.git")));
        assert_eq!(reloaded.terminal_of(&a), Some("t1"));
        assert_eq!(reloaded.repo_of(&b), None);
        assert_eq!(reloaded.terminal_of(&b), Some("t2"));
        let mode = std::fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);

        tokens.forget_terminal("t1");
        assert_eq!(tokens.repo_of(&a), None);
        let left = std::fs::read_to_string(&file).unwrap();
        assert!(!left.contains("/r/.git"), "the binding went with the token");
    }

    /// A member's token acts on its root's repository, whoever binds it, and keeps that link
    /// across a reload; its root gone, it acts on none.
    #[test]
    fn a_family_shares_its_root_binding() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join(FILE);
        let mut tokens = Tokens::load(file.clone());
        let (root, child, grandchild) = (tokens.issue(), tokens.issue(), tokens.issue());
        tokens.bind(&root, "t1").unwrap();
        tokens.bind_in(&child, "c1", Some(&root)).unwrap();
        // Through the child: the grandchild's root is the family's root.
        tokens.bind_in(&grandchild, "c2", Some(&child)).unwrap();
        assert_eq!(tokens.family_root(&grandchild), Some(root.as_str()));
        assert_eq!(tokens.repo_of(&child), None);

        tokens.bind_repo(&grandchild, Path::new("/r/.git")).unwrap();
        for token in [&root, &child, &grandchild] {
            assert_eq!(tokens.repo_of(token), Some(Path::new("/r/.git")));
        }
        let reloaded = Tokens::load(file.clone());
        assert_eq!(reloaded.terminal_of(&child), Some("c1"));
        assert_eq!(reloaded.family_root(&child), Some(root.as_str()));
        assert_eq!(reloaded.repo_of(&grandchild), Some(Path::new("/r/.git")));

        // The root closes: its token is no credential any more, its family's record stays.
        tokens.forget_terminal("t1");
        assert_eq!(tokens.terminal_of(&root), None);
        assert_eq!(tokens.family_root(&child), Some(root.as_str()));
        assert_eq!(tokens.repo_of(&child), Some(Path::new("/r/.git")));
        let reloaded = Tokens::load(file.clone());
        assert_eq!(reloaded.terminal_of(&root), None);
        assert_eq!(reloaded.repo_of(&grandchild), Some(Path::new("/r/.git")));
        // A child started by a member after the root went joins the same record.
        let late = tokens.issue();
        tokens.bind_in(&late, "c3", Some(&child)).unwrap();
        assert_eq!(tokens.repo_of(&late), Some(Path::new("/r/.git")));
    }

    /// The root closes before any member binds: the first member's bind is the family's.
    #[test]
    fn a_family_without_its_root_binds_once() {
        let tmp = tempfile::tempdir().unwrap();
        let mut tokens = Tokens::load(tmp.path().join(FILE));
        let (root, a, b) = (tokens.issue(), tokens.issue(), tokens.issue());
        tokens.bind(&root, "t1").unwrap();
        tokens.bind_in(&a, "c1", Some(&root)).unwrap();
        tokens.bind_in(&b, "c2", Some(&root)).unwrap();
        tokens.forget_terminal("t1");
        assert_eq!(tokens.repo_of(&a), None);
        tokens.bind_repo(&a, Path::new("/r/.git")).unwrap();
        assert_eq!(tokens.repo_of(&b), Some(Path::new("/r/.git")));
    }

    /// The family's record goes with its last member, in memory and in the file.
    #[test]
    fn a_family_record_goes_with_its_last_member() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join(FILE);
        let mut tokens = Tokens::load(file.clone());
        let (root, a, b) = (tokens.issue(), tokens.issue(), tokens.issue());
        tokens.bind(&root, "t1").unwrap();
        tokens.bind_in(&a, "c1", Some(&root)).unwrap();
        tokens.bind_in(&b, "c2", Some(&root)).unwrap();
        tokens.bind_repo(&a, Path::new("/r/.git")).unwrap();
        tokens.forget_terminal("t1");
        tokens.forget_terminal("c1");
        assert!(std::fs::read_to_string(&file).unwrap().contains("/r/.git"));
        tokens.retain_terminals(|terminal| terminal != "c2");
        assert!(tokens.families.is_empty(), "no member, no record");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "{}");
    }

    /// A member whose family's record is missing (a damaged file) acts on no repository, binds
    /// none, and no child joins it.
    #[test]
    fn a_member_without_its_family_record_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join(FILE);
        std::fs::write(&file, r#"{"m1":{"terminal":"c1","root":"r0"}}"#).unwrap();
        let mut tokens = Tokens::load(file);
        assert_eq!(tokens.terminal_of("m1"), Some("c1"));
        assert_eq!(tokens.family_root("m1"), None);
        assert_eq!(tokens.repo_of("m1"), None);
        assert!(tokens.bind_repo("m1", Path::new("/r/.git")).is_err());
        assert_eq!(tokens.repo_of("m1"), None);
        let child = tokens.issue();
        assert!(tokens.bind_in(&child, "c2", Some("m1")).is_err());
        assert_eq!(tokens.terminal_of(&child), None);
    }

    /// A file written before repositories were bound: token to terminal.
    #[test]
    fn terminal_only_file_still_loads() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join(FILE);
        std::fs::write(&file, r#"{"abc":"t1"}"#).unwrap();
        let tokens = Tokens::load(file);
        assert_eq!(tokens.terminal_of("abc"), Some("t1"));
        assert_eq!(tokens.repo_of("abc"), None);
    }

    #[test]
    fn forget_and_clear_reach_the_file() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join(FILE);
        let mut tokens = Tokens::load(file.clone());
        let (a, b) = (tokens.issue(), tokens.issue());
        tokens.bind(&a, "t1").unwrap();
        tokens.bind(&b, "t2").unwrap();
        tokens.forget_terminal("t1");
        let reloaded = Tokens::load(file.clone());
        assert_eq!(reloaded.terminal_of(&a), None);
        assert_eq!(reloaded.terminal_of(&b), Some("t2"));
        let c = tokens.issue();
        tokens.bind(&c, "t3").unwrap();
        tokens.retain_terminals(|t| t == "t3");
        assert_eq!(
            Tokens::load(file.clone()).terminal_of(&b),
            None,
            "t2 is gone"
        );
        assert_eq!(Tokens::load(file.clone()).terminal_of(&c), Some("t3"));
        tokens.clear();
        assert_eq!(tokens.terminal_of(&c), None);
        assert_eq!(Tokens::load(file.clone()).terminal_of(&c), None);
        let left = std::fs::read_to_string(&file).unwrap();
        assert!(!left.contains(&c), "no token left in the file");
    }
}
