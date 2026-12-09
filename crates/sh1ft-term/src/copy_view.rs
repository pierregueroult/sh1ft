//! Copy mode and search inside a terminal view: their state, keys, scrolling and what the
//! element paints for them.

use std::cell::RefCell;

use gpui::{ClipboardItem, Context, Keystroke};
use libghostty_vt::screen::TrackedGridRef;

use crate::search::{self, Match, TextRows};
use crate::view::{CellSpan, TerminalView};
use crate::{CopyMode, CopyOutcome, Granularity, TerminalModel, TextPoint};

/// Rows of text read once and kept until output or a resize changes them, so each key in the
/// search field searches strings instead of reading the scrollback again.
pub(crate) struct CachedRows<'a> {
    model: &'a TerminalModel,
    rows: &'a RefCell<Vec<Option<String>>>,
}

impl TextRows for CachedRows<'_> {
    fn row(&self, r: i64) -> Option<String> {
        let total = self.model.total_rows();
        if r < 0 || r >= total {
            return None;
        }
        let mut rows = self.rows.borrow_mut();
        let total = usize::try_from(total).ok()?;
        if rows.len() != total {
            rows.clear();
            rows.resize(total, None);
        }
        let slot = &mut rows[usize::try_from(r).ok()?];
        if slot.is_none() {
            *slot = self.model.text_row(r);
        }
        slot.clone()
    }

    fn len(&self) -> i64 {
        self.model.total_rows()
    }
}

/// Copy mode's cursor and visual anchor follow their text while output arrives.
pub(crate) struct CopyState {
    mode: CopyMode,
    cursor: TrackedGridRef,
    anchor: Option<TrackedGridRef>,
    /// Lines the program printed since copy mode began.
    new_lines: usize,
}

/// The search field: what it holds and the match in front.
pub(crate) struct SearchField {
    pub query: String,
    /// Opened by copy mode's `/` (true) or `?` (false): enter runs it there.
    for_copy: Option<bool>,
    current: Option<Match>,
    /// The matches on the visible rows, for painting.
    visible: Vec<Match>,
}

/// A key as copy mode and the search field read it: the character it typed, else its name.
fn key_name(keystroke: &Keystroke) -> (String, bool) {
    let ctrl = keystroke.modifiers.control;
    let typed = keystroke
        .key_char
        .as_deref()
        .filter(|t| !ctrl && !t.is_empty() && !t.chars().any(char::is_control));
    (typed.unwrap_or(&keystroke.key).to_owned(), ctrl)
}

impl TerminalModel {
    /// Moves a tracked reference to `p`, or makes one.
    fn retrack(&mut self, r: &mut Option<TrackedGridRef>, p: TextPoint) {
        let at = libghostty_vt::terminal::PointCoordinate {
            x: p.col,
            y: u32::try_from(p.row.max(0)).unwrap_or(0),
        };
        let point = libghostty_vt::terminal::Point::Screen(at);
        match r {
            Some(existing) => {
                let _ = existing.set(&mut self.terminal, point);
            }
            None => *r = self.track_point(p),
        }
    }
}

impl TerminalView {
    pub fn enter_copy_mode(&mut self, cx: &mut Context<Self>) {
        if self.copy.is_some() {
            return;
        }
        let (col, row) = self
            .cursor
            .map_or((0, self.model.size().1.saturating_sub(1)), |c| {
                (c.col, c.row)
            });
        let at = self.model.text_point(col, row);
        let Some(cursor) = self.model.track_point(at) else {
            return;
        };
        self.clear_selection();
        self.copy = Some(CopyState {
            mode: CopyMode::new(at, self.model.viewport_top()),
            cursor,
            anchor: None,
            new_lines: 0,
        });
        cx.notify();
    }

    /// Leaves copy mode for the bottom of the output.
    pub fn exit_copy_mode(&mut self, cx: &mut Context<Self>) {
        if self.copy.take().is_none() {
            return;
        }
        if self.search.as_ref().is_some_and(|s| s.for_copy.is_some()) {
            self.search = None;
        }
        self.model.scroll_to_bottom();
        self.refresh();
        cx.notify();
    }

