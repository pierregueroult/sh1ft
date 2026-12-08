//! Model and row-cache behavior, through the public API.

use crate::{KeyInput, RowCache, TerminalModel};

fn model() -> TerminalModel {
    TerminalModel::new(20, 5, 100).unwrap()
}

fn texts(cache: &RowCache, row: usize) -> Vec<(u16, u16, String)> {
    cache.rows()[row]
        .cells
        .iter()
        .map(|r| (r.col, r.width, r.text.clone()))
        .collect()
}

#[test]
fn plain_text_one_run() {
    let mut m = model();
    m.feed(b"hello");
    let mut cache = RowCache::default();
    cache.update(&mut m);
    assert_eq!(texts(&cache, 0), [(0, 5, "hello".to_owned())]);
}

#[test]
fn colors_and_inverse() {
    let mut m = model();
    m.feed(b"\x1b[31mR\x1b[7mI\x1b[0m");
    let mut cache = RowCache::default();
    cache.update(&mut m);
    let runs = &cache.rows()[0].cells;
    assert_eq!(runs.len(), 2, "{runs:?}");
    let red = runs[0].fg;
    assert!(red.r > red.g && red.r > red.b, "R is red: {red:?}");
    assert_eq!(runs[1].bg, Some(red), "inverse puts the red behind I");
}

#[test]
fn wide_char_takes_two_cells() {
    let mut m = model();
    m.feed("日x".as_bytes());
    let mut cache = RowCache::default();
    cache.update(&mut m);
    assert_eq!(
        texts(&cache, 0),
        [(0, 2, "日".to_owned()), (2, 1, "x".to_owned())]
    );
}

#[test]
fn only_changed_rows_dirty() {
    let mut m = model();
    m.feed(b"aaa\r\nbbb\r\nccc");
    let mut cache = RowCache::default();
    cache.update(&mut m);
    m.feed(b"\x1b[2;1Hz");
    let update = cache.update(&mut m);
    assert!(!update.full);
    assert!(update.dirty.contains(&1), "{:?}", update.dirty);
    assert!(!update.dirty.contains(&0), "{:?}", update.dirty);
    assert_eq!(texts(&cache, 1), [(0, 3, "zbb".to_owned())]);
}

#[test]
fn nothing_new_is_clean() {
    let mut m = model();
    m.feed(b"hello");
    let mut cache = RowCache::default();
    cache.update(&mut m);
    let update = cache.update(&mut m);
    assert!(!update.full && update.dirty.is_empty(), "{update:?}");
}

#[test]
fn resize_marks_full() {
    let mut m = model();
    let mut cache = RowCache::default();
    cache.update(&mut m);
    m.resize(30, 8, 8, 16).unwrap();
    let update = cache.update(&mut m);
    assert!(update.full);
    assert_eq!(cache.rows().len(), 8);
    assert_eq!(m.size(), (30, 8));
}

#[test]
fn device_attributes_reply() {
    let mut m = model();
    m.feed(b"\x1b[c");
    let reply = m.take_replies();
    assert!(reply.starts_with(b"\x1b[?"), "{reply:?}");
    assert!(m.take_replies().is_empty(), "taken once");
}

#[test]
fn title_from_osc() {
    let mut m = model();
    assert_eq!(m.title(), None);
    m.feed(b"\x1b]2;my title\x07");
    assert_eq!(m.title().as_deref(), Some("my title"));
}

#[test]
fn cursor_follows_text() {
    let mut m = model();
    m.feed(b"ab");
    let mut cache = RowCache::default();
    let update = cache.update(&mut m);
    let cursor = update.cursor.expect("cursor visible");
    assert_eq!((cursor.col, cursor.row), (2, 0));
}

#[test]
fn inverse_of_default_colors_swaps_them() {
    let mut m = model();
    m.feed(b"\x1b[7mI");
    let mut cache = RowCache::default();
    cache.update(&mut m);
    let run = &cache.rows()[0].cells[0];
    assert_eq!(run.fg, cache.background);
    assert_eq!(run.bg, Some(cache.foreground));
}

