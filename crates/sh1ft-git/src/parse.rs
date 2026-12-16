//! Parsers for `git diff` output: `--raw --numstat -z` for the file list, the patch for hunks.

use std::collections::{HashMap, HashSet};

use crate::GitError;
use crate::diff::{DiffLine, FileStatus, Hunk, LineKind};

/// Lines added and removed; `None` for a binary file.
type Counts = Option<(u32, u32)>;

/// One changed tracked file, from the raw and numstat records.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Entry {
    pub path: Vec<u8>,
    pub old_path: Option<Vec<u8>>,
    pub status: FileStatus,
    /// Lines added and removed; `None` for a binary file (`-\t-`).
    pub counts: Counts,
}

/// Parses `git diff --raw --numstat -z`: every raw record (`:<modes> <ids> <status>\0<path>\0`,
/// two paths for a rename or copy) comes first, then one numstat record per file
/// (`<added>\t<removed>\t<path>\0`, or `<added>\t<removed>\t\0<old>\0<new>\0` for a rename).
/// Paths are raw bytes: `-z` output is never quoted, so spaces, tabs, newlines and non-UTF-8
/// bytes cannot split a record.
pub(crate) fn parse_meta(out: &[u8]) -> Result<Vec<Entry>, GitError> {
    let mut tokens = out.split(|b| *b == 0).peekable();
    let mut raw: Vec<(FileStatus, Vec<u8>, Option<Vec<u8>>)> = Vec::new();
    let mut counts: Vec<(Vec<u8>, Counts)> = Vec::new();
    let bad = || GitError::Failed("unexpected git diff output".to_owned());

    while let Some(token) = tokens.next() {
        if token.is_empty() {
            // The terminator after the last record.
            continue;
        }
        if token.first() == Some(&b':') {
            let letter = token
                .rsplit(|b| *b == b' ')
                .next()
                .and_then(|s| s.first())
                .copied()
                .ok_or_else(bad)?;
            let first = tokens.next().ok_or_else(bad)?.to_vec();
            if matches!(letter, b'R' | b'C') {
                let second = tokens.next().ok_or_else(bad)?.to_vec();
                raw.push((status_of(letter), second, Some(first)));
            } else {
                raw.push((status_of(letter), first, None));
            }
            continue;
        }
        let mut fields = token.splitn(3, |b| *b == b'\t');
        let (Some(added), Some(removed), Some(path)) =
            (fields.next(), fields.next(), fields.next())
        else {
            return Err(bad());
        };
        let numbers = match (added, removed) {
            (b"-", b"-") => None,
            _ => Some((
                number(added).ok_or_else(bad)?,
                number(removed).ok_or_else(bad)?,
            )),
        };
        let path = if path.is_empty() {
            tokens.next().ok_or_else(bad)?;
            tokens.next().ok_or_else(bad)?.to_vec()
        } else {
            path.to_vec()
        };
        counts.push((path, numbers));
    }

    let entries = if raw.len() == counts.len() {
        raw.into_iter()
            .zip(counts)
            .map(|((status, path, old_path), (_, counts))| Entry {
                path,
                old_path,
                status,
                counts,
            })
            .collect()
    } else {
        // Unexpected pairing (an unmerged path can add records): match by path instead.
        let by_path: HashMap<Vec<u8>, Counts> = counts.into_iter().collect();
        let mut seen = HashSet::new();
        raw.into_iter()
            .filter(|(_, path, _)| seen.insert(path.clone()))
            .map(|(status, path, old_path)| Entry {
                counts: by_path.get(&path).copied().unwrap_or(Some((0, 0))),
                path,
                old_path,
                status,
            })
            .collect()
    };
    Ok(entries)
}

fn number(bytes: &[u8]) -> Option<u32> {
    std::str::from_utf8(bytes).ok()?.parse().ok()
}

fn status_of(letter: u8) -> FileStatus {
    match letter {
        b'A' | b'C' => FileStatus::Added,
        b'D' => FileStatus::Deleted,
        b'R' => FileStatus::Renamed,
        _ => FileStatus::Modified,
    }
}

