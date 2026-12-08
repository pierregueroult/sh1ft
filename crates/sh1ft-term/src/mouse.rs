//! Mouse events for the program: what the view sees, encoded by libghostty-vt in the format and
//! tracking mode the program asked for.

use libghostty_vt::key;
use libghostty_vt::mouse::{self, EncoderSize};
use libghostty_vt::screen::Screen;
use libghostty_vt::terminal::Mode;

use crate::TerminalModel;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseAction {
    Press,
    Release,
    Motion,
}

/// Wheel up and down are buttons 4 and 5, pressed once per line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseBtn {
    Left,
    Middle,
    Right,
    WheelUp,
    WheelDown,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Mods {
    pub shift: bool,
    pub alt: bool,
    pub ctrl: bool,
}

/// One mouse event on the grid: its cell, and its position in pixels from the grid's origin.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MouseInput {
    pub action: MouseAction,
    pub button: Option<MouseBtn>,
    pub col: u16,
    pub row: u16,
    pub px: (f32, f32),
    pub mods: Mods,
}

/// The encoder and the event it reuses, made once per terminal.
pub(crate) struct MouseState {
    encoder: mouse::Encoder<'static>,
    event: mouse::Event<'static>,
    /// A button the program saw pressed: motion is a drag until it is released.
    pressed: Option<MouseBtn>,
}

impl MouseState {
    pub fn new() -> Result<MouseState, libghostty_vt::Error> {
        Ok(MouseState {
            encoder: mouse::Encoder::new()?,
            event: mouse::Event::new()?,
            pressed: None,
        })
    }
}

fn button(b: MouseBtn) -> mouse::Button {
    match b {
        MouseBtn::Left => mouse::Button::Left,
        MouseBtn::Middle => mouse::Button::Middle,
        MouseBtn::Right => mouse::Button::Right,
        MouseBtn::WheelUp => mouse::Button::Four,
        MouseBtn::WheelDown => mouse::Button::Five,
    }
}

impl TerminalModel {
    /// The program asked for mouse events.
    pub fn mouse_tracking(&self) -> bool {
        self.terminal.is_mouse_tracking().unwrap_or(false)
    }

    /// A button the program saw pressed and not yet released.
    pub fn mouse_pressed(&self) -> Option<MouseBtn> {
        self.mouse.pressed
    }

    /// The bytes for the program, None when it does not track the mouse (or not this event).
    /// Tracking turned off forgets a pressed button.
    pub fn encode_mouse(&mut self, ev: MouseInput) -> Option<Vec<u8>> {
        if !self.mouse_tracking() {
            self.mouse.pressed = None;
            return None;
        }
        let wheel = matches!(ev.button, Some(MouseBtn::WheelUp | MouseBtn::WheelDown));
        match ev.action {
            MouseAction::Press if !wheel => self.mouse.pressed = ev.button,
            MouseAction::Release if !wheel => self.mouse.pressed = None,
            _ => {}
        }
        let (cols, rows) = self.size();
        let (cell_w, cell_h) = self.cell;
        let mut mods = key::Mods::empty();
        mods.set(key::Mods::SHIFT, ev.mods.shift);
        mods.set(key::Mods::ALT, ev.mods.alt);
        mods.set(key::Mods::CTRL, ev.mods.ctrl);
        let pressed = self.mouse.pressed;
        let state = &mut self.mouse;
        state
            .event
            .set_action(match ev.action {
                MouseAction::Press => mouse::Action::Press,
                MouseAction::Release => mouse::Action::Release,
                MouseAction::Motion => mouse::Action::Motion,
            })
            .set_button(ev.button.or(pressed).map(button))
            .set_mods(mods)
            .set_position(mouse::Position {
                x: ev.px.0,
                y: ev.px.1,
            });
        state
            .encoder
            .set_options_from_terminal(&self.terminal)
            .set_size(EncoderSize {
                screen_width: u32::from(cols) * cell_w.max(1),
                screen_height: u32::from(rows) * cell_h.max(1),
                cell_width: cell_w.max(1),
                cell_height: cell_h.max(1),
                padding_top: 0,
                padding_bottom: 0,
                padding_right: 0,
                padding_left: 0,
            })
            .set_any_button_pressed(pressed.is_some())
            .set_track_last_cell(true);
        let mut out = Vec::new();
        state.encoder.encode_to_vec(&state.event, &mut out).ok()?;
        (!out.is_empty()).then_some(out)
    }

