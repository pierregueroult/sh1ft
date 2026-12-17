# Motion and drag and drop Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Every layout change in the sh1ft window moves from where things were to where they go,
and panes can be reordered, and pulled in from another task, by dragging.

**Architecture:** A pure `motion` module holds tweens of rects and widths. The window feeds it the
layout's target rects on every render. It eases toward a target only when a change "armed" it
(`after_change`, the sidebar toggle, a drop). Otherwise it snaps, so a window resize and the
divider and sidebar drags stay live. Each pane card is drawn at its tweened rect. Its terminal is
laid out at the final rect, so the core gets one resize per motion. Drag and drop uses GPUI's own
`on_drag`, `on_drag_move` and `on_drop` on the panes container. It applies new `Layout` and
`Workspace` operations (swap, move beside), which the new `move_pane_<dir>` keys share.

**Tech Stack:** Rust, GPUI 0.2.2 (`with_animation`, `request_animation_frame`, drag and drop,
`canvas`), objc2 0.6 (the Reduce motion read). No new dependency.

**Spec:** `docs/superpowers/specs/2026-12-17-motion-and-drag-design.md`

## Global Constraints

- Build and test: `PATH="$(brew --prefix zig@0.15)/bin:$PATH" cargo test -p sh1ft` (also
  `cargo clippy -p sh1ft --all-targets` clean, `cargo fmt --check`). Bundle: `cargo xtask bundle`.
- No new crate. GPUI 0.2.2 only; read `repos/gpui/src/elements/animation.rs`,
  `repos/gpui/examples/drag_drop.rs` and `repos/gpui/src/elements/div.rs` (drag API) first.
- No motion longer than 250 ms. Starting values: sidebar 200, section fold 160, task highlight 160,
  content fade 120, pane add 220, pane close 180, minimize, restore and fill 240, focus ring 140,
  palette 120, drop 220, preview between zones 100 (all ms). Moves use `ease_in_out`, things
  entering use `ease_out_quint()`.
- Keys act at once: motion only draws. No animation frame is asked while nothing moves.
- A terminal gets at most one resize per motion: it is laid out at its destination size.
- macOS "Reduce motion" on: every movement becomes a 120 ms fade at the destination. The focus
  ring and the selection highlight simply snap. The setting is read live.
- `ui.json` format unchanged.
- Commits: conventional, scope `ui`, header at most 72 characters, no Co-Authored-By, no em dash.
  Before each commit, save `git diff --cached` to the scratchpad and run the code, security and
  performance auditors on it. Commit only with 0 HIGH+ findings.
- Code, comments and docs in English. Comments say why, in the repo's existing voice.

## Review Focus

- **A window resize or a divider drag during a motion:** the panes follow the pointer live. No
  tween lags behind, and a running tween is retargeted, not restarted. Test in Task 1
  (`a_running_tween_is_retargeted_not_restarted`, `an_unarmed_change_snaps`).
- **App start and switching back to a task:** no pane "grows in" and no chip "lands". Only a change
  inside the task shown last frame animates. Test in Task 3
  (`a_new_tab_snaps_its_panes_in`).
- **The dragged task disappears mid-drag** (its agent exits): the drop does nothing. Neither drop
  applies to a pane or task that no longer exists. Test in Task 6
  (`a_move_to_a_gone_leaf_does_nothing`).
- **Press without moving on a bar or a row:** it still focuses or selects, and no drag starts from
  a bar button. Checked in the Task 8 and Task 9 real passes, plus the `stop_propagation` on the
  buttons in Task 8.
- **A drop on itself, or a swap with the only other pane:** the tree stays valid. A pane is never
  lost or duplicated. Test in Task 6 (`moving_a_pane_beside_itself_does_nothing`,
  `moving_beside_the_only_sibling_keeps_both`).

---

### Task 1: The motion core

**Files:**
- Create: `crates/sh1ft/src/motion.rs`
- Modify: `crates/sh1ft/src/lib.rs` (add `pub mod motion;`)

