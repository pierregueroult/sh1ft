//! The `SessionStart` hook sh1ft adds to an agent's user config so the agent runs
//! `sh1ft context`. Facts and sources: `docs/integrations/agents.md`.
//!
//! Both agents read `{"hooks": {"SessionStart": [group, ...]}}`, a group being
//! `{"matcher": ..., "hooks": [handler, ...]}`. sh1ft adds one group and finds its own handlers by
//! [`MARKER`]; everything else in the file stays as the owner wrote it.

use std::collections::HashMap;
use std::fmt;
use std::fs::{self, DirBuilder, OpenOptions, Permissions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use crate::AgentId;

/// Ends every command sh1ft registers: how it finds its own entries.
pub const MARKER: &str = "# managed by sh1ft";
/// Every session start but `fork`: a forked conversation already carries the context.
const MATCHER: &str = "^(startup|resume|clear|compact)$";
/// Seconds; `sh1ft context` prints an embedded text and never waits.
const TIMEOUT: u64 = 10;
const EVENT: &str = "SessionStart";

/// The agents sh1ft can give a hook.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookAgent {
    Claude,
    Codex,
}

impl HookAgent {
    /// Vibe has none yet: its hook output format is not documented by example.
    pub fn for_id(id: AgentId) -> Option<HookAgent> {
        match id {
            AgentId::ClaudeCode => Some(HookAgent::Claude),
            AgentId::Codex => Some(HookAgent::Codex),
            AgentId::MistralVibe => None,
        }
    }
}

/// The registered command. Never change it: Codex asks the owner to trust a hook again whenever
/// its definition changes. Outside a sh1ft pane, or with `sh1ft` gone, it prints nothing and
/// exits 0.
pub fn command(agent: HookAgent) -> &'static str {
    match agent {
        HookAgent::Claude => {
            r#"[ -z "$SH1FT_TERMINAL" ] || ! command -v sh1ft >/dev/null 2>&1 || sh1ft context --agent claude # managed by sh1ft"#
        }
        HookAgent::Codex => {
            r#"[ -z "$SH1FT_TERMINAL" ] || ! command -v sh1ft >/dev/null 2>&1 || sh1ft context --agent codex # managed by sh1ft"#
        }
    }
}

/// The agent's user hook file, from the login environment: Claude Code's `settings.json` in
/// `CLAUDE_CONFIG_DIR` or `~/.claude`, Codex's `hooks.json` in `CODEX_HOME` or `~/.codex`.
pub fn config_file(agent: HookAgent, env: &HashMap<String, String>) -> Option<PathBuf> {
    let set = |name: &str| env.get(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    let (variable, default, file) = match agent {
        HookAgent::Claude => ("CLAUDE_CONFIG_DIR", ".claude", "settings.json"),
        HookAgent::Codex => ("CODEX_HOME", ".codex", "hooks.json"),
    };
    let dir = set(variable).or_else(|| set("HOME").map(|home| home.join(default)))?;
    Some(dir.join(file))
}

#[derive(Debug)]
pub enum HookError {
    Io(String),
    /// The file is not a JSON object sh1ft can add to: left untouched.
    NotAnObject {
        path: PathBuf,
        reason: String,
    },
}

impl fmt::Display for HookError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HookError::Io(message) => f.write_str(message),
            HookError::NotAnObject { path, reason } => {
                write!(f, "{} cannot be read: {reason}", path.display())
            }
        }
    }
}

impl std::error::Error for HookError {}

/// Whether a handler of a `SessionStart` group carries [`MARKER`].
pub fn is_set_up(doc: &Value) -> bool {
    doc.get("hooks")
        .and_then(|hooks| hooks.get(EVENT))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|group| group.get("hooks").and_then(Value::as_array))
        .flatten()
        .any(is_ours)
}

fn is_ours(handler: &Value) -> bool {
    handler
        .get("command")
        .and_then(Value::as_str)
        .is_some_and(|c| c.contains(MARKER))
}

/// `doc` with sh1ft's group appended to `hooks.SessionStart`, unchanged if already set up. Err
/// names the part that has the wrong shape.
pub fn with_hook(mut doc: Value, agent: HookAgent) -> Result<Value, String> {
    if is_set_up(&doc) {
        return Ok(doc);
    }
    let root = doc.as_object_mut().ok_or("the file is not a JSON object")?;
    let hooks = root
        .entry("hooks")
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or("\"hooks\" is not an object")?;
    let groups = hooks
        .entry(EVENT)
        .or_insert_with(|| Value::Array(Vec::new()))
        .as_array_mut()
        .ok_or("\"hooks.SessionStart\" is not a list")?;
    groups.push(json!({
        "matcher": MATCHER,
        "hooks": [{"type": "command", "command": command(agent), "timeout": TIMEOUT}]
    }));
    Ok(doc)
}