/// Splits a patch into one list of hunks per `diff --git` block, in output order.
pub(crate) fn parse_patch(patch: &[u8]) -> Vec<Vec<Hunk>> {
    let body = patch.strip_suffix(b"\n").unwrap_or(patch);
    let lines: Vec<&[u8]> = if body.is_empty() {
        Vec::new()
    } else {
        body.split(|b| *b == b'\n').collect()
    };
    let mut blocks: Vec<Vec<Hunk>> = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        i += 1;
        if line.starts_with(b"diff --git ") {
            blocks.push(Vec::new());
        } else if let Some(range) = hunk_range(line)
            && let Some(block) = blocks.last_mut()
        {
            let (hunk, used) = read_hunk(line, range, &lines[i..]);
            block.push(hunk);
            i += used;
        }
    }
    blocks
}

/// `(old_start, old_count, new_start, new_count)` of a `@@ -a,b +c,d @@` header.
fn hunk_range(line: &[u8]) -> Option<(u32, u32, u32, u32)> {
    let rest = line.strip_prefix(b"@@ -")?;
    let rest = std::str::from_utf8(rest).ok().or_else(|| {
        // The function context after the second `@@` may hold any bytes: keep the ranges only.
        let end = rest.windows(3).position(|w| w == b" @@")?;
        std::str::from_utf8(&rest[..end]).ok()
    })?;
    let (old, rest) = rest.split_once(" +")?;
    let new = rest.split(' ').next()?;
    let pair = |s: &str| -> Option<(u32, u32)> {
        match s.split_once(',') {
            Some((start, count)) => Some((start.parse().ok()?, count.parse().ok()?)),
            None => Some((s.parse().ok()?, 1)),
        }
    };
    let (old_start, old_count) = pair(old)?;
    let (new_start, new_count) = pair(new)?;
    Some((old_start, old_count, new_start, new_count))
}

/// Reads the lines of one hunk, as many as its header counts. Returns the hunk and the number of
/// lines consumed after the header.
fn read_hunk(header: &[u8], range: (u32, u32, u32, u32), lines: &[&[u8]]) -> (Hunk, usize) {
    let (mut old_no, mut old_left, mut new_no, mut new_left) = range;
    let mut out = Vec::new();
    let mut used = 0;
    while (old_left > 0 || new_left > 0) && used < lines.len() {
        let line = lines[used];
        let (kind, text) = match line.first() {
            // `diff.suppressBlankEmpty` prints an empty context line without its space.
            None => (LineKind::Context, line),
            Some(b' ') => (LineKind::Context, &line[1..]),
            Some(b'-') => (LineKind::Removed, &line[1..]),
            Some(b'+') => (LineKind::Added, &line[1..]),
            Some(b'\\') => {
                used += 1;
                continue;
            }
            Some(_) => break,
        };
        used += 1;
        let (old, new) = match kind {
            LineKind::Context => (Some(old_no), Some(new_no)),
            LineKind::Removed => (Some(old_no), None),
            LineKind::Added => (None, Some(new_no)),
        };
        if old.is_some() {
            old_no += 1;
            old_left = old_left.saturating_sub(1);
        }
        if new.is_some() {
            new_no += 1;
            new_left = new_left.saturating_sub(1);
        }
        out.push(DiffLine {
            kind,
            old_no: old,
            new_no: new,
            text: String::from_utf8_lossy(text).into_owned(),
        });
    }
    // A trailing "\ No newline at end of file".
    if lines.get(used).and_then(|l| l.first()) == Some(&b'\\') {
        used += 1;
    }
    let hunk = Hunk {
        header: String::from_utf8_lossy(header).into_owned(),
        lines: out,
    };
    (hunk, used)
}

/// Number of lines in a text, counting a last line without its newline.
pub(crate) fn count_lines(text: &str) -> u32 {
    let newlines = text.bytes().filter(|b| *b == b'\n').count();
    let partial = usize::from(!text.is_empty() && !text.ends_with('\n'));
    u32::try_from(newlines + partial).unwrap_or(u32::MAX)
}