**Interfaces:**
- Produces:
  - `pub trait Lerp: Copy + PartialEq { fn lerp(a: Self, b: Self, t: f32) -> Self; }`, for `f32`
    and `crate::layout::Rect`.
  - `#[derive(Clone, Copy, Debug, PartialEq)] pub enum Ease { InOut, Out }` with
    `fn apply(self, t: f32) -> f32` (gpui `ease_in_out`, `ease_out_quint()`).
  - `#[derive(Clone, Copy, Debug, PartialEq)] pub struct Arm { pub dur: Duration, pub ease: Ease }`
    and consts `Arm::SIDEBAR` (200), `Arm::FOLD` (160), `Arm::HIGHLIGHT` (160), `Arm::FADE` (120),
    `Arm::PANES` (220), `Arm::CLOSE` (180), `Arm::SHELF` (240), `Arm::RING` (140),
    `Arm::DROP` (220), `Arm::PREVIEW` (100). Only `Arm::FADE` uses `Ease::Out`; the rest use
    `Ease::InOut`.
  - `pub struct Tween<T: Lerp> { from: T, to: T, start: Instant, arm: Arm }` with
    `fn settled(v: T, now: Instant) -> Self`, `fn at(&self, now: Instant) -> T`,
    `fn target(&self) -> T`, `fn running(&self, now: Instant) -> bool`.
  - `pub struct Tracks<T: Lerp> { map: HashMap<String, Tween<T>> }` (`Default`), with:
    - `fn drive(&mut self, key: &str, target: T, now: Instant, arm: Option<Arm>) -> T`. No tween
      yet: a settled one. Target unchanged: the current value. Target changed and armed: a new
      tween from the drawn value `at(now)`. Changed and not armed but running: retarget, keeping
      `from`, `start` and `arm`. Changed, not armed, settled: snap.
    - `fn enter(&mut self, key: &str, from: T, target: T, now: Instant, arm: Arm) -> T`
    - `fn get(&self, key: &str) -> Option<&Tween<T>>`
    - `fn retain(&mut self, keep: impl Fn(&str) -> bool)`
    - `fn clear(&mut self)`
    - `fn running(&self, now: Instant) -> bool`

- [ ] **Step 1: Write the failing tests** in `motion.rs` `#[cfg(test)] mod tests`, with
  `let t0 = Instant::now()` and `Rect`s `A = (0,0,100,100)` and `B = (100,0,100,100)`:
  - `a_tween_starts_at_from_and_ends_at_to`: `at(t0) == A`, `at(t0 + 220ms) == B`, and
    `running(t0 + 221ms)` is false.
  - `ease_in_out_is_half_way_at_half_time`: the `x` at 110 ms is `50 ± 0.5`.
  - `an_unarmed_change_snaps`: `drive("p", A, t0, None)`, then `drive("p", B, t0, None) == B`, and
    `running` is false.
  - `an_armed_change_eases_from_the_drawn_value`: armed with `Arm::PANES` from A to B. At 110 ms,
    `drive` toward `C = (200,0,100,100)` armed again. The new tween's `from` equals the value drawn
    at 110 ms, and `at` at 110 ms is still that value (no jump).
  - `a_running_tween_is_retargeted_not_restarted`: armed A to B. At 50 ms, unarmed `drive` to C.
    At 220 ms the value is C.
  - `idle_tracks_ask_no_frame`: after a settle, `running(now)` is false.
  - `enter_starts_from_the_given_rect`.
- [ ] **Step 2: Run** `cargo test -p sh1ft --lib motion`. Expected: FAIL (module empty).
- [ ] **Step 3: Implement** the items listed under Interfaces.
- [ ] **Step 4: Run** `cargo test -p sh1ft --lib motion`. Expected: PASS.
- [ ] **Step 5: Commit** (after the audits): `feat(ui): add the motion core that eases rects`.

### Task 2: Pane cards drawn in motion, terminals at their destination

