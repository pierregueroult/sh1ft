//! The diff pane: a task's changes beside its agent's terminal, read-only, with line comments
//! sent back to the agent. This module holds the state and its navigation; `view` draws it,
//! `review` writes the comments.

pub mod mr;
pub mod review;
pub mod view;

use gpui::actions;
use sh1ft_git::{Diff, DiffLine, FileDiff, Hunk};

actions!(
    diff,
    [
        NextFile, PrevFile, NextHunk, PrevHunk, NextLine, PrevLine, Comment, Send, OpenMr, Refresh,
        Close,
    ]
);

/// What a diff leaf's name starts with in a tab's layout.
const LEAF_PREFIX: &str = "diff:";

/// The layout leaf of the diff pane following `address`.
pub fn diff_leaf(address: &str) -> String {
    format!("{LEAF_PREFIX}{address}")
}

/// The terminal a diff leaf follows; `None` for a terminal's own leaf.
pub fn diff_target(leaf: &str) -> Option<&str> {
    leaf.strip_prefix(LEAF_PREFIX)
}

/// What closing a diff pane asks first: nothing without unsent comments.
pub fn discard_question(unsent: usize) -> Option<String> {
    match unsent {
        0 => None,
        1 => Some("Discard 1 unsent comment?".to_owned()),
        n => Some(format!("Discard {n} unsent comments?")),
    }
}

/// Where the selected file's view shows each comment, each once.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Placed {
    /// Comments on the whole file (no line).
    pub on_file: Vec<usize>,
    /// Comments under a line: `(hunk, line)` and the comment's index.
    pub on_line: Vec<((usize, usize), usize)>,
    /// Comments whose line or file the diff no longer shows: listed at the end.
    pub earlier: Vec<usize>,
}

/// The diff shown, where the cursor is, and the comments not sent yet.
#[derive(Debug, Clone, PartialEq)]
pub struct DiffState {
    pub terminal: String,
    pub diff: Diff,
    pub file: usize,
    pub hunk: usize,
    pub line: usize,
    pub comments: Vec<review::Comment>,
}

impl DiffState {
    pub fn new(terminal: &str, diff: Diff) -> DiffState {
        DiffState {
            terminal: terminal.to_owned(),
            diff,
            file: 0,
            hunk: 0,
            line: 0,
            comments: Vec::new(),
        }
    }

    pub fn current_file(&self) -> Option<&FileDiff> {
        self.diff.files.get(self.file)
    }

    /// The selected file's hunks; none while they are not loaded.
    pub fn hunks(&self) -> &[Hunk] {
        self.current_file()
            .and_then(|f| f.hunks.as_deref())
            .unwrap_or_default()
    }

    pub fn current_line(&self) -> Option<&DiffLine> {
        self.hunks().get(self.hunk)?.lines.get(self.line)
    }

    pub fn next_file(&mut self) -> bool {
        if self.file + 1 >= self.diff.files.len() {
            return false;
        }
        self.select_file(self.file + 1);
        true
    }

    pub fn prev_file(&mut self) -> bool {
        if self.file == 0 {
            return false;
        }
        self.select_file(self.file - 1);
        true
    }

    pub fn next_hunk(&mut self) -> bool {
        if self.hunk + 1 >= self.hunks().len() {
            return false;
        }
        self.select_line(self.hunk + 1, 0);
        true
    }

    pub fn prev_hunk(&mut self) -> bool {
        if self.hunk == 0 {
            return false;
        }
        self.select_line(self.hunk - 1, 0);
        true
    }

    /// The next line, into the next hunk past the last one.
    pub fn next_line(&mut self) -> bool {
        let hunks = self.hunks();
        let Some(hunk) = hunks.get(self.hunk) else {
            return false;
        };
        if self.line + 1 < hunk.lines.len() {
            self.line += 1;
            return true;
        }
        self.next_hunk()
    }

    /// The previous line, into the previous hunk's last before the first one.
    pub fn prev_line(&mut self) -> bool {
        if self.line > 0 {
            self.line -= 1;
            return true;
        }
        if self.hunk == 0 {
            return false;
        }
        let Some(previous) = self.hunks().get(self.hunk - 1) else {
            return false;
        };
        let last = previous.lines.len().saturating_sub(1);
        self.select_line(self.hunk - 1, last);
        true
    }

