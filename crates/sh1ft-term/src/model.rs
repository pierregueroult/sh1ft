//! One terminal's screen state: libghostty-vt fed with the program's output.

use std::cell::RefCell;
use std::rc::Rc;

use libghostty_vt::render::{CellIterator, RenderState, RowIterator};
use libghostty_vt::style::{Palette, RgbColor};
use libghostty_vt::terminal::{ClipboardWriteError, CursorStyle, Mode, Options, ScrollViewport};
use libghostty_vt::{Error, Terminal};

use crate::mouse::MouseState;
use crate::{Appearance, CursorShape, Rgb};

/// Prefix of the reply libghostty-vt writes for a title report (`ESC ] l`).
const TITLE_REPORT: &[u8] = b"\x1b]l";

/// libghostty-vt limits the scrollback in bytes, as Ghostty's `scrollback-limit`: room for a line
/// of 256 cells at 8 bytes each, so wide terminals keep the lines asked for too.
const SCROLLBACK_LINE_BYTES: usize = 2048;

/// The most decoded text a program may put on the clipboard at once.
const CLIPBOARD_MAX: usize = 1 << 20;

/// Not `Send`: libghostty-vt objects stay on the thread that made them (the UI thread).
pub struct TerminalModel {
    pub(crate) terminal: Terminal<'static, 'static>,
    pub(crate) render: RenderState<'static>,
    pub(crate) rows: RowIterator<'static>,
    pub(crate) cells: CellIterator<'static>,
    replies: Rc<RefCell<Vec<u8>>>,
    clipboard: Rc<RefCell<Vec<String>>>,
    pub(crate) mouse: MouseState,
    /// Cell size in pixels from the last resize, for the mouse encoder.
    pub(crate) cell: (u32, u32),
}

impl TerminalModel {
    /// A terminal keeping `scrollback` lines of history.
    pub fn new(cols: u16, rows: u16, scrollback: usize) -> Result<TerminalModel, Error> {
        let mut terminal = Terminal::new(Options {
            cols,
            rows,
            max_scrollback: scrollback.saturating_mul(SCROLLBACK_LINE_BYTES),
        })?;
        let replies = Rc::new(RefCell::new(Vec::new()));
        let sink = Rc::clone(&replies);
        terminal.on_pty_write(move |_, data| {
            // The title report (CSI 21 t) echoes text any program can set back into the shell
            // as input: never send it, as Ghostty does by default (`title-report = false`).
            if !data.starts_with(TITLE_REPORT) {
                sink.borrow_mut().extend_from_slice(data);
            }
        })?;
        let clipboard = Rc::new(RefCell::new(Vec::new()));
        let writes = Rc::clone(&clipboard);
        terminal.on_clipboard_write(move |_, write| {
            // Reads (`?`) never get here: libghostty-vt drops them. Only the last write can
            // reach the clipboard, so a flood of them holds one.
            // An empty write clears the clipboard. Text that is not UTF-8 reaches here empty:
            // refuse it rather than clear.
            let mut contents = write.contents().peekable();
            let text = if contents.peek().is_none() {
                String::new()
            } else {
                match contents.find(|c| c.mime.starts_with("text/")) {
                    Some(c) if c.data.is_empty() => return Err(ClipboardWriteError::InvalidData),
                    Some(c) if c.data.len() <= CLIPBOARD_MAX => c.data.to_owned(),
                    _ => return Err(ClipboardWriteError::Denied),
                }
            };
            let mut writes = writes.borrow_mut();
            writes.clear();
            writes.push(text);
            Ok(())
        })?;
        Ok(TerminalModel {
            terminal,
            render: RenderState::new()?,
            rows: RowIterator::new()?,
            cells: CellIterator::new()?,
            replies,
            clipboard,
            mouse: MouseState::new()?,
            cell: (1, 1),
        })
    }

    /// Sets the default colors and cursor: what a program gets until it sets its own (OSC 4, 10,
    /// 11, 12, DECSCUSR), and what a reset returns to.
    pub fn apply(&mut self, a: &Appearance) {
        let color = |c: Rgb| RgbColor {
            r: c.r,
            g: c.g,
            b: c.b,
        };
        let mut palette = Palette([color(Rgb::default()); 256]);
        for (slot, c) in palette.0.iter_mut().zip(a.palette) {
            *slot = color(c);
        }
        let style = match a.cursor_style {
            CursorShape::Bar => CursorStyle::Bar,
            CursorShape::Underline => CursorStyle::Underline,
            CursorShape::Block | CursorShape::BlockHollow => CursorStyle::Block,
        };
        let t = &mut self.terminal;
        let _ = t.set_default_color_palette(Some(palette));
        let _ = t.set_default_fg_color(Some(color(a.foreground)));
        let _ = t.set_default_bg_color(Some(color(a.background)));
        let _ = t.set_default_cursor_color(a.cursor.map(color));
        let _ = t.set_default_cursor_style(Some(style));
        let _ = t.set_default_cursor_blink(Some(a.cursor_blink));
    }

    /// Feeds program output.
    pub fn feed(&mut self, bytes: &[u8]) {
        self.terminal.vt_write(bytes);
    }

    /// Text programs wrote to the clipboard (OSC 52), taken once.
    pub fn take_clipboard_writes(&mut self) -> Vec<String> {
        std::mem::take(&mut *self.clipboard.borrow_mut())
    }

    /// The program asked for bracketed paste (`?2004`).
    pub fn bracketed_paste(&self) -> bool {
        self.terminal.mode(Mode::BRACKETED_PASTE).unwrap_or(false)
    }

    /// Bytes the terminal wants written back to the program (query answers), taken once.
    pub fn take_replies(&mut self) -> Vec<u8> {
        std::mem::take(&mut *self.replies.borrow_mut())
    }

    pub fn resize(&mut self, cols: u16, rows: u16, cell_w: u32, cell_h: u32) -> Result<(), Error> {
        self.terminal.resize(cols, rows, cell_w, cell_h)?;
        self.cell = (cell_w, cell_h);
        Ok(())
    }

    /// Scrolls the view into history (negative is up).
    pub fn scroll(&mut self, delta_rows: isize) {
        self.terminal
            .scroll_viewport(ScrollViewport::Delta(delta_rows));
    }

    pub fn scroll_to_bottom(&mut self) {
        self.terminal.scroll_viewport(ScrollViewport::Bottom);
    }

    /// The title the program set (OSC 0/2), if any.
    pub fn title(&self) -> Option<String> {
        self.terminal
            .title()
            .ok()
            .filter(|t| !t.is_empty())
            .map(str::to_owned)
    }

    pub fn size(&self) -> (u16, u16) {
        (
            self.terminal.cols().unwrap_or(0),
            self.terminal.rows().unwrap_or(0),
        )
    }
}
