//! The view's drain loop, through a channel, without a window.

use std::cell::RefCell;
use std::rc::Rc;

use futures::channel::mpsc;
use gpui::{AppContext as _, TestAppContext};

use crate::view::{CellSpan, Pointer};
use crate::{
    Mods, MouseBtn, PasteOutcome, TermInput, TermIo, TerminalEvent, TerminalView, ViewOptions,
};

struct Harness {
    output: mpsc::UnboundedSender<Vec<u8>>,
    inputs: Rc<RefCell<Vec<TermInput>>>,
    notifies: Rc<RefCell<usize>>,
    view: gpui::Entity<TerminalView>,
}

fn harness(cx: &mut TestAppContext, chunks: impl IntoIterator<Item = Vec<u8>>) -> Harness {
    harness_with(cx, chunks, ViewOptions::default())
}

fn harness_with(
    cx: &mut TestAppContext,
    chunks: impl IntoIterator<Item = Vec<u8>>,
    options: ViewOptions,
) -> Harness {
    harness_full(cx, chunks, options, 100)
}

fn harness_full(
    cx: &mut TestAppContext,
    chunks: impl IntoIterator<Item = Vec<u8>>,
    options: ViewOptions,
    scrollback: usize,
) -> Harness {
    let (tx, rx) = mpsc::unbounded();
    for chunk in chunks {
        tx.unbounded_send(chunk).unwrap();
    }
    let inputs = Rc::new(RefCell::new(Vec::new()));
    let sink = Rc::clone(&inputs);
    let io = TermIo {
        output: rx,
        input: Box::new(move |input| sink.borrow_mut().push(input)),
    };
    let view = cx.new(|cx| TerminalView::new(io, scrollback, options, cx));
    let notifies = Rc::new(RefCell::new(0));
    let count = Rc::clone(&notifies);
    cx.update(|cx| {
        cx.observe(&view, move |_, _| *count.borrow_mut() += 1)
            .detach()
    });
    Harness {
        output: tx,
        inputs,
        notifies,
        view,
    }
}

fn consumed(inputs: &[TermInput]) -> Vec<usize> {
    inputs
        .iter()
        .filter_map(|i| {
            if let TermInput::Consumed(n) = i {
                Some(*n)
            } else {
                None
            }
        })
        .collect()
}

#[gpui::test]
fn drained_batch_notifies_once(cx: &mut TestAppContext) {
    let h = harness(cx, (0..50).map(|_| vec![b'a'; 1024]));
    cx.run_until_parked();
    assert_eq!(*h.notifies.borrow(), 1);
    assert_eq!(consumed(&h.inputs.borrow()), [51_200]);
}

#[gpui::test]
fn flood_is_cut_into_budgeted_batches(cx: &mut TestAppContext) {
    let h = harness(cx, (0..40).map(|_| vec![b'x'; 64 * 1024]));
    cx.run_until_parked();
    let batches = consumed(&h.inputs.borrow());
    assert!(batches.iter().all(|&n| n <= 256 * 1024), "{batches:?}");
    assert_eq!(batches.iter().sum::<usize>(), 2_621_440);
    assert_eq!(*h.notifies.borrow(), batches.len());
    assert_eq!(batches.len(), 10);
}

#[gpui::test]
fn replies_go_back_as_automatic(cx: &mut TestAppContext) {
    let h = harness(cx, [b"\x1b[c".to_vec()]);
    cx.run_until_parked();
    let inputs = h.inputs.borrow();
    let reply = inputs.iter().find_map(|i| {
        if let TermInput::Automatic(b) = i {
            Some(b.clone())
        } else {
            None
        }
    });
    assert!(
        reply.is_some_and(|b| b.starts_with(b"\x1b[?")),
        "{inputs:?}"
    );
}

#[gpui::test]
fn resize_emitted_once_per_size(cx: &mut TestAppContext) {
    let h = harness(cx, []);
    h.view.update(cx, |v, cx| {
        v.set_grid(80, 24, 8, 17, cx);
        v.set_grid(80, 24, 8, 17, cx);
        v.set_grid(100, 30, 8, 17, cx);
    });
    let resizes: Vec<_> = h
        .inputs
        .borrow()
        .iter()
        .filter(|i| matches!(i, TermInput::Resize { .. }))
        .cloned()
        .collect();
    assert_eq!(
        resizes,
        [
            TermInput::Resize { cols: 80, rows: 24 },
            TermInput::Resize {
                cols: 100,
                rows: 30
            }
        ]
    );
}

