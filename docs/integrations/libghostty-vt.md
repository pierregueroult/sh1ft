# libghostty-vt

Crate `libghostty-vt` 0.2.2 (https://github.com/uzaaft/libghostty-rs), source in
`repos/libghostty-rs/crates/libghostty-vt`. Builds ghostty `a887df42` from `repos/ghostty`
through `GHOSTTY_SOURCE_DIR` (set in `.cargo/config.toml`).

## What it gives

- `Terminal::new(TerminalOptions { cols, rows, max_scrollback })`, then `vt_write(&bytes)`.
- `resize(cols, rows, cell_width_px, cell_height_px)`: also updates pixel size reports.
- State: `cols`, `rows`, `cursor_x`, `cursor_y`, `cursor_style`, `title`, `pwd`, `active_screen`,
  `mode`, `scrollbar`, `kitty_keyboard_flags`, colors...
- `fmt::Formatter` with `Format::Plain | Vt | Html`: dumps the active screen as text
  (used by the spike to check screens).
- `render::RenderState`: what a renderer reads to draw cells. `update(&terminal)` gives a snapshot
  with `colors()`, `cursor_visible()`, `cursor_viewport()`; `RowIterator` / `CellIterator` walk it,
  and each cell resolves `fg_color()`, `bg_color()`, `style()`, `graphemes_utf8()`. Used by spike 02.
- `key`, `mouse`, `focus`, `paste` encoders: turn UI events into the bytes the program expects,
  following its current modes.

## Constraints

- **Not thread-safe.** Every type is `!Send + !Sync`; a `Terminal` lives and dies on one thread.
  Stream bytes reach it through a channel (the spike reads frames on a thread, feeds the
  terminal on the main one).
- **Unstable API.** Pre-1.0, breaking changes expected. Pin with `=0.2.2`.
- **Static link.** `libghostty-vt-sys` links `libghostty-vt.a`: nothing to ship beside the app.
- **Zig 0.15.x only.** ghostty `a887df42` calls `requireZig("0.15.2")`; Zig 0.16 fails with
  "does not meet the required build version" ([toolchain](../build/toolchain.md)).
- **The embedder filters replies.** `on_pty_write` hands over every reply, the title report
  included: CSI 21 t answers `ESC ] l <title> ESC \`, so a program that sets a title and asks for
  it back types that text into the shell. The Ghostty app drops it unless `title-report = true`
  (`repos/ghostty/src/config/Config.zig`); `sh1ft-term` always drops it (test
  `title_report_is_never_sent_back`).

## Reference

`repos/libghostty-rs/example/ghostling_rs`: a complete terminal (about 1000 lines) on macroquad.
The renderer and input handling there are the model for the GPUI element.
