# Spike 02 - GPUI terminal

Date: 2026-12-07 - Code: `spikes/gpui-terminal` (throwaway) - Result: **passed**, with known gaps

## Question

Does the full chain `herdr-core -> libghostty-vt -> GPUI` hold in a real window: render a live
session, type into it, resize the window, quit the app and get the session back?

## Setup

- Same isolated core as [spike 01](01-headless-attach.md).
- Client: about 400 lines in three files, depends on `gpui` 0.2.2,
  `libghostty-vt` 0.2.2 and `serde_json`.
  - `core.rs`: the protocol client from spike 01, plus `attach_or_start` (attach to a named
    terminal, start it first if missing).
  - `main.rs`: one GPUI view owning the `Terminal`, a `RenderState` and its row/cell iterators.
  - `keys.rs`: GPUI keystroke to bytes.
- Input was typed through macOS System Events (`osascript ... keystroke`), so it went through
  the real GPUI key path; checks were made on window screenshots.
- **Do not repeat blind keystrokes.** Once the spike window was not frontmost and the keystrokes
  landed in another app. Check `unix id of first process whose frontmost is true` before typing,
  or send test input through the core instead (`hc send <terminal> '<line>'`), which only reaches
  the isolated terminal.

```bash
PATH="$(brew --prefix zig@0.15)/bin:$PATH" cargo run -p gpui-terminal -- "$HC_SOCKET" [name]
```

## How it works

- **Stream to screen.** The socket reader thread sends frames over a channel. A GPUI task on the
  UI thread drains it every 8 ms, feeds `vt_write`, returns CREDIT and calls `notify`. The
  `Terminal` never leaves the UI thread.
- **Render.** Each frame snapshots `RenderState`, walks rows and cells, and builds one
  `StyledText` per row with merged `TextRun`s (fg, bg, bold, italic, inverse). The cursor is an
  absolutely positioned block. Font: Menlo 13 px, line height 17 px.
- **Resize.** On render, the grid is fitted to the viewport (cell width from the font's advance
  of `m`); a new size resizes the local `Terminal` and sends a RESIZE frame.
- **Reattach.** Every launch attaches to the same named terminal; the core's first paint
  restores the screen.

## Results

| Milestone step | Result |
| --- | --- |
| 3. Render with libghostty-vt in GPUI | 16 colors, 256/true color via resolved cell colors, background, bold, italic, inverse, `ls -G` colors |
| 4. Keyboard | typed commands, Enter, Escape, `:q!` in vim; Option-composed characters on AZERTY (`[`, `\`) |
| 5. Resize | window of 1870x1037 points gives `stty size` = `58 236` |
| 6. Quit and relaunch | app killed, `hc ls` still shows the terminal live; relaunch repaints the same screen, styles included |
| Full-screen program | `vim -u NONE` with syntax and line numbers renders on the alternate screen; quitting restores the shell screen |

## What it taught

- **Shaders need the Metal toolchain.** `gpui` compiles `shaders.metal` with `xcrun metal` at
  build time. Command Line Tools lack it, and Xcode 26 needs the separate "Metal Toolchain"
  component (`xcodebuild -downloadComponent MetalToolchain`). The spike first ran with the
  `runtime_shaders` feature, then with precompiled shaders once the component was installed
  (`shaders.metallib` in the build output) ([toolchain](../build/toolchain.md)).
- **Option composes on macOS.** On the French layout, `[` and `\` need Option (with Shift):
  GPUI reports `alt = true`, the base key in `key` and the composed character in `key_char`
  (`platform/mac/events.rs`). Sending ESC + key (classic Meta) types garbage; send `key_char`
  and treat Option as Meta only when it typed the bare key.
- **A login shell runs the user's profile.** The first run used `$SHELL -l`; the profile started
  the user's own Herdr TUI, which rendered inside the spike as a second client of the real
  session. The spike now runs `zsh -f`. The product must decide on purpose what environment its
  shells get.
- **`TextRun` per row is enough for a proof.** Merging runs keeps a 236x58 screen cheap enough to
  redraw on every frame in a debug build; no custom element was needed yet.

## Known gaps

- **Wide characters.** The spacer cell after a wide character renders as an extra space
  (`日 本 語`). Skip spacer tails and size glyphs on the cell grid.
- **Keyboard modes.** Fixed xterm sequences: no application cursor keys, no kitty keyboard
  protocol, no function keys. Use libghostty-vt's key encoder.
- **No IME, selection, mouse, scrollback, underline, hyperlinks, images, focus/FACTS frames.**
- **Terminal replies.** Device attribute and cursor position answers are not sent back
  (AUTOMATIC_INPUT).
- **Polling.** The 8 ms drain timer stands in for a proper wakeup from the reader thread.