**Files:**
- Modify: `crates/sh1ft/src/panes.rs` (`body`, `card`, new `frames`)
- Modify: `crates/sh1ft/src/window.rs` (a `motion: PaneMotion` field, `after_change`, `render`,
  `minimize_leaf`, `restore_chip`, `fill_leaf`, `close_focused`)
- Create: `crates/sh1ft/src/panes/motion.rs` (`PaneMotion`, so `window.rs` does not grow more)
- Modify: `crates/sh1ft/src/macos.rs` (`reduce_motion`)

**Interfaces:**
- Consumes: Task 1 (`Tracks<Rect>`, `Arm`).
- Produces:
  - `pub(crate) struct PaneMotion`, with fields:
    - `cards: Tracks<Rect>` (key: leaf address);
    - `ring: Tracks<Rect>` (key `"ring"`);
    - `armed: Option<Arm>`;
    - `tab: Option<u64>` (the tab drawn last frame);
    - `shown: Vec<String>` (the leaves drawn last frame);
    - `fade: u64` (a nonce: Reduce motion fades and task switches).
  - `impl PaneMotion`:
    - `fn arm(&mut self, arm: Arm)` keeps an arm already set this frame.
    - `fn take_arm(&mut self) -> Option<Arm>`: under Reduce motion it returns `None` and bumps `fade`.
    - `fn running(&self, now: Instant) -> bool`
  - `pub(crate) fn frames(drawn: Rect, last: Rect) -> (Rect, Size)`: the card drawn at `drawn`
    (after `card()`), and the size the terminal is laid out at, `terminal_rect(card(last))`, never
    from `drawn`.
  - `#[cfg(target_os = "macos")] pub fn reduce_motion() -> bool` in `macos.rs`. It reads
    `[[NSWorkspace sharedWorkspace] accessibilityDisplayShouldReduceMotion]` through
    `objc2::msg_send!` on `class!(NSWorkspace)`. The other targets return `false`.

- [ ] **Step 1: Write the failing tests** in `panes.rs`:
  - `the_terminal_size_comes_from_the_destination`: for a `drawn` of 50 by 300 and a `last` of
    400 by 300, `frames(...).1` equals the size of `terminal_rect(card(last))`.
  - `a_settled_pane_draws_where_it_lies`: `drawn == last` gives `card(last)`.
- [ ] **Step 2: Run** `cargo test -p sh1ft --lib panes`. Expected: FAIL.
- [ ] **Step 3: Implement.**
  - `render` takes `let arm = self.motion.take_arm()` and calls `window.request_animation_frame()`
    when `self.motion.running(now)` after drawing.
  - `panes::body` takes `&mut PaneMotion`, `now` and `arm`. It runs `cards.drive(address, rect,
    now, arm)` for each target rect, and `ring.drive("ring", focused card, now, arm with the dur
    of Arm::RING)`.
  - Each card is placed at the drawn rect, with `overflow_hidden`. Its content div gets an explicit
    `w` and `h` from `frames(..).1`, anchored top left.
  - `after_change` calls `self.motion.arm(Arm::PANES)`. `minimize_leaf`, `restore_chip` and
    `fill_leaf` call `arm(Arm::SHELF)` first. `close_focused` and the core's pane close call
    `arm(Arm::CLOSE)` first.
  - The divider drag (`drag_to`) and the sidebar width drag never arm.
- [ ] **Step 4: Run** the panes, motion and window tests. Expected: PASS. Then
  `cargo test -p sh1ft`. Expected: all green.
- [ ] **Step 5: Real pass.**
  - Build the bundle with invented demo repos.
  - Run `n=0; trap 'n=$((n+1)); echo winch $n' WINCH; while :; do sleep 1; done` in a pane, then
    split with `cmd-d` and close with `cmd-w`.
  - Expected: the panes ease, and each split or close prints exactly one `winch` line in the
    watching pane. A window resize stays live.
- [ ] **Step 6: Commit** (after the audits): `feat(ui): ease pane moves and keep terminals at
  their final size`.

