# Sidebar Top Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Give sh1ft a real Shift-key app icon and brand row, a sidebar that collapses and
resizes, and a focus ring drawn outside the pane.

**Architecture:** The width logic is pure functions in a new `sidebar/width.rs`, saved through
`SidebarPrefs` in `ui.json`. `WorkspaceWindow` reads the live width everywhere the constant
`sidebar::WIDTH` was read. The handle follows the pane divider drag pattern in `window.rs`.

**Tech Stack:** Rust 2024, GPUI 0.2.2, Phosphor icons, `iconutil`.

**Spec:** `docs/superpowers/specs/2026-12-17-sidebar-top-design.md`

## Global Constraints

- Build commands are prefixed with `PATH="$(brew --prefix zig@0.15)/bin:$PATH"`.
- Width: default 272, minimum 220, maximum 420, hide threshold 160 px.
- Brand: tile 20 px, starting 14 px right of `TRAFFIC_LIGHTS_RIGHT`, 8 px gap, name "sh1ft"
  15 px bold, both centered on `TRAFFIC_LIGHTS_MIDDLE`, whole pixels at 1x.
- Collapse button 28 × 28, Phosphor `sidebar-simple`, tooltips "Hide sidebar" / "Show sidebar".
- Action `toggle_sidebar`, default `cmd-b`, palette label "Toggle Sidebar".
- Focus ring 2 px (`FOCUS_RING`), outside the card, radius `PANE_RADIUS + FOCUS_RING`.
- `ui.json` stays version 3; new keys `width` and `collapsed` in `SidebarPrefs`, both
  `#[serde(default)]`.
- Code, comments, commits and docs in English, no em dashes, no mention of assistants.
- Implementers never commit and never run audits: they stop at a green suite and report. The
  lead commits each task (scope `ui`).
- Checks before reporting: `cargo test --workspace --no-fail-fast`, `cargo clippy --workspace
  --all-targets --exclude gpui-terminal -- -D warnings`, `cargo fmt -p sh1ft -p sh1ft-config
  --check`.

## Review Focus

1. A `ui.json` with `width: -5`, `1e9` or `NaN`: the sidebar shows at 220, 420 and 272. Test in
   Task 2.
2. A window narrower than 220 + the panes' minimum: the sidebar stays at 220 and the drag cannot
   go wider. Test in Task 2 (`clamp_width` with a cap under 220).
3. Collapsed then relaunched: still collapsed, and showing it restores the old width. Test in
   Task 3.
4. Clicking a terminal right of the sidebar after a resize lands on the right cell (hit tests use
   the live width). Test in Task 3.
5. A focused pane at the main area's edge: the ring is fully drawn, not cut. Checked in the real
   pass of Task 5.

---

### Task 1: App icon and brand row

**Files:**
- Modify: `crates/sh1ft/resources/AppIcon.svg`, `crates/sh1ft/resources/AppIcon.icns`
- Modify: `crates/sh1ft/assets/brand/sh1ft-mark.svg`
- Modify: `crates/sh1ft/src/theme.rs` (brand constants), `crates/sh1ft/src/sidebar.rs` (`brand`)
- Modify: `crates/sh1ft/tests/window.rs` (`an_empty_sidebar_keeps_its_sections_and_names_the_app`)
- Modify: `docs/build/toolchain.md` (icon recipe)

**Interfaces:**
- Produces: `theme::BRAND_TILE: f32 = 20.`, `theme::BRAND_GAP: f32 = 14.`,
  `theme::BRAND_NAME_GAP: f32 = 8.`, `theme::BRAND_NAME: f32 = 15.`. `BRAND_ROW` and
  `BRAND_MARK_GAP` are removed.

- [ ] **Step 1: Update the window test**: the mark at `left = TRAFFIC_LIGHTS_RIGHT + BRAND_GAP`,
  size `BRAND_TILE` square, top a whole pixel; the name at `left + BRAND_TILE + BRAND_NAME_GAP`;
  both middles within 0.5 px of `TRAFFIC_LIGHTS_MIDDLE`.
- [ ] **Step 2: Run it, expect a compile failure** on the new constants.
  Run: `cargo test -p sh1ft --test window an_empty_sidebar`
