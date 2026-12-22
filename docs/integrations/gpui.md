# GPUI

## Which GPUI

| Source | State on 2026-12-07 |
| --- | --- |
| `zed-industries/gpui` | empty placeholder ("See you in a few weeks") |
| `gpui` on crates.io | 0.2.2, published by Zed on 2026-10-30, source in the Zed monorepo |
| Zed monorepo | the real source, large, with workspace patches that do not apply to dependents |
| `gpui-ce` | community fork 0.3.0, standalone |

sh1ft uses **`gpui` 0.2.2 from crates.io**: official, no fork, plain Cargo dependency. Its
source is vendored in `repos/gpui`
([decision 0001](../architecture/decisions/0001-vendor-dependencies.md)).
Move to the standalone repository once Zed publishes it.

## Notes

- The crate pulls Zed sibling crates (`gpui_macros`, `refineable`, `collections`, `util`,
  `sum_tree`, `media`, `http_client`) from crates.io; they are not vendored.
- On macOS it renders with Metal. Shaders compile at build time with `xcrun metal`, which needs
  Xcode and its "Metal Toolchain" component, now installed and used by default; the
  `runtime_shaders` feature compiles them at app launch instead
  ([toolchain](../build/toolchain.md)).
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

Not covered yet: IME, grapheme clusters under mode 2027.

## Workspace window (`crates/sh1ft`)

- The window opens at once on a "starting the terminal core" screen; `login_env` and
  `ensure_core` block, so they run on `background_spawn`, and the workspace replaces the screen
  when the core answers (or the error is shown).
- `GotoTab(usize)` and `SendText(String)` derive `gpui::Action` with `no_json`: an action
  carrying data needs no serde or schemars derives when it is never read from a JSON keymap.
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

## Sidebar (`crates/sh1ft/src/sidebar/`)