#[gpui::test]
fn closed_output_emits_closed(cx: &mut TestAppContext) {
    let h = harness(cx, [b"bye".to_vec()]);
    let closed = Rc::new(RefCell::new(false));
    let flag = Rc::clone(&closed);
    cx.update(|cx| {
        cx.subscribe(&h.view, move |_, event, _| {
            if *event == crate::TerminalEvent::Closed {
                *flag.borrow_mut() = true;
            }
        })
        .detach()
    });
    drop(h.output);
    cx.run_until_parked();
    assert!(*closed.borrow());
}

#[gpui::test]
fn selection_copies_the_cells_text(cx: &mut TestAppContext) {
    let h = harness(cx, [b"hello world\r\n\xe6\x97\xa5x  y".to_vec()]);
    cx.run_until_parked();
    let text = |anchor, head| {
        h.view
            .read_with(cx, |v, _| v.span_text(CellSpan { anchor, head }))
    };
    assert_eq!(text((0, 0), (4, 0)), "hello");
    assert_eq!(text((10, 0), (6, 0)), "world", "dragged backwards");
    assert_eq!(text((6, 0), (2, 1)), "world\n日x");
    assert_eq!(text((0, 1), (10, 1)), "日x  y");
}

/// A cell may hold several code points (a combining accent): selection counts cells, not chars.
#[gpui::test]
fn selection_counts_cells_not_chars(cx: &mut TestAppContext) {
    let h = harness(cx, ["cafe\u{301} ok".as_bytes().to_vec()]);
    cx.run_until_parked();
    let text = |anchor, head| {
        h.view
            .read_with(cx, |v, _| v.span_text(CellSpan { anchor, head }))
    };
    assert_eq!(text((0, 0), (3, 0)), "cafe\u{301}");
    assert_eq!(text((5, 0), (6, 0)), "ok");
}

#[gpui::test]
fn screen_text_shows_output(cx: &mut TestAppContext) {
    let h = harness(cx, [b"first\r\nsecond line".to_vec()]);
    cx.run_until_parked();
    let text = h.view.read_with(cx, |v, _| v.screen_text());
    assert!(text.starts_with("first\nsecond line"), "{text:?}");
}

fn themed(bg: crate::Rgb, fg: crate::Rgb) -> crate::Appearance {
    let mut palette = crate::Appearance::default().palette;
    palette[1] = crate::Rgb {
        r: 0xaa,
        g: 0x11,
        b: 0x22,
    };
    crate::Appearance {
        background: bg,
        foreground: fg,
        palette,
        ..crate::Appearance::default()
    }
}

#[gpui::test]
fn default_colors_come_from_appearance(cx: &mut TestAppContext) {
    let bg = crate::Rgb {
        r: 0x11,
        g: 0x22,
        b: 0x33,
    };
    let fg = crate::Rgb {
        r: 0xee,
        g: 0xdd,
        b: 0xcc,
    };
    cx.update(|cx| cx.set_global(themed(bg, fg)));
    let h = harness(cx, [b"plain".to_vec()]);
    cx.run_until_parked();
    h.view.read_with(cx, |v, _| {
        assert_eq!(v.cache.background, bg);
        assert_eq!(v.cache.rows()[0].cells[0].fg, fg);
    });
}

#[gpui::test]
fn palette_index_uses_the_theme(cx: &mut TestAppContext) {
    let bg = crate::Rgb { r: 0, g: 0, b: 0 };
    cx.update(|cx| cx.set_global(themed(bg, bg)));
    let h = harness(cx, [b"\x1b[31mred".to_vec()]);
    cx.run_until_parked();
    h.view.read_with(cx, |v, _| {
        assert_eq!(
            v.cache.rows()[0].cells[0].fg,
            crate::Rgb {
                r: 0xaa,
                g: 0x11,
                b: 0x22
            }
        );
    });
}

