use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use sh1ft_agents::{AgentId, IntegrationState, detect, registry, state};

fn spec(id: AgentId) -> &'static sh1ft_agents::AgentSpec {
    registry().iter().find(|s| s.id == id).unwrap()
}

/// A fake agent binary printing `version_line` for `--version`.
fn fake_bin(dir: &Path, name: &str, version_line: &str) {
    let path = dir.join(name);
    std::fs::write(&path, format!("#!/bin/sh\necho '{version_line}'\n")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn path_of(dir: &Path) -> OsString {
    dir.as_os_str().to_owned()
}

#[test]
fn claude_native_when_recent() {
    let bin = tempfile::tempdir().unwrap();
    fake_bin(bin.path(), "claude", "2.1.337 (Claude Code)");
    let spec = spec(AgentId::ClaudeCode);
    let found = detect(spec, &path_of(bin.path()));
    assert_eq!(found.version.as_deref(), Some("2.1.337"));
    assert_eq!(
        state(spec, &found),
        IntegrationState::Native {
            version: "2.1.337".into()
        }
    );
}

#[test]
fn codex_needs_update_below_min() {
    let bin = tempfile::tempdir().unwrap();
    fake_bin(bin.path(), "codex", "codex-cli 0.1.0");
    let spec = spec(AgentId::Codex);
    let found = detect(spec, &path_of(bin.path()));
    let min = spec.native_since.to_owned();
    assert_eq!(
        state(spec, &found),
        IntegrationState::NeedsUpdate {
            version: "0.1.0".into(),
            min
        }
    );
}

#[test]
fn missing_binary_not_installed() {
    let bin = tempfile::tempdir().unwrap();
    for spec in registry() {
        let found = detect(spec, &path_of(bin.path()));
        assert!(found.binary.is_none());
        assert_eq!(state(spec, &found), IntegrationState::NotInstalled);
    }
}

/// Each agent reports status natively from the first release named in its release notes.
#[test]
fn native_from_the_first_release() {
    let cases = [
        (
            AgentId::ClaudeCode,
            "claude",
            "2.1.295 (Claude Code)",
            "2.1.294 (Claude Code)",
        ),
        (
            AgentId::Codex,
            "codex",
            "codex-cli 0.163.0",
            "codex-cli 0.162.9",
        ),
        (AgentId::MistralVibe, "vibe", "vibe 3.0.0", "vibe 2.9.9"),
    ];
    for (id, binary, first, before) in cases {
        let spec = spec(id);
        for (line, native) in [(first, true), (before, false)] {
            let bin = tempfile::tempdir().unwrap();
            fake_bin(bin.path(), binary, line);
            let found = detect(spec, &path_of(bin.path()));
            assert_eq!(
                matches!(state(spec, &found), IntegrationState::Native { .. }),
                native,
                "{line}"
            );
        }
    }
}

#[test]
fn hanging_binary_times_out() {
    let bin = tempfile::tempdir().unwrap();
    let path = bin.path().join("claude");
    std::fs::write(&path, "#!/bin/sh\n/bin/sleep 30\n").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    let start = std::time::Instant::now();
    let found = detect(spec(AgentId::ClaudeCode), &path_of(bin.path()));
    assert!(start.elapsed() < std::time::Duration::from_secs(5));
    assert!(found.binary.is_some());
    assert_eq!(found.version, None);
}

/// An agent installed as a script (npm's `#!/usr/bin/env node`) finds its interpreter on the
/// searched `PATH`, not on the app's own (minimal when launched from the Finder).
#[test]
fn version_runs_with_the_searched_path() {
    let bin = tempfile::tempdir().unwrap();
    fake_bin(bin.path(), "sh1ft-fake-node", "0.165.0");
    let codex = bin.path().join("codex");
    std::fs::write(&codex, "#!/bin/sh\necho \"codex-cli $(sh1ft-fake-node)\"\n").unwrap();
    std::fs::set_permissions(&codex, std::fs::Permissions::from_mode(0o755)).unwrap();
    let found = detect(spec(AgentId::Codex), &path_of(bin.path()));
    assert_eq!(found.version.as_deref(), Some("0.165.0"));
}

/// Relative entries (`.`, empty) would resolve against the app's working folder.
#[test]
fn relative_path_entries_are_ignored() {
    // Tests run in the crate folder: a relative entry naming a folder in it.
    let bin = tempfile::tempdir_in(".").unwrap();
    fake_bin(bin.path(), "claude", "2.1.337 (Claude Code)");
    let relative = bin.path().file_name().unwrap();
    let found = detect(spec(AgentId::ClaudeCode), relative);
    assert_eq!(found.binary, None);
}

/// A pre-release still names its version.
#[test]
fn pre_release_versions_parse() {
    let bin = tempfile::tempdir().unwrap();
    fake_bin(bin.path(), "vibe", "vibe 3.0.0-rc1");
    let found = detect(spec(AgentId::MistralVibe), &path_of(bin.path()));
    assert_eq!(found.version.as_deref(), Some("3.0.0"));
}