/// `doc` without sh1ft's handlers, and without the groups that held only them. Any other shape
/// is returned as is.
pub fn without_hook(mut doc: Value) -> Value {
    let Some(groups) = doc
        .get_mut("hooks")
        .and_then(|hooks| hooks.get_mut(EVENT))
        .and_then(Value::as_array_mut)
    else {
        return doc;
    };
    groups.retain_mut(|group| {
        let Some(handlers) = group.get_mut("hooks").and_then(Value::as_array_mut) else {
            return true;
        };
        let before = handlers.len();
        handlers.retain(|handler| !is_ours(handler));
        !(handlers.is_empty() && before > 0)
    });
    doc
}

/// The file's JSON; `None` when there is no file or only whitespace in it.
pub fn read(path: &Path) -> Result<Option<Value>, HookError> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(io_error(path, &error)),
    };
    if text.trim().is_empty() {
        return Ok(None);
    }
    let doc: Value = serde_json::from_str(&text).map_err(|error| HookError::NotAnObject {
        path: path.to_owned(),
        reason: error.to_string(),
    })?;
    if !doc.is_object() {
        return Err(HookError::NotAnObject {
            path: path.to_owned(),
            reason: "the file is not a JSON object".into(),
        });
    }
    Ok(Some(doc))
}

/// Adds sh1ft's group to the file, creating it (and its folder) if needed.
pub fn set_up(path: &Path, agent: HookAgent) -> Result<(), HookError> {
    let doc = read(path)?.unwrap_or_else(|| Value::Object(Map::new()));
    if is_set_up(&doc) {
        return Ok(());
    }
    let doc = with_hook(doc, agent).map_err(|reason| HookError::NotAnObject {
        path: path.to_owned(),
        reason,
    })?;
    write(path, &doc)
}

/// Takes sh1ft's handlers out of the file; nothing to do without a file or a handler.
pub fn remove(path: &Path) -> Result<(), HookError> {
    match read(path)? {
        Some(doc) if is_set_up(&doc) => write(path, &without_hook(doc)),
        _ => Ok(()),
    }
}

/// Writes `doc` through a temporary file in the target's folder and a rename, so the agent never
/// reads half a file. A link is followed: the owner's dotfiles keep their link. The file keeps its
/// mode; a new one is 0600 in a folder created 0700.
fn write(path: &Path, doc: &Value) -> Result<(), HookError> {
    let target = if fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()) {
        fs::canonicalize(path).map_err(|e| io_error(path, &e))?
    } else {
        path.to_owned()
    };
    let dir = target
        .parent()
        .ok_or_else(|| HookError::Io(format!("{} has no folder", target.display())))?;
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(|e| io_error(dir, &e))?;
    let mode = fs::metadata(&target).map_or(0o600, |m| m.permissions().mode() & 0o777);
    let name = target.file_name().unwrap_or_default().to_string_lossy();
    let tmp = dir.join(format!(".{name}.sh1ft-tmp"));
    let mut text = serde_json::to_string_pretty(doc).map_err(|e| HookError::Io(e.to_string()))?;
    text.push('\n');
    let written = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(mode)
        .open(&tmp)
        .and_then(|mut file| {
            file.write_all(text.as_bytes())?;
            file.sync_all()?;
            fs::set_permissions(&tmp, Permissions::from_mode(mode))
        })
        .and_then(|()| fs::rename(&tmp, &target));
    if let Err(error) = written {
        let _ = fs::remove_file(&tmp);
        return Err(io_error(&target, &error));
    }
    Ok(())
}

