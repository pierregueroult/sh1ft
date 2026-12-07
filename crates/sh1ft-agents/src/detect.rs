//! Finds an agent's binary on `PATH` and asks its version, never waiting long.

use std::ffi::OsStr;
use std::io::{BufRead, BufReader, Read};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use crate::AgentSpec;

const VERSION_TIMEOUT: Duration = Duration::from_secs(2);
const VERSION_LINE_MAX: u64 = 4096;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Detection {
    pub binary: Option<PathBuf>,
    pub version: Option<String>,
}

/// Looks for `spec.binary` in the `path` list (a `PATH` value), absolute entries only: a relative
/// one would resolve against the app's working folder.
pub fn detect(spec: &AgentSpec, path: &OsStr) -> Detection {
    let binary = std::env::split_paths(path)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(spec.binary))
        .find(|p| is_executable(p));
    let version = binary
        .as_ref()
        .and_then(|b| version_line(b, path))
        .and_then(|line| parse_version(&line));
    Detection { binary, version }
}

fn is_executable(path: &std::path::Path) -> bool {
    path.metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// First line of `<binary> --version`, or None after [`VERSION_TIMEOUT`]. The child gets the
/// searched `path`: a script agent (`#!/usr/bin/env node`) needs its interpreter from it.
fn version_line(binary: &std::path::Path, path: &OsStr) -> Option<String> {
    let mut child = Command::new(binary)
        .arg("--version")
        .env("PATH", path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let stdout = child.stdout.take()?;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        // The first line only, capped: a child left in the background may keep stdout open.
        let mut out = Vec::new();
        let _ = BufReader::new(stdout.take(VERSION_LINE_MAX)).read_until(b'\n', &mut out);
        let _ = tx.send(String::from_utf8_lossy(&out).into_owned());
    });
    let out = rx.recv_timeout(VERSION_TIMEOUT);
    let _ = child.kill();
    let _ = child.wait();
    out.ok()?.lines().next().map(str::to_owned)
}

/// The first `N.N[.N...]` token of a version line.
pub(crate) fn parse_version(line: &str) -> Option<String> {
    line.split(|c: char| c.is_whitespace() || c == '(' || c == ')' || c == ',')
        .map(|t| t.trim_start_matches('v'))
        // `3.0.0-rc1`, `3.0.0+build`: the release it leads to.
        .map(|t| t.split(['-', '+']).next().unwrap_or(t))
        .find(|t| {
            t.contains('.')
                && t.split('.')
                    .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
        })
        .map(str::to_owned)
}

/// Numeric comparison, part by part: `a >= b`.
pub(crate) fn at_least(a: &str, b: &str) -> bool {
    let parts = |v: &str| {
        v.split('.')
            .map(|p| p.parse::<u64>().unwrap_or(0))
            .collect::<Vec<_>>()
    };
    let (mut a, mut b) = (parts(a), parts(b));
    let len = a.len().max(b.len());
    a.resize(len, 0);
    b.resize(len, 0);
    a >= b
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_from_real_outputs() {
        assert_eq!(
            parse_version("2.1.337 (Claude Code)").as_deref(),
            Some("2.1.337")
        );
        assert_eq!(
            parse_version("codex-cli 0.163.0").as_deref(),
            Some("0.163.0")
        );
        assert_eq!(parse_version("vibe v1.2.3").as_deref(), Some("1.2.3"));
        assert_eq!(parse_version("no version here"), None);
    }

    #[test]
    fn compare_by_number_not_text() {
        assert!(at_least("0.163.0", "0.163.0"));
        assert!(at_least("0.200.0", "0.163.0"));
        assert!(!at_least("0.99.0", "0.163.0"));
        assert!(at_least("2.1.337", "2.1"));
    }
}