    pub fn copy_cursor(&self) -> Option<TextPoint> {
        TerminalModel::point_of(&self.copy.as_ref()?.cursor)
    }

    pub fn copy_new_lines(&self) -> Option<usize> {
        self.copy.as_ref().map(|c| c.new_lines)
    }

    /// One key in copy mode.
    pub(crate) fn copy_key(&mut self, key: &str, ctrl: bool, cx: &mut Context<Self>) {
        let screen_rows = self.model.size().1;
        let top = self.model.viewport_top();
        let Some(state) = self.copy.as_mut() else {
            return;
        };
        if let Some(p) = TerminalModel::point_of(&state.cursor) {
            state.mode.cursor = p;
        }
        if let (Some((anchor, _)), Some(r)) = (state.mode.visual.as_mut(), state.anchor.as_ref())
            && let Some(p) = TerminalModel::point_of(r)
        {
            *anchor = p;
        }
        state.mode.top = top;
        let rows = CachedRows {
            model: &self.model,
            rows: &self.text_rows,
        };
        let outcome = state.mode.on_key(key, ctrl, &rows, screen_rows);
        self.after_copy(outcome, cx);
    }

    fn after_copy(&mut self, outcome: CopyOutcome, cx: &mut Context<Self>) {
        match outcome {
            CopyOutcome::Copy(start, end) => {
                let text = self.model.text_between(start, end).unwrap_or_default();
                if !text.is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                }
                self.exit_copy_mode(cx);
            }
            CopyOutcome::Exit => self.exit_copy_mode(cx),
            CopyOutcome::SearchPrompt { forward } => {
                self.search = Some(SearchField::new(Some(forward)));
                cx.notify();
            }
            CopyOutcome::Moved | CopyOutcome::None => {
                self.sync_copy_refs();
                if let Some(row) = self.copy.as_ref().map(|s| s.mode.cursor.row) {
                    self.reveal_row(row);
                }
                cx.notify();
            }
        }
    }

    /// Moves the tracked cursor and anchor to where copy mode put them.
    fn sync_copy_refs(&mut self) {
        let Some(mut state) = self.copy.take() else {
            return;
        };
        let mut cursor = Some(state.cursor);
        self.model.retrack(&mut cursor, state.mode.cursor);
        match state.mode.visual {
            Some((anchor, _)) => self.model.retrack(&mut state.anchor, anchor),
            None => state.anchor = None,
        }
        if let Some(cursor) = cursor {
            state.cursor = cursor;
            self.copy = Some(state);
        }
    }

    /// Scrolls just enough for `row` to be on screen.
    fn reveal_row(&mut self, row: i64) {
        let top = self.model.viewport_top();
        let rows = i64::from(self.model.size().1);
        if row < top {
            self.model.scroll_to_row(row);
        } else if row >= top + rows {
            self.model.scroll_to_row(row - rows + 1);
        }
        self.refresh();
    }

    /// Before output in copy mode: the cursor's place on screen, to keep it there.
    pub(crate) fn copy_hold(&self) -> Option<i64> {
        let cursor = self.copy_cursor()?;
        Some(cursor.row - self.model.viewport_top())
    }

    /// After output in copy mode: count the new lines, keep the cursor's row where it was.
    pub(crate) fn copy_follow(&mut self, hold: Option<i64>, batch: &[Vec<u8>]) {
        let lines: usize = batch
            .iter()
            .map(|c| c.iter().filter(|&&b| b == b'\n').count())
            .sum();
        let Some(state) = self.copy.as_mut() else {
            return;
        };
        state.new_lines = state.new_lines.saturating_add(lines);
        self.repin_pruned();
        if let (Some(offset), Some(cursor)) = (hold, self.copy_cursor()) {
            self.model.scroll_to_row((cursor.row - offset).max(0));
        }
    }

    /// The scrollback dropped the cursor's or the anchor's text: they move to the oldest text
    /// left, so copy mode keeps a cursor and a yank never reads a stale row.
    fn repin_pruned(&mut self) {
        let Some(mut state) = self.copy.take() else {
            return;
        };
        let oldest = TextPoint { row: 0, col: 0 };
        let mut cursor = Some(state.cursor);
        if cursor.as_ref().and_then(TerminalModel::point_of).is_none() {
            cursor = None;
            self.model.retrack(&mut cursor, oldest);
            state.mode.cursor = oldest;
        }
        if state
            .anchor
            .as_ref()
            .is_some_and(|a| TerminalModel::point_of(a).is_none())
        {
            state.anchor = None;
            self.model.retrack(&mut state.anchor, oldest);
            if let Some((anchor, _)) = state.mode.visual.as_mut() {
                *anchor = oldest;
            }
        }
        if let Some(cursor) = cursor {
            state.cursor = cursor;
            self.copy = Some(state);
        }
    }

    /// The copy cursor in viewport cells, when on screen.
    pub(crate) fn copy_cursor_cell(&self) -> Option<(u16, u16)> {
        let p = self.copy_cursor()?;
        let row = p.row - self.model.viewport_top();
        let rows = i64::from(self.model.size().1);
        (0..rows).contains(&row).then_some((p.col, row as u16))
    }

    /// Copy mode's visual selection clipped to the viewport.
    pub(crate) fn copy_span(&self) -> Option<CellSpan> {
        let state = self.copy.as_ref()?;
        let (anchor, granularity) = state.mode.visual?;
        let anchor = state
            .anchor
            .as_ref()
            .and_then(TerminalModel::point_of)
            .unwrap_or(anchor);
        let cursor = self.copy_cursor()?;
        let (mut start, mut end) = if anchor <= cursor {
            (anchor, cursor)
        } else {
            (cursor, anchor)
        };
        if granularity == Granularity::Line {
            start.col = 0;
            end.col = u16::MAX;
        }
        self.clip_span(start, end)
    }

    pub fn open_search(&mut self, cx: &mut Context<Self>) {
        if self.search.is_none() {
            self.search = Some(SearchField::new(None));
        }
        cx.notify();
    }

    pub fn close_search(&mut self, cx: &mut Context<Self>) {
        self.search = None;
        cx.notify();
    }

    pub fn search_query(&self) -> Option<&str> {
        self.search.as_ref().map(|s| s.query.as_str())
    }

    pub fn current_match(&self) -> Option<Match> {
        self.search.as_ref()?.current
    }

    pub fn visible_matches(&self) -> Vec<Match> {
        self.search
            .as_ref()
            .map(|s| s.visible.clone())
            .unwrap_or_default()
    }

    /// A paste while copy mode or search is open: the search field takes its first line, and
    /// nothing reaches the program. False when neither is open.
    pub(crate) fn modal_paste(&mut self, text: &str, cx: &mut Context<Self>) -> bool {
        if self.search.is_some() {
            let line: String = text
                .lines()
                .next()
                .unwrap_or_default()
                .chars()
                .filter(|c| !c.is_control())
                .collect();
            self.search_input(&line, cx);
            return true;
        }
        self.copy.is_some()
    }

    /// Text typed into the search field.
    pub(crate) fn search_input(&mut self, text: &str, cx: &mut Context<Self>) {
        let Some(field) = self.search.as_mut() else {
            return;
        };
        field.query.push_str(text);
        self.search_from_bottom(cx);
    }

    /// A named key in the search field: enter, shift-enter, backspace, escape.
    pub(crate) fn search_key(&mut self, key: &str, shift: bool, cx: &mut Context<Self>) {
        let Some(field) = self.search.as_mut() else {
            return;
        };
        match key {
            "escape" => self.close_search(cx),
            "backspace" => {
                field.query.pop();
                self.search_from_bottom(cx);
            }
            "enter" => match field.for_copy {
                Some(forward) => {
                    let query = std::mem::take(&mut field.query);
                    self.search = None;
                    if let Some(state) = self.copy.as_mut() {
                        if let Some(p) = TerminalModel::point_of(&state.cursor) {
                            state.mode.cursor = p;
                        }
                        let rows = CachedRows {
                            model: &self.model,
                            rows: &self.text_rows,
                        };
                        let outcome = state.mode.search(&query, forward, &rows);
                        self.after_copy(outcome, cx);
                    }
                }
                // Enter goes to older matches, shift-enter back to newer ones.
                None => self.step_search(shift, cx),
            },
            _ => {}
        }
    }

    /// Routes a key press to the search field or copy mode; false when neither is open.
    pub(crate) fn modal_key(&mut self, keystroke: &Keystroke, cx: &mut Context<Self>) -> bool {
        if self.search.is_some() {
            match keystroke.key.as_str() {
                "escape" | "enter" | "backspace" => {
                    self.search_key(&keystroke.key, keystroke.modifiers.shift, cx);
                }
                _ => {
                    let (text, ctrl) = key_name(keystroke);
                    if !ctrl && text.chars().count() == 1 {
                        self.search_input(&text, cx);
                    }
                }
            }
            return true;
        }
        if self.copy.is_some() {
            let (key, ctrl) = key_name(keystroke);
            self.copy_key(&key, ctrl, cx);
            return true;
        }
        false
    }

    /// A new query: the newest match, from the bottom of the output.
    fn search_from_bottom(&mut self, cx: &mut Context<Self>) {
        let bottom = TextPoint {
            row: self.model.total_rows() - 1,
            col: u16::MAX,
        };
        self.go_to_match(bottom, false, cx);
    }

    fn step_search(&mut self, newer: bool, cx: &mut Context<Self>) {
        let Some(from) = self.current_match().map(|(start, _)| start) else {
            return self.search_from_bottom(cx);
        };
        self.go_to_match(from, newer, cx);
    }

    fn go_to_match(&mut self, from: TextPoint, forward: bool, cx: &mut Context<Self>) {
        let Some(field) = self.search.as_ref() else {
            return;
        };
        // Copy mode's field only highlights; enter moves its cursor.
        let found = if field.for_copy.is_some() {
            None
        } else {
            let rows = CachedRows {
                model: &self.model,
                rows: &self.text_rows,
            };
            search::find(&rows, &field.query, from, forward)
        };
        if let Some(field) = self.search.as_mut() {
            field.current = found;
        }
        match found {
            Some((start, _)) => self.reveal_row(start.row),
            None => self.refresh(),
        }
        cx.notify();
    }

    /// Finds the matches on the visible rows again (the query or the rows changed).
    pub(crate) fn refresh_matches(&mut self) {
        let Some(field) = self.search.as_ref() else {
            return;
        };
        let visible = if field.query.is_empty() {
            Vec::new()
        } else {
            let top = self.model.viewport_top();
            let bottom = top + i64::from(self.model.size().1) - 1;
            let rows = CachedRows {
                model: &self.model,
                rows: &self.text_rows,
            };
            search::all_in(&rows, &field.query, top, bottom)
        };
        if let Some(field) = self.search.as_mut() {
            field.visible = visible;
        }
    }

    /// The matches on screen for the element: viewport row, first and last column, current.
    pub(crate) fn match_cells(&self) -> Vec<(u16, u16, u16, bool)> {
        let Some(field) = self.search.as_ref() else {
            return Vec::new();
        };
        let top = self.model.viewport_top();
        field
            .visible
            .iter()
            .filter_map(|&(start, end)| {
                let row = u16::try_from(start.row - top).ok()?;
                Some((row, start.col, end.col, field.current == Some((start, end))))
            })
            .collect()
    }
}

impl SearchField {
    fn new(for_copy: Option<bool>) -> SearchField {
        SearchField {
            query: String::new(),
            for_copy,
            current: None,
            visible: Vec::new(),
        }
    }
}