fn io_error(path: &Path, error: &io::Error) -> HookError {
    HookError::Io(format!("{}: {error}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::HashMap;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};

    const CLAUDE_LINE: &str = r#"[ -z "$SH1FT_TERMINAL" ] || ! command -v sh1ft >/dev/null 2>&1 || sh1ft context --agent claude # managed by sh1ft"#;
    const CODEX_LINE: &str = r#"[ -z "$SH1FT_TERMINAL" ] || ! command -v sh1ft >/dev/null 2>&1 || sh1ft context --agent codex # managed by sh1ft"#;

    fn ours(agent: HookAgent) -> serde_json::Value {
        json!({
            "matcher": "^(startup|resume|clear|compact)$",
            "hooks": [{"type": "command", "command": command(agent), "timeout": 10}]
        })
    }

    fn herdr() -> serde_json::Value {
        json!({
            "matcher": "^(startup|resume|clear|compact|fork)$",
            "hooks": [{"type": "command", "command": "bash '/x/herdr-agent-state.sh' session", "timeout": 10}]
        })
    }

    /// The owner's real shape: other keys around `hooks`, Herdr's group and another one.
    fn owners() -> serde_json::Value {
        json!({
            "model": "opus",
            "hooks": {
                "SessionStart": [herdr(), {"hooks": [{"type": "command", "command": "node a.js"}]}],
                "PostToolUse": [{"matcher": "Edit", "hooks": [{"type": "command", "command": "node b.js"}]}]
            },
            "permissions": {"allow": []}
        })
    }

    #[test]
    fn command_strings_are_frozen() {
        assert_eq!(command(HookAgent::Claude), CLAUDE_LINE);
        assert_eq!(command(HookAgent::Codex), CODEX_LINE);
        assert!(CLAUDE_LINE.ends_with(MARKER));
        assert!(CODEX_LINE.ends_with(MARKER));
    }

    #[test]
    fn adds_one_group_to_an_empty_object() {
        let doc = with_hook(json!({}), HookAgent::Claude).unwrap();
        assert_eq!(
            doc,
            json!({"hooks": {"SessionStart": [ours(HookAgent::Claude)]}})
        );
        assert!(is_set_up(&doc));
        assert!(!is_set_up(&json!({})));
    }

    #[test]
    fn keeps_the_owners_hooks_and_order() {
        let doc = with_hook(owners(), HookAgent::Claude).unwrap();
        let keys: Vec<&String> = doc.as_object().unwrap().keys().collect();
        assert_eq!(keys, ["model", "hooks", "permissions"]);
        let start = doc["hooks"]["SessionStart"].as_array().unwrap();
        assert_eq!(start.len(), 3);
        assert_eq!(start[0], herdr());
        assert_eq!(start[1], owners()["hooks"]["SessionStart"][1]);
        assert_eq!(start[2], ours(HookAgent::Claude));
        assert_eq!(
            doc["hooks"]["PostToolUse"],
            owners()["hooks"]["PostToolUse"]
        );
        let events: Vec<&String> = doc["hooks"].as_object().unwrap().keys().collect();
        assert_eq!(events, ["SessionStart", "PostToolUse"]);
    }

    #[test]
    fn set_up_twice_adds_one_group() {
        let once = with_hook(owners(), HookAgent::Codex).unwrap();
        let twice = with_hook(once.clone(), HookAgent::Codex).unwrap();
        assert_eq!(once, twice);
    }

    #[test]
    fn a_hand_copied_entry_counts() {
        let doc = json!({"hooks": {"SessionStart": [{"hooks": [
            {"type": "command", "command": "sh1ft context # managed by sh1ft"}
        ]}]}});
        assert!(is_set_up(&doc));
        assert_eq!(with_hook(doc.clone(), HookAgent::Claude).unwrap(), doc);
    }

    #[test]
    fn refuses_what_is_not_an_object() {
        for doc in [
            json!([]),
            json!(null),
            json!({"hooks": []}),
            json!({"hooks": {"SessionStart": {}}}),
        ] {
            assert!(with_hook(doc.clone(), HookAgent::Claude).is_err(), "{doc}");
        }
    }

    #[test]
    fn without_hook_drops_only_ours() {
        let mut doc = with_hook(owners(), HookAgent::Claude).unwrap();
        // A group the owner shares with ours keeps the owner's handler.
        doc["hooks"]["SessionStart"][1]["hooks"]
            .as_array_mut()
            .unwrap()
            .push(json!({"type": "command", "command": command(HookAgent::Claude)}));
        let doc = without_hook(doc);
        assert_eq!(doc, owners());
        assert!(!is_set_up(&doc));

        let alone = without_hook(with_hook(json!({}), HookAgent::Codex).unwrap());
        assert_eq!(alone, json!({"hooks": {"SessionStart": []}}));
    }

    #[test]
    fn without_hook_keeps_the_owners_empty_group() {
        let owner = json!({"hooks": {"SessionStart": [{"matcher": "startup", "hooks": []}]}});
        let doc = with_hook(owner.clone(), HookAgent::Claude).unwrap();
        assert_eq!(without_hook(doc), owner);
    }

    #[test]
    fn without_hook_leaves_odd_shapes_alone() {
        for doc in [
            json!([]),
            json!({"hooks": 3}),
            json!({"hooks": {"SessionStart": "x"}}),
        ] {
            assert_eq!(without_hook(doc.clone()), doc);
        }
    }

    fn mode(path: &Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn set_up_creates_folder_and_file() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join(".codex/hooks.json");
        set_up(&file, HookAgent::Codex).unwrap();
        assert_eq!(mode(file.parent().unwrap()), 0o700);
        assert_eq!(mode(&file), 0o600);
        assert!(is_set_up(&read(&file).unwrap().unwrap()));
        let entries = std::fs::read_dir(file.parent().unwrap()).unwrap().count();
        assert_eq!(entries, 1, "no temporary file left");
    }

    #[test]
    fn set_up_keeps_the_owners_file() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("settings.json");
        std::fs::write(&file, serde_json::to_string_pretty(&owners()).unwrap()).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        set_up(&file, HookAgent::Claude).unwrap();
        assert_eq!(mode(&file), 0o644);
        assert_eq!(
            read(&file).unwrap().unwrap(),
            with_hook(owners(), HookAgent::Claude).unwrap()
        );
        remove(&file).unwrap();
        assert_eq!(read(&file).unwrap().unwrap(), owners());
    }

    #[test]
    fn set_up_writes_through_a_symlink() {
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join("dotfiles-settings.json");
        std::fs::write(&target, "{}").unwrap();
        let link = tmp.path().join("settings.json");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        set_up(&link, HookAgent::Claude).unwrap();
        assert!(
            std::fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert!(is_set_up(&read(&target).unwrap().unwrap()));
    }

    #[test]
    fn unparsable_file_is_untouched() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("settings.json");
        for text in ["{ \"a\": ", "[]", "// note\n{}"] {
            std::fs::write(&file, text).unwrap();
            let error = set_up(&file, HookAgent::Claude).unwrap_err();
            assert!(matches!(error, HookError::NotAnObject { .. }), "{text}");
            assert!(
                error.to_string().contains(&file.display().to_string()),
                "{error}"
            );
            assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
        }
    }

    #[test]
    fn empty_file_counts_as_no_file() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("settings.json");
        std::fs::write(&file, "  \n").unwrap();
        assert_eq!(read(&file).unwrap(), None);
        set_up(&file, HookAgent::Claude).unwrap();
        assert!(is_set_up(&read(&file).unwrap().unwrap()));
    }

    #[test]
    fn remove_without_file_is_ok() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("nothing/settings.json");
        remove(&file).unwrap();
        assert!(!file.exists());
    }

    #[test]
    fn config_file_paths() {
        let env = |pairs: &[(&str, &str)]| -> HashMap<String, String> {
            pairs
                .iter()
                .map(|(k, v)| ((*k).into(), (*v).into()))
                .collect()
        };
        let home = env(&[("HOME", "/Users/x")]);
        assert_eq!(
            config_file(HookAgent::Claude, &home),
            Some(PathBuf::from("/Users/x/.claude/settings.json"))
        );
        assert_eq!(
            config_file(HookAgent::Codex, &home),
            Some(PathBuf::from("/Users/x/.codex/hooks.json"))
        );
        let moved = env(&[
            ("HOME", "/Users/x"),
            ("CLAUDE_CONFIG_DIR", "/c"),
            ("CODEX_HOME", "/d"),
        ]);
        assert_eq!(
            config_file(HookAgent::Claude, &moved),
            Some(PathBuf::from("/c/settings.json"))
        );
        assert_eq!(
            config_file(HookAgent::Codex, &moved),
            Some(PathBuf::from("/d/hooks.json"))
        );
        let empty = env(&[("HOME", "/Users/x"), ("CODEX_HOME", "")]);
        assert_eq!(
            config_file(HookAgent::Codex, &empty),
            Some(PathBuf::from("/Users/x/.codex/hooks.json"))
        );
        assert_eq!(config_file(HookAgent::Claude, &env(&[])), None);
    }

    #[test]
    fn only_claude_and_codex_have_a_hook() {
        use crate::AgentId;
        assert_eq!(
            HookAgent::for_id(AgentId::ClaudeCode),
            Some(HookAgent::Claude)
        );
        assert_eq!(HookAgent::for_id(AgentId::Codex), Some(HookAgent::Codex));
        assert_eq!(HookAgent::for_id(AgentId::MistralVibe), None);
    }
}