### Task 3: Panes entering and leaving: grow in, fly to and from the shelf, switch tasks

**Files:**
- Modify: `crates/sh1ft/src/panes/motion.rs`, `crates/sh1ft/src/panes.rs`,
  `crates/sh1ft/src/topbar.rs`, `crates/sh1ft/src/window.rs`

**Interfaces:**
- Consumes: Task 2.
- Produces:
  - `PaneMotion.chips: Rc<RefCell<Vec<(String, Bounds<Pixels>)>>>`, filled by the top bar on every
    paint with each shelf chip's leaf and bounds. A `canvas` child, absolute and `size_full`, in
    each chip.
  - `pub(crate) fn grow_from(target: Rect, sibling: Option<(Dir, bool)>) -> Rect`: a zero-extent
    rect on the edge `target` shares with its sibling. When the leaf is the second child, that is
    its leading edge; otherwise its trailing edge. `None` gives `target` unchanged.
  - `PaneMotion::leaving(&self, now_shown: &[String]) -> Vec<String>`: the leaves drawn last frame
    and not now.

- [ ] **Step 1: Write the failing tests:**
  - `a_second_child_grows_from_its_left_edge`: target `(100,0,100,100)` with `Some((Row, true))`
    gives `(100,0,0,100)`.
  - `a_first_child_grows_from_its_right_edge`
  - `a_column_child_grows_from_its_top_edge`
  - `a_new_tab_snaps_its_panes_in`: build a `PaneMotion` with `tab = Some(1)`, then drive the
    leaves of tab 2 armed. No card tween is running.
- [ ] **Step 2: Run** `cargo test -p sh1ft --lib panes`. Expected: FAIL.
- [ ] **Step 3: Implement** in `panes::body`.
  - **Another tab than last frame:** clear `cards` and `ring`, bump `fade`, and wrap the panes
    container in `with_animation(ElementId::NamedInteger("panes-in".into(), fade), Animation::new(FADE))` (`ElementId` has no 3-tuple `From`; `fade` is bumped on every tab change), opacity 0 to 1.
  - **The same tab, a leaf with no track:**
    - if it was a shelf chip last frame, `enter` from that chip's bounds, translated into panes
      container coordinates (subtract `center_origin_for(drawn sidebar width)`);
    - otherwise `enter` from `grow_from(target, layout.sibling(..).map(|(_, dir, second)| (dir, second)))`, with opacity rising with
      progress.
  - **A leaf of `leaving` that is now a shelf chip:** keep drawing its card, view included, flying
    to its chip's bounds. Until a chip has bounds, aim at a 0-size rect at the top bar's shelf
    start. Fade it out with progress, and drop its track when done. A leaving leaf that is not a
    chip (closed) is not drawn.
  - **The chip of a leaf in flight:** drawn at opacity 0, so its bounds measure, rising to 1 over
    the last third of the flight.
  - **Reduce motion:** no `enter` and no flight. The panes container fades on `fade`.
- [ ] **Step 4: Run** `cargo test -p sh1ft`. Expected: PASS.
- [ ] **Step 5: Real pass.**
  - Do minimize (`cmd-shift-m`), restore (`cmd-alt-1`), fill and unfill (`cmd-shift-enter`),
    `+ Add` a diff, and switch tasks (`cmd-1`, `cmd-2`).
  - Turn Reduce motion on in System Settings and repeat.
  - Capture a minimize frame by frame (`screencapture -x -o -l<id>` in a loop).
- [ ] **Step 6: Commit:** `feat(ui): fly panes to and from the shelf and fade task switches`.

### Task 4: The sidebar slides open and closed

**Files:**
- Modify: `crates/sh1ft/src/window.rs` (`sidebar_width`, `render`, `toggle_sidebar`,
  `end_sidebar_drag`), `crates/sh1ft/src/sidebar.rs`

