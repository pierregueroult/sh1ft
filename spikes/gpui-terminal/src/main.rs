//! Throwaway spike for milestone step 3 and the full loop in a window: a
//! herdr-core terminal rendered with libghostty-vt in GPUI, with keyboard input,
//! window resize, and reattach to the same session on every launch.
//!
//! Usage: `gpui-terminal <core socket path> [terminal name]`. The core must run.

mod core;
mod keys;

use core::{CLOSE, CREDIT, Connection, DATA, Frame};
use gpui::{
    App, Application, Bounds, Context, FocusHandle, Hsla, KeyDownEvent, Pixels, SharedString, StyledText,
    TextRun, Window, WindowBounds, WindowOptions, div, font, prelude::*, px, rgb, size,
};
use libghostty_vt::render::{CellIterator, RenderState, RowIterator};
use libghostty_vt::style::RgbColor;
use libghostty_vt::{Terminal, TerminalOptions};
use std::sync::mpsc::TryRecvError;
use std::time::Duration;

const FONT_FAMILY: &str = "Menlo";
const FONT_SIZE: f32 = 13.0;
const LINE_HEIGHT: f32 = 17.0;
const PADDING: f32 = 8.0;

struct Line {
    text: SharedString,
    runs: Vec<TextRun>,
}

struct TerminalView {
    focus: FocusHandle,
    conn: Connection,
    channel: u32,
    term: Terminal<'static, 'static>,
    render_state: RenderState<'static>,
    rows_it: RowIterator<'static>,
    cells_it: CellIterator<'static>,
    cell_width: Pixels,
    closed: Option<String>,
}