#[gpui::test]
fn a_new_appearance_reaches_open_views(cx: &mut TestAppContext) {
    let first = crate::Rgb { r: 1, g: 1, b: 1 };
    let second = crate::Rgb { r: 2, g: 2, b: 2 };
    cx.update(|cx| cx.set_global(themed(first, first)));
    let h = harness(cx, [b"x".to_vec()]);
    cx.run_until_parked();
    cx.update(|cx| cx.set_global(themed(second, second)));
    cx.run_until_parked();
    h.view
        .read_with(cx, |v, _| assert_eq!(v.cache.background, second));
}

#[test]
fn grid_accounts_for_padding_and_line_height() {
    use gpui::{px, size};
    let grid = crate::element::grid_in(size(px(800.), px(600.)), (px(8.), px(20.)), (10., 8.));
    assert_eq!(grid, ((800 - 20) / 8, (600 - 16) / 20));
}

#[gpui::test]
fn cursor_style_comes_from_appearance(cx: &mut TestAppContext) {
    cx.update(|cx| {
        cx.set_global(crate::Appearance {
            cursor_style: crate::CursorShape::Bar,
            ..crate::Appearance::default()
        })
    });
    let h = harness(cx, [b"$ ".to_vec()]);
    cx.run_until_parked();
    let shape = h.view.read_with(cx, |v, _| v.cursor.map(|c| c.shape));
    assert_eq!(shape, Some(crate::CursorShape::Bar));
    // A program's own style still wins (vim's block in normal mode).
    h.output.unbounded_send(b"\x1b[2 q".to_vec()).unwrap();
    cx.run_until_parked();
    let shape = h.view.read_with(cx, |v, _| v.cursor.map(|c| c.shape));
    assert_eq!(shape, Some(crate::CursorShape::Block));
}

/// The bytes typed or sent to the program, in order.
fn typed(inputs: &[TermInput]) -> Vec<u8> {
    inputs
        .iter()
        .filter_map(|i| match i {
            TermInput::Data(bytes) => Some(bytes.as_slice()),
            _ => None,
        })
        .flatten()
        .copied()
        .collect()
}

fn at(col: u16, row: u16) -> Pointer {
    Pointer {
        col,
        row,
        px: (f32::from(col) * 8. + 4., f32::from(row) * 16. + 8.),
        mods: Mods::default(),
        cmd: false,
    }
}

fn shifted(mut p: Pointer) -> Pointer {
    p.mods.shift = true;
    p
}

/// A left drag from `from` to `to`, released there.
fn drag(h: &Harness, cx: &mut TestAppContext, from: Pointer, to: Pointer) {
    h.view.update(cx, |v, cx| {
        v.press(from, MouseBtn::Left, 1, cx);
        v.motion(to, Some(MouseBtn::Left), cx);
        v.release(to, MouseBtn::Left, cx);
    });
}

fn selected(h: &Harness, cx: &mut TestAppContext) -> Option<String> {
    h.view.read_with(cx, |v, _| v.selected_text())
}

#[gpui::test]
fn wheel_on_alt_screen_sends_arrows(cx: &mut TestAppContext) {
    let h = harness(cx, [b"\x1b[?1049h".to_vec()]);
    cx.run_until_parked();
    h.view.update(cx, |v, cx| v.wheel(3, at(0, 0), cx));
    assert_eq!(typed(&h.inputs.borrow()), b"\x1b[B\x1b[B\x1b[B");
    h.inputs.borrow_mut().clear();
    h.output.unbounded_send(b"\x1b[?1h".to_vec()).unwrap();
    cx.run_until_parked();
    h.view.update(cx, |v, cx| v.wheel(3, at(0, 0), cx));
    assert_eq!(typed(&h.inputs.borrow()), b"\x1bOB\x1bOB\x1bOB");
    h.inputs.borrow_mut().clear();
    h.view.update(cx, |v, cx| v.wheel(-1, at(0, 0), cx));
    assert_eq!(typed(&h.inputs.borrow()), b"\x1bOA");
}

/// Review Focus 4: a program that tracks the mouse gets the wheel; the view does not scroll.
#[gpui::test]
fn wheel_with_tracking_goes_to_the_program_not_the_scrollback(cx: &mut TestAppContext) {
    let lines: Vec<u8> = (0..60)
        .flat_map(|i| format!("line {i}\r\n").into_bytes())
        .collect();
    let h = harness(cx, [lines, b"\x1b[?1000h\x1b[?1006h".to_vec()]);
    cx.run_until_parked();
    let before = h.view.read_with(cx, |v, _| v.screen_text());
    h.view.update(cx, |v, cx| v.wheel(-2, at(4, 2), cx));
    assert_eq!(typed(&h.inputs.borrow()), b"\x1b[<64;5;3M\x1b[<64;5;3M");
    assert_eq!(h.view.read_with(cx, |v, _| v.screen_text()), before);
}