    /// Where the selected file's view shows the comments: on the file, under the line they
    /// quote (path, line number and quoted text all match, first such line), or with the
    /// earlier ones: of this file when the line is gone, of any file the diff no longer holds.
    pub fn place_comments(&self) -> Placed {
        let mut placed = Placed::default();
        let file = self.current_file();
        let hunks = file.and_then(|f| f.hunks.as_deref()).unwrap_or(&[]);
        for (i, comment) in self.comments.iter().enumerate() {
            let here = file.is_some_and(|f| f.path == comment.path);
            if !here {
                let gone = !self.diff.files.iter().any(|f| f.path == comment.path);
                if gone {
                    placed.earlier.push(i);
                }
                continue;
            }
            if comment.line_no.is_none() {
                placed.on_file.push(i);
                continue;
            }
            let at = hunks.iter().enumerate().find_map(|(h, hunk)| {
                hunk.lines
                    .iter()
                    .position(|line| {
                        review::line_no(line) == comment.line_no
                            && review::quote(line) == comment.quoted
                    })
                    .map(|l| (h, l))
            });
            match at {
                Some(at) => placed.on_line.push((at, i)),
                None => placed.earlier.push(i),
            }
        }
        placed
    }

    /// Selects file `i`, its first line.
    pub fn select_file(&mut self, i: usize) {
        if i < self.diff.files.len() {
            self.file = i;
            self.hunk = 0;
            self.line = 0;
        }
    }

    /// Puts the cursor on line `line` of hunk `hunk` of the selected file.
    pub fn select_line(&mut self, hunk: usize, line: usize) {
        if self
            .hunks()
            .get(hunk)
            .is_some_and(|h| line < h.lines.len() || (h.lines.is_empty() && line == 0))
        {
            self.hunk = hunk;
            self.line = line;
        }
    }

    /// A comment on the line under the cursor (on the file when it shows no line); an empty
    /// text adds nothing.
    pub fn add_comment(&mut self, text: &str) -> bool {
        let text = text.trim();
        let Some(file) = self.current_file() else {
            return false;
        };
        if text.is_empty() {
            return false;
        }
        let line = self.current_line();
        let comment = review::Comment {
            path: file.path.clone(),
            line_no: line.and_then(review::line_no),
            quoted: line.map(review::quote).unwrap_or_default(),
            text: text.to_owned(),
        };
        self.comments.push(comment);
        true
    }

    /// A refreshed diff: the cursor stays on the same file when it is still there, the comments
    /// stay.
    pub fn replace_diff(&mut self, diff: Diff) {
        let path = self.current_file().map(|f| f.path.clone());
        let same = path.and_then(|p| diff.files.iter().position(|f| f.path == p));
        self.diff = diff;
        match same {
            Some(i) => {
                self.file = i;
                // The same place when the file still has it, else its first line.
                let (hunk, line) = (self.hunk, self.line);
                self.hunk = 0;
                self.line = 0;
                self.select_line(hunk, line);
            }
            None => {
                self.file = 0;
                self.hunk = 0;
                self.line = 0;
            }
        }
    }

    /// One file's hunks, loaded on demand; `None` marks it too large to show.
    pub fn set_hunks(&mut self, path: &str, hunks: Option<Vec<Hunk>>) {
        if let Some(file) = self.diff.files.iter_mut().find(|f| f.path == path) {
            file.too_large = hunks.is_none();
            file.hunks = hunks;
        }
    }
}

#[cfg(test)]
mod tests {
    use sh1ft_git::{FileStatus, LineKind};

    use super::*;

    fn line(kind: LineKind, n: u32, text: &str) -> DiffLine {
        DiffLine {
            kind,
            old_no: (kind != LineKind::Added).then_some(n),
            new_no: (kind != LineKind::Removed).then_some(n),
            text: text.into(),
        }
    }

    fn file(path: &str, hunks: Vec<Vec<DiffLine>>) -> FileDiff {
        FileDiff {
            path: path.into(),
            old_path: None,
            status: FileStatus::Modified,
            binary: false,
            too_large: false,
            added: 1,
            removed: 1,
            hunks: Some(
                hunks
                    .into_iter()
                    .map(|lines| Hunk {
                        header: "@@ -1,2 +1,2 @@".into(),
                        lines,
                    })
                    .collect(),
            ),
        }
    }