**Interfaces:**
- Consumes: Task 1 (`Tween<f32>`), Task 2 (`frames`).
- Produces:
  - `WorkspaceWindow.sidebar_tween: Tween<f32>`, the drawn width. `shown_width` stays the final one.
  - `panes::body` gets both areas: the drawn area (from the drawn width), where the cards lie, and
    the final area (from `center_of(window, final width)`), from which the terminal sizes come.

- [ ] **Step 1: Write the failing test** in `window.rs` tests: `a_toggle_arms_the_sidebar_and_a_drag_does_not`.
  - After `toggle_sidebar`, the tween runs from the old width to 0.
  - After a width drag move, the tween is settled at the live width.
- [ ] **Step 2: Run** `cargo test -p sh1ft --lib window`. Expected: FAIL.
- [ ] **Step 3: Implement.**
  - `toggle_sidebar` and the collapse on a drag's release retarget the tween armed with
    `Arm::SIDEBAR`. A live drag sets it settled.
  - The sidebar is drawn at the drawn width with `overflow_hidden`. Its content keeps the width it
    has when open (`sidebar.width()` fitted), so rows are clipped, never reflowed.
  - Cards snap-follow the drawn area, since they are unarmed. Terminals size from the final area.
  - Under Reduce motion the width snaps and the panes container fades.
- [ ] **Step 4: Run** `cargo test -p sh1ft`. Expected: PASS.
- [ ] **Step 5: Real pass.** `cmd-b` twice with the `winch` watcher: one line per toggle. Then
  collapse by dragging under 160 px and release.
- [ ] **Step 6: Commit:** `feat(ui): slide the sidebar open and closed`.

### Task 5: Sections fold, the selection slides, the palette opens

**Files:**
- Modify: `crates/sh1ft/src/sidebar.rs` (`header`, `chevron`, `list`),
  `crates/sh1ft/src/sidebar/tasks.rs` (rows), `crates/sh1ft/src/window.rs` (`toggle_section`),
  `crates/sh1ft/src/palette/view.rs` (root)

**Interfaces:**
- Consumes: Task 1.
- Produces:
  - `WorkspaceWindow.folds: HashMap<String, (bool, Instant)>`, set by `toggle_section` (opening,
    when).
  - `WorkspaceWindow.rows: Rc<RefCell<HashMap<u64, Bounds<Pixels>>>>`, measured by a `canvas` in
    each task row, and `list_origin: Rc<Cell<Point<Pixels>>>`, measured by a `canvas` in the
    list's scroll content.
  - `WorkspaceWindow.highlight: Tracks<Rect>` (key `"selected"`), relative to the scroll content.

- [ ] **Step 1: Write the failing test** in `sidebar.rs`: `a_fold_animates_only_right_after_its_toggle`.
  - A pure `fn folding(folds, key, now) -> Option<(bool, f32)>` returns progress within
    `Arm::FOLD`.
  - It returns `None` after `Arm::FOLD`, and `None` for a section never toggled (no animation at
    start).
- [ ] **Step 2: Run** `cargo test -p sh1ft --lib sidebar`. Expected: FAIL.
- [ ] **Step 3: Implement.**
  - **Fold:** while `folding` is `Some`, the rows render inside a clipped container whose height
    goes between 0 and `rows * row height`. A closing section still renders its rows until it
    ends. The chevron's svg gets `with_transformation(Transformation::rotate(..))`, from 0 to a
    quarter turn.
  - **Highlight:** an absolute div under the rows in the scroll content, at
    `highlight.drive("selected", row - list_origin, now, arm)`. The arm is `Arm::HIGHLIGHT` when
    the selected id changed since last frame, else `None`. Rows no longer paint their own selected
    background. Until a row has bounds, the highlight is not drawn.
  - **Palette:** its root gets `with_animation(("palette-in", nonce), Animation::new(FADE)
    .with_easing(ease_out_quint()))`, with opacity 0 to 1 and `top` 4 px higher to its place. The
    nonce bumps on each open. It closes at once.
  - **Reduce motion:** the fold snaps, the highlight snaps, and the palette fades only.