#[gpui::test]
fn plain_wheel_scrolls_the_history(cx: &mut TestAppContext) {
    let lines: Vec<u8> = (0..60)
        .flat_map(|i| format!("line {i}\r\n").into_bytes())
        .collect();
    let h = harness(cx, [lines]);
    cx.run_until_parked();
    h.view.update(cx, |v, cx| v.wheel(-10, at(0, 0), cx));
    assert!(typed(&h.inputs.borrow()).is_empty());
    let text = h.view.read_with(cx, |v, _| v.screen_text());
    assert!(text.starts_with("line 27\n"), "{text}");
}

#[gpui::test]
fn click_reaches_a_tracking_program(cx: &mut TestAppContext) {
    let h = harness(cx, [b"\x1b[?1000h\x1b[?1006h".to_vec()]);
    cx.run_until_parked();
    h.view.update(cx, |v, cx| {
        v.press(at(4, 2), MouseBtn::Left, 1, cx);
        v.release(at(4, 2), MouseBtn::Left, cx);
    });
    assert_eq!(typed(&h.inputs.borrow()), b"\x1b[<0;5;3M\x1b[<0;5;3m");
    assert_eq!(selected(&h, cx), None);
}

#[gpui::test]
fn double_click_selects_a_word_and_triple_a_line(cx: &mut TestAppContext) {
    let h = harness(cx, [b"echo hello-world (foo)".to_vec()]);
    cx.run_until_parked();
    h.view.update(cx, |v, cx| {
        v.press(at(8, 0), MouseBtn::Left, 2, cx);
        v.release(at(8, 0), MouseBtn::Left, cx);
    });
    assert_eq!(selected(&h, cx).as_deref(), Some("hello-world"));
    h.view.update(cx, |v, cx| {
        v.press(at(8, 0), MouseBtn::Left, 3, cx);
        v.release(at(8, 0), MouseBtn::Left, cx);
    });
    assert_eq!(selected(&h, cx).as_deref(), Some("echo hello-world (foo)"));
}

#[gpui::test]
fn a_plain_click_selects_nothing(cx: &mut TestAppContext) {
    let h = harness(cx, [b"text".to_vec()]);
    cx.run_until_parked();
    drag(&h, cx, at(1, 0), at(1, 0));
    assert_eq!(selected(&h, cx), None);
}

#[gpui::test]
fn selection_follows_text_when_output_scrolls(cx: &mut TestAppContext) {
    let h = harness(cx, [b"a\r\nb\r\nmarker\r\n".to_vec()]);
    cx.run_until_parked();
    drag(&h, cx, at(0, 2), at(5, 2));
    assert_eq!(selected(&h, cx).as_deref(), Some("marker"));
    let more: Vec<u8> = (0..30)
        .flat_map(|i| format!("new {i}\r\n").into_bytes())
        .collect();
    h.output.unbounded_send(more).unwrap();
    cx.run_until_parked();
    assert_eq!(selected(&h, cx).as_deref(), Some("marker"));
}

#[gpui::test]
fn selection_is_cut_when_its_text_leaves_the_scrollback(cx: &mut TestAppContext) {
    let h = harness(cx, [b"marker\r\n".to_vec()]);
    cx.run_until_parked();
    drag(&h, cx, at(0, 0), at(5, 0));
    assert_eq!(selected(&h, cx).as_deref(), Some("marker"));
    let flood: Vec<u8> = (0..20_000)
        .flat_map(|i| format!("flood {i}\r\n").into_bytes())
        .collect();
    h.output.unbounded_send(flood).unwrap();
    cx.run_until_parked();
    assert_eq!(selected(&h, cx), None);
}

#[gpui::test]
fn shift_forces_local_selection_under_tracking(cx: &mut TestAppContext) {
    let h = harness(cx, [b"\x1b[?1002h\x1b[?1006hword".to_vec()]);
    cx.run_until_parked();
    drag(&h, cx, shifted(at(0, 0)), shifted(at(3, 0)));
    assert!(typed(&h.inputs.borrow()).is_empty());
    assert_eq!(selected(&h, cx).as_deref(), Some("word"));
}

