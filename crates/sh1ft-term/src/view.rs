//! A terminal in GPUI: drains program output in bounded batches, sends input back.

use std::future::Future;
use std::pin::Pin;
use std::task::{Context as TaskContext, Poll};

use futures::StreamExt;
use futures::channel::mpsc::{self, TryRecvError};
use gpui::{
    App, ClipboardItem, Context, EventEmitter, FocusHandle, Focusable, KeyDownEvent, Keystroke,
    Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point,
    ScrollWheelEvent, Window, actions, div, prelude::*, px,
};

use crate::copy_view::{CopyState, SearchField};
use crate::element::{TerminalElement, metrics};
use crate::mouse::{Mods, MouseAction, MouseBtn, MouseInput};
use crate::select::{Anchored, Granularity, RowCells, UrlAction, UrlMatch, url_at};
use crate::{CursorInfo, KeyInput, RowCache, TerminalModel, TextPoint};

actions!(terminal, [Copy, Paste]);

/// One output batch at most this big is fed before the view yields and credit goes back: the
/// core's initial credit window, so a flood never holds the UI thread for more than one window.
pub const BATCH_BUDGET: usize = 256 * 1024;

/// Half a cursor blink, as in most terminals.
const BLINK: std::time::Duration = std::time::Duration::from_millis(530);

/// What the view sends towards the program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TermInput {
    /// Typed or pasted bytes.
    Data(Vec<u8>),
    /// Terminal-generated answers to the program's queries.
    Automatic(Vec<u8>),
    Resize {
        cols: u16,
        rows: u16,
    },
    /// Output bytes fed to the terminal: give them back as credit.
    Consumed(usize),
    Focus(bool),
}

/// The program's side of a view: its output, and where input goes.
pub struct TermIo {
    pub output: mpsc::UnboundedReceiver<Vec<u8>>,
    pub input: Box<dyn Fn(TermInput) + 'static>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalEvent {
    TitleChanged(String),
    /// A paste waits for the user's answer.
    ConfirmPaste(String),
    /// The output ended: the program or the connection is gone.
    Closed,
}

/// How the view treats the mouse and the clipboard, from the config.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ViewOptions {
    /// A finished selection goes to the clipboard.
    pub copy_on_select: bool,
    /// Programs may write the clipboard (OSC 52).
    pub clipboard_write: bool,
    /// A paste of several lines into a program without bracketed paste asks first.
    pub paste_protection: bool,
}

/// What a paste did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PasteOutcome {
    Sent,
    /// Held until the user confirms it (`paste_confirmed`).
    NeedsConfirm(String),
}

/// The pointer over the grid: its cell, its position in pixels from the grid's origin, and the
/// keys held.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Pointer {
    pub col: u16,
    pub row: u16,
    pub px: (f32, f32),
    pub mods: Mods,
    pub cmd: bool,
}

/// A span of viewport cells, `anchor` where it started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CellSpan {
    pub anchor: (u16, u16),
    pub head: (u16, u16),
}

impl CellSpan {
    /// Start and end in reading order.
    pub fn ordered(self) -> ((u16, u16), (u16, u16)) {
        let key = |(col, row): (u16, u16)| (row, col);
        if key(self.anchor) <= key(self.head) {
            (self.anchor, self.head)
        } else {
            (self.head, self.anchor)
        }
    }
}

pub struct TerminalView {
    pub(crate) model: TerminalModel,
    pub(crate) cache: RowCache,
    pub(crate) cursor: Option<CursorInfo>,
    /// The selection, anchored to its text.
    selection: Option<Anchored>,
    /// A left drag is selecting.
    selecting: bool,
    /// The link under the pointer while cmd is held: viewport row, first and last column.
    pub(crate) link: Option<(u16, u16, u16)>,
    options: ViewOptions,
    /// Copy mode, while it runs.
    pub(crate) copy: Option<CopyState>,
    /// The search field, while it shows.
    pub(crate) search: Option<SearchField>,
    /// Rows of text read for copy mode and search, until output or a resize changes them.
    pub(crate) text_rows: std::cell::RefCell<Vec<Option<String>>>,
    pub(crate) focus: FocusHandle,
    /// Cell size and origin of the last paint, for mouse hit tests.
    pub(crate) cell: (Pixels, Pixels),
    pub(crate) origin: Point<Pixels>,
    input: Box<dyn Fn(TermInput) + 'static>,
    title: Option<String>,
    scroll_rest: f32,
    /// The grid has been set from the element at least once.
    sized: bool,
    closed: bool,
    /// The cursor is drawn in this half of its blink.
    pub(crate) blink_on: bool,
    /// Text drawn lighter: another pane of the tab has the focus.
    pub(crate) dimmed: bool,
    pub(crate) corner_radius: f32,
    blinking: Option<gpui::Task<()>>,
}