    /// The wheel on the alternate screen of a program that does not track the mouse: arrow keys,
    /// one per line, in the cursor key mode it set (alternate scroll, `?1007`, on by default).
    pub fn alt_scroll_keys(&mut self, lines: isize) -> Option<Vec<u8>> {
        let t = &self.terminal;
        let alternate = t.active_screen().ok() == Some(Screen::Alternate);
        if lines == 0 || !alternate || self.mouse_tracking() {
            return None;
        }
        if !t.mode(Mode::ALT_SCROLL).unwrap_or(true) {
            return None;
        }
        let application = t.mode(Mode::DECCKM).unwrap_or(false);
        let arrow: &[u8] = match (lines < 0, application) {
            (true, false) => b"\x1b[A",
            (true, true) => b"\x1bOA",
            (false, false) => b"\x1b[B",
            (false, true) => b"\x1bOB",
        };
        Some(arrow.repeat(lines.unsigned_abs()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model() -> TerminalModel {
        let mut m = TerminalModel::new(80, 24, 100).unwrap();
        m.resize(80, 24, 8, 16).unwrap();
        m
    }

    fn at(action: MouseAction, button: Option<MouseBtn>, col: u16, row: u16) -> MouseInput {
        MouseInput {
            action,
            button,
            col,
            row,
            px: (f32::from(col) * 8. + 4., f32::from(row) * 16. + 8.),
            mods: Mods::default(),
        }
    }

    #[test]
    fn click_encodes_sgr_when_the_program_asks() {
        let mut m = model();
        m.feed(b"\x1b[?1000h\x1b[?1006h");
        assert!(m.mouse_tracking());
        let press = m.encode_mouse(at(MouseAction::Press, Some(MouseBtn::Left), 4, 2));
        assert_eq!(press.as_deref(), Some(&b"\x1b[<0;5;3M"[..]));
        let release = m.encode_mouse(at(MouseAction::Release, Some(MouseBtn::Left), 4, 2));
        assert_eq!(release.as_deref(), Some(&b"\x1b[<0;5;3m"[..]));
    }

    #[test]
    fn no_tracking_no_bytes() {
        let mut m = model();
        assert!(!m.mouse_tracking());
        assert_eq!(
            m.encode_mouse(at(MouseAction::Press, Some(MouseBtn::Left), 1, 1)),
            None
        );
        assert_eq!(m.mouse_pressed(), None);
    }

    /// Review Focus 4: the program stops tracking in the middle of a drag.
    #[test]
    fn tracking_turned_off_mid_drag_releases_local_state() {
        let mut m = model();
        m.feed(b"\x1b[?1002h\x1b[?1006h");
        assert!(
            m.encode_mouse(at(MouseAction::Press, Some(MouseBtn::Left), 1, 1))
                .is_some()
        );
        assert_eq!(m.mouse_pressed(), Some(MouseBtn::Left));
        assert!(
            m.encode_mouse(at(MouseAction::Motion, None, 3, 1))
                .is_some(),
            "a drag reports motion"
        );
        m.feed(b"\x1b[?1002l");
        assert_eq!(m.encode_mouse(at(MouseAction::Motion, None, 5, 1)), None);
        assert_eq!(
            m.encode_mouse(at(MouseAction::Release, Some(MouseBtn::Left), 5, 1)),
            None
        );
        assert_eq!(m.mouse_pressed(), None);
    }

    #[test]
    fn plain_motion_is_reported_only_in_any_event_mode() {
        let mut m = model();
        m.feed(b"\x1b[?1000h\x1b[?1006h");
        assert_eq!(m.encode_mouse(at(MouseAction::Motion, None, 3, 3)), None);
        m.feed(b"\x1b[?1003h");
        assert!(
            m.encode_mouse(at(MouseAction::Motion, None, 4, 3))
                .is_some()
        );
    }
}
