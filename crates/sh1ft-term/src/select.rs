//! Points in the text, selections over them, and links under the pointer. Rows are counted from
//! the top of the scrollback, so a point keeps its text when output scrolls.

use libghostty_vt::screen::{Screen, TrackedGridRef};
use libghostty_vt::selection::{FormatOptions, SelectLineOptions, SelectWordOptions};
use libghostty_vt::terminal::{Point, PointCoordinate, PointSpace, ScrollViewport};

use crate::TerminalModel;

/// A cell in the whole screen: `row` from the top of the scrollback.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct TextPoint {
    pub row: i64,
    pub col: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Granularity {
    Cell,
    Word,
    Line,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Selection {
    pub anchor: TextPoint,
    pub head: TextPoint,
    pub granularity: Granularity,
}

impl Selection {
    /// Start and end in reading order.
    pub fn ordered(&self) -> (TextPoint, TextPoint) {
        if self.anchor <= self.head {
            (self.anchor, self.head)
        } else {
            (self.head, self.anchor)
        }
    }
}

/// A row's cells by column: a cell's text, `" "` for a blank, `""` for the second half of a
/// wide character.
pub type RowCells = [String];

/// What a cmd-click does with a link: open it, or only show the file in the Finder (a program
/// can print a link to an app or a script).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UrlAction {
    Open(String),
    Reveal(std::path::PathBuf),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UrlMatch {
    pub start: u16,
    pub end: u16,
    pub action: UrlAction,
}

const SCHEMES: [&str; 3] = ["https://", "http://", "file://"];

/// The link under `col`: `http`, `https` or `file` up to the first blank or closing bracket it
/// did not open.
pub fn url_at(cells: &RowCells, col: u16) -> Option<UrlMatch> {
    // The row as text, with the column of each character.
    let mut text = String::new();
    let mut cols = Vec::new();
    for (c, cell) in cells.iter().enumerate() {
        for ch in cell.chars() {
            text.push(ch);
            cols.push(c as u16);
        }
    }
    let chars: Vec<char> = text.chars().collect();
    let mut from = 0;
    while from < chars.len() {
        let rest: String = chars[from..].iter().collect();
        let (offset, scheme) = SCHEMES
            .iter()
            .filter_map(|s| rest.find(s).map(|i| (rest[..i].chars().count(), *s)))
            .min_by_key(|(i, _)| *i)?;
        let start = from + offset;
        let mut end = start + scheme.chars().count();
        let mut open = Vec::new();
        while end < chars.len() {
            let ch = chars[end];
            if ch.is_whitespace() {
                break;
            }
            match ch {
                '(' | '[' | '{' | '<' => open.push(ch),
                ')' | ']' | '}' | '>' => {
                    let opener = match ch {
                        ')' => '(',
                        ']' => '[',
                        '}' => '{',
                        _ => '<',
                    };
                    if open.last() != Some(&opener) {
                        break;
                    }
                    open.pop();
                }
                _ => {}
            }
            end += 1;
        }
        let url: String = chars[start..end].iter().collect();
        let (first, last) = (cols[start], cols[end - 1]);
        if url.chars().count() > scheme.chars().count() && (first..=last).contains(&col) {
            let action = match url.strip_prefix("file://") {
                Some(path) => UrlAction::Reveal(path.into()),
                None => UrlAction::Open(url),
            };
            return Some(UrlMatch {
                start: first,
                end: last,
                action,
            });
        }
        from = end.max(start + 1);
    }
    None
}

/// A selection held by the terminal: its ends follow their text through scrolling, pruning and
/// reflow. `anchor` is the unit first clicked (a cell, word or line), kept whole while dragging.
pub(crate) struct Anchored {
    anchor: [TrackedGridRef; 2],
    ends: [TrackedGridRef; 2],
    pub granularity: Granularity,
    /// The screen it was made on: switching screens leaves it behind.
    screen: Screen,
}

fn coordinate(p: TextPoint) -> Option<PointCoordinate> {
    Some(PointCoordinate {
        x: p.col,
        y: u32::try_from(p.row).ok()?,
    })
}

fn text_point(c: PointCoordinate) -> TextPoint {
    TextPoint {
        row: i64::from(c.y),
        col: c.x,
    }
}

impl TerminalModel {
    /// The scrollback row shown at the top of the viewport.
    pub fn viewport_top(&self) -> i64 {
        self.terminal
            .scrollbar()
            .map_or(0, |s| i64::try_from(s.offset).unwrap_or(i64::MAX))
    }

    /// Rows in the scrollback and screen together.
    pub fn total_rows(&self) -> i64 {
        self.terminal
            .scrollbar()
            .map_or(0, |s| i64::try_from(s.total).unwrap_or(i64::MAX))
    }

    /// Scrolls so `row` is the viewport's first row (clamped by the terminal).
    pub fn scroll_to_row(&mut self, row: i64) {
        let row = usize::try_from(row.max(0)).unwrap_or(0);
        self.terminal.scroll_viewport(ScrollViewport::Row(row));
    }

    /// One row's text, trailing blanks trimmed; None past the end.
    pub fn text_row(&self, row: i64) -> Option<String> {
        if row < 0 || row >= self.total_rows() {
            return None;
        }
        let last = self.size().0.saturating_sub(1);
        let t = &self.terminal;
        let start = t
            .grid_ref(Point::Screen(coordinate(TextPoint { row, col: 0 })?))
            .ok()?;
        let end = t
            .grid_ref(Point::Screen(coordinate(TextPoint { row, col: last })?))
            .ok()?;
        let sel = libghostty_vt::selection::Selection::new(start, end, false);
        let options = FormatOptions::new().with_selection(&sel).with_trim(true);
        let bytes = t.format_selection_alloc(None, options).ok()?;
        Some(bytes.map_or_else(String::new, |b| String::from_utf8_lossy(&b).into_owned()))
    }

    /// A reference to `p` that follows its text.
    pub(crate) fn track_point(&self, p: TextPoint) -> Option<TrackedGridRef> {
        self.track(p)
    }

    /// Where a tracked reference is now, None once its text is gone.
    pub(crate) fn point_of(r: &TrackedGridRef) -> Option<TextPoint> {
        r.point(PointSpace::Screen).ok().flatten().map(text_point)
    }

    /// The text point of a viewport cell.
    pub fn text_point(&self, col: u16, row: u16) -> TextPoint {
        TextPoint {
            row: self.viewport_top() + i64::from(row),
            col,
        }
    }

    /// The word or line around `p` (the cell itself for `Cell`), in Ghostty's word rules.
    pub fn unit_at(&self, p: TextPoint, granularity: Granularity) -> (TextPoint, TextPoint) {
        let t = &self.terminal;
        let unit = || {
            let at = t.grid_ref(Point::Screen(coordinate(p)?)).ok()?;
            let sel = match granularity {
                Granularity::Cell => return None,
                Granularity::Word => t.select_word(SelectWordOptions::new(at)),
                Granularity::Line => t.select_line(SelectLineOptions::new(at)),
            }
            .ok()??;
            let point = |r| t.point_from_grid_ref(&r, PointSpace::Screen).ok().flatten();
            let (a, b) = (point(sel.start())?, point(sel.end())?);
            let (a, b) = (text_point(a), text_point(b));
            Some(if a <= b { (a, b) } else { (b, a) })
        };
        unit().unwrap_or((p, p))
    }

    /// The text from `a` to `b` (inclusive, in any order) as copied: soft wraps joined,
    /// trailing blanks trimmed.
    pub fn text_between(&self, a: TextPoint, b: TextPoint) -> Option<String> {
        let t = &self.terminal;
        let start = t.grid_ref(Point::Screen(coordinate(a)?)).ok()?;
        let end = t.grid_ref(Point::Screen(coordinate(b)?)).ok()?;
        let sel = libghostty_vt::selection::Selection::new(start, end, false);
        let options = FormatOptions::new()
            .with_selection(&sel)
            .with_unwrap(true)
            .with_trim(true);
        let bytes = t.format_selection_alloc(None, options).ok()??;
        Some(String::from_utf8_lossy(&bytes).into_owned())
    }

    fn track(&self, p: TextPoint) -> Option<TrackedGridRef> {
        self.terminal
            .track_grid_ref(Point::Screen(coordinate(p)?))
            .ok()
    }

    /// Starts a selection on the unit around `p`.
    pub(crate) fn anchor_at(&self, p: TextPoint, granularity: Granularity) -> Option<Anchored> {
        let (lo, hi) = self.unit_at(p, granularity);
        Some(Anchored {
            anchor: [self.track(lo)?, self.track(hi)?],
            ends: [self.track(lo)?, self.track(hi)?],
            granularity,
            screen: self.terminal.active_screen().ok()?,
        })
    }

    /// Stretches a selection to the unit around `p`, keeping its anchor whole.
    pub(crate) fn extend(&mut self, sel: &mut Anchored, p: TextPoint) {
        let Some((lo, hi)) = self.resolve_anchor(sel) else {
            return;
        };
        let (plo, phi) = self.unit_at(p, sel.granularity);
        let (start, end) = if plo < lo {
            (plo, hi)
        } else {
            (lo, phi.max(hi))
        };
        for (end_ref, point) in sel.ends.iter_mut().zip([start, end]) {
            if let Some(c) = coordinate(point) {
                let _ = end_ref.set(&mut self.terminal, Point::Screen(c));
            }
        }
    }

    fn resolve_anchor(&self, sel: &Anchored) -> Option<(TextPoint, TextPoint)> {
        if self.terminal.active_screen().ok()? != sel.screen {
            return None;
        }
        let point = |r: &TrackedGridRef| r.point(PointSpace::Screen).ok().flatten();
        Some((
            text_point(point(&sel.anchor[0])?),
            text_point(point(&sel.anchor[1])?),
        ))
    }

    /// Where a selection is now, None once its text has left the scrollback.
    pub(crate) fn resolve(&self, sel: &Anchored) -> Option<Selection> {
        let point = |r: &TrackedGridRef| r.point(PointSpace::Screen).ok().flatten();
        let (start, end) = (point(&sel.ends[0])?, point(&sel.ends[1])?);
        self.resolve_anchor(sel)?;
        // A click that did not move selects nothing.
        if sel.granularity == Granularity::Cell && start == end {
            return None;
        }
        Some(Selection {
            anchor: text_point(start),
            head: text_point(end),
            granularity: sel.granularity,
        })
    }
}

impl crate::search::TextRows for TerminalModel {
    fn row(&self, r: i64) -> Option<String> {
        self.text_row(r)
    }

    fn len(&self) -> i64 {
        self.total_rows()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(text: &str) -> Vec<String> {
        text.chars().map(String::from).collect()
    }

    #[test]
    fn ordered_puts_the_earlier_point_first() {
        let a = TextPoint { row: 5, col: 2 };
        let b = TextPoint { row: 3, col: 9 };
        let s = Selection {
            anchor: a,
            head: b,
            granularity: Granularity::Cell,
        };
        assert_eq!(s.ordered(), (b, a));
    }

    #[test]
    fn url_under_point() {
        let cells = row("see https://example.org/a_(b) and (http://x.io/p) end");
        let m = url_at(&cells, 10).unwrap();
        assert_eq!((m.start, m.end), (4, 28));
        assert_eq!(
            m.action,
            UrlAction::Open("https://example.org/a_(b)".into())
        );
        let m = url_at(&cells, 40).unwrap();
        assert_eq!(m.action, UrlAction::Open("http://x.io/p".into()));
        assert_eq!(url_at(&cells, 1), None);
        assert_eq!(url_at(&row("https:// alone"), 2), None);
    }

    #[test]
    fn file_urls_are_revealed_not_opened() {
        let cells = row("open file:///Applications/Calculator.app now");
        let m = url_at(&cells, 10).unwrap();
        assert_eq!(
            m.action,
            UrlAction::Reveal("/Applications/Calculator.app".into())
        );
    }
}