- [ ] **Step 4: Run** `cargo test -p sh1ft`. Expected: PASS.
- [ ] **Step 5: Real pass.** Fold and unfold Working and Settled, select tasks by click and by
  `cmd-1` to `cmd-3` (with the list scrolled too), and open the palette.
- [ ] **Step 6: Commit:** `feat(ui): fold sections, slide the selection and ease the palette in`.

### Task 6: Swap and move panes in the tree

**Files:**
- Modify: `crates/sh1ft/src/layout.rs`, `crates/sh1ft/src/workspace.rs`

**Interfaces:**
- Produces:
  - `Layout::swap(&mut self, a: &str, b: &str) -> bool`, which keeps ratios.
  - `Direction::axis(self) -> Dir` and `Direction::forward(self) -> bool`, made `pub`.
  - `Workspace::swap_leaves(&mut self, a: &str, b: &str) -> bool`: both in the selected tab's
    tree; `a` takes the focus.
  - `Workspace::move_beside(&mut self, leaf: &str, target: &str, side: Direction) -> bool`: same
    tab, `leaf != target`. It removes `leaf` and inserts it at `target` on `side`, using `axis()`
    for the split and `forward()` for `after`. `leaf` takes the focus.
  - `Workspace::move_leaf_to(&mut self, leaf: &str, target: &str, side: Direction) -> bool`: the
    current `move_leaf` body, aimed at `target` and `side`.
    - Its diff pane follows `leaf`, on the far side of it in the same direction.
    - It returns false when `leaf` or `target` is unknown, or when both are in the same tab.
    - It sets `zoomed = false`.
  - `Workspace::move_leaf(leaf, to)` becomes `move_leaf_to(leaf, &focused_of(to), Direction::Right)`,
    so the palette keeps working.
  - `Workspace::move_focused(&mut self, dir: Direction, area: Rect) -> bool`: swap with
    `layout.neighbor(focused, dir, area)`. Not while zoomed.

- [ ] **Step 1: Write the failing tests** (layout.rs and workspace.rs):
  - `swap_exchanges_two_leaves_and_keeps_ratios`
  - `swapping_an_absent_leaf_does_nothing`
  - `move_beside_puts_the_leaf_on_that_side` (all four sides)
  - `moving_a_pane_beside_itself_does_nothing`
  - `moving_beside_the_only_sibling_keeps_both`
  - `move_leaf_to_brings_its_diff_and_unzooms`
  - `a_move_to_a_gone_leaf_does_nothing`
  - `move_focused_swaps_with_the_neighbor`
  - the existing `move_leaf` tests stay green
- [ ] **Step 2: Run** `cargo test -p sh1ft --lib layout workspace`. Expected: FAIL.
- [ ] **Step 3: Implement** the items listed under Interfaces.
- [ ] **Step 4: Run** `cargo test -p sh1ft`. Expected: PASS (palette `move_leaf` tests included).
- [ ] **Step 5: Commit:** `feat(ui): swap and move panes beside one another`.

### Task 7: The move keys

**Files:**
- Modify:
  - `crates/sh1ft/src/window.rs` (actions `MovePaneLeft`, `MovePaneDown`, `MovePaneUp`,
    `MovePaneRight`, and their listeners);
  - `crates/sh1ft/src/keymap.rs`;
  - `crates/sh1ft/src/palette/mod.rs` (ACTIONS);
  - `crates/sh1ft/src/hints.rs`;
  - `docs/integrations/config.md`.

**Interfaces:**
- Consumes: Task 6 (`move_focused`), Task 2 (`arm`).
- Produces:
  - Actions named `move_pane_left`, `move_pane_down`, `move_pane_up`, `move_pane_right`.
  - Default keys `cmd-alt-shift-left`, `cmd-alt-shift-down`, `cmd-alt-shift-up` and
    `cmd-alt-shift-right`.
  - Prefix keys `ctrl-h`, `ctrl-j`, `ctrl-k`, `ctrl-l` (repeatable, as resize is).
  - Palette labels "Move pane left", "Move pane down", "Move pane up", "Move pane right".

