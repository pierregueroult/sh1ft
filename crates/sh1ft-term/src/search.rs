//! Plain-text search over the scrollback and screen, shared by copy mode and the search field.
//! Case-insensitive unless the query has an uppercase letter. Columns are cells: a wide
//! character covers two, a combining mark sits in its base character's cell.

use crate::TextPoint;

/// Rows of text by absolute row, from the top of the scrollback.
pub trait TextRows {
    fn row(&self, r: i64) -> Option<String>;
    fn len(&self) -> i64;
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl TextRows for Vec<String> {
    fn row(&self, r: i64) -> Option<String> {
        usize::try_from(r).ok().and_then(|r| self.get(r)).cloned()
    }

    fn len(&self) -> i64 {
        Vec::len(self) as i64
    }
}

fn width(c: char) -> usize {
    usize::from(libghostty_vt::unicode::codepoint_width(c))
}

/// Each character's first and last cell.
fn columns(row: &[char]) -> Vec<(u16, u16)> {
    let cell = |c: usize| u16::try_from(c).unwrap_or(u16::MAX);
    let mut next = 0usize;
    let mut last = (0, 0);
    row.iter()
        .map(|&c| {
            let w = width(c);
            if w > 0 {
                last = (cell(next), cell(next + w - 1));
                next += w;
            }
            last
        })
        .collect()
}

/// A row as cells, one character each: a wide character twice, a combining mark dropped.
/// At most `max` cells.
pub(crate) fn cell_chars(text: &str, max: usize) -> Vec<char> {
    let mut out = Vec::new();
    for c in text.chars() {
        let w = width(c);
        if out.len() + w > max {
            break;
        }
        out.extend(std::iter::repeat_n(c, w));
    }
    out
}

/// A match: its first and last cell.
pub type Match = (TextPoint, TextPoint);

fn sensitive(query: &str) -> bool {
    query.chars().any(char::is_uppercase)
}

fn same(a: char, b: char, sensitive: bool) -> bool {
    a == b || (!sensitive && a.to_lowercase().eq(b.to_lowercase()))
}

/// The columns where `query` starts in `row`.
fn starts(row: &[char], query: &[char], sensitive: bool) -> Vec<usize> {
    if query.is_empty() || query.len() > row.len() {
        return Vec::new();
    }
    (0..=row.len() - query.len())
        .filter(|&at| {
            row[at..at + query.len()]
                .iter()
                .zip(query)
                .all(|(&a, &b)| same(a, b, sensitive))
        })
        .collect()
}

fn found(r: i64, cols: &[(u16, u16)], at: usize, len: usize) -> Match {
    (
        TextPoint {
            row: r,
            col: cols[at].0,
        },
        TextPoint {
            row: r,
            col: cols[at + len - 1].1,
        },
    )
}

/// The next match after `from` (or before it, backwards), wrapping around once.
pub fn find(rows: &dyn TextRows, query: &str, from: TextPoint, forward: bool) -> Option<Match> {
    let total = rows.len();
    let q: Vec<char> = query.chars().collect();
    if q.is_empty() || total == 0 {
        return None;
    }
    let case = sensitive(query);
    let from_row = from.row.clamp(0, total - 1);
    let col = from.col;
    // The starting row is searched twice: once past `from`, once (after the wrap) before it.
    for step in 0..=total {
        let r = if forward {
            (from_row + step).rem_euclid(total)
        } else {
            (from_row - step).rem_euclid(total)
        };
        let Some(text) = rows.row(r) else {
            continue;
        };
        let chars: Vec<char> = text.chars().collect();
        let cols = columns(&chars);
        let hits = starts(&chars, &q, case);
        let first_pass = step == 0;
        let last_pass = step == total;
        let pick = if forward {
            hits.into_iter().find(|&at| {
                let at = cols[at].0;
                (!first_pass || at > col) && (!last_pass || at <= col)
            })
        } else {
            hits.into_iter().rev().find(|&at| {
                let at = cols[at].0;
                (!first_pass || at < col) && (!last_pass || at >= col)
            })
        };
        if let Some(at) = pick {
            return Some(found(r, &cols, at, q.len()));
        }
    }
    None
}

/// Every match on rows `first..=last`, in reading order.
pub fn all_in(rows: &dyn TextRows, query: &str, first: i64, last: i64) -> Vec<Match> {
    let q: Vec<char> = query.chars().collect();
    let case = sensitive(query);
    let mut out = Vec::new();
    for r in first.max(0)..=last.min(rows.len() - 1) {
        if let Some(text) = rows.row(r) {
            let chars: Vec<char> = text.chars().collect();
            let cols = columns(&chars);
            out.extend(
                starts(&chars, &q, case)
                    .into_iter()
                    .map(|at| found(r, &cols, at, q.len())),
            );
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(lines: &[&str]) -> Vec<String> {
        lines.iter().map(|l| (*l).to_owned()).collect()
    }

    fn at(row: i64, col: u16) -> TextPoint {
        TextPoint { row, col }
    }

    #[test]
    fn forward_back_and_wrap() {
        let r = rows(&["foo bar", "baz foo", "nothing", "foo"]);
        assert_eq!(find(&r, "foo", at(0, 0), true), Some((at(1, 4), at(1, 6))));
        assert_eq!(find(&r, "foo", at(1, 4), true), Some((at(3, 0), at(3, 2))));
        assert_eq!(
            find(&r, "foo", at(3, 0), true),
            Some((at(0, 0), at(0, 2))),
            "wraps to the top"
        );
        assert_eq!(find(&r, "foo", at(1, 4), false), Some((at(0, 0), at(0, 2))));
        assert_eq!(
            find(&r, "foo", at(0, 0), false),
            Some((at(3, 0), at(3, 2))),
            "wraps to the bottom"
        );
        assert_eq!(
            find(&rows(&["one foo"]), "foo", at(0, 4), true),
            Some((at(0, 4), at(0, 6))),
            "the only match, found again after a full wrap"
        );
        assert_eq!(find(&r, "absent", at(0, 0), true), None);
        assert_eq!(find(&r, "", at(0, 0), true), None);
    }

    #[test]
    fn smart_case() {
        let r = rows(&["Error error ERROR"]);
        assert_eq!(all_in(&r, "error", 0, 0).len(), 3, "lowercase: any case");
        assert_eq!(
            all_in(&r, "Error", 0, 0),
            [(at(0, 0), at(0, 4))],
            "an uppercase letter: exact case"
        );
    }

    #[test]
    fn all_in_finds_every_match_on_visible_rows() {
        let r = rows(&["aa", "a a", "b", "aaa"]);
        let hits = all_in(&r, "a", 1, 3);
        assert_eq!(
            hits,
            [
                (at(1, 0), at(1, 0)),
                (at(1, 2), at(1, 2)),
                (at(3, 0), at(3, 0)),
                (at(3, 1), at(3, 1)),
                (at(3, 2), at(3, 2)),
            ]
        );
        assert_eq!(all_in(&r, "aa", 0, 10).len(), 3, "overlapping and clipped");
    }
}