impl EventEmitter<TerminalEvent> for TerminalView {}

impl TerminalView {
    pub fn new(
        io: TermIo,
        scrollback: usize,
        options: ViewOptions,
        cx: &mut Context<Self>,
    ) -> TerminalView {
        let TermIo { mut output, input } = io;
        let model = TerminalModel::new(80, 24, scrollback).expect("libghostty-vt terminal");
        cx.spawn(async move |this, cx| {
            while let Some(first) = output.next().await {
                let (batch, ended) = take_batch(first, &mut output);
                let alive = this.update(cx, |view, cx| view.ingest(&batch, cx));
                if alive.is_err() || ended {
                    break;
                }
                YieldNow(false).await;
            }
            let _ = this.update(cx, |view, cx| view.close(cx));
        })
        .detach();
        let mut view = TerminalView {
            model,
            cache: RowCache::default(),
            cursor: None,
            selection: None,
            selecting: false,
            link: None,
            options,
            copy: None,
            search: None,
            text_rows: Default::default(),
            focus: cx.focus_handle(),
            cell: (px(8.), px(17.)),
            origin: Point::default(),
            input,
            title: None,
            scroll_rest: 0.,
            sized: false,
            closed: false,
            blink_on: true,
            dimmed: false,
            corner_radius: 0.,
            blinking: None,
        };
        view.model.apply(&crate::element::appearance(cx));
        view.refresh();
        // A new config reaches every open view.
        cx.observe_global::<crate::Appearance>(|view, cx| {
            view.model.apply(&crate::element::appearance(cx));
            view.refresh();
            cx.notify();
        })
        .detach();
        view
    }

    pub fn set_options(&mut self, options: ViewOptions) {
        self.options = options;
    }

    /// Rounds the bottom corners of the terminal's background, for a pane drawn as a card under
    /// its bar.
    pub fn set_corner_radius(&mut self, radius: f32, cx: &mut Context<Self>) {
        if self.corner_radius != radius {
            self.corner_radius = radius;
            cx.notify();
        }
    }

    pub fn set_dimmed(&mut self, dimmed: bool, cx: &mut Context<Self>) {
        if self.dimmed != dimmed {
            self.dimmed = dimmed;
            cx.notify();
        }
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    /// The visible rows as text, trailing blanks trimmed.
    pub fn screen_text(&self) -> String {
        let rows = self.cache.rows().len();
        let Some(last) = rows.checked_sub(1) else {
            return String::new();
        };
        self.span_text(CellSpan {
            anchor: (0, 0),
            head: (u16::MAX, last as u16),
        })
    }

    fn ingest(&mut self, batch: &[Vec<u8>], cx: &mut Context<Self>) {
        let hold = self.copy_hold();
        let mut total = 0;
        for chunk in batch {
            self.model.feed(chunk);
            total += chunk.len();
            // Answers go back as they come, so the buffer stays one chunk's worth.
            let replies = self.model.take_replies();
            if !replies.is_empty() {
                (self.input)(TermInput::Automatic(replies));
            }
        }
        let writes = self.model.take_clipboard_writes();
        if self.options.clipboard_write
            && let Some(text) = writes.into_iter().last()
        {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
        (self.input)(TermInput::Consumed(total));
        self.text_rows.get_mut().clear();
        self.copy_follow(hold, batch);
        let title = self.model.title();
        if title.is_some() && title != self.title {
            self.title.clone_from(&title);
            cx.emit(TerminalEvent::TitleChanged(title.unwrap_or_default()));
        }
        self.refresh();
        cx.notify();
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        if !self.closed {
            self.closed = true;
            cx.emit(TerminalEvent::Closed);
            cx.notify();
        }
    }

    /// Starts or stops the cursor blink: a timer runs only while the pane is focused in the
    /// active window, and each tick repaints this view alone.
    pub(crate) fn set_blinking(&mut self, on: bool, cx: &mut Context<Self>) {
        if !on {
            self.blinking = None;
            self.blink_on = true;
            return;
        }
        if self.blinking.is_some() {
            return;
        }
        self.blinking = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(BLINK).await;
                let alive = this.update(cx, |view, cx| {
                    view.blink_on = !view.blink_on;
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
            }
        }));
    }

