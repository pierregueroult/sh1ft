# Milestone 3 Daily Driver Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make sh1ft able to replace Ghostty plus tmux for daily use: splits, two keyboard modes, mouse and clipboard, vi copy mode and search, command palette, the user's Ghostty look, a polished chrome.

**Architecture:** A new pure crate `sh1ft-config` reads Ghostty's config then sh1ft's own file. `sh1ft-term` gains appearance, mouse encoding, text-anchored selection, copy mode and search. `sh1ft` gains a layout tree per tab (client-side splits kept in `ui.json` v2), a keymap with a prefix state machine, a palette, and a theme module deriving the chrome from the terminal theme.

**Tech Stack:** Rust 2024, GPUI 0.2.2, libghostty-vt 0.2.2 (Zig 0.15 first in PATH), herdr-core 0.1.23 as a separate process.

**Spec:** `docs/superpowers/specs/2026-12-08-milestone-3-daily-driver-design.md`

## Global Constraints

- Build and test: `PATH="$(brew --prefix zig@0.15)/bin:$PATH" cargo test -p <crate>`; product crates are `sh1ft`, `sh1ft-term`, `sh1ft-hc`, `sh1ft-agents`, `sh1ft-config`. Format with `cargo fmt -p <crate>`, never `--all`. Clippy with `-p`.
- No new external dependency without the owner's approval (fuzzy matcher and file change check written in house). `serde`, `serde_json`, `anyhow`, `futures` are already in the workspace.
- Commits: conventional, scopes `runtime`, `terminal`, `ui`, `context`, `deps`, `repo`; no `Co-Authored-By`; no AI mention; no em dash; 3 audits (code, security, performance) on the frozen staged diff before each commit; commits pre-approved by the owner.
- `TERM_PROGRAM` stays `ghostty`; sh1ft never writes into Ghostty's config or any user file but its own `~/.config/sh1ft/config` (and only when the user asks: "Open config file" creates it empty with a comment header if missing).
- OSC 52 reads always refused; writes bounded to 1 MiB.
- e2e runs: temp HOME, `open -n --env HOME=...`, osascript keystrokes only with a frontmost-PID check in the same call, screenshots of the sh1ft window only (`screencapture -x -o -l<winid>`).
- Default keymap values, prefix defaults, the action names and the derived color mixes are the spec's, verbatim.

## Review Focus

1. A Ghostty config the parser has never seen (unknown keys, Ghostty-only actions in `keybind`, `config-file` cycles, a theme name that exists nowhere): sh1ft must start with defaults and list problems, never crash or refuse to start.
2. Closing panes in every position of a nested split (first, second, only child of the root, while zoomed): the tree stays valid, focus lands on a live pane, `ui.json` round-trips.
3. The prefix key while a program uses the kitty keyboard protocol or the alternate screen (vim, Claude Code): `ctrl+a` is captured, prefix twice sends exactly what `ctrl+a` would have sent to that program.
4. Mouse reporting toggled by the program mid-drag, and the wheel on the alternate screen with and without tracking: no stuck button state, no scroll of the local scrollback while a program owns the mouse.
5. Copy mode while output keeps arriving (a `yes` flood): the cursor and selection stay on the same text, the view does not jump, leaving copy mode returns to the bottom.

Each line has a test in the task that owns the code (Tasks 1, 4, 6, 7, 9).

---

### Task 1: `sh1ft-config` crate

**Files:**
- Create: `crates/sh1ft-config/Cargo.toml` (deps: none beyond std; dev-deps: `tempfile` already in the workspace lock, check before adding), `crates/sh1ft-config/src/lib.rs`, `src/parse.rs`, `src/theme.rs`, `src/keys.rs`, `src/themes/` (built-in theme files: `catppuccin-latte.conf`, `catppuccin-frappe.conf`, `catppuccin-macchiato.conf`, `catppuccin-mocha.conf`, `sh1ft-dark.conf`, `sh1ft-light.conf`, plus `LICENSE-catppuccin`)
- Test: `crates/sh1ft-config/tests/config.rs`, fixtures under `crates/sh1ft-config/tests/fixtures/`