/// A program must not be able to type into the shell by setting a title and asking for it back
/// (CSI 21 t), the class of CVE-2024-56803.
#[test]
fn title_report_is_never_sent_back() {
    let mut m = model();
    m.feed(b"\x1b]2;evil\x07\x1b[21t");
    let replies = m.take_replies();
    assert!(!replies.windows(4).any(|w| w == b"evil"), "{replies:?}");
}

#[test]
fn other_replies_still_go_back() {
    let mut m = model();
    m.feed(b"\x1b]2;evil\x07\x1b[21t\x1b[6n");
    assert!(
        m.take_replies().ends_with(b"R"),
        "the cursor position report still answers"
    );
}

#[test]
fn run_cells_split_by_cell() {
    let mut m = model();
    m.feed("cafe\u{301} ok".as_bytes());
    let mut cache = RowCache::default();
    cache.update(&mut m);
    let run = &cache.rows()[0].cells[0];
    let cells: Vec<(u16, &str)> = run.cells().collect();
    assert_eq!(cells[3], (3, "e\u{301}"));
    assert_eq!(cells[5], (5, "o"));
    assert_eq!(cells.len(), usize::from(run.width));
}

#[test]
fn osc52_write_reaches_the_clipboard() {
    let mut m = model();
    m.feed(b"\x1b]52;c;aGVsbG8=\x07");
    assert_eq!(m.take_clipboard_writes(), ["hello"]);
    assert!(m.take_clipboard_writes().is_empty(), "taken once");
}

#[test]
fn osc52_read_is_refused() {
    let mut m = model();
    m.feed(b"\x1b]52;c;?\x07");
    assert!(m.take_replies().is_empty());
    assert!(m.take_clipboard_writes().is_empty());
}

#[test]
fn osc52_over_a_mebibyte_is_dropped() {
    // "YWFh" is "aaa": the first decodes to 1 MiB + 2 bytes, the second to 1 MiB - 1.
    let mut m = model();
    let big = "YWFh".repeat(349_526);
    m.feed(format!("\x1b]52;c;{big}\x07").as_bytes());
    assert!(m.take_clipboard_writes().is_empty());
    let fits = "YWFh".repeat(349_525);
    m.feed(format!("\x1b]52;c;{fits}\x07").as_bytes());
    assert_eq!(m.take_clipboard_writes().len(), 1);
}

fn option(key: &str, key_char: &str) -> KeyInput {
    KeyInput {
        key: key.into(),
        key_char: Some(key_char.into()),
        alt: true,
        ..KeyInput::default()
    }
}

#[test]
fn option_space_sends_esc_space() {
    let mut m = model();
    // macOS composes a no-break space for option+space.
    assert_eq!(
        m.encode_key(&option("space", "\u{a0}")).as_deref(),
        Some(&b"\x1b "[..])
    );
    // A composed character stays: option+5 types `[` on a French layout.
    assert_eq!(m.encode_key(&option("5", "[")).as_deref(), Some(&b"["[..]));
}

#[test]
fn option_space_under_kitty_sets_alt() {
    let mut m = model();
    m.feed(b"\x1b[>1u");
    assert_eq!(
        m.encode_key(&option("space", "\u{a0}")).as_deref(),
        Some(&b"\x1b[32;3u"[..])
    );
}

#[test]
fn osc52_empty_write_clears_the_clipboard() {
    let mut m = model();
    m.feed(b"\x1b]52;c;\x07");
    assert_eq!(m.take_clipboard_writes(), [""]);
}

#[test]
fn osc52_invalid_text_is_refused() {
    let mut m = model();
    // `/w==` decodes to 0xFF: not UTF-8.
    m.feed(b"\x1b]52;c;/w==\x07");
    assert!(m.take_clipboard_writes().is_empty());
}

/// The scrollback is a count of lines: libghostty-vt limits it in bytes.
#[test]
fn scrollback_keeps_the_lines_asked_for() {
    let mut m = TerminalModel::new(120, 24, 5_000).unwrap();
    for i in 0..6_000 {
        m.feed(
            format!("line {i} with some text to make it longer than a few cells\r\n").as_bytes(),
        );
    }
    assert!(m.total_rows() >= 5_000, "kept {}", m.total_rows());
}