    /// Takes the model's changes into the row cache.
    pub(crate) fn refresh(&mut self) {
        let update = self.cache.update(&mut self.model);
        self.cursor = update.cursor;
        self.refresh_matches();
    }

    pub(crate) fn clear_selection(&mut self) {
        self.selection = None;
        self.selecting = false;
    }

    /// Sets the grid from the space the element got; tells the program only on a change.
    pub fn set_grid(
        &mut self,
        cols: u16,
        rows: u16,
        cell_w: u32,
        cell_h: u32,
        cx: &mut Context<Self>,
    ) {
        if self.sized && self.model.size() == (cols, rows) {
            return;
        }
        if self.model.resize(cols, rows, cell_w, cell_h).is_ok() {
            self.sized = true;
            self.text_rows.get_mut().clear();
            self.link = None;
            (self.input)(TermInput::Resize { cols, rows });
            self.refresh();
            cx.notify();
        }
    }

    fn key_down(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        // cmd keys are the keymap's.
        if event.keystroke.modifiers.platform {
            return;
        }
        if self.modal_key(&event.keystroke, cx) {
            cx.stop_propagation();
            return;
        }
        if self.send_keystroke(&event.keystroke, cx) {
            cx.stop_propagation();
        }
    }

    /// Encodes a key for the program as the terminal's keyboard mode wants it (legacy or kitty);
    /// false when it has no encoding.
    pub fn send_keystroke(&mut self, keystroke: &Keystroke, cx: &mut Context<Self>) -> bool {
        let mods = keystroke.modifiers;
        let input = KeyInput {
            key: keystroke.key.clone(),
            key_char: keystroke.key_char.clone(),
            ctrl: mods.control,
            alt: mods.alt,
            shift: mods.shift,
            cmd: false,
        };
        match self.model.encode_key(&input) {
            Some(bytes) => {
                self.type_bytes(bytes, cx);
                true
            }
            None => false,
        }
    }

    /// Writes text to the program as typed, unbracketed.
    pub fn send_text(&mut self, text: &str, cx: &mut Context<Self>) {
        if !text.is_empty() {
            self.type_bytes(text.as_bytes().to_vec(), cx);
        }
    }

    fn type_bytes(&mut self, bytes: Vec<u8>, cx: &mut Context<Self>) {
        (self.input)(TermInput::Data(bytes));
        // Typing shows the cursor at once.
        self.blink_on = true;
        self.selection = None;
        self.model.scroll_to_bottom();
        self.refresh();
        cx.notify();
    }

    /// Pastes text, or holds it for confirmation: several lines into a program that did not ask
    /// for bracketed paste run as typed commands.
    pub fn paste_text(&mut self, text: &str, cx: &mut Context<Self>) -> PasteOutcome {
        if self.modal_paste(text, cx) {
            return PasteOutcome::Sent;
        }
        let risky = text.contains(['\n', '\r']) && !self.model.bracketed_paste();
        if self.options.paste_protection && risky {
            cx.emit(TerminalEvent::ConfirmPaste(text.to_owned()));
            return PasteOutcome::NeedsConfirm(text.to_owned());
        }
        self.paste_confirmed(text, cx);
        PasteOutcome::Sent
    }

    /// Sends a paste as is.
    pub fn paste_confirmed(&mut self, text: &str, cx: &mut Context<Self>) {
        if self.modal_paste(text, cx) {
            return;
        }
        let bytes = self.model.encode_paste(text);
        if !bytes.is_empty() {
            self.type_bytes(bytes, cx);
        }
    }