**Interfaces:**
- Produces:
  - `pub struct Sources { pub ghostty: Vec<PathBuf>, pub sh1ft: PathBuf, pub theme_dirs: Vec<PathBuf> }` and `Sources::for_home(home: &Path, xdg_config: Option<&Path>) -> Sources` (ghostty paths and theme dirs per the spec, the Ghostty.app themes dir `/Applications/Ghostty.app/Contents/Resources/ghostty/themes` last).
  - `pub fn load(sources: &Sources) -> Config`.
  - `pub struct Config { pub font_family: Option<String>, pub font_size: f32 /*13*/, pub cell_height: CellAdjust, pub theme: ThemeChoice, pub overrides: Colors, pub background_opacity: f32 /*1.0*/, pub blur: bool, pub padding: (f32, f32) /*(8,6)*/, pub cursor: CursorConfig, pub copy_on_select: CopyOnSelect, pub clipboard_write: bool, pub paste_protection: bool /*true*/, pub scrollback_lines: usize /*10_000*/, pub keymap: KeymapMode, pub prefix: Trigger /*ctrl+a*/, pub prefix_repeat_ms: u64 /*500*/, pub keybinds: Vec<(Trigger, BindAction)>, pub prefix_binds: Vec<(Trigger, BindAction)>, pub clear_prefix_defaults: bool, pub problems: Vec<Problem>, pub files: Vec<(PathBuf, Option<SystemTime>)> }`.
  - `pub enum CellAdjust { Points(f32), Percent(f32) }`, `pub enum ThemeChoice { Single(String), LightDark { light: String, dark: String } }` (default `LightDark { light: "sh1ft-light", dark: "sh1ft-dark" }`).
  - `pub struct Colors { pub background: Option<Rgb>, pub foreground: Option<Rgb>, pub cursor: Option<Rgb>, pub selection_background: Option<Rgb>, pub selection_foreground: Option<Rgb>, pub palette: [Option<Rgb>; 256] }` with `fn layered(&self, over: &Colors) -> Colors`; `pub struct Rgb(pub u8, pub u8, pub u8)`.
  - `pub fn resolve_theme(config: &Config, dark: bool, theme_dirs: &[PathBuf]) -> (Colors, Vec<Problem>)`: theme file colors (lookup order: dirs in order, then built-ins), then `config.overrides` on top; a missing theme gives the built-in default for that appearance plus a problem.
  - `pub struct CursorConfig { pub style: CursorStyle /*Block*/, pub blink: bool /*true*/, pub opacity: f32 /*1.0*/ }`, `pub enum CopyOnSelect { Off, Primary, Clipboard }` (Ghostty `true` means its primary selection; macOS has none, so `true` and `clipboard` both copy to the clipboard: `Primary` is kept only to show the value read), `pub enum KeymapMode { Default, Prefix }`.
  - `pub struct Trigger { pub key: String, pub ctrl: bool, pub alt: bool, pub shift: bool, pub cmd: bool }` with `Trigger::parse(&str) -> Result<Trigger, String>` (Ghostty names: `super`/`cmd`/`command`, `ctrl`/`control`, `alt`/`opt`/`option`, `shift`; keys lower-cased; `enter`, `escape`, `tab`, `space`, `backspace`, arrows `left` `right` `up` `down`, `bracket_left` `[`, named or literal characters) and `Trigger::to_gpui(&self) -> String` (`cmd-shift-d`).
  - `pub enum BindAction { Action(String, Option<u32>), Text(String), Unbind, Ignored(String) }`: `goto_tab:3` gives `Action("goto_tab", Some(3))`; `text:\x1b\r` unescapes Ghostty's Zig-style escapes (`\n \r \t \\ \xHH \u{...}`); a known Ghostty action that sh1ft does not implement is `Ignored`.
  - `pub const ACTIONS: &[&str]` the spec's action names.
  - `pub struct Problem { pub file: Option<PathBuf>, pub line: Option<usize>, pub message: String }`.
  - `pub fn changed(config: &Config) -> bool`: true when any file's modification time differs from the one recorded (missing then present counts).