impl TerminalView {
    fn new(conn: Connection, channel: u32, early: Vec<Frame>, cols: u16, rows: u16, cx: &mut Context<Self>) -> Self {
        let term = Terminal::new(TerminalOptions { cols, rows, max_scrollback: 10_000 }).expect("terminal");
        let mut view = TerminalView {
            focus: cx.focus_handle(),
            conn,
            channel,
            term,
            render_state: RenderState::new().expect("render state"),
            rows_it: RowIterator::new().expect("row iterator"),
            cells_it: CellIterator::new().expect("cell iterator"),
            cell_width: px(8.0),
            closed: None,
        };
        for frame in early {
            view.apply(frame);
        }
        // Drain the stream on the UI thread: libghostty-vt types never leave it.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(8)).await;
                let alive = this.update(cx, |view, cx| {
                    if view.drain() {
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
        view
    }

    fn apply(&mut self, (ch, kind, payload): Frame) -> bool {
        if ch != self.channel {
            return false;
        }
        match kind {
            DATA => {
                self.term.vt_write(&payload);
                self.conn.send(self.channel, CREDIT, &(payload.len() as u32).to_le_bytes());
                true
            }
            CLOSE => {
                self.closed = Some(String::from_utf8_lossy(&payload).into_owned());
                true
            }
            _ => false,
        }
    }

    fn drain(&mut self) -> bool {
        let mut changed = false;
        loop {
            match self.conn.frames.try_recv() {
                Ok(frame) => changed |= self.apply(frame),
                Err(TryRecvError::Empty) => return changed,
                Err(TryRecvError::Disconnected) => {
                    if self.closed.is_none() {
                        self.closed = Some("lost the core".into());
                        changed = true;
                    }
                    return changed;
                }
            }
        }
    }

    /// Fits the grid to the window; tells the core when the size changes.
    fn fit(&mut self, window: &mut Window) {
        let text = window.text_system();
        let font_id = text.resolve_font(&font(FONT_FAMILY));
        if let Ok(advance) = text.advance(font_id, px(FONT_SIZE), 'm') {
            self.cell_width = advance.width;
        }
        let viewport = window.viewport_size();
        let cols = ((viewport.width - px(PADDING * 2.0)) / self.cell_width).floor().max(2.0) as u16;
        let rows = ((viewport.height - px(PADDING * 2.0)) / px(LINE_HEIGHT)).floor().max(2.0) as u16;
        let (cur_cols, cur_rows) = (self.term.cols().unwrap_or(0), self.term.rows().unwrap_or(0));
        if (cols, rows) != (cur_cols, cur_rows) {
            let (w, h) = (f32::from(self.cell_width) as u32, LINE_HEIGHT as u32);
            if self.term.resize(cols, rows, w, h).is_ok() {
                self.conn.resize(self.channel, cols, rows);
            }
        }
    }

    /// Snapshot the screen into one styled text line per row.
    fn lines(&mut self) -> (Vec<Line>, Option<(u16, u16)>, Hsla) {
        let base = font(FONT_FAMILY);
        let Ok(snapshot) = self.render_state.update(&self.term) else {
            return (Vec::new(), None, hsla(RgbColor { r: 0, g: 0, b: 0 }));
        };
        let colors = snapshot.colors().expect("colors");
        let cursor = snapshot
            .cursor_visible()
            .unwrap_or(false)
            .then(|| snapshot.cursor_viewport().ok().flatten().map(|c| (c.x, c.y)))
            .flatten();
        let background = hsla(colors.background);
        let mut lines = Vec::new();
        let Ok(mut rows) = self.rows_it.update(&snapshot) else {
            return (lines, cursor, background);
        };
        let mut grapheme = String::new();
        while let Some(row) = rows.next() {
            let mut text = String::new();
            let mut runs: Vec<TextRun> = Vec::new();
            if let Ok(mut cells) = self.cells_it.update(row) {
                while let Some(cell) = cells.next() {
                    grapheme.clear();
                    if cell.graphemes_len().unwrap_or(0) == 0 {
                        grapheme.push(' ');
                    } else if cell.graphemes_utf8(&mut grapheme).is_err() {
                        grapheme.push(' ');
                    }
                    let mut fg = cell.fg_color().ok().flatten().unwrap_or(colors.foreground);
                    let mut bg = cell.bg_color().ok().flatten();
                    let mut cell_font = base.clone();
                    if cell.has_styling().unwrap_or(false)
                        && let Ok(style) = cell.style()
                    {
                        if style.inverse {
                            let swapped = bg.unwrap_or(colors.background);
                            bg = Some(fg);
                            fg = swapped;
                        }
                        if style.bold {
                            cell_font = cell_font.bold();
                        }
                        if style.italic {
                            cell_font = cell_font.italic();
                        }
                    }
                    let run = TextRun {
                        len: grapheme.len(),
                        font: cell_font,
                        color: hsla(fg),
                        background_color: bg.map(hsla),
                        underline: None,
                        strikethrough: None,
                    };
                    text.push_str(&grapheme);
                    match runs.last_mut() {
                        Some(last)
                            if last.font == run.font
                                && last.color == run.color
                                && last.background_color == run.background_color =>
                        {
                            last.len += run.len
                        }
                        _ => runs.push(run),
                    }
                }
            }
            lines.push(Line { text: text.into(), runs });
        }
        (lines, cursor, background)
    }

    fn on_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(bytes) = keys::encode(&event.keystroke) {
            self.conn.send(self.channel, DATA, &bytes);
            cx.stop_propagation();
        }
    }
}

fn hsla(c: RgbColor) -> Hsla {
    rgb(((c.r as u32) << 16) | ((c.g as u32) << 8) | c.b as u32).into()
}

impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.fit(window);
        let (lines, cursor, background) = self.lines();
        let line_height = px(LINE_HEIGHT);
        let cursor = cursor.map(|(x, y)| {
            div()
                .absolute()
                .left(px(PADDING) + self.cell_width * x as f32)
                .top(px(PADDING) + line_height * y as f32)
                .w(self.cell_width)
                .h(line_height)
                .bg(gpui::white().opacity(0.5))
        });
        div()
            .relative()
            .size_full()
            .p(px(PADDING))
            .bg(background)
            .font(font(FONT_FAMILY))
            .text_size(px(FONT_SIZE))
            .line_height(line_height)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .children(
                lines
                    .into_iter()
                    .map(|line| div().h(line_height).whitespace_nowrap().child(StyledText::new(line.text).with_runs(line.runs))),
            )
            .children(cursor)
            .children(self.closed.as_ref().map(|reason| {
                div().absolute().bottom_2().right_2().text_color(gpui::red()).child(format!("[stream closed: {reason}]"))
            }))
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let socket = args.next().expect("usage: gpui-terminal <core socket path> [terminal name]");
    let name = args.next().unwrap_or_else(|| "sh1ft-gpui".into());

    Application::new().run(move |cx: &mut App| {
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        let bounds = Bounds::centered(None, size(px(900.0), px(560.0)), cx);
        cx.open_window(
            WindowOptions { window_bounds: Some(WindowBounds::Windowed(bounds)), ..Default::default() },
            |window, cx| {
                let mut conn = Connection::open(&socket).expect("open core connection");
                let (cols, rows) = (100u16, 30u16);
                let (channel, early) = core::attach_or_start(&mut conn, &name, cols, rows).expect("attach");
                cx.new(|cx| {
                    let view = TerminalView::new(conn, channel, early, cols, rows, cx);
                    view.focus.focus(window);
                    view
                })
            },
        )
        .expect("open window");
        cx.activate(true);
    });
}