- One row per task (`sidebar/tasks.rs`), sorted by what it needs (`sections::task_sections`):
  "Needs you" and "Shells" on top, "Working" and "Settled" docked at the bottom, each folding
  (Settled folded by default; folding is saved in `ui.json`). "Needs you", "Working" and
  "Settled" stay with no task: header and count 0, then a muted line ("Nothing needs you", "No
  agent working", "Nothing settled") while open; "Shells" goes when empty. A task goes where its most urgent
  agent goes, a shelved pane included; a task with no agent is a shell. On a row's left, a
  24 × 24 tile: the agent's face with its provider's pip, or a shell's icon on `raised`
  ([agents](agents.md#icons)). Then three lines: at 12 px, the project's 7 px dot, the
  repository, the state ("Waiting 4m", "New" or "1 child waiting" in `attention`, "Done" in
  `success`, "Failed" in `danger`, else the age) and the key caps of the task's binding (`⌘`
  `1`, or `⌃` `A` `1` in the prefix mode, as `KeymapView::caps` reads the keymap in force); at
  13 px semibold, the title; at
  11 px, the branch or folder in the terminal's font, one fact (`MR !N`) and the
  "diff" control of a finished agent. Padding 8 10, radius 8, 10 between the tile and the lines,
  3 between lines; the selected row is `card` with `shadow`. The dot's color is
  `Chrome::tint(TaskRow::project_key)`: the git folder every worktree of the repository shares
  (`Project::repo`, read from the `.git` files when a pane's cwd changes, no git run), the folder
  outside git, else the cwd. The top bar's task pill keys its dot on the same string. "New task"
  and `+ Add` show their bindings' caps too (`theme::kbd`). A task keeps its number while it moves between sections.
  `sidebar::drawn` lists the rows the sidebar draws, for tests: it and the render walk the
  sections apart, and a unit test holds them together.
- A task's child agents ([spec](../superpowers/specs/2026-12-17-child-terminals-design.md#sidebar-look-decided-by-the-owner-2026-12-18))
  sit under its row, across its width; child commands have no face, their panes live on the
  task's shelf ([children on the shelf](../superpowers/specs/2026-12-17-child-terminals-design.md#children-on-the-shelf-decided-by-the-owner-2026-12-18)).
  While a child agent out of the tree is `blocked`, a waiting line in `attention` (its face,
  name, what it asks, `+N waiting`, `Open` and the caps of `next_waiting`); then one crew line
  (`sidebar::tasks::crew`): the agents' 20 px faces overlapping by 6, each at its own offset in
  a stack as wide as its faces, most urgent first and the finished ones faded last, ringed in
  `attention` (blocked) or `accent` (working), clear otherwise, no pip (the provider is in the
  hover), an `accent` dot on one open in the task's tree, five faces then `+N` (three under the
  default width); then `N agents · K waiting`. `N agents` goes when the row is short
  (`sidebar::tasks::agents_word_fits`, measured with the UI font's advances) and `K waiting`
  stays. Words go whole, never cut.
  A click on a live face, or on `Open`, restores that child from the shelf and focuses its pane;
  hovering reads its name, provider, state and age from the workspace then, so nothing is
  formatted per frame.
  A child never speaks for the row (`sections::own_agent`): title, face, provider and the top
  bar stay the task's own; a blocked one keeps the row in Needs you through its ring,
  `K waiting` and `1 child waiting`.
  Faces are painted with quads and `PathBuilder` paths inside a `canvas` (`sidebar/avatar.rs`).
- The traffic band (40 px) shows the app's tile (`assets/brand/sh1ft-mark.svg`, the app icon
  flattened for 20 px: ink ground, cream key cap, hollow Shift arrow, in its own colors), 8 px,
  then "sh1ft" at 15 px bold in `text`, in a 20 px row 14 px right of the last traffic light and
  centered on them (`theme::TRAFFIC_LIGHTS_RIGHT`, `TRAFFIC_LIGHTS_MIDDLE`, from the buttons'
  Accessibility frames on macOS 26: 16 × 16, one every 23 points). The tile sits at whole
  pixels (left 91, top 14). It is drawn with `img()`, not `svg()`: `svg()` paints an SVG as a
  mask in one color, `img()` rasterizes it with resvg at twice its size and keeps its colors.
  GPUI 0.2.2 has no letter spacing, so the name keeps the font's own. The name ends 8 px before
  the collapse button and truncates there; the tile never shrinks.
- Collapse: a 28 × 28 button at the band's right end, 12 px in (`SIDEBAR_INSET`), centered on
  the lights, Phosphor's `sidebar-simple` at 16 px in `muted`, `hover` fill, tooltip "Hide
  sidebar" with the caps of `toggle_sidebar` (`cmd-b`). Collapsed (`SidebarPrefs::collapsed`,
  saved in `ui.json` on every toggle), the sidebar is not drawn, the main area takes `MAIN_PAD`
  on its left too, and the top bar starts with "Show sidebar" (same button) at
  `TRAFFIC_LIGHTS_RIGHT + 10` from the window's left; its height and top do not move. That button
  carries a 6 px `attention` dot, ringed 1 px in the window's fill, while the sidebar's Needs you
  section would list a task (`sections::task_sections`). Showing it again restores the stored
  width. `WorkspaceWindow::sidebar_width` (0 when collapsed) and `center_origin` (the width, or
  `MAIN_PAD` collapsed) feed the layout (`center_of`) and the hit tests (`pane_rect`, the divider
  drag) alike.
- Width rules (`sidebar/width.rs`): 272 px by default, held between 220 and 420
  (`theme::SIDEBAR_WIDTH`, `SIDEBAR_MIN`, `SIDEBAR_MAX`) and, while dragging, under what the
  window leaves for the panes (`clamp_width`). The width is saved in `ui.json` as
  `sidebar.width`, absent at the default, next to `sidebar.collapsed`; a saved width out of the
  bounds loads clamped, and collapsing keeps it.
- Narrow windows (`sidebar::fit_width`): the width drawn gives way so the terminals keep
  `theme::CENTER_FLOOR` (360 px), never under 220. The saved width is untouched, so widening
  the window brings it back. Found with AeroSpace, whose half of a laptop screen is 623 px wide:
  a 420 px sidebar left the terminal 190 px. Under the default width the rows drop their key
  caps, which squeezed the project name to a stub; the palette still shows them.
- Width handle (`sidebar::handle`): 6 px wide, inside the sidebar's right inset (12 px, so it
  covers no content), 2 px short of the edge so it leaves the focus ring a left pane draws there
  (`theme::FOCUS_RING`) uncovered, from the band down. It never lies over a card.
  It is a child of the window's root drawn after the sidebar. `CursorStyle::ResizeLeftRight`, and a 2 px
  `accent` line along the edge through `group_hover`, kept while held. A press holds the edge
  (`WorkspaceWindow::sidebar_drag`), remembering how far from the edge it landed so a press
  alone moves nothing; the root's `on_mouse_move` turns the pointer into `sidebar::drag_to`,
  capped at the viewport minus `MAIN_PAD` minus `min_pane`'s width times the selected tab's
  `Layout::columns` (1 when zoomed), and never past `CENTER_FLOOR` so letting go does not jump, and `sidebar_width` returns the live width, so the panes
  are laid out on every move as the divider drag does. Under 160 px the sidebar draws at 220
  and the chip by the pointer (`sidebar::width_chip`, 12 px right and below) reads "Hide"
  instead of "<n> px". Letting go (`on_mouse_up` on the root, or a move with no button) stores
  the width with `set_width`, or collapses at the stored width, and writes `ui.json` once, only
  when something changed. A press with `MouseDownEvent::click_count == 2` resets to 272.