- [ ] **Step 1: Write the failing tests** in keymap.rs and hints.rs. Each new name parses, each
  default key runs its action, the prefix keys repeat, and the hints list "Move pane left".
- [ ] **Step 2: Run** `cargo test -p sh1ft --lib keymap hints palette`. Expected: FAIL.
- [ ] **Step 3: Implement.** Grow the `NAMED` arrays (30 to 34 and 21 to 25), and extend `repeatable()` (today `starts_with("resize_")`) to `move_pane_`. The listener arms
  `Arm::DROP` and goes through `select_with` with `move_focused(dir, self.center_area())`. Document
  the keys in `config.md`'s tables.
- [ ] **Step 4: Run** `cargo test -p sh1ft`. Expected: PASS. Check that no default key collides
  (the existing duplicate-key test).
- [ ] **Step 5: Commit:** `feat(ui): move the focused pane with cmd-alt-shift-arrows`.

### Task 8: Gesture 1, drag a pane by its bar

**Files:**
- Create: `crates/sh1ft/src/panes/drag.rs`
- Modify: `crates/sh1ft/src/panes.rs` (`bar`, `body`), `crates/sh1ft/src/window.rs`

**Interfaces:**
- Consumes: Task 6 (`swap_leaves`, `move_beside`), Task 1 (`Tracks`, `Arm::PREVIEW`), Task 2.
- Produces:
  - `#[derive(Clone)] pub(crate) struct PaneDrag { pub leaf: String, pub tab: u64 }`
  - `#[derive(Clone, Copy, Debug, PartialEq)] pub(crate) enum Zone { Side(Direction), Swap }`
  - `pub(crate) fn zone(card: Rect, x: f32, y: f32, swap: bool) -> Zone`. The middle third of both
    axes is `Swap` when `swap`. Otherwise the side nearest the pointer, by the card's diagonals:
    compare `(x - cx) / w` with `(y - cy) / h`.
  - `pub(crate) fn preview(card: Rect, zone: Zone) -> Rect`: the whole card for `Swap`, its half on
    that side otherwise.
  - `pub(crate) struct Ghost { icon: &'static str, title: SharedString }`, which implements
    `Render`: a bar-sized pill in `c.raised`, a hairline and a shadow.
  - `WorkspaceWindow.drop: Option<(String, Zone)>` and `WorkspaceWindow.drag_source:
    Option<String>`.

- [ ] **Step 1: Write the failing tests** in `drag.rs`:
  - `the_center_third_swaps`
  - `each_side_by_its_diagonal` (four points)
  - `without_swap_the_center_takes_the_nearest_side`
  - `a_side_preview_is_that_half`
  - `a_swap_preview_is_the_whole_card`
- [ ] **Step 2: Run** `cargo test -p sh1ft --lib drag`. Expected: FAIL.
- [ ] **Step 3: Implement.**
  - The bar gets `.id(...)` and `on_drag(PaneDrag, |d, _, _, cx| cx.new(|_| Ghost{..}))` only
    when the tab is not zoomed and `visible().len() > 1`. Bar buttons `stop_propagation` on mouse
    down, so the drag never starts from them.
  - The panes container gets `on_drag_move::<PaneDrag>`. With the pointer in the container's
    bounds, it hit-tests the final cards (excluding the source, same tab only) and sets
    `drop = Some((leaf, zone(.., swap: true)))` and `drag_source`, then notifies on a change.
  - `on_drop::<PaneDrag>`:
    - arms `Arm::DROP`;
    - sets the dropped leaf's `enter` source to the preview's drawn rect;
    - runs `select_with` with `swap_leaves` or `move_beside`;
    - clears `drop` and `drag_source`.
  - `render` clears both when `!cx.has_active_drag()`.
  - The source card draws at opacity 0.4.
  - The preview is an absolute div over the cards and under the ring: `c.accent` at 15 % fill and
    a 1.5 px `c.accent` border, at `PANE_RADIUS`. Its rect comes from
    `motion.cards.drive("preview", preview(..), now, Some(Arm::PREVIEW))`.
