//! The view's drain loop, through a channel, without a window.

use std::cell::RefCell;
use std::rc::Rc;

use futures::channel::mpsc;
use gpui::{AppContext as _, TestAppContext};

use crate::{TermInput, TermIo, TerminalView};

struct Harness {
    output: mpsc::UnboundedSender<Vec<u8>>,
    inputs: Rc<RefCell<Vec<TermInput>>>,
    notifies: Rc<RefCell<usize>>,
    view: gpui::Entity<TerminalView>,
}

fn harness(cx: &mut TestAppContext, chunks: impl IntoIterator<Item = Vec<u8>>) -> Harness {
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
    let view = cx.new(|cx| TerminalView::new(io, 100, cx));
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
        h.view.read_with(cx, |v, _| {
            v.selected_text(crate::view::Selection { anchor, head })
        })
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
        h.view.read_with(cx, |v, _| {
            v.selected_text(crate::view::Selection { anchor, head })
        })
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