#[gpui::test]
fn copy_on_select_writes_the_clipboard(cx: &mut TestAppContext) {
    let options = ViewOptions {
        copy_on_select: true,
        ..ViewOptions::default()
    };
    let h = harness_with(cx, [b"copied text".to_vec()], options);
    cx.run_until_parked();
    drag(&h, cx, at(0, 0), at(5, 0));
    let clip = cx.read_from_clipboard().and_then(|c| c.text());
    assert_eq!(clip.as_deref(), Some("copied"));
}

#[gpui::test]
fn without_copy_on_select_the_clipboard_is_left_alone(cx: &mut TestAppContext) {
    let h = harness(cx, [b"copied text".to_vec()]);
    cx.run_until_parked();
    drag(&h, cx, at(0, 0), at(5, 0));
    assert_eq!(cx.read_from_clipboard(), None);
}

/// A click elsewhere in the window is not this program's: no release it never had a press for.
#[gpui::test]
fn a_release_outside_without_a_press_sends_nothing(cx: &mut TestAppContext) {
    let h = harness(cx, [b"\x1b[?1000h\x1b[?1006h".to_vec()]);
    cx.run_until_parked();
    h.view
        .update(cx, |v, cx| v.release_outside(at(0, 0), MouseBtn::Left, cx));
    assert!(typed(&h.inputs.borrow()).is_empty());
}

/// A right drag released outside the pane still releases the button for the program.
#[gpui::test]
fn a_right_drag_released_outside_reaches_the_program(cx: &mut TestAppContext) {
    let h = harness(cx, [b"\x1b[?1002h\x1b[?1006h".to_vec()]);
    cx.run_until_parked();
    h.view.update(cx, |v, cx| {
        v.press(at(2, 2), MouseBtn::Right, 1, cx);
        v.release_outside(at(79, 2), MouseBtn::Right, cx);
    });
    assert_eq!(typed(&h.inputs.borrow()), b"\x1b[<2;3;3M\x1b[<2;80;3m");
    assert_eq!(h.view.read_with(cx, |v, _| v.model.mouse_pressed()), None);
}

/// A selection made on the alternate screen is gone once the program leaves it.
#[gpui::test]
fn a_selection_does_not_cross_to_the_other_screen(cx: &mut TestAppContext) {
    let h = harness(cx, [b"primary\x1b[?1049h\x1b[Halternate".to_vec()]);
    cx.run_until_parked();
    drag(&h, cx, at(0, 0), at(8, 0));
    assert_eq!(selected(&h, cx).as_deref(), Some("alternate"));
    h.output.unbounded_send(b"\x1b[?1049l".to_vec()).unwrap();
    cx.run_until_parked();
    assert_eq!(selected(&h, cx), None);
}

#[gpui::test]
fn osc52_write_reaches_the_clipboard_when_allowed(cx: &mut TestAppContext) {
    let options = ViewOptions {
        clipboard_write: true,
        ..ViewOptions::default()
    };
    let _h = harness_with(cx, [b"\x1b]52;c;aGVsbG8=\x07".to_vec()], options);
    cx.run_until_parked();
    let clip = cx.read_from_clipboard().and_then(|c| c.text());
    assert_eq!(clip.as_deref(), Some("hello"));
}

#[gpui::test]
fn osc52_denied_by_config(cx: &mut TestAppContext) {
    let _h = harness(cx, [b"\x1b]52;c;aGVsbG8=\x07".to_vec()]);
    cx.run_until_parked();
    assert_eq!(cx.read_from_clipboard(), None);
}

fn guarded() -> ViewOptions {
    ViewOptions {
        paste_protection: true,
        ..ViewOptions::default()
    }
}