    fn state() -> DiffState {
        let rooms = file(
            "rooms.txt",
            vec![
                vec![
                    line(LineKind::Context, 1, "Chambre 11"),
                    line(LineKind::Added, 2, "Chambre 12"),
                ],
                vec![line(LineKind::Removed, 9, "Suite Vaulnaire")],
            ],
        );
        let spa = file("spa.txt", vec![vec![line(LineKind::Added, 1, "Spa")]]);
        DiffState::new(
            "t3",
            Diff {
                base: None,
                base_branch: None,
                files: vec![rooms, spa],
                on_demand: false,
            },
        )
    }

    #[test]
    fn discard_asks_only_with_comments() {
        assert_eq!(discard_question(0), None);
        assert_eq!(
            discard_question(1).as_deref(),
            Some("Discard 1 unsent comment?")
        );
        assert_eq!(
            discard_question(3).as_deref(),
            Some("Discard 3 unsent comments?")
        );
    }

    #[test]
    fn comments_whose_line_went_are_listed_earlier() {
        let mut s = state();
        assert!(s.next_line());
        assert!(s.add_comment("number the new room"));
        s.comments.push(review::Comment {
            path: "rooms.txt".into(),
            line_no: Some(2),
            quoted: "+ Chambre 99".into(),
            text: "a line rewritten since".into(),
        });
        s.comments.push(review::Comment {
            path: "gone.txt".into(),
            line_no: None,
            quoted: String::new(),
            text: "a file reverted since".into(),
        });
        s.comments.push(review::Comment {
            path: "rooms.txt".into(),
            line_no: None,
            quoted: String::new(),
            text: "the whole file".into(),
        });
        let placed = s.place_comments();
        assert_eq!(placed.on_line, vec![((0, 1), 0)]);
        assert_eq!(placed.on_file, vec![3]);
        assert_eq!(placed.earlier, vec![1, 2]);
    }

    #[test]
    fn navigation_stops_at_ends() {
        let mut s = state();
        assert!(!s.prev_file(), "no wrap before the first file");
        assert!(!s.prev_hunk(), "no wrap before the first hunk");
        assert!(!s.prev_line());
        assert_eq!((s.file, s.hunk, s.line), (0, 0, 0));
        assert!(s.next_line());
        assert!(s.next_line(), "past a hunk's last line, the next hunk");
        assert_eq!((s.hunk, s.line), (1, 0));
        assert!(!s.next_line(), "no wrap past the file's last line");
        assert!(!s.next_hunk(), "no wrap past the last hunk");
        assert!(s.prev_line());
        assert_eq!((s.hunk, s.line), (0, 1));
        assert!(s.next_hunk());
        assert!(s.prev_hunk());
        assert_eq!((s.hunk, s.line), (0, 0));
        assert!(s.next_file());
        assert_eq!((s.file, s.hunk, s.line), (1, 0, 0));
        assert!(!s.next_file(), "no wrap past the last file");
        assert!(s.prev_file());
        assert_eq!(s.file, 0);
    }

    #[test]
    fn a_comment_quotes_the_line_under_the_cursor() {
        let mut s = state();
        s.select_line(0, 1);
        assert!(s.add_comment("  number the new room  "));
        assert!(!s.add_comment("   "), "an empty comment is not kept");
        s.next_hunk();
        assert!(s.add_comment("keep the suite"));
        assert_eq!(
            s.comments,
            vec![
                review::Comment {
                    path: "rooms.txt".into(),
                    line_no: Some(2),
                    quoted: "+ Chambre 12".into(),
                    text: "number the new room".into(),
                },
                review::Comment {
                    path: "rooms.txt".into(),
                    line_no: Some(9),
                    quoted: "- Suite Vaulnaire".into(),
                    text: "keep the suite".into(),
                },
            ]
        );
    }

    #[test]
    fn refresh_keeps_the_file_and_the_comments() {
        let mut s = state();
        s.next_file();
        s.add_comment("name the spa");
        let mut diff = state().diff;
        diff.files.remove(0);
        s.replace_diff(diff);
        assert_eq!(s.current_file().unwrap().path, "spa.txt");
        assert_eq!(s.comments.len(), 1);
        s.replace_diff(Diff {
            base: None,
            base_branch: None,
            files: Vec::new(),
            on_demand: false,
        });
        assert_eq!((s.file, s.hunk, s.line), (0, 0, 0));
        assert!(s.current_file().is_none());
    }

    #[test]
    fn diff_leaves_name_their_terminal() {
        assert_eq!(diff_leaf("t3"), "diff:t3");
        assert_eq!(diff_target("diff:t3"), Some("t3"));
        assert_eq!(diff_target("t3"), None);
    }
}