- [ ] **Step 1: Failing tests** in `tests/config.rs`:
  - `empty_sources_give_defaults` (no files: `font_size == 13.`, `keymap == Default`, `prefix` is `ctrl+a`, no problems)
  - `owner_ghostty_config_is_read` (fixture copying the owner's keys listed in the spec context: `font-family = JetBrainsMonoNerdFont`, `font-size = 14`, `adjust-cell-height = 2`, `theme = light:catppuccin-latte.conf,dark:catppuccin-macchiato.conf`, `background-opacity = 0.75`, `background-blur-radius = 40`, `window-padding-x = 10`, `window-padding-y = 8`, `cursor-style = bar`, `cursor-style-blink = true`, `cursor-opacity = 0.8`, `copy-on-select = clipboard`, `scrollback-limit = 25000000`, `keybind = shift+enter=text:\\\n\r`, `quick-terminal-position = top`): each value lands; the theme names drop `.conf`; `scrollback_lines == 100_000` (clamped); the keybind is `Text("\\\n\r")`; `quick-terminal-position` is silently ignored; no problems
  - `sh1ft_file_wins_over_ghostty` (`font-size = 12` in sh1ft's file over 14)
  - `config_file_includes_follow_and_cycles_are_refused` (a includes b, b includes a: values of both, one problem naming the cycle; `?missing` optional include gives no problem; a required missing include gives one)
  - `unknown_sh1ft_action_is_a_problem_with_line` (`keybind = cmd+k=frobnicate` in sh1ft's file: problem at line N; the same line in Ghostty's file with a Ghostty action like `toggle_quick_terminal` is `Ignored`, no problem)
  - `bad_values_are_problems_not_crashes` (`font-size = big`, `background = #zzz`, `palette = 300=#ffffff`: three problems, defaults kept)
  - `theme_lookup_order` (same theme name in two dirs: the first wins; `foo.conf` found as written, `foo` found as `foo.conf` and the reverse; absent from dirs: built-in; absent everywhere: built-in default plus a problem)
  - `theme_files_give_colors_only` (a theme file holding `keybind = cmd+k=text:x` and `config-file = other`: no keybind, no include, no problem)
  - `light_dark_resolution` (`resolve_theme` with `dark` true and false gives Macchiato and Latte backgrounds `#24273a` and `#eff1f5`)
  - `overrides_layer_on_theme` (`background = #000000` in config over a theme)
  - `trigger_parse_and_gpui_names` (`super+shift+d` gives `cmd-shift-d`; `ctrl+a` gives `ctrl-a`; `shift+enter` gives `shift-enter`; `ctrl+bracket_left` gives `ctrl-[`)
  - `prefix_binds_and_clear` (`prefix = ctrl+b`, `prefix-bind = clear`, `prefix-bind = v=split_right`)
  - `clipboard_write_ask_means_deny`, `changed_sees_a_new_mtime` (write, load, rewrite with a later mtime via `File::set_modified`: `changed` true; untouched: false)
- [ ] **Step 2: Run** `cargo test -p sh1ft-config`. Expected: FAIL (crate items missing).
- [ ] **Step 3: Implement** the parser line by line (`key = value`, trim, `#` comments only at line start, empty value resets the key to default as in Ghostty), the layering by reading files in order into one key list, includes with a visited set and a depth cap of 8, theme parsing with the same parser, built-ins via `include_str!`. Catppuccin files copied from the official Catppuccin Ghostty port (MIT), with its license file; sh1ft-dark and sh1ft-light are original calm palettes (background `#16181d` / `#f7f7f5`).
- [ ] **Step 4: Run** `cargo test -p sh1ft-config`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(ui): read the ghostty config and sh1ft's own on top` (adds the crate to the workspace; Cargo.lock updated).

### Task 2: Terminal appearance from the config

**Files:**
- Create: `crates/sh1ft-term/src/appearance.rs`
- Modify: `crates/sh1ft-term/src/{lib.rs,model.rs,element.rs,view.rs,rows.rs}`, `crates/sh1ft/src/{app.rs,window.rs,main.rs}`, `crates/sh1ft/Cargo.toml` (path dep `sh1ft-config`), `crates/sh1ft-term/Cargo.toml` (no config dep: appearance is a plain struct)
- Test: `crates/sh1ft-term/src/view_tests.rs`, `crates/sh1ft/tests/appearance.rs`

**Interfaces:**
- Consumes: `sh1ft_config::{Config, Colors, resolve_theme, CursorConfig}`.
- Produces:
  - `sh1ft_term::Appearance { font_family: SharedString /*"Menlo"*/, font_size: f32, line_height: f32, padding: (f32, f32), background: Rgb, foreground: Rgb, cursor: Option<Rgb>, selection_bg: Rgb, selection_fg: Option<Rgb>, palette: [Rgb; 256], cursor_style: CursorShape, cursor_blink: bool, cursor_opacity: f32, background_opacity: f32 }` with `Default` = today's look; `pub fn line_height_for(font_size: f32, adjust: CellAdjust) -> f32` lives in `sh1ft` (`round(font_size * 1.3) + adjust` points, or `* (1 + p/100)`).
  - `sh1ft_term::Appearance` as a GPUI `Global`; `TerminalModel::apply(&mut self, a: &Appearance)` sets the default palette, fg, bg, cursor color and style through libghostty-vt's `set_default_*`; `metrics` and `grid_for` read font and line height from the global and subtract the padding.
  - `sh1ft::appearance::{appearance_from(config: &Config, colors: &Colors) -> Appearance, install(cx: &mut App, config: Config)}`: sets the global, observes window appearance to re-resolve light and dark, and notifies every view.
  - `sh1ft::appearance::ConfigState` global (`config: Config`, `sources: Sources`) and an action `ReloadConfig` handled at app level: reload when `changed`, re-install.
- [ ] **Step 1: Failing tests:**
  - `view_tests::default_colors_come_from_appearance` (a view built under an `Appearance` with background `#112233` reports that background in its row cache; text with no color is painted with the given foreground)
  - `view_tests::palette_index_uses_the_theme` (`\x1b[31m` maps to `palette[1]` of the appearance)
  - `view_tests::grid_accounts_for_padding_and_line_height` (`grid_for` of 800x600 with padding (10,8), line height 20: rows `(600 - 16) / 20`)
  - `tests/appearance.rs::light_and_dark_follow_the_system` (unit on `appearance_from` + `resolve_theme` with `dark` both ways)
  - `tests/appearance.rs::reload_applies_new_font_size` (write a sh1ft config in a temp HOME, `install`, rewrite with `font-size = 18`, dispatch `ReloadConfig`, the global's `font_size == 18.`)
- [ ] **Step 2: Run** `cargo test -p sh1ft-term -p sh1ft appearance`. Expected: FAIL.
- [ ] **Step 3: Implement.** Cursor blink: a `cx.spawn` loop in the view toggling a `blink_on` flag every 530 ms only while focused and the window active (stop the loop otherwise; `observe_window_activation`), notifying only the view. Background opacity: the element paints the default background with alpha `background_opacity`; cell backgrounds that are not the default stay opaque. Window: `WindowOptions.window_background` set to `Blurred` when `blur` and opacity < 1, `Transparent` when opacity < 1 without blur, else `Opaque`; titlebar `appears_transparent: true` with `traffic_light_position` `(12, 18)`.
- [ ] **Step 4: Run** the tests. Expected: PASS. Then `cargo run -p sh1ft` with `SH1FT_HC_BIN` and a temp HOME holding the owner's Ghostty config fixture: screenshot shows JetBrains Mono (if installed; else Menlo fallback) and Macchiato colors.
- [ ] **Step 5: Commit** `feat(terminal): draw terminals with the user's font, theme and cursor`.

### Task 3: Chrome tokens, glass sidebar, derived colors

**Files:**
- Create: `crates/sh1ft/src/theme.rs`
- Modify: `crates/sh1ft/src/{sidebar.rs,window.rs,app.rs,settings.rs}`
- Test: unit tests in `theme.rs`, `sidebar.rs`

**Interfaces:**
- Consumes: `sh1ft_term::Appearance` global.
- Produces: `pub struct Chrome { pub surface: Hsla, pub hairline: Hsla, pub hover: Hsla, pub selected: Hsla, pub text: Hsla, pub muted: Hsla, pub accent: Hsla, pub glass_alpha: f32 }`, `pub fn chrome(a: &Appearance) -> Chrome` (spec mixes: surface 4 %, hairline 8 %, hover 6 %, selected 10 % of foreground into background; muted = foreground at 55 % alpha; accent = palette 4 (blue); `glass_alpha = background_opacity`), constants `RADIUS = 8.`, `CHIP_RADIUS = 6.`, `TEXT_XS = 11.`, `TEXT_BODY = 13.`, `SIDEBAR_INSET = 8.`, `ROW_INSET = 10.`, `HEADER = 52.`, `EASE = (0.32, 0.72, 0., 1.)`, `OVERLAY_MS = 120`; `pub fn overlay(chrome: &Chrome) -> Div` (glass, radius, one shadow `0 24 64 -24` at 65 %), `pub fn chip(text, color) -> Div`.
- Sidebar: rows per the spec (status dot, title, hover-only close and pane count; `working` dot pulses with `with_animation` 1.2 s repeat, only while the window is active; `blocked` chip); 52 px header left empty for the traffic lights; footer "+" running `new_tab`. Sidebar width stays `sidebar::WIDTH = 220`.
- [ ] **Step 1: Failing tests:** `theme::tests::chrome_mixes_follow_the_spec` (black bg, white fg: surface lightness 0.04, selected 0.10, muted alpha 0.55), `theme::tests::light_theme_mixes_toward_dark` (white bg, black fg: surface lightness 0.96), `sidebar::tests::tab_status_is_the_most_urgent_pane` (moved here from Task 4 once panes exist: keep a pure `fn urgent<'a>(states: impl Iterator<Item = Option<&'a str>>) -> Option<&'a str>` with order blocked, error, working, done, idle).
- [ ] **Step 2: Run** `cargo test -p sh1ft theme sidebar`. Expected: FAIL.
- [ ] **Step 3: Implement** with every hard-coded `rgb(...)` in `sidebar.rs`, `window.rs`, `app.rs`, `settings.rs` replaced by `Chrome` values (status dot colors stay semantic: from the palette: idle 8, working 4, done 2, blocked 3, error 1).
- [ ] **Step 4: Run** the tests; then a manual run with a light and a dark theme, screenshots of the sh1ft window only. Expected: PASS; chrome follows the theme.
- [ ] **Step 5: Commit** `feat(ui): derive the chrome from the terminal theme`.

### Task 4: Layout tree, panes in the workspace, `ui.json` v2

**Files:**
- Create: `crates/sh1ft/src/layout.rs`
- Modify: `crates/sh1ft/src/workspace.rs` (current `Tab` becomes `Pane`; new `Tab` groups panes), `crates/sh1ft/src/sidebar.rs`, `crates/sh1ft/src/window.rs` (only renames to keep it compiling; splits UI is Task 5)
- Test: unit tests in `layout.rs`, `workspace.rs` (existing tests updated to the new names)

**Interfaces:**
- Produces:
  - `layout.rs`: `pub enum Dir { Row, Column }`, `pub enum Layout { Leaf(String), Split { dir: Dir, ratio: f32, a: Box<Layout>, b: Box<Layout> } }` (serde, tagged), `impl Layout { pub fn leaves(&self) -> Vec<&str>; pub fn split(&mut self, at: &str, dir: Dir, new: &str) -> bool /* new goes second, ratio 0.5 */; pub fn remove(&mut self, address: &str) -> RemoveResult /* Removed { sibling_focus: String } | Empty | Absent */; pub fn rects(&self, area: Rect) -> Vec<(String, Rect)>; pub fn neighbor(&self, from: &str, dir: Direction, area: Rect) -> Option<String>; pub fn resize(&mut self, at: &str, dir: Direction, step: f32, area: Rect, min: (f32, f32)) -> bool; }`, `pub struct Rect { pub x: f32, pub y: f32, pub w: f32, pub h: f32 }`, `pub enum Direction { Left, Down, Up, Right }`. `resize` moves the nearest ancestor split whose dir matches the direction's axis and whose boundary sits on that side, by `step` of the tab; refused (false) when any pane would go under `min` (cols, rows converted by the caller to pixels).
  - `workspace.rs`: `pub struct Pane` (the old `Tab` fields), `pub struct Tab { pub id: u64, pub layout: Layout, pub focused: String, pub zoomed: bool }`, `Workspace { pub panes: Vec<Pane>, pub tabs: Vec<Tab>, pub selected: Option<u64>, next_id: u64 }`; methods `pane(&self, address) -> Option<&Pane>`, `tab_of(&self, address) -> Option<&Tab>`, `selected_tab()`, `focused_pane()`, `split_focused(&mut self, dir: Dir, new: &str)` (records a pending split: the new terminal's address is placed when it appears, see `place`), `place(&mut self, address: &str)` (an address that a pending split waits for goes beside its pane, else a new tab), `focus(&mut self, address)`, `focus_dir(dir, area)`, `resize_focused(dir, area, min)`, `toggle_zoom()`, plus `select_next/prev/index` over tabs, `apply` keeping its effects. `pub fn tab_status(&self, tab: &Tab) -> Option<&Status>` via `sidebar::urgent`.
  - `ui.json` v2 per the spec; `Workspace::load` reads v1 (`{"tabs": [addresses], "selected": address}`) into one tab per address, selected by address.
- [ ] **Step 1: Failing tests** (`layout.rs`):
  - `split_then_leaves_in_order`
  - `remove_first_second_and_root_child` (three removals on `Split(Row, a, Split(Column, b, c))`: removing `b` leaves `Split(Row, a, c)`, removing `a` leaves `Split(Column, b, c)` as root, the sibling focus is reported; removing the last leaf gives `Empty`)
  - `rects_split_the_area_by_ratio`
  - `neighbor_is_geometric` (2x2 grid: right of top-left is top-right; down of top-right is bottom-right; left of top-left is None)
  - `resize_moves_the_right_boundary_and_respects_min`
  - `serde_round_trip`
  And (`workspace.rs`):
  - `v1_file_loads_as_single_pane_tabs`
  - `v2_round_trip_keeps_layout_focus_and_selection`
  - `pending_split_places_the_new_terminal_beside_its_pane`
  - `finished_pane_leaves_the_tree_and_focus_moves` (Review Focus 2: also while zoomed: zoom resets when the zoomed pane goes)
  - `last_pane_finishing_drops_the_tab_and_selection_moves`
  - `foreign_terminal_becomes_a_tab`
  - `snapshot_drops_unknown_panes_from_layouts`
- [ ] **Step 2: Run** `cargo test -p sh1ft layout workspace`. Expected: FAIL.
- [ ] **Step 3: Implement.** Every existing workspace test keeps its meaning with `panes` in place of `tabs` where the test is about terminals.
- [ ] **Step 4: Run** `cargo test -p sh1ft`. Expected: PASS (window tests included, still one pane per tab).
- [ ] **Step 5: Commit** `feat(ui): group terminals into tabs with a split layout`.

### Task 5: Splits in the window

**Files:**
- Create: `crates/sh1ft/src/panes.rs` (renders a tab's layout: leaves to views, dividers with drag)
- Modify: `crates/sh1ft/src/window.rs`
- Test: `crates/sh1ft/tests/window.rs`

**Interfaces:**
- Consumes: Task 4's `Workspace`, `Layout`.
- Produces: actions in `window.rs` (renamed `actions!` list): `NewTab`, `ClosePane`, `CloseTab`, `SplitRight`, `SplitDown`, `FocusLeft`, `FocusDown`, `FocusUp`, `FocusRight`, `ResizeLeft`, `ResizeDown`, `ResizeUp`, `ResizeRight`, `Zoom`, `NextTab`, `PrevTab`, `GotoTab(usize)` (a GPUI action with data, `#[derive(Clone, PartialEq, Action)]` with `#[action(no_json)]` so no `schemars` dependency is added; same for `SendText`), `OpenSettings`, `Palette`, `Search`, `CopyMode`, `ReloadConfig` (re-exported from appearance), `OpenConfig`, `SendText(String)`. `views` keyed by pane address; attach asks for the pane's own grid computed from its rect (`layout.rects` over the center area minus padding); `WorkspaceWindow::pane_rect(&self, address) -> Option<Bounds<Pixels>>` for tests.
- Dividers: 1 px hairline, 6 px hit area, drag updates the split's ratio (clamped by the same min as resize), saved on mouse up.
- Unfocused panes: text dimmed to 80 % (element multiplies foreground alpha).
- [ ] **Step 1: Failing tests** (real isolated core, `open(cx)` helper):
  - `split_right_runs_a_shell_beside_and_both_take_input` (dispatch `SplitRight`: two panes in the selected tab, `hc send` to each, both screens show their own output)
  - `split_opens_in_the_focused_pane_folder` (cwd of the new pane equals the first pane's cwd after `cd` there)
  - `close_pane_keeps_the_sibling_focused`
  - `each_pane_gets_its_own_grid` (after `SplitRight` on a 1000 px wide center, both panes report about half the columns of a single pane, via `stty size` output)
  - `relaunch_keeps_the_layout` (a second `WorkspaceWindow` over the same `ui.json` and core shows the same split with the same addresses)
  - `exit_in_a_pane_removes_it` (`exit` in the second pane: one pane left)
- [ ] **Step 2: Run** `cargo test -p sh1ft --test window`. Expected: FAIL.
- [ ] **Step 3: Implement.** Zoom renders only the focused pane over the whole center. Focus follows a click in a pane. Window resize re-sends grids (the element already does).
- [ ] **Step 4: Run** `cargo test -p sh1ft`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(ui): split a tab into panes`.

### Task 6: Keymap, default and prefix modes

**Files:**
- Create: `crates/sh1ft/src/keymap.rs`
- Modify: `crates/sh1ft/src/{window.rs,main.rs,appearance.rs}`, `crates/sh1ft-term/src/view.rs` (cmd keys no longer hard-coded: `copy` and `paste` become actions the view handles)
- Test: unit tests in `keymap.rs`, `crates/sh1ft/tests/window.rs`

**Interfaces:**
- Consumes: `sh1ft_config::{Config, Trigger, BindAction, KeymapMode}`, Task 5 actions.
- Produces:
  - `pub fn default_bindings() -> Vec<(&'static str /*gpui keystroke*/, Command)>` (spec list) and `pub fn prefix_defaults() -> Vec<(&'static str /*key*/, Command, bool /*repeatable*/)>` (spec list, AZERTY digits included).
  - `pub enum Command { Action(Box<dyn gpui::Action>), Text(String) }` built from `BindAction` via `pub fn command(action: &BindAction) -> Option<Command>`.
  - `pub fn install(cx: &mut App, config: &Config)`: clears and binds the default bindings, then the user's `keybind`s (`Unbind` removes; GPUI later bindings win), on every config reload.
  - `pub struct Prefix { trigger: Trigger, binds: HashMap<String, (Command, bool)>, state: PrefixState, repeat: Duration }`, `pub enum PrefixState { Idle, Pending, Repeat { key_until: Instant, last: String } }`, `impl Prefix { pub fn from_config(config: &Config) -> Prefix; pub fn on_key(&mut self, key: &Keystroke, now: Instant) -> PrefixOutcome }`, `pub enum PrefixOutcome { PassThrough, Consumed, Run(Command), SendPrefix }`. Matching uses `key_char` when the key is a printable character (so `é` on AZERTY matches without knowing the layout) and the key name otherwise.
  - `WorkspaceWindow` holds `prefix: Option<Prefix>` (None in default mode) and handles it in `capture_key_down` on the root; `SendPrefix` encodes the prefix trigger through the focused view's key encoder (so the kitty protocol gets its own form); while `Pending` a `^A` chip shows in the focused pane's top right corner.
- [ ] **Step 1: Failing tests** (`keymap.rs` units):
  - `prefix_then_key_runs_its_command`
  - `prefix_twice_sends_the_prefix`
  - `unknown_key_after_prefix_is_dropped`
  - `escape_cancels`
  - `repeatable_key_works_again_inside_the_window_and_not_after`
  - `azerty_digits_select_tabs` (`key_char "é"` runs `goto_tab 2`)
  - `keys_without_prefix_pass_through`
  - `user_prefix_bind_overrides_and_clear_drops_defaults`
  - `default_bindings_cover_every_spec_shortcut` (each spec shortcut present exactly once)
  - `user_keybind_unbind_removes_a_default`
  And (`tests/window.rs`):
  - `prefix_split_in_a_real_window` (prefix mode config, simulate `ctrl-a` then `-`: two panes)
  - `prefix_twice_reaches_the_program_under_kitty_keys` (Review Focus 3: in the pane, run `printf '\e[>1u'; cat -v`, simulate `ctrl-a ctrl-a`, screen shows the kitty form of ctrl+a `^[[97;5u`)
  - `shift_enter_text_binding_sends_its_text` (owner's `keybind = shift+enter=text:\\\n\r`: `cat -v` shows `\` then a new line)
- [ ] **Step 2: Run** `cargo test -p sh1ft keymap` and `--test window`. Expected: FAIL.
- [ ] **Step 3: Implement.** The repeat window ends on any key that is not a repeatable bound key (that key then passes through normally).
- [ ] **Step 4: Run** `cargo test -p sh1ft`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(ui): add the default and prefix keyboard modes`.

### Task 7: Mouse: reporting, alternate scroll, selection

**Files:**
- Create: `crates/sh1ft-term/src/mouse.rs`, `crates/sh1ft-term/src/select.rs`
- Modify: `crates/sh1ft-term/src/{view.rs,model.rs,element.rs,lib.rs}`
- Test: `crates/sh1ft-term/src/view_tests.rs`, unit tests in the new files

**Interfaces:**
- Produces:
  - `TerminalModel::mouse_tracking(&self) -> bool`, `TerminalModel::encode_mouse(&mut self, ev: MouseInput) -> Option<Vec<u8>>` (libghostty-vt `mouse::Encoder` with `set_options_from_terminal`, size from the last grid and cell size), `pub struct MouseInput { pub action: MouseAction /*Press, Release, Motion*/, pub button: Option<MouseBtn>, pub col: u16, pub row: u16, pub px: (f32, f32), pub mods: Mods }`, wheel as buttons 4 and 5.
  - `TerminalModel::alt_scroll_keys(&mut self, lines: isize) -> Option<Vec<u8>>`: on the alternate screen with no tracking and mode `?1007` set (default on), the cursor key sequences for `lines` up or down (respecting application cursor mode).
  - `select.rs`: `pub struct TextPoint { pub row: i64 /* absolute row from the top of the scrollback */, pub col: u16 }`, `pub enum Granularity { Cell, Word, Line }`, `pub struct Selection { anchor: TextPoint, head: TextPoint, granularity: Granularity }`; the view converts screen cells to `TextPoint` with the model's scrollback offset (`TerminalModel::viewport_top(&self) -> i64`), so a selection follows its text when output scrolls; rows that leave the scrollback cut the selection.
  - Word boundaries: runs of characters not in ` \t"'` `()[]{}<>|,;` (Ghostty's default `selection-word-chars` minus nothing extra).
  - `TerminalView::new(io, scrollback, options: ViewOptions, cx)` with `ViewOptions { copy_on_select: bool, clipboard_write: bool }` (the second used in Task 8), updated on config reload via `set_options`.
  - `cmd` held over a URL (`https?://` or `file://` up to the first whitespace or closing bracket not opened in the URL) underlines it; `cmd`-click opens it with `cx.open_url`.
- [ ] **Step 1: Failing tests:**
  - `mouse::tests::click_encodes_sgr_when_the_program_asks` (feed `\e[?1000h\e[?1006h`, a left press at (4, 2) gives `\e[<0;5;3M`, release `\e[<0;5;3m`)
  - `mouse::tests::no_tracking_no_bytes`
  - `mouse::tests::tracking_turned_off_mid_drag_releases_local_state` (Review Focus 4: press with tracking, program sends `\e[?1000l`, motion and release produce no bytes and the view holds no pressed state)
  - `view_tests::wheel_on_alt_screen_sends_arrows` (`\e[?1049h`, wheel down 3 lines: `\e[B` x3; with `\e[?1h`: `\eOB` x3)
  - `view_tests::wheel_with_tracking_goes_to_the_program_not_the_scrollback` (Review Focus 4)
  - `view_tests::double_click_selects_a_word_and_triple_a_line`
  - `view_tests::selection_follows_text_when_output_scrolls` (select "marker" on row 2, feed 5 new lines: `selected_text` is still "marker")
  - `view_tests::shift_forces_local_selection_under_tracking`
  - `view_tests::copy_on_select_writes_the_clipboard` (TestAppContext clipboard)
  - `select::tests::url_under_point`
  - `select::tests::file_urls_are_revealed_not_opened` (`UrlAction::Open` for https, `UrlAction::Reveal` for `file://`; the view calls `cx.reveal_path` for the latter)
- [ ] **Step 2: Run** `cargo test -p sh1ft-term`. Expected: FAIL.
- [ ] **Step 3: Implement.** Mouse up handler added (`on_mouse_up` for left, right, middle). Motion reported only when the mode asks (any-event or button-event with a pressed button).
- [ ] **Step 4: Run** `cargo test -p sh1ft-term -p sh1ft`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(terminal): give the mouse to programs and anchor selections to text`.

### Task 8: Clipboard and Option as Alt

**Files:**
- Modify: `crates/sh1ft-term/src/{model.rs,view.rs,keys.rs}`, `crates/sh1ft/src/window.rs` (paste confirmation overlay)
- Test: `crates/sh1ft-term/src/view_tests.rs`, `crates/sh1ft-term/src/tests.rs`

**Interfaces:**
- Produces:
  - `TerminalModel::take_clipboard_writes(&mut self) -> Vec<String>` from libghostty-vt's `on_clipboard_write` (each bounded to 1 MiB of decoded text; larger ones dropped); reads answered with nothing. The view writes them to the clipboard when `ViewOptions.clipboard_write`.
  - `TerminalView::paste` returns `PasteOutcome { Sent, NeedsConfirm(String) }`: with `paste_protection`, a paste holding `\n` or `\r` while bracketed paste is off needs confirmation; `TerminalEvent::ConfirmPaste(String)` lets the window show a small overlay (Paste / Cancel, `enter` / `escape`), then `TerminalView::paste_confirmed(text)`.
  - `keys.rs`: `option+<key>` with no kitty flags sends `ESC` + the key without option's composed character (macOS `key_char` ignored when alt); with kitty flags the alt modifier bit is set; `option+space` covered.
- [ ] **Step 1: Failing tests:** `osc52_write_reaches_the_clipboard` (`\e]52;c;aGVsbG8=\a` sets "hello"), `osc52_read_is_refused` (`\e]52;c;?\a` produces no reply bytes), `osc52_over_a_mebibyte_is_dropped`, `osc52_denied_by_config`, `multiline_paste_needs_confirmation_without_bracketed_paste`, `bracketed_paste_needs_no_confirmation`, `option_space_sends_esc_space` (`\x1b `), `option_space_under_kitty_sets_alt`.
- [ ] **Step 2: Run** `cargo test -p sh1ft-term`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** `cargo test -p sh1ft-term -p sh1ft`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(terminal): copy from programs through osc 52 and guard risky pastes`.

### Task 9: Copy mode and search

**Files:**
- Create: `crates/sh1ft-term/src/copy_mode.rs`, `crates/sh1ft-term/src/search.rs`
- Modify: `crates/sh1ft-term/src/{view.rs,element.rs,model.rs,lib.rs}`, `crates/sh1ft/src/window.rs` (actions `CopyMode`, `Search` routed to the focused view)
- Test: unit tests in the new files, `view_tests.rs`

**Interfaces:**
- Produces:
  - `TerminalModel::text_row(&self, row: i64) -> Option<String>` (absolute row, scrollback and screen, through libghostty-vt grid refs) and `TerminalModel::total_rows(&self) -> i64`.
  - `search.rs`: `pub fn find(rows: &dyn TextRows, query: &str, from: TextPoint, forward: bool) -> Option<(TextPoint, TextPoint)>` with wrap and the spec's case rule; `pub fn all_in(rows, query, first_row, last_row) -> Vec<(TextPoint, TextPoint)>` for highlights; `pub trait TextRows { fn row(&self, r: i64) -> Option<String>; fn len(&self) -> i64; }` implemented by the model.
  - `copy_mode.rs`: `pub struct CopyMode { cursor: TextPoint, visual: Option<(TextPoint, Granularity)>, count: Option<u32>, pending_g: bool, search: Option<SearchState> }`, `pub fn on_key(&mut self, key: &str, ctrl: bool, rows: &dyn TextRows, screen_rows: u16) -> CopyOutcome`, `pub enum CopyOutcome { Moved, Copy(String), Exit, SearchPrompt { forward: bool }, None }`.
  - The view: `enter_copy_mode`, `exit_copy_mode`, `open_search`, `close_search`; while in copy mode the viewport stays (output still fed; a "n new lines" chip counts rows added) and leaving returns to the bottom; the search field is a small GPUI input in the pane's top right (in-house: a `String` buffer with key handling, no text input dependency).
- [ ] **Step 1: Failing tests** (`copy_mode.rs` on a fixed `Vec<String>` of rows):
  - `hjkl_and_counts` (`5j` moves five rows), `word_motions_w_b_e`, `line_motions_0_caret_dollar`, `gg_and_G`, `half_page_ctrl_u_ctrl_d`
  - `visual_char_yank_copies_the_span`, `visual_line_yank_copies_whole_lines`
  - `slash_search_then_n_and_N`
  - `escape_and_q_exit`
  And (`search.rs`): `forward_back_and_wrap`, `smart_case`, `all_in_finds_every_match_on_visible_rows`.
  And (`view_tests.rs`):
  - `copy_mode_holds_the_view_while_output_floods` (Review Focus 5: enter copy mode, cursor on "marker", feed 2 000 lines, cursor text is still "marker", leaving shows the bottom)
  - `search_highlights_and_moves_to_matches`
- [ ] **Step 2: Run** `cargo test -p sh1ft-term`. Expected: FAIL.
- [ ] **Step 3: Implement.** The element paints match highlights (selection colors at 40 % for matches, full for the current one) and the copy-mode cursor as a hollow block.
- [ ] **Step 4: Run** `cargo test -p sh1ft-term -p sh1ft`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(terminal): add a vi copy mode and search`.

### Task 10: Command palette

**Files:**
- Create: `crates/sh1ft/src/palette.rs`, `crates/sh1ft/src/fuzzy.rs`
- Modify: `crates/sh1ft/src/window.rs`
- Test: unit tests in `fuzzy.rs` and `palette.rs`, `tests/window.rs`

**Interfaces:**
- Produces:
  - `fuzzy.rs`: `pub fn score(query: &str, candidate: &str) -> Option<i32>` (case-insensitive subsequence; bonus for consecutive matches, word starts after ` _-/.:` and camel humps, the first character; penalty for length), `pub fn rank<'a, T>(query: &str, items: &'a [T], text: impl Fn(&T) -> &str) -> Vec<&'a T>` (stable on ties, all items in order for an empty query).
  - `palette.rs`: `pub enum Entry { Action { name: &'static str, label: String, binding: Option<String>, run: Command }, Tab { id: u64, title: String, folder: Option<String> }, OpenConfig, Problems(usize) }`, `pub fn entries(workspace: &Workspace, keymap: &KeymapView, problems: usize) -> Vec<Entry>`, `pub struct Palette { query: String, selected: usize, entries: Vec<Entry> }` rendered with `theme::overlay`.
  - "Open config file" creates `~/.config/sh1ft/config` with a 3-line comment header if missing, then `open -t` style through `cx.open_url("file://...")`.
  - Problems entry opens a list overlay of `Problem`s.
- [ ] **Step 1: Failing tests:** `fuzzy::tests::subsequence_required`, `word_starts_beat_middles` (`"sr"` ranks "Split Right" above "Close Pane Right"... use fixed strings), `consecutive_beats_scattered`, `empty_query_keeps_order`, `palette::tests::entries_show_the_active_mode_binding` (prefix mode: split right shows `^A -` and `⌘D`), `tests/window.rs::palette_runs_split_right` (dispatch `Palette`, type "split r", `enter`: two panes).
- [ ] **Step 2: Run** `cargo test -p sh1ft fuzzy palette` and `--test window`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** `cargo test -p sh1ft`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(ui): add the command palette`.

### Task 11: Core robustness (milestone 2 minors)

**Files:**
- Modify: `crates/sh1ft-hc/src/client.rs`, `crates/sh1ft/src/{core.rs,app.rs,window.rs}`
- Test: `crates/sh1ft-hc/tests/call.rs`, `crates/sh1ft/tests/core.rs`, `crates/sh1ft/tests/window.rs`

**Interfaces:**
- Produces: `Client::connect_timeout` used by `hello` and `server_restart` (10 s each, error `"the core did not answer in 10 s"`); `core::core_env(env: &HashMap<String,String>) -> HashMap<..>` dropping `HC_*` and `HERDR_*`; `WorkspaceWindow` shows a notice "Reconnecting to the terminal core…" on `CoreEvent::Closed`, runs `ensure_core` again with backoff (0.5 s, 1 s, 2 s, capped at 5 s), resubscribes and reattaches every pane; `pending: HashSet<String>`; focus reapplied only when the focused pane address changed (`last_focused: Option<String>`).
- [ ] **Step 1: Failing tests:** `hello_times_out_on_a_silent_socket` (a listener that accepts and never answers), `core_env_drops_hc_and_herdr_vars`, `two_fast_new_tabs_both_get_selected_in_turn` (dispatch `NewTab` twice: two tabs, the second selected), `window_reconnects_after_the_core_stops` (stop the isolated core with `server stop`, wait: the notice shows; the window starts a new core and the tabs it can find reattach; a new tab works).
- [ ] **Step 2: Run** `cargo test -p sh1ft-hc -p sh1ft`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** `cargo test -p sh1ft-hc -p sh1ft`. Expected: PASS.
- [ ] **Step 5: Commit** `fix(runtime): time out core calls and reconnect when the core goes away`.

### Task 12: End to end, bundle, docs

**Files:**
- Create: `docs/integrations/config.md` (the config: files, layering, supported keys, sh1ft keys, actions, prefix defaults, problems)
- Modify: `AGENTS.md` (Documentation list gets `docs/integrations/config.md`), `docs/integrations/gpui.md` (capture_key_down prefix, window background, animations, what 0.2.2 lacks: hidden cursor), `docs/architecture/overview.md` (config crate, layout), `docs/risks.md` (accurate TUI rendering: mouse done), `crates/sh1ft/resources/Info.plist` version `0.3.0`, xtask unchanged unless the build needs it
- Test: manual e2e with the bundled app

- [ ] **Step 1:** `cargo xtask bundle` and `cargo xtask dmg`. Expected: `target/sh1ft.app` and `target/sh1ft.dmg`, `plutil -lint` OK.
- [ ] **Step 2: e2e** with a temp HOME holding the owner's Ghostty config keys (copied as a fixture, not the owner's file) and `open -n --env HOME=...`: screenshot shows the theme and font; prefix mode via a sh1ft config: `ctrl-a -` splits; vim with `:set mouse=a` takes a click; `ctrl-a [` then `k` `v` `y` copies; `cmd-shift-p` lists actions; relaunch keeps the split. Keystrokes only with the frontmost-PID check, screenshots of the sh1ft window only. Stop the test core after.
- [ ] **Step 3:** Full suite `cargo test -p sh1ft -p sh1ft-term -p sh1ft-hc -p sh1ft-agents -p sh1ft-config`. Expected: all pass.
- [ ] **Step 4: Commit** `docs(repo): document the config, splits and keyboard modes`.