    fn paste(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.paste_text(&text, cx);
        }
    }

    fn copy(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = self.selected_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    /// The selected text as copied, None without a selection (or once its text is gone).
    pub fn selected_text(&self) -> Option<String> {
        let sel = self.model.resolve(self.selection.as_ref()?)?;
        self.model
            .text_between(sel.anchor, sel.head)
            .filter(|t| !t.is_empty())
    }

    /// The selection clipped to the viewport, for painting.
    pub(crate) fn visible_selection(&self) -> Option<CellSpan> {
        if self.copy.is_some() {
            return self.copy_span();
        }
        let (start, end) = self.model.resolve(self.selection.as_ref()?)?.ordered();
        self.clip_span(start, end)
    }

    /// A span of text clipped to the viewport.
    pub(crate) fn clip_span(&self, start: TextPoint, end: TextPoint) -> Option<CellSpan> {
        let top = self.model.viewport_top();
        let rows = i64::from(self.model.size().1);
        if end.row < top || start.row >= top + rows {
            return None;
        }
        let anchor = if start.row < top {
            (0, 0)
        } else {
            (start.col, (start.row - top) as u16)
        };
        let head = if end.row >= top + rows {
            (u16::MAX, (rows - 1) as u16)
        } else {
            (end.col, (end.row - top) as u16)
        };
        Some(CellSpan { anchor, head })
    }

    /// Viewport cells' text, rows joined by newlines, trailing blanks trimmed.
    pub(crate) fn span_text(&self, selection: CellSpan) -> String {
        let ((start_col, start_row), (end_col, end_row)) = selection.ordered();
        let mut lines = Vec::new();
        for row in start_row..=end_row {
            let Some(line) = self.cache.rows().get(usize::from(row)) else {
                break;
            };
            let from = if row == start_row { start_col } else { 0 };
            let to = if row == end_row { end_col } else { u16::MAX };
            let mut text = String::new();
            let mut col = from;
            for run in &line.cells {
                let run_end = run.col + run.width;
                if run_end <= from || run.col > to {
                    continue;
                }
                while col < run.col {
                    text.push(' ');
                    col += 1;
                }
                // A wide character's cell spans two columns: either one selects it.
                let span = if run.width == 2 { 1 } else { 0 };
                for (at, cell) in run.cells() {
                    if at + span >= from && at <= to {
                        text.push_str(cell);
                        col = at + 1 + span;
                    }
                }
            }
            lines.push(text.trim_end().to_owned());
        }
        lines.join("\n")
    }

    /// The program gets the mouse when it asks for it, unless shift is held.
    fn reports(&self, p: Pointer) -> bool {
        !p.mods.shift && self.model.mouse_tracking()
    }

    fn send_mouse(&mut self, action: MouseAction, button: Option<MouseBtn>, p: Pointer) {
        // The model's cells are whole pixels and the drawn ones are not: place the pointer in
        // the model's cell, at the same fraction of it, so the encoder finds the same cell.
        let (cell_w, cell_h) = self.model.cell;
        let at = |cell: u16, offset: f32, drawn: Pixels, size: u32| {
            let fraction = (offset / f32::from(drawn).max(1.)).fract();
            (f32::from(cell) + fraction) * size.max(1) as f32
        };
        let input = MouseInput {
            action,
            button,
            col: p.col,
            row: p.row,
            px: (
                at(p.col, p.px.0, self.cell.0, cell_w),
                at(p.row, p.px.1, self.cell.1, cell_h),
            ),
            mods: p.mods,
        };
        if let Some(bytes) = self.model.encode_mouse(input) {
            (self.input)(TermInput::Data(bytes));
        }
    }

    /// A button pressed over the grid; `clicks` counts a double or triple click.
    pub(crate) fn press(
        &mut self,
        p: Pointer,
        button: MouseBtn,
        clicks: usize,
        cx: &mut Context<Self>,
    ) {
        if self.reports(p) {
            self.selection = None;
            self.send_mouse(MouseAction::Press, Some(button), p);
            cx.notify();
            return;
        }
        if button != MouseBtn::Left {
            return;
        }
        if p.cmd
            && let Some(link) = self.url_under(p)
        {
            match link.action {
                UrlAction::Open(url) => cx.open_url(&url),
                UrlAction::Reveal(path) => cx.reveal_path(&path),
            }
            return;
        }
        let granularity = match clicks {
            0 | 1 => Granularity::Cell,
            2 => Granularity::Word,
            _ => Granularity::Line,
        };
        let at = self.model.text_point(p.col, p.row);
        self.selection = self.model.anchor_at(at, granularity);
        self.selecting = self.selection.is_some();
        cx.notify();
    }

    pub(crate) fn release(&mut self, p: Pointer, button: MouseBtn, cx: &mut Context<Self>) {
        if self.selecting && button == MouseBtn::Left {
            self.finish_selection(cx);
        } else if self.model.mouse_pressed().is_some() || self.reports(p) {
            self.send_mouse(MouseAction::Release, Some(button), p);
        }
    }

    /// A button released outside the pane: the program gets it only if it saw the press.
    pub(crate) fn release_outside(&mut self, p: Pointer, button: MouseBtn, cx: &mut Context<Self>) {
        if self.selecting && button == MouseBtn::Left {
            self.finish_selection(cx);
        } else if self.model.mouse_pressed() == Some(button) {
            self.send_mouse(MouseAction::Release, Some(button), p);
        }
    }

    /// The pointer moved, `pressed` the button held.
    pub(crate) fn motion(&mut self, p: Pointer, pressed: Option<MouseBtn>, cx: &mut Context<Self>) {
        if self.selecting {
            if pressed == Some(MouseBtn::Left) {
                let at = self.model.text_point(p.col, p.row);
                if let Some(mut sel) = self.selection.take() {
                    self.model.extend(&mut sel, at);
                    self.selection = Some(sel);
                }
                cx.notify();
            } else {
                // The release happened where the view did not see it.
                self.finish_selection(cx);
            }
            return;
        }
        if self.reports(p) {
            self.send_mouse(MouseAction::Motion, None, p);
        }
        let link = p
            .cmd
            .then(|| self.url_under(p))
            .flatten()
            .map(|m| (p.row, m.start, m.end));
        if link != self.link {
            self.link = link;
            cx.notify();
        }
    }

    fn finish_selection(&mut self, cx: &mut Context<Self>) {
        self.selecting = false;
        if self.options.copy_on_select {
            self.copy(cx);
        }
        cx.notify();
    }

    /// The wheel moved `lines` (negative is up): the program's when it tracks the mouse, arrow
    /// keys on the alternate screen, else the history.
    pub(crate) fn wheel(&mut self, lines: isize, p: Pointer, cx: &mut Context<Self>) {
        if lines == 0 {
            return;
        }
        if self.reports(p) {
            let button = if lines < 0 {
                MouseBtn::WheelUp
            } else {
                MouseBtn::WheelDown
            };
            for _ in 0..lines.unsigned_abs() {
                self.send_mouse(MouseAction::Press, Some(button), p);
            }
            return;
        }
        if let Some(keys) = self.model.alt_scroll_keys(lines) {
            (self.input)(TermInput::Data(keys));
            return;
        }
        self.model.scroll(lines);
        self.refresh();
        cx.notify();
    }

    /// The link under the pointer, from the row as drawn.
    fn url_under(&self, p: Pointer) -> Option<UrlMatch> {
        let line = self.cache.rows().get(usize::from(p.row))?;
        let cols = usize::from(self.model.size().0);
        let mut cells: Vec<String> = vec![" ".to_owned(); cols];
        for run in &line.cells {
            for (at, cell) in run.cells() {
                let at = usize::from(at);
                if let Some(slot) = cells.get_mut(at) {
                    cell.clone_into(slot);
                }
                if run.width == 2
                    && let Some(slot) = cells.get_mut(at + 1)
                {
                    slot.clear();
                }
            }
        }
        url_at(&cells as &RowCells, p.col)
    }

    fn pointer(&self, position: Point<Pixels>, modifiers: Modifiers) -> Pointer {
        let (cols, rows) = self.model.size();
        let x = f32::from(position.x - self.origin.x).max(0.);
        let y = f32::from(position.y - self.origin.y).max(0.);
        let col = (x / f32::from(self.cell.0)).floor() as u16;
        let row = (y / f32::from(self.cell.1)).floor() as u16;
        Pointer {
            col: col.min(cols.saturating_sub(1)),
            row: row.min(rows.saturating_sub(1)),
            px: (x, y),
            mods: Mods {
                shift: modifiers.shift,
                alt: modifiers.alt,
                ctrl: modifiers.control,
            },
            cmd: modifiers.platform,
        }
    }

    fn on_scroll(
        &mut self,
        event: &ScrollWheelEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let line_height = self.cell.1;
        let dy = event.delta.pixel_delta(line_height).y / line_height + self.scroll_rest;
        let rows = dy.trunc();
        self.scroll_rest = dy - rows;
        let p = self.pointer(event.position, event.modifiers);
        self.wheel(-(rows as isize), p, cx);
    }

    fn on_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus);
        if let Some(button) = mouse_button(event.button) {
            let p = self.pointer(event.position, event.modifiers);
            self.press(p, button, event.click_count, cx);
        }
    }

    fn on_up(&mut self, event: &MouseUpEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some(button) = mouse_button(event.button) {
            let p = self.pointer(event.position, event.modifiers);
            self.release(p, button, cx);
        }
    }

    fn on_up_out(&mut self, event: &MouseUpEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some(button) = mouse_button(event.button) {
            let p = self.pointer(event.position, event.modifiers);
            self.release_outside(p, button, cx);
        }
    }

    fn on_move(&mut self, event: &MouseMoveEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let p = self.pointer(event.position, event.modifiers);
        self.motion(p, event.pressed_button.and_then(mouse_button), cx);
    }
}