#[gpui::test]
fn multiline_paste_needs_confirmation_without_bracketed_paste(cx: &mut TestAppContext) {
    let h = harness_with(cx, Vec::<Vec<u8>>::new(), guarded());
    cx.run_until_parked();
    let asked = Rc::new(RefCell::new(Vec::new()));
    let sink = Rc::clone(&asked);
    cx.update(|cx| {
        cx.subscribe(&h.view, move |_, event, _| {
            if let TerminalEvent::ConfirmPaste(text) = event {
                sink.borrow_mut().push(text.clone());
            }
        })
        .detach()
    });
    let outcome = h.view.update(cx, |v, cx| v.paste_text("rm -rf x\nls", cx));
    assert_eq!(outcome, PasteOutcome::NeedsConfirm("rm -rf x\nls".into()));
    assert!(
        typed(&h.inputs.borrow()).is_empty(),
        "nothing sent before the answer"
    );
    assert_eq!(*asked.borrow(), ["rm -rf x\nls"]);
    h.view
        .update(cx, |v, cx| v.paste_confirmed("rm -rf x\nls", cx));
    assert_eq!(typed(&h.inputs.borrow()), b"rm -rf x\rls");
    // One line goes at once.
    h.inputs.borrow_mut().clear();
    let outcome = h.view.update(cx, |v, cx| v.paste_text("ls", cx));
    assert_eq!(outcome, PasteOutcome::Sent);
    assert_eq!(typed(&h.inputs.borrow()), b"ls");
}

#[gpui::test]
fn bracketed_paste_needs_no_confirmation(cx: &mut TestAppContext) {
    let h = harness_with(cx, [b"\x1b[?2004h".to_vec()], guarded());
    cx.run_until_parked();
    let outcome = h.view.update(cx, |v, cx| v.paste_text("a\nb", cx));
    assert_eq!(outcome, PasteOutcome::Sent);
    assert_eq!(typed(&h.inputs.borrow()), b"\x1b[200~a\nb\x1b[201~");
}

#[gpui::test]
fn without_protection_a_multiline_paste_goes_at_once(cx: &mut TestAppContext) {
    let h = harness(cx, Vec::<Vec<u8>>::new());
    cx.run_until_parked();
    let outcome = h.view.update(cx, |v, cx| v.paste_text("a\nb", cx));
    assert_eq!(outcome, PasteOutcome::Sent);
}

fn lines(range: std::ops::Range<usize>, name: &str) -> Vec<u8> {
    range
        .flat_map(|i| format!("{name} {i}\r\n").into_bytes())
        .collect()
}

/// Review Focus 5: copy mode keeps its place while the program floods the screen.
#[gpui::test]
fn copy_mode_holds_the_view_while_output_floods(cx: &mut TestAppContext) {
    let mut first = b"marker\r\n".to_vec();
    first.extend(lines(0..5, "early"));
    let h = harness_full(cx, [first], ViewOptions::default(), 10_000);
    cx.run_until_parked();
    h.view.update(cx, |v, cx| {
        v.enter_copy_mode(cx);
        v.copy_key("g", false, cx);
        v.copy_key("g", false, cx);
    });
    let cursor_text = |cx: &mut TestAppContext| {
        h.view.read_with(cx, |v, _| {
            v.copy_cursor().and_then(|p| v.model.text_row(p.row))
        })
    };
    assert_eq!(cursor_text(cx).as_deref(), Some("marker"));
    h.output.unbounded_send(lines(0..2_000, "flood")).unwrap();
    cx.run_until_parked();
    assert_eq!(cursor_text(cx).as_deref(), Some("marker"));
    let screen = h.view.read_with(cx, |v, _| v.screen_text());
    assert!(screen.starts_with("marker"), "the view holds: {screen}");
    assert_eq!(h.view.read_with(cx, |v, _| v.copy_new_lines()), Some(2_000));
    h.view.update(cx, |v, cx| v.copy_key("q", false, cx));
    let screen = h.view.read_with(cx, |v, _| v.screen_text());
    assert!(
        screen.contains("flood 1999"),
        "back at the bottom: {screen}"
    );
    assert_eq!(h.view.read_with(cx, |v, _| v.copy_cursor()), None);
}