- GPUI's test frames never clear their debug bounds (`Frame::clear` leaves `debug_bounds`), so a
  window test cannot see an element go away through `debug_bounds`: it checks "not drawn" on a
  window opened afresh, or on what moved instead.
- The sidebar's footer holds only "New task".
- A new agent stays in attention, "New", while it is idle and has never run a
  turn since its pane appeared (`Pane::worked`, set by a `working`, `done` or `error` status,
  cleared when the status goes away, saved in `ui.json` as `worked`); once it has, idle
  settles.
- An agent done or failed while on another pane stays in attention until its pane is focused
  with the window in front (`Workspace::mark_seen`). While the window is away, macOS gets a
  notification, and the Dock badge counts the agents waiting.
- Keep Awake (`awake.rs`, `macos::SleepHold`): IOKit power assertions named "sh1ft". Auto holds
  idle system sleep while a pane reports `working`; On also holds the display. macOS drops them
  when the app ends. The mode is saved in `ui.json`. Its control is a cup in the top bar, a
  30 px square just left of `+ Add`: muted when Off, `text` in Auto with an accent dot while it
  holds, `accent` when On; a click cycles the mode, the tooltip names it.

## Panes (`panes.rs`, `panebar.rs`, `topbar.rs`)

- Each pane is a card with its own bar, 28 px high: grip, title, a muted line right after it,
  the diff's counts and file arrows, then minimize, fill and close. The muted line is the
  agent's state and age, the diff's base, the file nvim opened, or a shell's folder label (`~`
  for the home folder, else the folder's name), not the spec's `in this worktree`.
- A bar never overflows its card (`panes::bar_fit`): the title always shows, cut short, the
  title and its muted line together never under 40 px. As the card narrows, the grip goes
  first, then the diff's counts, then its file arrows. Everything fits from 159 px for a shell,
  and from 217 px plus the counts for a diff (268 px with `+12` `-3`). Under 138 px the bar
  clips what is left. Its buttons are 21 px squares with 3 px above, below and right of them,
  their 7 px corners concentric with the card's 10 px corner.
- The focused card wears the accent ring only while the task shows more than one card: a lone
  pane, or one filling the task, has the shadow the other cards wear.
- The ring lies outside the card (`panes::focus_ring`): a sibling of the cards in the panes'
  layer, not a child of the card, whose bar and body clip. Its box is the card grown by
  `FOCUS_RING` (2 px) on every side, its radius `PANE_RADIUS + FOCUS_RING`, so its inner edge
  follows the card's arcs and the card's bar and terminal keep the same place and padding with
  or without the focus (window test `the_focus_ring_lies_outside_the_card`). The 8 px gap leaves
  4 px between a ring and the next card. Nothing above the panes clips, so at the main area's
  edges the ring draws into the 10 px padding, and by the sidebar into its empty right inset.
  It is drawn after the cards and before the dividers, and has no mouse handler: a press on it
  reaches the card or the divider grip under it.
- GPUI clips a card's children to its rectangle, not to its rounded corners: the bar rounds its
  own top corners (`rounded_t(PANE_RADIUS)`, `panes::bar_frame`), the terminal and the diff view
  their bottom ones, so nothing paints past the card's arcs.