- [ ] **Step 3: Redraw `AppIcon.svg`** from the spec's "App icon" values; the board's `icon1`
  symbol (scratchpad copy: `/private/tmp/claude-502/s/891926942838/scratchpad/logo-canvas/project/AppIcon.dc.html`)
  is the reference. Regenerate the `.icns` with a renderer that draws gradients and drop
  shadows like a browser (for example headless Chrome or `qlmanage`, not ImageMagick's MSVG),
  then `iconutil`. Update the recipe in `docs/build/toolchain.md`.
- [ ] **Step 4: Redraw `sh1ft-mark.svg`** as the flattened 20 px icon: ink tile, cap side,
  cap top, hollow glyph, own colors, no filters. Draw it in `brand` without `text_color`
  tinting (GPUI's `svg()` tints: use `img()` with the SVG asset if `svg()` cannot keep colors).
- [ ] **Step 5: Set the name** at `BRAND_NAME` px, `FontWeight::BOLD`, line height `BRAND_TILE`,
  letter spacing -0.02 em if GPUI's text style offers it, else none.
- [ ] **Step 6: Run the suite, clippy and fmt; bundle with `cargo xtask bundle`** and report.

### Task 2: Width rules and saved state

**Files:**
- Create: `crates/sh1ft/src/sidebar/width.rs` (declared from `sidebar.rs`)
- Modify: `crates/sh1ft/src/workspace.rs` (`SidebarPrefs`)
- Modify: `crates/sh1ft/src/theme.rs`, `crates/sh1ft/src/sidebar.rs` (`WIDTH` moves to theme)

**Interfaces:**
- Produces in `theme.rs`: `SIDEBAR_WIDTH = 272.`, `SIDEBAR_MIN = 220.`, `SIDEBAR_MAX = 420.`,
  `SIDEBAR_HIDE_BELOW = 160.`. `sidebar::WIDTH` is removed.
- Produces in `sidebar/width.rs`:
  - `pub fn clamp_width(width: f32, cap: f32) -> f32`: not finite gives `SIDEBAR_WIDTH`;
    otherwise `width.min(SIDEBAR_MAX).min(cap).max(SIDEBAR_MIN)` (the minimum wins).
  - `pub enum Drag { Width(f32), Hide }` and `pub fn drag_to(pointer_x: f32, cap: f32) -> Drag`:
    `Hide` when `pointer_x < SIDEBAR_HIDE_BELOW`, else `Width(clamp_width(pointer_x, cap))`.
- Produces in `SidebarPrefs`: fields `width: Option<f32>`, `collapsed: bool` (serde default);
  `pub fn width(&self) -> f32` (stored width through `clamp_width(_, f32::INFINITY)`, absent
  gives 272); `pub fn set_width(&mut self, width: f32)` (272 stores `None`);
  `pub fn toggle_collapsed(&mut self)`.

- [ ] **Step 1: Write the failing tests** in `width.rs`:
  `clamp_width(500., 1e4) == 420.`, `clamp_width(100., 1e4) == 220.`,
  `clamp_width(300., 250.) == 250.`, `clamp_width(300., 150.) == 220.`,
  `clamp_width(f32::NAN, 1e4) == 272.`; `drag_to(159., 1e4) == Drag::Hide`,
  `drag_to(160., 1e4) == Drag::Width(220.)`, `drag_to(330., 1e4) == Drag::Width(330.)`.
  In `workspace.rs`: a `ui.json` without the keys loads with `width() == 272.` and
  `collapsed == false`; `width: -5` gives 220, `1e9` gives 420; a saved width 300 with
  `collapsed: true` round-trips both.
- [ ] **Step 2: Run them, expect failures.** Run: `cargo test -p sh1ft width`
- [ ] **Step 3: Implement** the constants, functions and fields above; replace every use of
  `sidebar::WIDTH` with `theme::SIDEBAR_WIDTH` for now (Task 3 makes them live).
- [ ] **Step 4: Run the suite, clippy and fmt** and report.

### Task 3: Live width, collapse and `toggle_sidebar`

**Files:**
- Modify: `crates/sh1ft/src/window.rs` (`CENTER_ORIGIN`, `center_of`, render, hit tests)
- Modify: `crates/sh1ft/src/sidebar.rs` (band: collapse button; width from input)
- Modify: `crates/sh1ft/src/topbar.rs` (show button with dot, left inset when collapsed)
- Modify: `crates/sh1ft-config/src/keys.rs`, `crates/sh1ft/src/keymap.rs`,
  `crates/sh1ft/src/palette/mod.rs`
- Add: `crates/sh1ft/assets/icons/sidebar-simple.svg` (Phosphor regular)
- Test: `crates/sh1ft/tests/window.rs`, `crates/sh1ft/src/keymap.rs` tests

**Interfaces:**
- Consumes: Task 2's `SidebarPrefs::width`, `collapsed`, `toggle_collapsed`.
- Produces: `WorkspaceWindow::sidebar_width(&self) -> f32` (0 when collapsed);
  `WorkspaceWindow::center_origin(&self) -> (f32, f32)` replacing `CENTER_ORIGIN` (x is the
  width, or `MAIN_PAD` when collapsed; y unchanged); `center_of(window, sidebar_width)`;
  `WorkspaceWindow::toggle_sidebar(&mut self, cx)` which saves `ui.json`; action `ToggleSidebar`.
  `SidebarInput` gains `width: f32`. Debug selectors: `"sidebar-collapse"`, `"sidebar-show"`,
  `"sidebar-show-dot"`.

- [ ] **Step 1: Write the failing tests.** Keymap: `fires(&us, "cmd-b", &ToggleSidebar)`.
  Window tests: after `ToggleSidebar`, `debug_bounds("sidebar")` is `None`,
  `"sidebar-show"`'s left is `TRAFFIC_LIGHTS_RIGHT + 10.`; a second toggle brings the sidebar
  back at its old width; with a pane in Needs you, `"sidebar-show-dot"` exists while collapsed;
  the selected terminal's view origin x equals `center_origin().0 + card inset` both shown at
  300 px and collapsed (hit tests and layout agree).
- [ ] **Step 2: Run them, expect failures.**
- [ ] **Step 3: Implement.** Collapsed: no sidebar child; the main area gets `pl(MAIN_PAD)`;
  the top bar's first child is the show button, the bar inset so the button starts at
  `TRAFFIC_LIGHTS_RIGHT + 10` from the window's left. The dot is 6 px in `c.attention`, ringed
  by the button's fill, shown when any pane of the workspace has `pane_section == Attention`.
  Shown: the collapse button at the band's right end, inset `SIDEBAR_INSET`, muted icon, hover
  fill, tooltip with the shortcut's caps.
- [ ] **Step 4: Run the suite, clippy and fmt** and report.

### Task 4: Drag handle

**Files:**
- Modify: `crates/sh1ft/src/sidebar.rs` (handle element), `crates/sh1ft/src/window.rs`
  (drag state next to `dragging`)
- Test: `crates/sh1ft/tests/window.rs`

**Interfaces:**
- Consumes: Task 2's `drag_to`, `clamp_width`, `set_width`; Task 3's `sidebar_width`.
- Produces: `WorkspaceWindow::sidebar_drag: Option<f32>` (live width while held); the cap
  is `viewport width - MAIN_PAD - narrowest width the selected tab's layout can take`
  (`min_pane(..).0` times its column count, or one pane). Debug selectors `"sidebar-handle"`,
  `"sidebar-width-chip"`.

- [ ] **Step 1: Write the failing window tests**: dragging `"sidebar-handle"` to x = 330 then
  releasing leaves the sidebar 330 wide and `ui.json` holding 330; dragging to x = 100 and
  releasing collapses it with the stored width unchanged; a double-click resets to 272.
- [ ] **Step 2: Run them, expect failures.**
- [ ] **Step 3: Implement.** 6 px handle centered on the edge, under the band, resize cursor
  (`CursorStyle::ResizeLeftRight`), a 2 px `c.accent` line on hover and while held. While held
  the sidebar draws at the live width (never under 220) and the chip shows "<n> px", or "Hide"
  once the pointer is under 160. The layout follows on every move as the divider drag does;
  `ui.json` is written once, on release.
- [ ] **Step 4: Run the suite, clippy and fmt** and report.

### Task 5: Focus ring outside the card, docs

**Files:**
- Modify: `crates/sh1ft/src/panes.rs` (`focus_ring` and where it is placed)
- Modify: `docs/integrations/gpui.md`, `docs/integrations/config.md`
- Test: `crates/sh1ft/tests/window.rs`

- [ ] **Step 1: Write the failing window test**: with two panes, the focused card's terminal
  view origin equals the unfocused one's offset by their layout rects only (same inset), and the
  `"focus-ring"` bounds are the card's grown by `FOCUS_RING` on each side.
- [ ] **Step 2: Run it, expect a failure.**
- [ ] **Step 3: Implement**: the ring is a sibling of the card in the leaf's layout rect,
  absolutely placed at the card's rect grown by `FOCUS_RING`, radius `PANE_RADIUS + FOCUS_RING`.
- [ ] **Step 4: Update the docs**: `gpui.md` (brand row, collapse, width rules, ring outside);
  `config.md` (`toggle_sidebar`, `cmd-b`).
- [ ] **Step 5: Run the suite, clippy and fmt; bundle** and report.