/// Review Focus 5 past the scrollback: the cursor's text is pruned, copy mode keeps a cursor on
/// the oldest text left and the view stays off the live bottom.
#[gpui::test]
fn copy_mode_keeps_a_cursor_when_its_text_leaves_the_scrollback(cx: &mut TestAppContext) {
    let h = harness_full(cx, [lines(0..5, "early")], ViewOptions::default(), 100);
    cx.run_until_parked();
    h.view.update(cx, |v, cx| {
        v.enter_copy_mode(cx);
        v.copy_key("g", false, cx);
        v.copy_key("g", false, cx);
    });
    for batch in 0..20 {
        let start = batch * 2_000;
        h.output
            .unbounded_send(lines(start..start + 2_000, "flood"))
            .unwrap();
        cx.run_until_parked();
        let cursor = h.view.read_with(cx, |v, _| v.copy_cursor());
        assert!(cursor.is_some(), "a cursor after batch {batch}");
        let screen = h.view.read_with(cx, |v, _| v.screen_text());
        assert!(
            !screen.contains(&format!("flood {}", start + 1_999)),
            "the view does not follow output after batch {batch}"
        );
    }
    let (top, cursor) = h
        .view
        .read_with(cx, |v, _| (v.model.viewport_top(), v.copy_cursor()));
    assert_eq!(top, 0, "held at the oldest text");
    assert_eq!(cursor.map(|p| p.row), Some(0));
}

#[gpui::test]
fn copy_mode_yank_copies_and_leaves(cx: &mut TestAppContext) {
    let h = harness(cx, [b"hello world".to_vec()]);
    cx.run_until_parked();
    h.view.update(cx, |v, cx| {
        v.enter_copy_mode(cx);
        for key in ["0", "w", "v", "e", "y"] {
            v.copy_key(key, false, cx);
        }
    });
    let clip = cx.read_from_clipboard().and_then(|c| c.text());
    assert_eq!(clip.as_deref(), Some("world"));
    assert_eq!(h.view.read_with(cx, |v, _| v.copy_cursor()), None);
}

#[gpui::test]
fn search_highlights_and_moves_to_matches(cx: &mut TestAppContext) {
    let mut out = lines(0..10, "line");
    out.extend(b"a needle here\r\n");
    out.extend(lines(10..50, "line"));
    out.extend(b"needle again\r\n");
    out.extend(lines(50..55, "line"));
    let h = harness_full(cx, [out], ViewOptions::default(), 1_000);
    cx.run_until_parked();
    h.view.update(cx, |v, cx| {
        v.open_search(cx);
        v.search_input("needle", cx);
    });
    let current = |cx: &mut TestAppContext| {
        h.view.read_with(cx, |v, _| {
            v.current_match().and_then(|(p, _)| v.model.text_row(p.row))
        })
    };
    assert_eq!(
        current(cx).as_deref(),
        Some("needle again"),
        "the newest first"
    );
    let shown = h.view.read_with(cx, |v, _| v.visible_matches().len());
    assert_eq!(shown, 1, "one match on screen, highlighted");
    h.view.update(cx, |v, cx| v.search_key("enter", false, cx));
    assert_eq!(
        current(cx).as_deref(),
        Some("a needle here"),
        "enter goes to the older one"
    );
    let screen = h.view.read_with(cx, |v, _| v.screen_text());
    assert!(screen.contains("a needle here"), "scrolled to it: {screen}");
    h.view.update(cx, |v, cx| v.search_key("enter", true, cx));
    assert_eq!(
        current(cx).as_deref(),
        Some("needle again"),
        "shift-enter comes back"
    );
    h.view.update(cx, |v, cx| v.search_key("escape", false, cx));
    assert_eq!(h.view.read_with(cx, |v, _| v.current_match()), None);
    assert!(h.view.read_with(cx, |v, _| v.visible_matches().is_empty()));
}

/// Rows read for a search are kept until output changes them: new output is found.
#[gpui::test]
fn search_sees_output_that_arrives_after_it_opened(cx: &mut TestAppContext) {
    let h = harness(cx, [b"early\r\n".to_vec()]);
    cx.run_until_parked();
    h.view.update(cx, |v, cx| {
        v.open_search(cx);
        v.search_input("late", cx);
    });
    assert_eq!(h.view.read_with(cx, |v, _| v.current_match()), None);
    h.output
        .unbounded_send(b"late arrival\r\n".to_vec())
        .unwrap();
    cx.run_until_parked();
    h.view.update(cx, |v, cx| v.search_key("enter", false, cx));
    assert!(h.view.read_with(cx, |v, _| v.current_match()).is_some());
}

