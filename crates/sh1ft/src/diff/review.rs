//! Review comments: what the owner writes on a diff line, and the text the agent receives.
//!
//! Paths and quoted lines come from the repository, which the agent controls: every control
//! character goes before the text reaches `terminal.send`, so a line holding `ESC [201~` cannot
//! end the paste early and run the rest as a command.

use sh1ft_git::{DiffLine, LineKind};

/// One comment on a line of a file (or on the whole file, without a line).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Comment {
    pub path: String,
    pub line_no: Option<u32>,
    /// The line as quoted: its `+`, `-` or ` ` sign, a space, then its text trimmed.
    pub quoted: String,
    pub text: String,
}

/// The first line of what the agent receives.
pub const HEADING: &str = "Review comments on your changes:";

/// `s` without C0 controls but tab (ESC included), DEL, and C1 controls (U+0080..U+009F).
pub fn sanitize(s: &str) -> String {
    s.chars()
        .filter(|&c| c == '\t' || !(c.is_ascii_control() || ('\u{80}'..='\u{9f}').contains(&c)))
        .collect()
}

/// A diff line as a comment quotes it: `+ let label = task.name();`.
pub fn quote(line: &DiffLine) -> String {
    let sign = match line.kind {
        LineKind::Added => '+',
        LineKind::Removed => '-',
        LineKind::Context => ' ',
    };
    let text = line.text.trim();
    match text.char_indices().nth(QUOTE_MAX) {
        Some((cut, _)) => format!("{sign} {}…", &text[..cut]),
        None => format!("{sign} {text}"),
    }
}

/// Characters of a line a comment quotes: a minified line is not sent whole.
const QUOTE_MAX: usize = 160;

/// The line number a comment names: the new side's, the old side's for a removed line.
pub fn line_no(line: &DiffLine) -> Option<u32> {
    match line.kind {
        LineKind::Removed => line.old_no,
        LineKind::Added | LineKind::Context => line.new_no.or(line.old_no),
    }
}

/// The text sent to the agent: a heading, then each comment's place and quote, its text
/// indented below.
pub fn format_comments(comments: &[Comment]) -> String {
    let mut out = String::from(HEADING);
    for comment in comments {
        out.push_str("\n- ");
        out.push_str(&sanitize(&comment.path));
        if let Some(n) = comment.line_no {
            out.push_str(&format!(":{n}"));
        }
        let quoted = sanitize(&comment.quoted);
        if !quoted.is_empty() {
            out.push_str(&format!(" ({quoted})"));
        }
        out.push_str("\n  ");
        out.push_str(&sanitize(&comment.text));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_strips_escape_and_c1() {
        assert_eq!(sanitize("a\x1b[201~b\u{9b}c\td"), "a[201~bc\td");
        assert_eq!(sanitize("x\ny\rz\x7f\u{85}\u{80}\u{9f}"), "xyz");
        assert_eq!(
            sanitize("Hôtel Vaulnaire, chambre 12"),
            "Hôtel Vaulnaire, chambre 12"
        );
    }

    #[test]
    fn format_matches_spec_shape() {
        let comments = [
            Comment {
                path: "crates/sh1ft/src/sidebar.rs".into(),
                line_no: Some(44),
                quoted: "+ let label = task.name().truncate(32);".into(),
                text: "keep the full name on hover".into(),
            },
            Comment {
                path: "docs/rooms\x1b[201~.md".into(),
                line_no: None,
                quoted: String::new(),
                text: "list the spa\n of Hôtel Brumelonde".into(),
            },
        ];
        assert_eq!(
            format_comments(&comments),
            "Review comments on your changes:\n\
             - crates/sh1ft/src/sidebar.rs:44 (+ let label = task.name().truncate(32);)\n  \
             keep the full name on hover\n\
             - docs/rooms[201~.md\n  \
             list the spa of Hôtel Brumelonde"
        );
    }

    #[test]
    fn quote_signs_and_trims() {
        let line = DiffLine {
            kind: LineKind::Removed,
            old_no: Some(7),
            new_no: None,
            text: "    let label = task.name();".into(),
        };
        assert_eq!(quote(&line), "- let label = task.name();");
        assert_eq!(line_no(&line), Some(7));
        let long = DiffLine {
            text: "x".repeat(500),
            ..line
        };
        assert_eq!(quote(&long).chars().count(), 2 + QUOTE_MAX + 1);
    }
}