fn mouse_button(button: MouseButton) -> Option<MouseBtn> {
    match button {
        MouseButton::Left => Some(MouseBtn::Left),
        MouseButton::Middle => Some(MouseBtn::Middle),
        MouseButton::Right => Some(MouseBtn::Right),
        MouseButton::Navigate(_) => None,
    }
}

impl TerminalView {
    /// The copy-mode chip and the search field, in the pane's top right.
    fn overlay(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        if self.copy.is_none() && self.search.is_none() {
            return None;
        }
        let a = crate::element::appearance(cx);
        let rgb = |c: crate::Rgb, alpha: f32| {
            let mut h = crate::element::hsla(c);
            h.a = alpha;
            h
        };
        let panel = || {
            div()
                .px(px(8.))
                .py(px(3.))
                .rounded(px(8.))
                .bg(rgb(a.background, 0.94))
                .border_1()
                .border_color(rgb(a.foreground, 0.12))
                .text_size(px(11.))
                .text_color(rgb(a.foreground, 0.9))
        };
        let mut row = div()
            .absolute()
            .top(px(8.))
            .right(px(8.))
            .flex()
            .flex_row()
            .gap(px(6.));
        if let Some(field) = &self.search {
            let label = if field.query.is_empty() {
                "Search".to_owned()
            } else {
                field.query.clone()
            };
            let mut text = rgb(a.foreground, 0.9);
            if field.query.is_empty() {
                text.a = 0.45;
            }
            row = row.child(
                panel()
                    .min_w(px(160.))
                    .flex()
                    .flex_row()
                    .gap(px(6.))
                    .child(div().text_color(text).child(label))
                    .child(div().w(px(1.)).h(px(12.)).bg(rgb(a.palette[4], 1.))),
            );
        }
        if let Some(lines) = self.copy_new_lines() {
            let label = match lines {
                0 => "COPY".to_owned(),
                1 => "COPY · 1 new line".to_owned(),
                n => format!("COPY · {n} new lines"),
            };
            row = row.child(panel().text_color(rgb(a.palette[4], 1.)).child(label));
        }
        Some(row)
    }
}

