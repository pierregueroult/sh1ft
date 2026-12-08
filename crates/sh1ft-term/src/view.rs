//! A terminal in GPUI: drains program output in bounded batches, sends input back.

use std::future::Future;
use std::pin::Pin;
use std::task::{Context as TaskContext, Poll};

use futures::StreamExt;
use futures::channel::mpsc::{self, TryRecvError};
use gpui::{
    App, ClipboardItem, Context, EventEmitter, FocusHandle, Focusable, KeyDownEvent, Keystroke,
    MouseButton, MouseDownEvent, MouseMoveEvent, Pixels, Point, ScrollWheelEvent, Window, actions,
    div, prelude::*, px,
};

use crate::element::{TerminalElement, metrics};
use crate::{CursorInfo, KeyInput, RowCache, TerminalModel};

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
    /// The output ended: the program or the connection is gone.
    Closed,
}

/// A selection in viewport cells, `anchor` where the drag started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Selection {
    pub anchor: (u16, u16),
    pub head: (u16, u16),
}

impl Selection {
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
    pub(crate) selection: Option<Selection>,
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
    blinking: Option<gpui::Task<()>>,
}

impl EventEmitter<TerminalEvent> for TerminalView {}

impl TerminalView {
    pub fn new(io: TermIo, scrollback: usize, cx: &mut Context<Self>) -> TerminalView {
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
        self.selected_text(Selection {
            anchor: (0, 0),
            head: (u16::MAX, last as u16),
        })
    }

    fn ingest(&mut self, batch: &[Vec<u8>], cx: &mut Context<Self>) {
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
        (self.input)(TermInput::Consumed(total));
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
            self.selection = None;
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

    fn paste(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            let bytes = self.model.encode_paste(&text);
            if !bytes.is_empty() {
                self.type_bytes(bytes, cx);
            }
        }
    }

    fn copy(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = self
            .selection
            .map(|s| self.selected_text(s))
            .filter(|t| !t.is_empty())
        {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    /// The selected cells' text, rows joined by newlines, trailing blanks trimmed.
    pub(crate) fn selected_text(&self, selection: Selection) -> String {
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

    fn scroll(&mut self, event: &ScrollWheelEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let line_height = self.cell.1;
        let dy = event.delta.pixel_delta(line_height).y / line_height + self.scroll_rest;
        let rows = dy.trunc();
        self.scroll_rest = dy - rows;
        if rows != 0. {
            self.model.scroll(-(rows as isize));
            self.refresh();
            cx.notify();
        }
    }

    fn cell_at(&self, position: Point<Pixels>) -> (u16, u16) {
        let (cols, rows) = self.model.size();
        let x = ((position.x - self.origin.x) / self.cell.0).floor().max(0.) as u16;
        let y = ((position.y - self.origin.y) / self.cell.1).floor().max(0.) as u16;
        (x.min(cols.saturating_sub(1)), y.min(rows.saturating_sub(1)))
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus);
        let at = self.cell_at(event.position);
        self.selection = Some(Selection {
            anchor: at,
            head: at,
        });
        cx.notify();
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if event.pressed_button != Some(MouseButton::Left) {
            return;
        }
        let at = self.cell_at(event.position);
        if let Some(selection) = self.selection.as_mut()
            && selection.head != at
        {
            selection.head = at;
            cx.notify();
        }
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
            .on_scroll_wheel(cx.listener(Self::scroll))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_move(cx.listener(Self::mouse_move))
            .child(TerminalElement::new(cx.entity()))
    }
}
