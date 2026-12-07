# GPUI

## Which GPUI

| Source | State on 2026-12-07 |
| --- | --- |
| `zed-industries/gpui` | empty placeholder ("See you in a few weeks") |
| `gpui` on crates.io | 0.2.2, published by Zed on 2026-10-30, source in the Zed monorepo |
| Zed monorepo | the real source, large, with workspace patches that do not apply to dependents |
| `gpui-ce` | community fork 0.3.0, standalone |

sh1ft uses **`gpui` 0.2.2 from crates.io**: official, no fork, plain Cargo dependency. Its source
is vendored in `repos/gpui` ([decision 0001](../architecture/decisions/0001-vendor-dependencies.md)).
Move to the standalone repository once Zed publishes it.

## Notes

- The crate pulls Zed sibling crates (`gpui_macros`, `refineable`, `collections`, `util`,
  `sum_tree`, `media`, `http_client`) from crates.io; they are not vendored.
- On macOS it renders with Metal. Shaders compile at build time with `xcrun metal`, which needs
  Xcode and its "Metal Toolchain" component, now installed and used by default; the
  `runtime_shaders` feature compiles them at app launch instead ([toolchain](../build/toolchain.md)).
- Start from `repos/gpui/examples` and `repos/gpui/docs`.

## Terminal rendering (spike 02)

What worked in [spike 02](../spikes/02-gpui-terminal.md):

- One view entity owns the libghostty-vt `Terminal` (`!Send` is fine: GPUI entities live on the
  UI thread). A `cx.spawn` task drains the stream channel and calls `cx.notify()`.
- One `StyledText` per row with merged `TextRun`s carries colors and bold/italic; the cursor is an
  absolute `div`. No custom `Element` needed for a proof.
- Cell width from `window.text_system().advance(font_id, size, 'm')`; grid fitted to
  `window.viewport_size()` on each render.
- Keys from `div().track_focus(..).on_key_down(..)`; `Keystroke` gives `key`, `key_char` and
  `modifiers`. Option composes characters on macOS: use `key_char`.

Spike shortcuts, not to copy into the product:

- **Polling.** The drain task wakes every 8 ms, about 125 wakeups a second per terminal even when
  idle. The product must wake the view from the reader thread (async channel), without a timer.
- **Full redraw.** Every frame rebuilds every row. The product should redraw only the rows
  `RenderState` marks dirty.

## Terminal view in the product (`sh1ft-term`)

- `TerminalView` awaits an async channel of output chunks: no timer. It drains what is ready up
  to 256 KiB (the core's credit window), feeds libghostty-vt, sends one `Consumed` for the batch,
  notifies once, then yields before the next batch. A flood never holds the UI thread for more
  than one window (tests `drained_batch_notifies_once`, `flood_is_cut_into_budgeted_batches`).
- `RowCache` rebuilds only the rows libghostty-vt marks dirty, then clears row and global dirty
  flags itself (`render.zig` never clears the global flag on its own).
- `TerminalElement` is a custom `Element`: prepaint fits the grid to its bounds and sends a resize
  only when cols or rows change; paint draws background quads, then each run of cells shaped with
  `shape_line` at its own column. When a run's shaped width is not its cells' width (a glyph from
  a fallback font, such as the `⏺` agent TUIs print, has its own advance), the run is painted one
  cell at a time instead, so the text stays on the grid the cursor and selection use (test
  `a_fallback_advance_leaves_the_grid`). Shaping every frame is cheap because GPUI's line layout
  cache reuses the previous frame's layouts.
- A cell may hold several code points (a combining accent): `CellRun::cells()` gives each cell's
  text, and selection copies cells, never `char`s (test `selection_counts_cells_not_chars`).
- GPUI on macOS reports Enter, Tab and Space with `key_char` `"\n"`, `"\t"`, `" "` even under
  modifiers (`platform/mac/events.rs`); the key encoder must not treat them as text, or Shift and
  Option are dropped under kitty keys.
- `#[gpui::test]` with the `test-support` feature drives a view without a window (about 12 s for
  the flood test in a debug build).

Not covered yet: IME, mouse reporting to programs, focus reports, wide-character selection by
half cell.

## Workspace window (`crates/sh1ft`)

- The window opens at once on a "starting the terminal core" screen; `login_env` and
  `ensure_core` block, so they run on `background_spawn`, and the workspace replaces the screen
  when the core answers (or the error is shown).
- Tab actions are plain `actions!` (`SelectTab1`..`SelectTab9`): an action carrying a number
  needs serde and schemars derives, for nine keys that is not worth it.
- A `#[gpui::test]` that talks to a real core needs `cx.executor().allow_parking()`, then a loop
  of `run_until_parked` and short sleeps until the condition holds: the core's replies arrive on
  other threads (test `new_terminal_appears_selected_and_attached`).
- End-to-end runs set `HOME` to a temporary folder: the core, `ui.json` and the shells' profiles
  stay there, and the user's own profile (which may start their Herdr) is never read. Input goes
  through `hc send` (a bracketed paste plus Enter: in vim it inserts text) and `hc keys`
  (`esc`, `shift+z`...); screenshots with `screencapture -l <window id>` of the app's window only.
- `terminal.attach` sizes the terminal before its first paint (`apply_size` in herdr-core's
  `Core::attach`), so the window asks for the size the view will get (`sh1ft_term::grid_for` on
  the window minus the sidebar), not a default: a running agent would otherwise get SIGWINCH to
  80x24 and back on every relaunch (test `reattach_keeps_the_terminal_size`).
- The first snapshot with no terminal opens a shell (first launch). The terminals sh1ft starts
  carry the label `sh1ft=1`; only those are `terminal.rm`ed once finished, so a `hc run` started
  from a sh1ft shell stays readable by its owner. Any tab that goes away drops its view.
- A new terminal starts in the selected tab's current folder (`foreground.cwd`), else the folder
  it started in.
- A window manager may resize the window at launch; zsh redraws its prompt on resize and may
  overwrite the lines just above it, as in any terminal.

## Settings window (`crates/sh1ft/src/settings.rs`)

- `cmd-,` dispatches `OpenSettings`; no window handles it, so it reaches the app-level handler
  (`settings::init`), deferred with `cx.defer`: while a key is dispatched its window is taken
  out of the app, so from the settings window itself `WindowHandle::update` fails. One settings
  window at most: its handle lives in a GPUI global, and opening again
  brings it forward and checks the agents again (`WindowHandle::update` fails once it is closed).
- Each agent's `--version` runs on the background executor, all three at once, and each row says
  "Checking…" until its answer arrives; a generation counter drops answers from an older check.
- Agents are looked up in the login shell's `PATH` (global `AgentPath`, set once the core is
  ready), else the app's own `PATH`, which under Finder is only `/usr/bin:/bin:/usr/sbin:/sbin`.
- `cmd-w` (`CloseTerminal`) closes the settings window when it has the focus.