/// A wide character takes two cells: copy mode moves, paints and copies by cell.
#[gpui::test]
fn copy_mode_counts_a_wide_character_as_two_cells(cx: &mut TestAppContext) {
    let h = harness(cx, ["✅ done".as_bytes().to_vec()]);
    cx.run_until_parked();
    h.view.update(cx, |v, cx| {
        v.enter_copy_mode(cx);
        for key in ["0", "w"] {
            v.copy_key(key, false, cx);
        }
    });
    let cursor = h.view.read_with(cx, |v, _| v.copy_cursor()).unwrap();
    assert_eq!(cursor.col, 3, "on the d, after the emoji's two cells");
    h.view.update(cx, |v, cx| {
        for key in ["v", "e"] {
            v.copy_key(key, false, cx);
        }
    });
    let span = h.view.read_with(cx, |v, _| v.visible_selection()).unwrap();
    assert_eq!((span.anchor.0, span.head.0), (3, 6), "done is painted");
    h.view.update(cx, |v, cx| v.copy_key("y", false, cx));
    let clip = cx.read_from_clipboard().and_then(|c| c.text());
    assert_eq!(clip.as_deref(), Some("done"));
}

#[gpui::test]
fn search_highlights_a_match_after_wide_characters_in_its_cells(cx: &mut TestAppContext) {
    let h = harness(cx, ["→ 日本語 error".as_bytes().to_vec()]);
    cx.run_until_parked();
    h.view.update(cx, |v, cx| {
        v.open_search(cx);
        v.search_input("error", cx);
    });
    let (start, end) = h.view.read_with(cx, |v, _| v.current_match()).unwrap();
    assert_eq!((start.col, end.col), (9, 13));
}

/// A paste while the search field is open fills the field, never the program.
#[gpui::test]
fn a_paste_goes_into_the_open_search_field(cx: &mut TestAppContext) {
    let h = harness(cx, [b"a needle".to_vec()]);
    cx.run_until_parked();
    h.view.update(cx, |v, cx| {
        v.open_search(cx);
        v.paste_text("needle\nrest", cx);
    });
    assert_eq!(
        h.view
            .read_with(cx, |v, _| v.search_query().map(str::to_owned)),
        Some("needle".to_owned())
    );
    assert_eq!(typed(&h.inputs.borrow()), b"");
}

#[gpui::test]
fn a_paste_in_copy_mode_reaches_nothing(cx: &mut TestAppContext) {
    let h = harness(cx, [b"text".to_vec()]);
    cx.run_until_parked();
    h.view.update(cx, |v, cx| {
        v.enter_copy_mode(cx);
        v.paste_text("dd", cx);
        v.paste_confirmed("dd", cx);
    });
    assert_eq!(typed(&h.inputs.borrow()), b"");
    assert!(h.view.read_with(cx, |v, _| v.copy_cursor()).is_some());
}

/// The yank copies the text as written: a wide character once, a combining mark kept.
#[gpui::test]
fn copy_mode_yank_keeps_wide_characters_and_combining_marks(cx: &mut TestAppContext) {
    let h = harness(cx, ["日本 cafe\u{301}".as_bytes().to_vec()]);
    cx.run_until_parked();
    h.view.update(cx, |v, cx| {
        v.enter_copy_mode(cx);
        for key in ["0", "V", "y"] {
            v.copy_key(key, false, cx);
        }
    });
    let clip = cx.read_from_clipboard().and_then(|c| c.text());
    assert_eq!(clip.as_deref(), Some("日本 cafe\u{301}"));
}

#[gpui::test]
fn search_finds_wide_text_once_over_its_cells(cx: &mut TestAppContext) {
    let h = harness(cx, ["a 日本語 ✅".as_bytes().to_vec()]);
    cx.run_until_parked();
    h.view.update(cx, |v, cx| {
        v.open_search(cx);
        v.search_input("日本語", cx);
    });
    let m = h.view.read_with(cx, |v, _| v.current_match()).unwrap();
    assert_eq!((m.0.col, m.1.col), (2, 7));
    h.view.update(cx, |v, cx| {
        v.search_key("escape", false, cx);
        v.open_search(cx);
        v.search_input("✅", cx);
    });
    let all = h.view.read_with(cx, |v, _| v.visible_matches());
    assert_eq!(all.len(), 1, "one emoji, one match");
    assert_eq!((all[0].0.col, all[0].1.col), (9, 10));
}