- [ ] **Step 4: Run** `cargo test -p sh1ft`. Expected: PASS.
- [ ] **Step 5: Real pass.**
  - With three panes: swap two, drop on each side, drop on itself, drop on the top bar, and press
    on a bar without moving (it focuses).
  - A bar button press still only clicks.
  - Screenshot a preview in light and dark.
- [ ] **Step 6: Commit:** `feat(ui): reorder panes by dragging their bar`.

### Task 9: Gesture 2, drag a sidebar task into the split

**Files:**
- Modify: `crates/sh1ft/src/sidebar/tasks.rs`, `crates/sh1ft/src/panes.rs`,
  `crates/sh1ft/src/panes/drag.rs`, `crates/sh1ft/src/window.rs`

**Interfaces:**
- Consumes: Task 8 (`Zone`, `zone`, `preview`, `Ghost`, `drop`), Task 6 (`move_leaf_to`).
- Produces: `#[derive(Clone)] pub(crate) struct RowDrag { pub task: u64 }`.

- [ ] **Step 1: Write the failing test** in `window.rs` tests: `a_row_drop_moves_the_tasks_focused_pane_beside_the_target`.
  - It goes through a `pub(crate) fn drop_row(&mut self, task: u64, target: &str, zone: Zone, ..)`
    helper.
  - It also checks that a task no longer there does nothing.
- [ ] **Step 2: Run.** Expected: FAIL.
- [ ] **Step 3: Implement.**
  - Each sidebar row except the selected one gets `on_drag(RowDrag, ..)`, with a ghost of its
    title and agent icon. A click still selects.
  - The panes container gets `on_drag_move::<RowDrag>`, hit-testing the selected tab's visible
    cards with `zone(.., swap: false)`.
  - `on_drop::<RowDrag>` arms `Arm::DROP`, then `drop_row`. `drop_row` resolves the task's
    focused leaf when dropped; a gone task or leaf means nothing happens. Then it calls
    `move_leaf_to`.
  - When the selected tab is zoomed, its one visible card is the target.
- [ ] **Step 4: Run** `cargo test -p sh1ft`. Expected: PASS.
- [ ] **Step 5: Real pass.**
  - Drag a task onto each side of a pane, onto a filled task, and onto the sidebar (no change).
  - Let a fake agent exit mid-drag: the drop does nothing.
- [ ] **Step 6: Commit:** `feat(ui): drag a task from the sidebar into the split`.

### Task 10: Documentation, the full pass, frame times

**Files:**
- Modify: `docs/integrations/gpui.md`

- [ ] **Step 1: Document** a "Motion" section in `gpui.md`:
  - the `motion` tracks, and arm against snap (why a resize stays live);
  - terminals at their destination size;
  - Reduce motion;
  - GPUI drag and drop as used here (`on_drag_move` on the container, why the drop target lives on
    the window).
- [ ] **Step 2: Full real pass** on the bundle:
  - every row of the spec's motion table, both gestures and their keys;
  - Reduce motion on and off;
  - widths 623 and 1280 px;
  - light and dark.
  - Tune durations by eye within 250 ms, and say which ones changed.
- [ ] **Step 3: Frame times.** Log frame intervals during a minimize with four terminal panes
  against an idle baseline (a temporary `eprintln!` of `Instant` deltas in `render`, removed before
  the commit). Expected: no interval above 2 frames at the display rate. While idle, no render
  happens without input.
- [ ] **Step 4: Run** `cargo test --workspace --exclude xtask`,
  `cargo clippy -p sh1ft --all-targets` and `cargo fmt --check`. Expected: all clean.
- [ ] **Step 5: Commit:** `docs(ui): document motion and drag and drop`.