/// Everything ready in `output`, up to [`BATCH_BUDGET`]; true when the output has ended.
fn take_batch(
    first: Vec<u8>,
    output: &mut mpsc::UnboundedReceiver<Vec<u8>>,
) -> (Vec<Vec<u8>>, bool) {
    let mut total = first.len();
    let mut batch = vec![first];
    while total < BATCH_BUDGET {
        match output.try_recv() {
            Ok(chunk) => {
                total += chunk.len();
                batch.push(chunk);
            }
            Err(TryRecvError::Closed) => return (batch, true),
            Err(TryRecvError::Empty) => break,
        }
    }
    (batch, false)
}

/// Lets other work run between two output batches.
struct YieldNow(bool);

impl Future for YieldNow {
    type Output = ();
    fn poll(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<()> {
        if self.0 {
            return Poll::Ready(());
        }
        self.0 = true;
        cx.waker().wake_by_ref();
        Poll::Pending
    }
}

impl Focusable for TerminalView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (cell_w, line_h) = metrics(window, cx);
        self.cell = (cell_w, line_h);
        // The element paints the translucent default background; the div stays clear.
        let background = gpui::transparent_black();
        div()
            .size_full()
            .bg(background)
            .track_focus(&self.focus)
            .key_context("Terminal")
            .on_key_down(cx.listener(Self::key_down))
            .on_action(cx.listener(|view, _: &Copy, _, cx| view.copy(cx)))
            .on_action(cx.listener(|view, _: &Paste, _, cx| view.paste(cx)))
            .on_scroll_wheel(cx.listener(Self::on_scroll))
            .on_any_mouse_down(cx.listener(Self::on_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_up))
            .on_mouse_up(MouseButton::Middle, cx.listener(Self::on_up))
            .on_mouse_up(MouseButton::Right, cx.listener(Self::on_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_up_out))
            .on_mouse_up_out(MouseButton::Middle, cx.listener(Self::on_up_out))
            .on_mouse_up_out(MouseButton::Right, cx.listener(Self::on_up_out))
            .on_mouse_move(cx.listener(Self::on_move))
            .relative()
            .child(TerminalElement::new(cx.entity()))
            .children(self.overlay(cx))
    }
}