/// The hunk of a new file holding `text`: every line added. No hunk for an empty file.
pub(crate) fn added_hunks(text: &str) -> Vec<Hunk> {
    let count = count_lines(text);
    if count == 0 {
        return Vec::new();
    }
    let body = text.strip_suffix('\n').unwrap_or(text);
    let lines = body
        .split('\n')
        .zip(1..)
        .map(|(line, no)| DiffLine {
            kind: LineKind::Added,
            old_no: None,
            new_no: Some(no),
            text: line.to_owned(),
        })
        .collect();
    let header = if count == 1 {
        "@@ -0,0 +1 @@".to_owned()
    } else {
        format!("@@ -0,0 +1,{count} @@")
    };
    vec![Hunk { header, lines }]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meta_keeps_odd_names_whole() {
        // A rename between names with a tab, a newline and a non-UTF-8 byte.
        let mut out = Vec::new();
        out.extend_from_slice(b":100644 100644 aaaaaaa bbbbbbb R090\0old\tname\0new\n\xffname\0");
        out.extend_from_slice(b":100644 100644 aaaaaaa bbbbbbb M\0plain\0");
        out.extend_from_slice(b"2\t1\t\0old\tname\0new\n\xffname\0");
        out.extend_from_slice(b"-\t-\tplain\0");
        let entries = parse_meta(&out).unwrap();
        assert_eq!(
            entries,
            vec![
                Entry {
                    path: b"new\n\xffname".to_vec(),
                    old_path: Some(b"old\tname".to_vec()),
                    status: FileStatus::Renamed,
                    counts: Some((2, 1)),
                },
                Entry {
                    path: b"plain".to_vec(),
                    old_path: None,
                    status: FileStatus::Modified,
                    counts: None,
                },
            ]
        );
    }

    #[test]
    fn empty_meta_is_no_entry() {
        assert_eq!(parse_meta(b"").unwrap(), Vec::new());
    }

    #[test]
    fn patch_hunks_count_lines_and_skip_markers() {
        let patch = [
            "diff --git a/x b/x",
            "index 1..2 100644",
            "--- a/x",
            "+++ b/x",
            "@@ -1,3 +1,3 @@ fn ctx",
            " keep",
            "---dashes",
            "+++plus",
            "",
            "\\ No newline at end of file",
            "diff --git a/bin b/bin",
            "Binary files a/bin and b/bin differ",
        ]
        .join("\n");
        let patch = format!("{patch}\n");
        let blocks = parse_patch(patch.as_bytes());
        assert_eq!(blocks.len(), 2);
        assert!(blocks[1].is_empty());
        let hunk = &blocks[0][0];
        assert_eq!(hunk.header, "@@ -1,3 +1,3 @@ fn ctx");
        let got: Vec<(LineKind, Option<u32>, Option<u32>, &str)> = hunk
            .lines
            .iter()
            .map(|l| (l.kind, l.old_no, l.new_no, l.text.as_str()))
            .collect();
        assert_eq!(
            got,
            vec![
                (LineKind::Context, Some(1), Some(1), "keep"),
                (LineKind::Removed, Some(2), None, "--dashes"),
                (LineKind::Added, None, Some(2), "++plus"),
                (LineKind::Context, Some(3), Some(3), ""),
            ]
        );
    }

    #[test]
    fn single_line_ranges_default_to_one() {
        assert_eq!(hunk_range(b"@@ -1 +1,2 @@"), Some((1, 1, 1, 2)));
        assert_eq!(hunk_range(b"@@ -0,0 +1 @@ \xff"), Some((0, 0, 1, 1)));
        assert_eq!(hunk_range(b"@@@ -1 -1 +1 @@@"), None);
    }

    #[test]
    fn added_hunks_number_every_line() {
        assert!(added_hunks("").is_empty());
        let hunks = added_hunks("a\nb");
        assert_eq!(hunks[0].header, "@@ -0,0 +1,2 @@");
        assert_eq!(hunks[0].lines[1].text, "b");
        assert_eq!(hunks[0].lines[1].new_no, Some(2));
        assert_eq!(count_lines("a\n"), 1);
        assert_eq!(added_hunks("a\n")[0].header, "@@ -0,0 +1 @@");
    }
}
