//! The vi copy mode: a cursor over the scrollback and screen, motions with counts, visual
//! selections and search. Pure: it reads rows through [`TextRows`] and says what happened.

use crate::search::{self, TextRows};
use crate::{Granularity, TextPoint};

/// The last search, for `n` and `N`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchState {
    pub query: String,
    pub forward: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CopyOutcome {
    Moved,
    /// Copy the text between these cells, as written, and leave.
    Copy(TextPoint, TextPoint),
    Exit,
    /// Open the search field; its query comes back through [`CopyMode::search`].
    SearchPrompt {
        forward: bool,
    },
    None,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyMode {
    pub cursor: TextPoint,
    pub visual: Option<(TextPoint, Granularity)>,
    count: Option<u32>,
    pending_g: bool,
    pub search: Option<SearchState>,
    /// The row at the top of the viewport, for `H M L`.
    pub top: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Class {
    Blank,
    Word,
    Punct,
}

fn class(c: char) -> Class {
    if c.is_whitespace() {
        Class::Blank
    } else if c.is_alphanumeric() || c == '_' {
        Class::Word
    } else {
        Class::Punct
    }
}

/// Wider than any terminal row: a longer one is cut there, so a column always fits and a
/// motion's work on one row stays bounded.
const MAX_ROW_CHARS: usize = 4096;

/// A row as cells, so a character index is a column.
fn chars(rows: &dyn TextRows, r: i64) -> Vec<char> {
    search::cell_chars(&rows.row(r).unwrap_or_default(), MAX_ROW_CHARS)
}

fn last_col(line: &[char]) -> u16 {
    u16::try_from(line.len().saturating_sub(1)).unwrap_or(u16::MAX)
}

impl CopyMode {
    pub fn new(cursor: TextPoint, top: i64) -> CopyMode {
        CopyMode {
            cursor,
            visual: None,
            count: None,
            pending_g: false,
            search: None,
            top,
        }
    }

    /// The selection to paint and copy, in reading order.
    pub fn span(&self) -> Option<(TextPoint, TextPoint, Granularity)> {
        let (anchor, granularity) = self.visual?;
        let (a, b) = if anchor <= self.cursor {
            (anchor, self.cursor)
        } else {
            (self.cursor, anchor)
        };
        Some((a, b, granularity))
    }

    /// Runs a search typed in the field from the cursor, and keeps it for `n` and `N`.
    pub fn search(&mut self, query: &str, forward: bool, rows: &dyn TextRows) -> CopyOutcome {
        self.search = Some(SearchState {
            query: query.to_owned(),
            forward,
        });
        self.repeat_search(false, rows)
    }

    fn repeat_search(&mut self, reverse: bool, rows: &dyn TextRows) -> CopyOutcome {
        let Some(state) = &self.search else {
            return CopyOutcome::None;
        };
        match search::find(rows, &state.query, self.cursor, state.forward != reverse) {
            Some((start, _)) => {
                self.cursor = start;
                CopyOutcome::Moved
            }
            None => CopyOutcome::None,
        }
    }

    pub fn on_key(
        &mut self,
        key: &str,
        ctrl: bool,
        rows: &dyn TextRows,
        screen_rows: u16,
    ) -> CopyOutcome {
        if !ctrl
            && let Some(d) = key.chars().next().and_then(|c| c.to_digit(10))
            && key.len() == 1
            && (d != 0 || self.count.is_some())
        {
            self.count = Some(self.count.unwrap_or(0).saturating_mul(10).saturating_add(d));
            return CopyOutcome::None;
        }
        let given = self.count.take();
        let n = i64::from(given.unwrap_or(1).max(1));
        let g = std::mem::take(&mut self.pending_g);
        let last_row = (rows.len() - 1).max(0);
        let half = i64::from(screen_rows / 2).max(1);
        let page = i64::from(screen_rows).max(1);
        match (key, ctrl) {
            ("u", true) => self.move_rows(-half * n, rows),
            ("d", true) => self.move_rows(half * n, rows),
            ("b", true) => self.move_rows(-page * n, rows),
            ("f", true) => self.move_rows(page * n, rows),
            (_, true) => CopyOutcome::None,
            ("h" | "left", _) => {
                let col = i64::from(self.cursor.col) - n;
                self.cursor.col = col.max(0) as u16;
                CopyOutcome::Moved
            }
            ("l" | "right", _) => {
                let line = chars(rows, self.cursor.row);
                let col = (i64::from(self.cursor.col) + n).min(i64::from(last_col(&line)));
                self.cursor.col = col.max(0) as u16;
                CopyOutcome::Moved
            }
            ("j" | "down", _) => self.move_rows(n, rows),
            ("k" | "up", _) => self.move_rows(-n, rows),
            ("w", _) => self.repeat(n, |m| m.word_forward(rows)),
            ("b", _) => self.repeat(n, |m| m.word_back(rows)),
            ("e", _) => self.repeat(n, |m| m.word_end(rows)),
            ("0", _) => {
                self.cursor.col = 0;
                CopyOutcome::Moved
            }
            ("^", _) => {
                let line = chars(rows, self.cursor.row);
                self.cursor.col = line.iter().position(|c| !c.is_whitespace()).unwrap_or(0) as u16;
                CopyOutcome::Moved
            }
            ("$", _) => {
                self.cursor.col = last_col(&chars(rows, self.cursor.row));
                CopyOutcome::Moved
            }
            ("g", _) if g => {
                let row = given.map_or(0, |c| i64::from(c) - 1);
                self.go_row(row.clamp(0, last_row), rows)
            }
            ("g", _) => {
                self.pending_g = true;
                // A count waits for the second `g`.
                self.count = given;
                CopyOutcome::None
            }
            ("G", _) => {
                let row = given.map_or(last_row, |c| i64::from(c) - 1);
                self.go_row(row.clamp(0, last_row), rows)
            }
            ("H", _) => self.go_row((self.top + n - 1).clamp(0, last_row), rows),
            ("M", _) => self.go_row(
                (self.top + i64::from(screen_rows) / 2).clamp(0, last_row),
                rows,
            ),
            ("L", _) => {
                let row = self.top + i64::from(screen_rows) - n;
                self.go_row(row.clamp(0, last_row), rows)
            }
            ("v", _) => self.toggle_visual(Granularity::Cell),
            ("V", _) => self.toggle_visual(Granularity::Line),
            ("y", _) => self.yank(rows),
            ("/", _) => CopyOutcome::SearchPrompt { forward: true },
            ("?", _) => CopyOutcome::SearchPrompt { forward: false },
            ("n", _) => self.repeat(n, |m| m.repeat_search(false, rows)),
            ("N", _) => self.repeat(n, |m| m.repeat_search(true, rows)),
            ("escape", _) if self.visual.is_some() => {
                self.visual = None;
                CopyOutcome::Moved
            }
            ("escape" | "q", _) => CopyOutcome::Exit,
            _ => CopyOutcome::None,
        }
    }

    fn repeat(
        &mut self,
        n: i64,
        mut step: impl FnMut(&mut CopyMode) -> CopyOutcome,
    ) -> CopyOutcome {
        let mut outcome = CopyOutcome::None;
        for _ in 0..n {
            match step(self) {
                CopyOutcome::Moved => outcome = CopyOutcome::Moved,
                _ => break,
            }
        }
        outcome
    }

    fn move_rows(&mut self, delta: i64, rows: &dyn TextRows) -> CopyOutcome {
        let last_row = (rows.len() - 1).max(0);
        self.go_row((self.cursor.row + delta).clamp(0, last_row), rows)
    }

    /// Moves to a row, the column kept inside the row's text.
    fn go_row(&mut self, row: i64, rows: &dyn TextRows) -> CopyOutcome {
        self.cursor.row = row;
        self.cursor.col = self.cursor.col.min(last_col(&chars(rows, row)));
        CopyOutcome::Moved
    }

    /// The character after the cursor, crossing into the next row (a row end counts as blank).
    fn next(&self, p: TextPoint, rows: &dyn TextRows) -> Option<(TextPoint, char)> {
        let line = chars(rows, p.row);
        let col = usize::from(p.col) + 1;
        if col < line.len() {
            let q = TextPoint {
                row: p.row,
                col: u16::try_from(col).ok()?,
            };
            return Some((q, line[col]));
        }
        if p.row + 1 >= rows.len() {
            return None;
        }
        let q = TextPoint {
            row: p.row + 1,
            col: 0,
        };
        Some((q, chars(rows, q.row).first().copied().unwrap_or(' ')))
    }

    fn prev(&self, p: TextPoint, rows: &dyn TextRows) -> Option<(TextPoint, char)> {
        if p.col > 0 {
            let line = chars(rows, p.row);
            let col = usize::from(p.col) - 1;
            let q = TextPoint {
                row: p.row,
                col: u16::try_from(col).ok()?,
            };
            return Some((q, line.get(col).copied().unwrap_or(' ')));
        }
        if p.row == 0 {
            return None;
        }
        let line = chars(rows, p.row - 1);
        let q = TextPoint {
            row: p.row - 1,
            col: last_col(&line),
        };
        Some((q, line.last().copied().unwrap_or(' ')))
    }

    fn here(&self, rows: &dyn TextRows) -> char {
        chars(rows, self.cursor.row)
            .get(usize::from(self.cursor.col))
            .copied()
            .unwrap_or(' ')
    }

    /// `w`: the start of the next word (a run of word characters or of punctuation; an empty
    /// row counts as one).
    fn word_forward(&mut self, rows: &dyn TextRows) -> CopyOutcome {
        let start = class(self.here(rows));
        let (mut p, mut c) = (self.cursor, self.here(rows));
        if start != Class::Blank {
            // Out of the current word.
            loop {
                let Some((q, d)) = self.next(p, rows) else {
                    return CopyOutcome::None;
                };
                let crossed = q.row != p.row;
                (p, c) = (q, d);
                if crossed || class(d) != start {
                    break;
                }
            }
        }
        // Over blanks to the next word.
        loop {
            let empty_row = p.row != self.cursor.row && chars(rows, p.row).is_empty();
            if empty_row || class(c) != Class::Blank {
                self.cursor = p;
                return CopyOutcome::Moved;
            }
            let Some((q, d)) = self.next(p, rows) else {
                return CopyOutcome::None;
            };
            (p, c) = (q, d);
        }
    }

    /// `b`: the start of this word, or of the previous one (an empty row counts as one).
    fn word_back(&mut self, rows: &dyn TextRows) -> CopyOutcome {
        let mut p = self.cursor;
        let mut c = loop {
            let Some((q, d)) = self.prev(p, rows) else {
                return CopyOutcome::None;
            };
            let crossed = q.row != p.row;
            p = q;
            if crossed && chars(rows, q.row).is_empty() {
                self.cursor = p;
                return CopyOutcome::Moved;
            }
            if class(d) != Class::Blank {
                break d;
            }
        };
        while let Some((q, d)) = self.prev(p, rows) {
            if q.row != p.row || class(d) != class(c) {
                break;
            }
            p = q;
            c = d;
        }
        self.cursor = p;
        CopyOutcome::Moved
    }

    /// `e`: the end of this word, or of the next one.
    fn word_end(&mut self, rows: &dyn TextRows) -> CopyOutcome {
        let mut p = self.cursor;
        let mut c = loop {
            let Some((q, c)) = self.next(p, rows) else {
                return CopyOutcome::None;
            };
            p = q;
            if class(c) != Class::Blank {
                break c;
            }
        };
        while let Some((q, d)) = self.next(p, rows) {
            if q.row != p.row || class(d) != class(c) {
                break;
            }
            p = q;
            c = d;
        }
        self.cursor = p;
        CopyOutcome::Moved
    }

    fn toggle_visual(&mut self, granularity: Granularity) -> CopyOutcome {
        self.visual = match self.visual {
            Some((_, g)) if g == granularity => None,
            Some((anchor, _)) => Some((anchor, granularity)),
            None => Some((self.cursor, granularity)),
        };
        CopyOutcome::Moved
    }

    /// `y`: the selection's ends, whole rows for a line selection; nothing without one.
    fn yank(&mut self, rows: &dyn TextRows) -> CopyOutcome {
        let Some((start, end, granularity)) = self.span() else {
            return CopyOutcome::None;
        };
        if granularity == Granularity::Line {
            let end = TextPoint {
                row: end.row,
                col: last_col(&chars(rows, end.row)),
            };
            return CopyOutcome::Copy(
                TextPoint {
                    row: start.row,
                    col: 0,
                },
                end,
            );
        }
        CopyOutcome::Copy(start, end)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows() -> Vec<String> {
        [
            "  first line here",
            "foo.bar(baz) qux",
            "",
            "last",
            "0",
            "1",
            "2",
            "3",
            "4",
            "5",
            "6",
            "7",
        ]
        .iter()
        .map(|l| (*l).to_owned())
        .collect()
    }

    fn at(row: i64, col: u16) -> TextPoint {
        TextPoint { row, col }
    }

    fn keys(m: &mut CopyMode, rows: &Vec<String>, keys: &[&str]) -> CopyOutcome {
        let mut last = CopyOutcome::None;
        for key in keys {
            let (ctrl, key) = match key.strip_prefix("ctrl-") {
                Some(k) => (true, k),
                None => (false, *key),
            };
            last = m.on_key(key, ctrl, rows, 6);
        }
        last
    }

    #[test]
    fn hjkl_and_counts() {
        let r = rows();
        let mut m = CopyMode::new(at(0, 2), 0);
        keys(&mut m, &r, &["l", "l"]);
        assert_eq!(m.cursor, at(0, 4));
        keys(&mut m, &r, &["h"]);
        assert_eq!(m.cursor, at(0, 3));
        keys(&mut m, &r, &["5", "j"]);
        assert_eq!(
            m.cursor,
            at(5, 0),
            "five rows down, the column kept inside \"0\""
        );
        keys(&mut m, &r, &["k"]);
        assert_eq!(m.cursor.row, 4);
        keys(&mut m, &r, &["1", "0", "0", "j"]);
        assert_eq!(m.cursor.row, 11, "clamped to the last row");
        keys(&mut m, &r, &["9", "h"]);
        assert_eq!(m.cursor.col, 0);
    }

    #[test]
    fn word_motions_w_b_e() {
        let r = rows();
        let mut m = CopyMode::new(at(1, 0), 0);
        keys(&mut m, &r, &["w"]);
        assert_eq!(m.cursor, at(1, 3), "foo -> .");
        keys(&mut m, &r, &["w"]);
        assert_eq!(m.cursor, at(1, 4), ". -> bar");
        keys(&mut m, &r, &["e"]);
        assert_eq!(m.cursor, at(1, 6), "end of bar");
        keys(&mut m, &r, &["4", "w"]);
        assert_eq!(m.cursor, at(1, 13), "( baz ) qux");
        keys(&mut m, &r, &["w"]);
        assert_eq!(m.cursor, at(2, 0), "an empty row is a word");
        keys(&mut m, &r, &["w"]);
        assert_eq!(m.cursor, at(3, 0));
        keys(&mut m, &r, &["b"]);
        assert_eq!(m.cursor, at(2, 0), "back to the empty row");
        keys(&mut m, &r, &["b"]);
        assert_eq!(m.cursor, at(1, 13), "then to qux");
        keys(&mut m, &r, &["b"]);
        assert_eq!(m.cursor, at(1, 11), ")");
    }

    #[test]
    fn line_motions_0_caret_dollar() {
        let r = rows();
        let mut m = CopyMode::new(at(0, 9), 0);
        keys(&mut m, &r, &["0"]);
        assert_eq!(m.cursor, at(0, 0));
        keys(&mut m, &r, &["^"]);
        assert_eq!(m.cursor, at(0, 2));
        keys(&mut m, &r, &["$"]);
        assert_eq!(m.cursor, at(0, 16));
    }

    #[test]
    fn gg_and_g() {
        let r = rows();
        let mut m = CopyMode::new(at(5, 0), 0);
        keys(&mut m, &r, &["G"]);
        assert_eq!(m.cursor.row, 11);
        keys(&mut m, &r, &["g", "g"]);
        assert_eq!(m.cursor.row, 0);
        keys(&mut m, &r, &["4", "G"]);
        assert_eq!(m.cursor.row, 3);
        keys(&mut m, &r, &["2", "g", "g"]);
        assert_eq!(m.cursor.row, 1);
    }

    #[test]
    fn half_page_ctrl_u_ctrl_d() {
        let r = rows();
        let mut m = CopyMode::new(at(0, 0), 0);
        keys(&mut m, &r, &["ctrl-d"]);
        assert_eq!(m.cursor.row, 3, "half of 6 rows");
        keys(&mut m, &r, &["ctrl-f"]);
        assert_eq!(m.cursor.row, 9);
        keys(&mut m, &r, &["ctrl-u"]);
        assert_eq!(m.cursor.row, 6);
        keys(&mut m, &r, &["ctrl-b"]);
        assert_eq!(m.cursor.row, 0);
        let mut m = CopyMode::new(at(0, 0), 4);
        keys(&mut m, &r, &["L"]);
        assert_eq!(m.cursor.row, 9, "the viewport's last row");
        keys(&mut m, &r, &["H"]);
        assert_eq!(m.cursor.row, 4);
        keys(&mut m, &r, &["M"]);
        assert_eq!(m.cursor.row, 7);
    }

    #[test]
    fn visual_char_yank_copies_the_span() {
        let r = rows();
        let mut m = CopyMode::new(at(0, 8), 0);
        keys(&mut m, &r, &["v", "j", "0"]);
        assert_eq!(
            keys(&mut m, &r, &["$", "y"]),
            CopyOutcome::Copy(at(0, 8), at(1, 15))
        );
        let mut m = CopyMode::new(at(1, 8), 0);
        keys(&mut m, &r, &["v", "h", "h", "h", "h"]);
        assert_eq!(
            keys(&mut m, &r, &["y"]),
            CopyOutcome::Copy(at(1, 4), at(1, 8)),
            "backwards"
        );
        let mut m = CopyMode::new(at(0, 0), 0);
        assert_eq!(
            keys(&mut m, &r, &["y"]),
            CopyOutcome::None,
            "nothing selected"
        );
    }

    #[test]
    fn visual_line_yank_copies_whole_lines() {
        let r = rows();
        let mut m = CopyMode::new(at(1, 5), 0);
        keys(&mut m, &r, &["V", "k"]);
        assert_eq!(
            keys(&mut m, &r, &["y"]),
            CopyOutcome::Copy(at(0, 0), at(1, 15))
        );
    }

    #[test]
    fn slash_search_then_n_and_shift_n() {
        let r: Vec<String> = ["a x", "x b", "c", "x"]
            .iter()
            .map(|l| (*l).to_owned())
            .collect();
        let mut m = CopyMode::new(at(0, 0), 0);
        assert_eq!(
            keys(&mut m, &r, &["/"]),
            CopyOutcome::SearchPrompt { forward: true }
        );
        assert_eq!(m.search("x", true, &r), CopyOutcome::Moved);
        assert_eq!(m.cursor, at(0, 2));
        keys(&mut m, &r, &["n"]);
        assert_eq!(m.cursor, at(1, 0));
        keys(&mut m, &r, &["n", "n"]);
        assert_eq!(m.cursor, at(0, 2), "wrapped");
        keys(&mut m, &r, &["N"]);
        assert_eq!(m.cursor, at(3, 0), "back, wrapped");
        assert_eq!(
            keys(&mut m, &r, &["?"]),
            CopyOutcome::SearchPrompt { forward: false }
        );
        m.search("x", false, &r);
        assert_eq!(m.cursor, at(1, 0));
        keys(&mut m, &r, &["n"]);
        assert_eq!(m.cursor, at(0, 2), "n keeps the direction of ?");
    }

    #[test]
    fn escape_and_q_exit() {
        let r = rows();
        let mut m = CopyMode::new(at(0, 0), 0);
        assert_eq!(keys(&mut m, &r, &["escape"]), CopyOutcome::Exit);
        assert_eq!(keys(&mut m, &r, &["q"]), CopyOutcome::Exit);
        keys(&mut m, &r, &["v"]);
        assert_eq!(
            keys(&mut m, &r, &["escape"]),
            CopyOutcome::Moved,
            "leaves visual first"
        );
        assert_eq!(m.visual, None);
    }

    /// A cell may carry any number of combining marks: a row longer than a column can count
    /// must not make a motion loop.
    #[test]
    fn motions_end_on_a_row_of_combining_marks() {
        let mut long = String::from("!");
        long.extend(std::iter::repeat_n('\u{301}', 70_000));
        let r = vec![long, "next".to_owned()];
        let mut m = CopyMode::new(at(0, 0), 0);
        keys(&mut m, &r, &["w"]);
        assert_eq!(m.cursor, at(1, 0));
        let mut m = CopyMode::new(at(0, 0), 0);
        keys(&mut m, &r, &["e"]);
        assert_eq!(m.cursor, at(1, 3));
        let mut m = CopyMode::new(at(0, 0), 0);
        keys(&mut m, &r, &["$"]);
        assert_eq!(m.cursor, at(0, 0), "the marks sit in the first cell");
        let r = vec!["a".repeat(70_000), "next".to_owned()];
        let mut m = CopyMode::new(at(0, 0), 0);
        keys(&mut m, &r, &["$"]);
        assert_eq!(m.cursor, at(0, 4095), "the end of the row as kept");
        let mut m = CopyMode::new(at(0, 0), 0);
        keys(&mut m, &r, &["w"]);
        assert_eq!(m.cursor, at(1, 0));
    }
}