- The top bar holds the task's title chip, the shelf's chips (with the other panes while one
  fills the task), Keep Awake's cup and `+ Add`. Every child of the task has a chip there unless
  it is open (`topbar::chips`): its name, else its agent's provider, else its program; the
  waiting dot only when blocked; a failed command adds a `danger` dot and its name in `danger`.

## Browser pane (`crates/sh1ft/src/browser/`)

- The pane paints the screencast's JPEG as one image (`image` 0.25, JPEG only, decoded on a
  background thread). **One image alive**: each replaced image goes through `cx.drop_image` once
  the next is painted; without it the client grows about 149 MiB a second.
- A frame counts as drawn, and is acknowledged, once its image is in the scene GPUI presents
  (a paint-time marker after the image); `on_next_frame` alone runs before `draw` and reads
  7 to 14 ms early.
- A hidden window stops GPUI's display link, so nothing paints and the stream stalls by itself
  ([browser](browser.md#viewport-and-screencast)).
- The control pill takes a click as well as `cmd-alt-enter`; its clicks are the owner's, never
  the page's.

## Motion (`motion.rs`, `panes/motion.rs`, `panes/drag.rs`, `sidebar.rs`)

GPUI 0.2.2 has `with_animation`, a one-shot keyed on an element id, but nothing that eases a
value toward a target that changes. `motion.rs` is that piece, in house, with no new dependency.

- A `Tween<T>` goes from where it is drawn to a target over an `Arm` (a duration and a curve:
  ease-in-out for moves, ease-out for entries). `Tracks<T>` keeps one per key, such as each card
  by its pane address. `drive(key, target, now, arm)` returns where to draw this frame.
- **Arm against snap.** A tween eases only when the change that moved its target armed it:
  `after_change` arms `PANES` for a split or a close, minimize, restore and fill arm `SHELF`, a
  key move or a drop arms `DROP`, the sidebar toggle arms `SIDEBAR`. The first arm of a frame
  wins. Anything else snaps: a divider drag, a sidebar resize or a window resize changes the
  rects every frame and must follow the pointer, never lag behind it. A running tween whose
  target moves without an arm keeps its course and timing toward the new target.
- **State changes at once.** The workspace changes on the key or the click; the tweens only draw
  the way there. A second change during a motion starts from the drawn rects.
- **Terminals at their destination size.** A card is drawn at its tweened rect, but its terminal
  is laid out and resized from the final rects (`frames(drawn, last)`), so the core sees one
  SIGWINCH per change, never one per frame; the card clips it on the way. A pane that leaves
  keeps its last size.
- **Frames only while something runs.** The window asks `request_animation_frame` while a tween
  of the panes or the sidebar's slide runs, or a section folds, and not otherwise; the palette's
  entry and the Reduce motion fade are GPUI `with_animation`s, which ask for their own frames
  until they end. An idle window renders only on input or output.
- **Another task snaps in.** Switching task shows its panes at once, without a fade (owner's
  call: it added nothing). A card that came in fades in once; its later moves keep it whole.
- **The shelf.** A minimized card flies to its chip in the top bar, whose rect is measured the
  next frame; the flight retargets to it, stays whole for the first half of its time and fades
  over the second, linear in time (`Tween::elapsed`), so it is seen arriving. The focus ring does
  not move: it is pinned to its card (owner's call after the first pass), and the focused card is
  drawn last so a card sliding past never covers it.
- **Reduce motion** (`motion::reduced`): macOS "Reduce motion", read live through `macos.rs`
  (GPUI has no API for it), or `motion::hold_still()`, which the window tests call so they read
  final bounds. Every move then becomes a fade at the destination.

### Drag and drop

- GPUI's drag starts from an element's own mouse down (`on_drag(value, constructor)`, past a 2 px
  threshold), needs an id, and draws the constructor's view at the pointer minus where the
  element was pressed. The ghost (`panes::drag::Ghost`) pads itself by that offset to sit just
  right of and below the pointer. A bar button stops its mouse down, so a drag never starts from
  it, and a press without a move is still a click.
- **The panes container is the drop target**, not each card: one `on_drag_move::<T>` on
  `#panes` hit-tests the final layout rects (the same `card()` inset the cards use) and stores
  the target and its zone on the window (`drop`), so the preview, the dimmed source and the drop
  agree on one answer per frame. `on_drag_move` fires for every move of a `T` drag anywhere in
  the window, so it checks the pointer against the container's bounds first.
- The window holds the drop target because `on_drop` only hands over the dragged value: the zone
  under the pointer has to be remembered from the last move. A drag that ends anywhere else is
  cleared at the next render (`!cx.has_active_drag()`).
- Gesture 1 (`PaneDrag`, from a pane's bar, only when the task shows more than one card): the
  center third of a card swaps, each side splits it, by the card's diagonals. Gesture 2
  (`RowDrag`, from any sidebar row but the selected one): sides only, onto the selected task's
  visible cards (the one card when it fills the task); the task's focused pane leaves it
  (`Workspace::move_leaf_to`), and a task left empty is gone. A task or pane gone mid-drag makes
  the drop do nothing.
- The preview eases between zones (`PREVIEW`, 100 ms); on the drop the moved pane glides from
  the preview's rect to its place and the others to theirs (`DROP`).

## Keyboard modes, palette and modal keys (`crates/sh1ft/src/window.rs`, `keymap.rs`)

- GPUI runs a bound key's action before any key listener. The prefix machine is a
  `capture_key_down` on the workspace div: it sees every key the keymap did not bind, before the
  focused pane's `on_key_down`, and `stop_propagation` keeps the key from the program.
- The keymap is rebuilt from the config (`keymap::install`, `cx.clear_key_bindings` then
  `cx.bind_keys`); a reload can switch modes without a restart.
- While the palette is open, a `cx.intercept_keystrokes` handler stops every key before the
  keymap. GPUI still calls the first capture listener on the path after an interceptor stops a
  key (`dispatch_key_down_up_event` checks propagation after the call), and that listener is the
  workspace's, which hands the key to the palette. A GPUI update that changes this breaks palette
  typing: the palette window tests guard it.
- The paste dialog takes keys through the same capture listener, but bound keys still run behind
  it (deferred).
- The launcher's loads (branches, merge requests) are `gpui::Task`s the window keeps while the
  palette is open: dropping a `Task` cancels it, so closing the palette stops them at their next
  await. Git and HTTP never run on the UI thread: `cx.background_spawn` for the branches,
  `smol::unblock` raced against a `smol::Timer` for each merge request lookup.

## Window look

- The palette draws over a scrim covering the whole window (`#0A090E` at 55% on a dark theme,
  `text` at 22% on a light one, the side read from the chrome: card darker than text). The
  launcher shows at most 8 rows and moves that window with the selection
  (`palette/view.rs`, `lines`), so it needs no scroll handle; a group's header shows above its
  first row in view and never counts as a row, so the highlighted row is the one `enter` runs.
  GPUI does not clip children to a rounded parent: the footer rounds its own bottom corners.

- The window background is always `WindowBackgroundAppearance::Opaque` and each terminal paints
  its own opaque background: no transparency, blur or Liquid Glass behind the terminals.
- The sidebar rows' ages move on a `background_executor().timer` loop (`AGE_TICK`) that runs
  only while the window is active; no GPUI animation element is used.
- Hiding the pointer while typing is not done: GPUI 0.2.2 has `CursorStyle::None`
  (`setHiddenUntilMouseMoves` on macOS) but sh1ft does not use it yet.
- In tests, GPUI timers wait on the test clock: a test that waits on one moves it with
  `cx.executor().advance_clock` (test `window_reconnects_after_the_core_stops`).

## Core connection

- `hello` and `server.restart` time out after 10 s (`Client::connect_timeout`, `call_within`).
  macOS refuses `set_read_timeout` with EINVAL on a socket whose peer already closed: the
  timeout is cleared after the hello and the error ignored.
- When the subscribe stream ends or says `Closed`, the window shows "Reconnecting to the terminal
  core…", runs `ensure_core` again (0.5 s, doubling, capped at 5 s), drops every view and
  subscribes again; a generation counter drops events and attaches from the older connection.
- `terminal.run` replies, and the order the core numbers the terminals in, can differ from the
  order the tabs were asked in (the test dispatcher also runs tasks in a random order): a reply
  never takes the selection from an adopted new tab further right, so two quick `cmd-t` end on
  the last tab (test `two_fast_new_tabs_both_get_selected_in_turn`).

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
