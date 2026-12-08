//! Ghostty's config syntax: `key = value` lines, `#` comments, `config-file` includes.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::Problem;

/// Includes deeper than this are refused.
const MAX_DEPTH: usize = 8;

/// One `key = value` line.
#[derive(Debug, Clone)]
pub struct Entry {
    pub key: String,
    pub value: String,
    pub file: PathBuf,
    pub line: usize,
}

/// The `key = value` pairs of one text, comments and blank lines dropped, surrounding double
/// quotes removed from values.
pub fn entries(text: &str, file: &Path) -> (Vec<Entry>, Vec<Problem>) {
    let mut entries = Vec::new();
    let mut problems = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            problems.push(Problem::at(
                file,
                i + 1,
                format!("not a `key = value` line: {line}"),
            ));
            continue;
        };
        let value = value.trim();
        let value = value
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .unwrap_or(value);
        entries.push(Entry {
            key: key.trim().to_owned(),
            value: value.to_owned(),
            file: file.to_owned(),
            line: i + 1,
        });
    }
    (entries, problems)
}

/// Reads `file` and, after it, the files its `config-file` lines name (Ghostty loads them once
/// the including file is done). A missing top-level file is no problem.
pub fn read_tree(
    file: &Path,
    seen: &mut Vec<(PathBuf, Option<SystemTime>)>,
) -> (Vec<Entry>, Vec<Problem>) {
    let mut out = (Vec::new(), Vec::new());
    read_into(file, true, None, &mut Vec::new(), seen, &mut out);
    out
}

fn read_into(
    file: &Path,
    optional: bool,
    include: Option<(&Path, usize)>,
    chain: &mut Vec<PathBuf>,
    seen: &mut Vec<(PathBuf, Option<SystemTime>)>,
    out: &mut (Vec<Entry>, Vec<Problem>),
) {
    let modified = std::fs::metadata(file).and_then(|m| m.modified()).ok();
    seen.push((file.to_owned(), modified));
    let text = match (file.exists(), read_bounded(file)) {
        (_, Ok(text)) => text,
        (false, Err(_)) if optional => return,
        (_, Err(error)) => {
            out.1.push(Problem {
                file: include.map(|(f, _)| f.to_owned()),
                line: include.map(|(_, l)| l),
                message: format!("cannot read {}: {error}", file.display()),
            });
            return;
        }
    };
    let key = std::fs::canonicalize(file).unwrap_or_else(|_| file.to_owned());
    chain.push(key);
    let (entries, problems) = entries(&text, file);
    out.1.extend(problems);
    let mut includes = Vec::new();
    for entry in entries {
        if entry.key == "config-file" {
            includes.push(entry);
        } else {
            out.0.push(entry);
        }
    }
    for include in includes {
        let (optional, name) = match include.value.strip_prefix('?') {
            Some(name) => (true, name),
            None => (false, include.value.as_str()),
        };
        if name.is_empty() {
            continue;
        }
        let target = resolve(file, name);
        let canonical = std::fs::canonicalize(&target).unwrap_or_else(|_| target.clone());
        if chain.contains(&canonical) {
            out.1.push(Problem::at(
                &include.file,
                include.line,
                format!("config-file cycle: {} includes itself", target.display()),
            ));
            continue;
        }
        if chain.len() >= MAX_DEPTH {
            out.1.push(Problem::at(
                &include.file,
                include.line,
                format!("config-file nested deeper than {MAX_DEPTH}"),
            ));
            continue;
        }
        if !optional && !target.exists() {
            out.1.push(Problem::at(
                &include.file,
                include.line,
                format!("config-file not found: {}", target.display()),
            ));
            continue;
        }
        let at = Some((include.file.as_path(), include.line));
        read_into(&target, optional, at, chain, seen, out);
    }
    chain.pop();
}

/// Files larger than this are refused: a config or theme is a few kilobytes.
const MAX_BYTES: u64 = 1024 * 1024;

/// A regular file of at most [`MAX_BYTES`], as text. A folder, a device or a pipe is refused
/// before any read, so `/dev/zero` cannot hang the app.
pub fn read_bounded(path: &Path) -> std::io::Result<String> {
    let meta = std::fs::metadata(path)?;
    if !meta.is_file() {
        return Err(std::io::Error::other("not a regular file"));
    }
    if meta.len() > MAX_BYTES {
        return Err(std::io::Error::other("larger than 1 MiB"));
    }
    std::fs::read_to_string(path)
}

/// `~/x` from home, a relative path from the including file's folder.
fn resolve(including: &Path, name: &str) -> PathBuf {
    if let Some(rest) = name.strip_prefix("~/")
        && let Some(home) = std::env::var_os("HOME")
    {
        return PathBuf::from(home).join(rest);
    }
    let path = Path::new(name);
    if path.is_absolute() {
        path.to_owned()
    } else {
        including
            .parent()
            .map_or_else(|| path.to_owned(), |dir| dir.join(path))
    }
}
