# Visual Repositioning Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** sh1ft gets its own Rosé Pine-derived theme pair, opaque terminals, the mockup's
spacing, key caps, Phosphor icons, a more visual sidebar and a palette that searches everything
and starts tasks.

**Architecture:**

- **Theme files.** They gain an optional `ui` block, parsed in `sh1ft-config` into `UiColors` and
  carried on `Colors`.
- **Chrome.** The app turns `Appearance` plus `UiColors` into a `Chrome` with one field per role.
  Each role the theme omits is derived.
- **Glass.** Removed end to end.
- **The palette.** Becomes a pure model (`palette.rs`), fed by background loaders
  (`palette/sources.rs`), and drawn by `palette/view.rs`.

**Tech Stack:** Rust 2024, GPUI 0.2.2, serde/schemars, vendored SVG icons (Phosphor MIT,
Simple Icons CC0).

**Spec:** `docs/superpowers/specs/2026-12-17-visual-repositioning-design.md`. Read it before each
task; its tables hold the exact colors and measurements.

## Global Constraints

- **Language.** Code, comments, commits and docs in English. No em dashes. No mention of AI
  assistants anywhere.
- **Commits.** Conventional commits; the scope comes from `runtime`, `terminal`, `ui`,
  `context`, `deps`, `repo`. No `Co-Authored-By` line. No line in a commit body may start with
  `word:`.
- **Build commands.** Every build command is prefixed with
  `PATH="$(brew --prefix zig@0.15)/bin:$PATH"`.
- **Checks before each commit.**
  - `cargo test --workspace --no-fail-fast`;
  - `cargo clippy --workspace --all-targets --exclude gpui-terminal -- -D warnings` (a dependency
    future-incompat note is not a lint);
  - `cargo fmt -p sh1ft -p sh1ft-config -p sh1ft-git -p sh1ft-term --check`.
- **Dependencies and assets.** No new crate dependency. Icons are vendored SVG files with their
  licenses.
- **UI thread.** Nothing blocks it. Git and network work runs in `cx.background_spawn` tasks.
- **Untrusted text.** A palette query reaches an agent only as one argv entry, after `--`. A
  branch name reaches git only as an argv entry.
- **Data.** Use invented project names only: `vaulnaire-booking`, `marnegrise-site`,
  `brumelonde-api`.
- **Docs.** A doc page whose fact changes is updated in the same commit (`AGENTS.md`,
  Documentation list).
- **Vendored code.** Do not edit anything under `repos/`.

## Review Focus

1. **Old settings.** A user `settings.json` that still has `"window": { "opacity": 0.75,
   "background": "glass" }` must load, keep its other keys, and show exactly two "no longer
   supported" problems. Pinned by Task 1, `old_window_keys_are_reported_and_ignored`.
2. **Partial `ui` blocks.** A user theme with only `"ui": { "accent": "#ff0000" }` gets that
   accent and derived everything else, with no problem. Pinned by Task 2
   (`a_partial_ui_block_keeps_the_rest_derived`) and Task 3 (`missing_roles_are_derived`).
3. **Queries starting with `-`.** A query such as `--help me` must reach the agent as the
   argument after `--`, not as an option. Pinned by Task 9, `the_query_follows_a_double_dash`.
4. **No agent on `PATH`.** With none found, the start row becomes "Start a shell task" and runs
   a shell. Pinned by Task 8, `no_agent_means_a_shell_task`.
5. **Large repositories and no network.** A repo with thousands of branches, or GitLab offline,
   must not freeze the palette. The Branches group caps at 5, MR lookups time out, and the
   palette works with neither. Pinned by Task 8 (`groups_cap_at_five_and_seven_in_all`) and
   Task 9 (`a_lookup_that_times_out_adds_nothing`).

---

### Task 1: Opaque terminals

**Files:**
- Modify: `crates/sh1ft-config/src/settings.rs`: `Window` keeps only `padding`; delete
  `Background`.
- Modify: `crates/sh1ft-config/src/lenient.rs`, or wherever unknown keys become problems.
- Modify: `crates/sh1ft-config/src/lib.rs`: delete `Glass`, `Config::glass`, `Config::blur`,
  `Config::background_opacity`.
- Modify: `crates/sh1ft/src/macos.rs`: delete `GlassLayer`, `glass_available` and the native
  glass views.
- Modify: `crates/sh1ft/src/appearance.rs`: delete `glass`, `glass_tint`, `glass_available`;
  `window_background` always returns `Opaque`; `background_opacity` is always 1.
- Modify: `crates/sh1ft/src/window.rs`: delete `glass` and `sync_glass`, and their calls.
- Modify: `crates/sh1ft-term`, only if `Appearance::background_opacity` becomes dead. Removing
  it there is allowed.
- Test: `crates/sh1ft-config/tests/config.rs`, `crates/sh1ft/src/appearance.rs` tests.
- Docs: `docs/integrations/config.md` (`window.*` rows, starter example), `docs/risks.md`
  (close the pale bands).

**Interfaces:**
- Produces:
  - `Config` without `glass`, `blur` or `background_opacity`;
  - `appearance::window_background(&Config) -> WindowBackgroundAppearance` returns `Opaque`.
- `Chrome::glass` stays in this task, so the app compiles. It equals the terminal background
  with alpha 1. Task 3 removes it.

- [ ] **Step 1: Write the failing test** in `crates/sh1ft-config/tests/config.rs`:

```rust
#[test]
fn old_window_keys_are_reported_and_ignored() {
    let (config, problems) = load_settings_text(
        r#"{ "window": { "opacity": 0.75, "background": "glass", "padding": [10, 8] },
             "font": { "size": 15 } }"#,
    );
    assert_eq!(config.padding, (10., 8.));
    assert_eq!(config.font_size, 15.);
    let messages: Vec<_> = problems.iter().map(|p| p.message.as_str()).collect();
    assert!(messages.iter().any(|m| m.starts_with("window.opacity is no longer supported")));
    assert!(messages.iter().any(|m| m.starts_with("window.background is no longer supported")));
    assert_eq!(messages.len(), 2);
}
```

  Use the test file's existing helper for loading settings text, whatever it is called. Delete
  the tests for `glass`, `glass_clear`, `blur` and opacity, and their asserts. Delete the
  appearance tests `glass_needs_translucent_terminals`, `the_glass_carries_the_terminal_background`
  and `the_glass_replaces_the_blur`. Add:

```rust
#[test]
fn the_window_is_always_opaque() {
    assert_eq!(window_background(&Config::default()), WindowBackgroundAppearance::Opaque);
}
```

- [ ] **Step 2: Run** `cargo test -p sh1ft-config old_window_keys`. Expected: FAIL, because the
  message differs or the keys are still accepted.
- [ ] **Step 3: Implement.**
  - The removed keys become problems whose message is exactly
    `"window.opacity is no longer supported: terminals are always opaque"` and
    `"window.background is no longer supported: terminals are always opaque"`. Special-case these
    two paths where unknown keys turn into problems.
  - Then delete the glass code listed under Files. `.bg(c.glass)` call sites stay until Task 3.
- [ ] **Step 4: Run all checks** (Global Constraints). Expected: green. Also run
  `grep -rni "glass\|blur" crates --include=*.rs`. Expected: only `Chrome::glass` and its uses.
- [ ] **Step 5: Commit**: `refactor(ui): make the terminals always opaque`.

### Task 2: Theme `ui` block and the new built-in themes

**Files:**
- Modify: `crates/sh1ft-config/src/theme.rs`: `ThemeFile.ui: Option<ThemeUi>`, parsing, and the
  `BUILT_IN` list unchanged.
- Modify: `crates/sh1ft-config/src/lib.rs`: `UiColors` and `Rgba`; `Colors.ui: UiColors`;
  `Colors::layered` merges `ui` role by role.
- Rewrite: `crates/sh1ft-config/src/themes/sh1ft-dark.json` and `sh1ft-light.json`.
- Regenerated: the `theme.json` schema that sh1ft writes (follow how the schemas are produced
  today).
- Test: `crates/sh1ft-config/tests/config.rs`.

**Interfaces:**
- Produces:

```rust
pub struct Rgba { pub r: u8, pub g: u8, pub b: u8, pub a: u8 }
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UiColors {
    pub window: Option<Rgb>, pub card: Option<Rgb>, pub raised: Option<Rgb>,
    pub chip: Option<Rgb>, pub hairline: Option<Rgb>, pub divider: Option<Rgb>,
    pub text: Option<Rgb>, pub muted: Option<Rgb>, pub faint: Option<Rgb>,
    pub accent: Option<Rgb>, pub attention: Option<Rgb>, pub success: Option<Rgb>,
    pub danger: Option<Rgb>, pub warm: Option<Rgb>, pub added_bg: Option<Rgb>,
    pub removed_bg: Option<Rgb>, pub shadow: Option<Rgba>, pub projects: Vec<Rgb>,
}
pub fn parse_color_alpha(text: &str) -> Result<Rgba, String>; // #rrggbbaa, else as parse_color with a = 255
```

  The JSON keys are the snake_case role names from the spec's table. An unknown key in `ui`, or
  a bad color, is a problem in that theme file. The rest of the block still applies.

- [ ] **Step 1: Write the failing tests:**

```rust
#[test]
fn the_built_in_dark_theme_names_every_role() {
    let ui = default_theme(true).ui;
    assert_eq!(ui.window, Some(Rgb(0x17, 0x16, 0x1d)));
    assert_eq!(ui.card, Some(Rgb(0x1f, 0x1e, 0x27)));
    assert_eq!(ui.accent, Some(Rgb(0x8c, 0xc3, 0xcc)));
    assert_eq!(ui.shadow, Some(Rgba { r: 0, g: 0, b: 0, a: 0x80 }));
    assert_eq!(ui.projects.len(), 6);
}

#[test]
fn the_built_in_terminal_background_is_the_card() {
    for dark in [true, false] {
        let t = default_theme(dark);
        assert_eq!(t.background, t.ui.card);
        assert_eq!(t.foreground, t.ui.text);
    }
}

#[test]
fn built_in_palettes_read_on_the_card() {
    // WCAG relative-luminance contrast >= 4.5 on the card, slots 1-7 and 9-15.
    for dark in [true, false] {
        let t = default_theme(dark);
        let card = t.background.unwrap();
        for slot in (1..16).filter(|s| *s != 8) {
            let c = t.palette[slot].unwrap();
            assert!(contrast(c, card) >= 4.5, "dark={dark} slot={slot}");
        }
    }
}

#[test]
fn a_partial_ui_block_keeps_the_rest_derived() {
    let (colors, problems) = colors_of(r##"{ "colors": {}, "ui": { "accent": "#ff0000" } }"##).unwrap();
    assert!(problems.is_empty());
    assert_eq!(colors.ui.accent, Some(Rgb(255, 0, 0)));
    assert_eq!(colors.ui.card, None);
}

#[test]
fn a_bad_ui_color_is_a_problem_and_the_rest_applies() {
    let (colors, problems) =
        colors_of(r##"{ "colors": {}, "ui": { "accent": "red", "muted": "#808080" } }"##).unwrap();
    assert_eq!(problems.len(), 1);
    assert_eq!(colors.ui.muted, Some(Rgb(128, 128, 128)));
}

#[test]
fn catppuccin_has_no_ui_block() {
    assert_eq!(built_in("catppuccin-mocha").unwrap().ui, UiColors::default());
}

#[test]
fn colors_with_alpha_parse() {
    assert_eq!(parse_color_alpha("#36334A1F"), Ok(Rgba { r: 0x36, g: 0x33, b: 0x4a, a: 0x1f }));
    assert_eq!(parse_color_alpha("#fff").map(|c| c.a), Ok(255));
}
```

  `contrast` is a small test helper using the WCAG formula. Adapt `colors_of` to its real
  signature.

  Note the `layered` trap: `find_or_default` layers a user theme over `default_theme(dark)`. That
  would give every user theme the built-in `ui` block. Layering must not inherit `ui` from the
  default. A theme's `ui` comes only from its own file, so Catppuccin and user themes stay
  derived. Add a test:

  `a_user_theme_does_not_inherit_the_built_in_ui`: write a theme file without `ui` into a temp
  dir, call `find_or_default`, and assert that `ui == UiColors::default()`.

- [ ] **Step 2: Run** `cargo test -p sh1ft-config`. Expected: the new tests FAIL.
- [ ] **Step 3: Implement the parsing and the new themes.** Write the two JSON files:
  - `ui`: every role from the spec's §1 table, plus `projects` from §5;
  - background = `card`, foreground = `text`, cursor = `accent`;
  - selection: `#2E3A44` / `#D3E2E8`, with selection foreground = `text`;
  - 16 palette colors per the spec's §1 rule (Rosé Pine pulled to the accents). Tune them until
    `built_in_palettes_read_on_the_card` passes.
- [ ] **Step 4: Run all checks.** Expected: green.
- [ ] **Step 5: Commit**: `feat(ui): give the default themes a ui block of their own`.

### Task 3: Chrome roles in the app

**Files:**
- Modify: `crates/sh1ft/src/theme.rs`: new `Chrome`, `chrome()`, `current()`, `backdrop()`,
  `on_accent()`, `overlay()`, `tint()`.
- Modify: `crates/sh1ft/src/appearance.rs`: `install` sets a global `UiTheme(UiColors)` beside
  `Appearance`.
- Modify: every `c.<field>` call site. Today's counts are glass 7, surface 10, hairline 11,
  hover 12, selected 3, card 1, card_selected 1, muted 48, text 30, accent 16. Files include
  `panes.rs`, `window.rs`, `sidebar*.rs`, `topbar.rs`, `palette.rs`, `diff/*.rs` and
  `window/forge.rs`.
- Test: `crates/sh1ft/src/theme.rs` tests.

**Interfaces:**
- Consumes: `sh1ft_config::UiColors` (Task 2).
- Produces:

```rust
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Chrome {
    pub window: Hsla, pub card: Hsla, pub raised: Hsla, pub chip: Hsla, pub hover: Hsla,
    pub hairline: Hsla, pub divider: Hsla, pub text: Hsla, pub muted: Hsla, pub faint: Hsla,
    pub accent: Hsla, pub attention: Hsla, pub success: Hsla, pub danger: Hsla, pub warm: Hsla,
    pub added_bg: Hsla, pub removed_bg: Hsla, pub shadow: Hsla, pub projects: [Hsla; 6],
    palette: [Hsla; 9],
}
pub fn chrome(a: &Appearance, ui: &UiColors) -> Chrome;
pub fn current(cx: &App) -> Chrome;            // reads Appearance and UiTheme globals
pub fn tint(&self, key: &str) -> Hsla;         // FNV-1a over `projects`, as today
pub fn status(&self, state: Option<&str>) -> Hsla; // working accent, done success, blocked attention, error danger, idle faint
```

- **Old to new fields.**
  - `glass` → `card`
  - `surface` → `window`
  - `selected` → `raised`
  - `card`/`card_selected` → `raised` (check whether the folder cards still render; delete them
    if dead)
  - `hairline`, `muted`, `text` and `accent` keep their names.
  - `added()` and `removed()` return `success` and `danger`; diff line backgrounds use
    `added_bg` and `removed_bg`.
- **Derived roles, when the theme omits one.** `bg` and `fg` are the terminal colors;
  `mix(a, b, t)` exists already.
  - `card` = bg
  - `window` = mix(bg, black, 0.04) in dark, mix(bg, black, 0.06) in light
  - `raised` = mix(bg, fg, 0.10)
  - `chip` = mix(bg, fg, 0.05)
  - `hover` = mix(bg, fg, 0.06), always derived (no `ui` key)
  - `hairline` = mix(bg, fg, 0.12)
  - `divider` = mix(bg, fg, 0.08)
  - `text` = fg
  - `muted` = mix(bg, fg, 0.60)
  - `faint` = mix(bg, fg, 0.35)
  - `accent` = palette 4, `attention` = palette 3, `success` = palette 2, `danger` = palette 1,
    `warm` = palette 9
  - `added_bg` = mix(bg, palette 2, 0.15), `removed_bg` = mix(bg, palette 1, 0.15)
  - `shadow` = black at alpha 0.5 in dark, 0.12 in light
  - `projects` = palette 2, 3, 4, 5, 6, 12
  - With a `ui.projects` list shorter than 6, repeat it to fill 6; ignore past 6.
  - `muted` becomes opaque (it was fg at 0.55 alpha). Expect small visual shifts.
- `on_accent(c)` returns `c.card`. `overlay(c)` uses `card` fill, a `hairline` border and radius 12.

- [ ] **Step 1: Write the failing tests:**

```rust
#[test]
fn the_built_in_ui_is_used_as_is() {
    let t = sh1ft_config::default_theme(true);
    let c = chrome(&appearance_of(&t), &t.ui);
    assert_eq!(c.window, hsla(Rgb { r: 0x17, g: 0x16, b: 0x1d }));
    assert_eq!(c.accent, hsla(Rgb { r: 0x8c, g: 0xc3, b: 0xcc }));
}

#[test]
fn missing_roles_are_derived() {
    let ui = UiColors { accent: Some(sh1ft_config::Rgb(255, 0, 0)), ..Default::default() };
    let c = chrome(&appearance(BLACK, WHITE), &ui);
    assert_eq!(c.accent, hsla(Rgb { r: 255, g: 0, b: 0 }));
    assert_eq!(c.card, hsla(BLACK));
    assert!((c.raised.l - 0.10).abs() < 0.005);
}

#[test]
fn the_window_sits_below_the_cards_in_both_modes() {
    let dark = chrome(&appearance(Rgb { r: 30, g: 30, b: 40 }, WHITE), &UiColors::default());
    assert!(dark.window.l < dark.card.l);
    let light = chrome(&appearance(Rgb { r: 250, g: 250, b: 248 }, BLACK), &UiColors::default());
    assert!(light.window.l < light.card.l);
}

#[test]
fn a_project_keeps_its_color_and_never_takes_danger() { /* adapt a_folder_keeps_its_tint_and_never_takes_red to projects/danger */ }
```

  Delete `glass_follows_the_background_opacity` and
  `text_on_the_accent_stays_opaque_on_clear_glass`. Adapt `chrome_mixes_follow_the_spec` and
  `status_colors_come_from_the_palette` to the new roles.

- [ ] **Step 2: Run** `cargo test -p sh1ft theme::`. Expected: FAIL (does not compile).
- [ ] **Step 3: Implement**, then migrate the call sites with the mapping above.
- [ ] **Step 4: Run all checks.** Then bundle (`cargo xtask bundle`), launch, and take one
  screenshot in dark and one in light (recipe in memory `no-blind-gui-keystrokes`). Expected:
  - the window is darker than the cards;
  - there is no translucency;
  - the colors match the mockup's `ThemeDark` and `ThemeLight` boards.
- [ ] **Step 5: Commit**: `feat(ui): draw the chrome from named theme roles`.

### Task 4: Phosphor and Simple Icons

**Files:**
- Delete: the 8 Lucide SVGs and `crates/sh1ft/assets/icons/LICENSE`.
- Create, in `crates/sh1ft/assets/icons/`: Phosphor **regular** SVGs `caret-down`,
  `caret-right`, `coffee`, `copy`, `corners-out`, `corners-in`, `dots-six-vertical`, `minus`,
  `x`, `plus`, `robot`, `terminal-window`, `magnifying-glass`, `git-branch`,
  `git-pull-request`, `git-diff`, `arrow-bend-up-left`, `archive`. Also Phosphor's `LICENSE`
  (MIT). Take them from the `phosphor-icons/core` repository at its latest release tag, and
  record the tag in `assets.rs`'s doc comment.
- Create, in `crates/sh1ft/assets/icons/agents/`: `claude.svg`, `openai.svg`, `mistralai.svg`
  from `simple-icons/simple-icons` at its latest release tag. Add a `NOTICE` saying they come
  from Simple Icons (CC0 1.0), name the tag, and say the logos are their owners' trademarks,
  used only to name the agent.
- Modify: `crates/sh1ft/src/assets.rs` (list and doc comment), and every `"icons/…"` path in
  `panes.rs` and `sidebar.rs`. The mapping: chevron-down → caret-down, chevron-right →
  caret-right, square → corners-out, copy → corners-in, grip-vertical → dots-six-vertical.
- Test: `assets.rs` `every_icon_loads_as_svg` (extended to `icons/agents/`).

**Interfaces:**
- Produces: asset paths `icons/<name>.svg` and `icons/agents/<name>.svg`, loadable through
  `Assets`.

- [ ] **Step 1:** Extend the test so it also asserts
  `Assets.load("icons/agents/claude.svg")` and `Assets.load("icons/corners-out.svg")` return
  SVG bytes. Run it. Expected: FAIL.
- [ ] **Step 2:** Vendor the files.
  - Check that each SVG has no `<style>` and no `<script>`.
  - Phosphor SVGs use `fill="currentColor"` and GPUI tints by mask, so keep them as shipped.
  - Simple Icons SVGs have no fill attribute; that is fine for the mask.
- [ ] **Step 3:** Update `ICONS` (the array length changes) and the call sites.
- [ ] **Step 4:** Run all checks, then bundle and take a screenshot. Expected: every icon draws;
  none is blank.
- [ ] **Step 5: Commit**: `feat(ui): draw Phosphor icons and agent logos`.

### Task 5: Key caps

**Files:**
- Modify: `crates/sh1ft/src/keymap.rs`: `key_parts`.
- Modify: `crates/sh1ft/src/theme.rs`: `kbd`, `kbd_on_accent`.
- Modify: `crates/sh1ft/src/sections.rs`: `TaskRow.key: Option<String>` becomes
  `Option<Vec<String>>`, the caps of the task's binding.
- Modify: `crates/sh1ft/src/sidebar.rs`: the "New task" footer button shows its binding's caps.
- Modify: `crates/sh1ft/src/topbar.rs`: `+ Add` shows the `add` binding's caps.

**Interfaces:**
- Produces:

```rust
pub fn key_parts(keystroke: &str) -> Vec<String>;            // keymap.rs; ⌃ ⌥ ⇧ ⌘ then the key, as key_label orders them
pub fn kbd(parts: &[String], size: KbdSize, c: &Chrome) -> Div; // theme.rs
pub fn kbd_on_accent(parts: &[String], c: &Chrome) -> Div;   // caps outlined in c.card, no fill
pub enum KbdSize { Small /* 16 */, Large /* 18, palette */ }
```

- [ ] **Step 1: Write the failing tests** in `keymap.rs`:

```rust
#[test]
fn key_parts_split_a_binding_into_caps() {
    assert_eq!(key_parts("cmd-shift-a"), ["⇧", "⌘", "A"]);
    assert_eq!(key_parts("cmd-1"), ["⌘", "1"]);
    assert_eq!(key_parts("ctrl-alt-cmd-s"), ["⌃", "⌥", "⌘", "S"]);
    assert_eq!(key_parts("not a key"), ["not a key"]);
}

#[test]
fn a_prefix_binding_shows_the_prefix_then_the_key() {
    // In prefix mode with prefix ctrl-a, task 1's caps are ["⌃", "A", "1"].
}
```

  Write the second one against how the keymap exposes the prefix today, and how `TaskRow.key` is
  built from it.
- [ ] **Step 2: Run** them. Expected: FAIL.
- [ ] **Step 3: Implement.** Cap measurements:
  - minimum width and height 16 (`Small`) or 18 (`Large`), horizontal padding 4;
  - 1 px `hairline` border with a 2 px bottom border, radius 4;
  - `chip` fill, `muted` text, 10 px medium.

  GPUI supports `border_b_2`, with `border_1` for the rest. Wire the caps into the sidebar row,
  "New task" and `+ Add`.
- [ ] **Step 4: Run all checks.**
- [ ] **Step 5: Commit**: `feat(ui): show shortcuts as key caps`.

### Task 6: Spacing, top bar and pane bar

**Files:**
- Modify: `crates/sh1ft/src/theme.rs`. Constants become:
  - `PANE_BAR = 28.`
  - new `TOP_BAR = 32.`
  - `PANE_RADIUS = 10.`
  - `GAP = 8.`
  - new `MAIN_PAD = 10.`
  - `ROW_INSET` and `SIDEBAR_INSET` per the spec's §3 table
- Modify: `crates/sh1ft/src/sidebar.rs`: `WIDTH = 272.`; padding 14/12/12; 16 between sections;
  bottom dock with a top hairline, padding-top 8 and gap 4, with "New task" 32 high.
- Modify: `crates/sh1ft/src/window.rs`: `CENTER_ORIGIN`, the center size, and the `MIN_ROWS`
  math. They use `TOP_BAR` for the top bar, `MAIN_PAD` around the main area (0 on the left), and
  `PANE_BAR` per card.
- Modify: `crates/sh1ft/src/topbar.rs`. Bar 32 high. Task pill: 30 high, padding 0 12, radius 8,
  `raised`, with the project dot (7 px, `c.tint(project_key)`) before the title. Shelf chips:
  30 high, padding 0 10, radius 8, `chip`, `shadow`. `+ Add`: `accent` fill, `card` text,
  semibold.
- Modify: `crates/sh1ft/src/panes.rs`:
  - the bar is 28 high, with padding 0 4 0 8 and gap 8;
  - its bottom border is `divider`;
  - buttons are 24 × 24, radius 6, icon 13;
  - the order is minimize, fill, close;
  - cards have radius 10; the focused card has a 1.5 px `accent` ring, the others a `shadow`.
- `BAR_BASE` and `bar_fit` are recomputed from the new constants.
- The title floor moves: `TITLE_MIN` applies to a wrapper holding the title and subtitle, so
  the subtitle sits right after a short title.
- Test: `crates/sh1ft/src/panes.rs` tests, `crates/sh1ft/tests/window.rs`.

**Interfaces:**
- Consumes: the Phosphor icons (Task 4), `Chrome` (Task 3).
- Produces: `theme::TOP_BAR` and `theme::MAIN_PAD`, used by `window.rs` and `topbar.rs`.

- [ ] **Step 1: Write the failing tests:**

```rust
#[test]
fn bar_buttons_read_minimize_fill_close() {
    // Build the pane bar's button ids for a plain terminal and assert the order.
    assert_eq!(bar_button_ids(), ["minimize", "fill", "close"]);
}

#[test]
fn a_short_title_keeps_its_subtitle_beside_it() {
    // With the title "zsh" in a 400 px card, the subtitle starts within 8 px of the title's end.
}
```

  If the second test cannot be checked without layout, assert the element structure instead: the
  title and subtitle share one wrapper that carries `min_w(TITLE_MIN)`.

  Update the expected values in `panes.rs` tests (`y: 4. + PANE_BAR` and similar) and in
  `tests/window.rs` to the new constants. Never loosen an assertion.
- [ ] **Step 2: Run** them. Expected: FAIL.
- [ ] **Step 3: Implement** the measurements above.
- [ ] **Step 4: Run all checks.** Then bundle and take screenshots, dark and light, comparing
  with the `Redesign` board:
  - sidebar 272 wide;
  - pane bars 28 high, buttons in the order minimize, fill, close;
  - focused card ringed;
  - "zsh" with its folder right beside it.
- [ ] **Step 5: Commit**: `style(ui): match the approved spacing and pane bar`.

### Task 7: Sidebar rows with agent and project

**Files:**
- Modify: `crates/sh1ft/src/sections.rs`:
  - `TaskRow` gains `agent_icon: AgentIcon` and `project_key: String`;
  - add `fn agent_icon(app: Option<&str>) -> AgentIcon` next to `agent_name`.
- Modify: `crates/sh1ft/src/sidebar/tasks.rs`. The row follows §5:
  - a 24 × 24 tile (radius 6, `raised`) holding the agent's icon;
  - line 1, at 12 px: project dot, project name ellipsized, state, caps;
  - line 2, at 13 px semibold: the title;
  - line 3, at 11 px: the branch in mono, then the fact.
  - Row padding 8 10, radius 8, gap 10 between tile and text, line gap 3. The selected row is
    `card` with `shadow`.
- Test: `crates/sh1ft/src/sections.rs` tests.

**Interfaces:**
- Produces:

```rust
pub enum AgentIcon { Claude, Codex, Vibe, Other, Shell }
impl AgentIcon {
    pub fn path(self) -> &'static str;           // icons/agents/claude.svg, icons/agents/openai.svg, icons/agents/mistralai.svg, icons/robot.svg, icons/terminal-window.svg
    pub fn color(self, c: &Chrome) -> Hsla;      // warm, text, attention, muted, muted
}
```

  `project_key` is the git root (`project.checkout`'s repository root, else the checkout), else
  the cwd, as a string. The same key goes to `c.tint` in the sidebar and in the top bar.

- [ ] **Step 1: Write the failing tests:**

```rust
#[test]
fn agents_get_their_icons() {
    assert_eq!(agent_icon(Some("claude-code")), AgentIcon::Claude);
    assert_eq!(agent_icon(Some("codex")), AgentIcon::Codex);
    assert_eq!(agent_icon(Some("vibe")), AgentIcon::Vibe);
    assert_eq!(agent_icon(Some("aider")), AgentIcon::Other);
    assert_eq!(agent_icon(None), AgentIcon::Shell);
}

#[test]
fn two_worktrees_of_one_repo_share_a_project_color() {
    // Two tasks whose panes sit in two worktrees of the same repository get equal project_key.
}
```

  Build the second test with the existing workspace fixtures. Use `sh1ft_git::common_dir` if the
  project model lacks the root.
- [ ] **Step 2: Run** them. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run all checks.** Then do a GUI pass with two invented repos, one task running
  `claude` and one a shell. Expected: the tiles show the Claude logo and the terminal icon, and
  the project dots differ.
- [ ] **Step 5: Commit**: `feat(ui): show each task's agent and project color`.

### Task 8: The launcher model

**Files:**
- Move: `crates/sh1ft/src/palette.rs` → `crates/sh1ft/src/palette/mod.rs` (model) and
  `crates/sh1ft/src/palette/view.rs` (all drawing: `row`, `entry_row`, `commands`, `comment`,
  `token`, `problems`, `overlay`).
- Modify: `palette/mod.rs`, which holds the new entries, matching, grouping, scope and the start
  row.
- Test: `palette/mod.rs` tests.

**Interfaces:**
- Produces:

```rust
pub enum Group { Tasks, Panes, Branches, MergeRequests, Commands, Actions, StartNew }
pub enum Entry {
    // existing variants kept, plus:
    Pane { leaf: String, title: String, task: String },
    Branch { root: PathBuf, name: String, project: String, task: Option<u64> },
    MergeRequest { url: String, title: String, project: String },
    TaskAction { task: u64, action: TaskAction },
    StartTask { query: String, cwd: PathBuf, project: String },
}
pub enum TaskAction { ReviewDiff, OpenMr, ReplyToAgent, Shelve, Close }
pub struct Agent { pub command: &'static str, pub name: &'static str } // claude/Claude Code, codex/Codex, vibe/Vibe
pub struct Palette { /* query, selected, scope: Option<u64>, agent: usize, sources */ }
impl Palette {
    pub fn groups(&self) -> Vec<(Group, Vec<&Entry>)>;   // what the view draws, in order
    pub fn tab(&mut self);                                // scope to the selected task, or switch agent on the start row
    pub fn back(&mut self) -> bool;                       // leave the scope; false when there was none
    pub fn set_branches(&mut self, b: Vec<Entry>);
    pub fn add_merge_request(&mut self, e: Entry);
    pub fn agents(&self) -> &[Agent];                     // those found on PATH
}
```

- **Rules, from the spec's §8.**
  - An empty query shows Tasks, in sidebar order, then Commands.
  - A typed query requires all whitespace-separated terms to appear, case-insensitive, in the
    entry's text. Commands keep `fuzzy.rs`.
  - Group order: Tasks, Panes, Branches, MergeRequests, Commands. At most 5 per group, 7 in all.
    Then the StartNew row whenever the query is not blank.
  - In scope, only Actions for that task show, filtered by the query. OpenMr shows only when the
    task's terminal has a recorded MR.
- Add mode (`Palette::add`) is unchanged apart from moving to the view file.

- [ ] **Step 1: Write the failing tests:**

```rust
#[test]
fn an_empty_query_lists_tasks_then_commands() { /* groups() == [Tasks, Commands] with three_tasks() */ }
#[test]
fn every_term_must_match() { /* "date picker" finds the vaulnaire task and the fix/date-picker branch, not "rooms" */ }
#[test]
fn groups_cap_at_five_and_seven_in_all() { /* 20 branches matching: Branches has 5, total before StartNew is 7 */ }
#[test]
fn a_typed_query_always_ends_with_start_a_task() { /* last group is StartNew with query "fix the login" */ }
#[test]
fn a_blank_query_has_no_start_row() { /* "   " shows no StartNew */ }
#[test]
fn tab_scopes_to_a_task_and_back_leaves() { /* actions are ReviewDiff, ReplyToAgent, Shelve, Close; back() returns true then false */ }
#[test]
fn open_mr_needs_a_recorded_mr() { /* with record_mr for the task's terminal, OpenMr appears */ }
#[test]
fn tab_on_the_start_row_switches_agent() { /* agents [claude, codex]: agent goes 0 -> 1 -> 0 */ }
#[test]
fn no_agent_means_a_shell_task() { /* agents empty: StartTask label is "Start a shell task" */ }
```

  Write each body with the existing `three_tasks()` fixture and invented names.
- [ ] **Step 2: Run** them. Expected: FAIL.
- [ ] **Step 3: Implement** the model. Keep `typing_filters_and_moving_wraps` and the add-mode
  tests green.
- [ ] **Step 4: Run all checks.**
- [ ] **Step 5: Commit**: `feat(ui): turn the palette into a launcher`.

### Task 9: Launcher sources and actions

**Files:**
- Modify: `crates/sh1ft-git/src/repo.rs`: `local_branches`.
- Create: `crates/sh1ft/src/palette/sources.rs`, holding the agents on `PATH`, the branch loader
  and the MR loader.
- Modify: `crates/sh1ft/src/window.rs`: running each new entry kind (`run_entry` or the existing
  dispatcher).
- Test: `crates/sh1ft-git/tests/repo.rs`, `palette/sources.rs` tests, `recipe.rs` tests.

**Interfaces:**
- Consumes: Task 8's `Entry`, `Palette::set_branches` and `Palette::add_merge_request`.
- Produces:

```rust
// sh1ft-git
pub fn local_branches(task: &Task) -> Result<Vec<String>, GitError>; // git for-each-ref --format=%(refname:short) refs/heads, argv only
pub fn switch_branch(task: &Task, name: &str) -> Result<(), GitError>; // `git switch <name>`, name as one argv entry; refuses a name starting with '-'
// palette/sources.rs
pub fn agents_on_path(path_var: &str) -> Vec<Agent>;  // pure: checks each dir of PATH for an executable claude/codex/vibe
pub fn start_task_recipe(agent: Option<&Agent>, query: &str, cwd: PathBuf) -> Recipe; // argv [cmd, "--", query], or [] for a shell
```

- **Agents.** The login-shell `PATH` comes from what `api::shell_env` resolves. It is computed
  once per session and cached in a global; it is not recomputed per opening. Check each agent
  CLI's `--help` once to confirm it accepts `--` before a prompt. If one does not, pass the query
  with a guard that refuses a query starting with `-` for that agent, and note it in the commit
  body.
- **Branches.**
  - Loaded with `cx.background_spawn` when the palette opens, for each distinct git root among
    open tasks (`sh1ft_git::resolve` and `common_dir` to dedupe). Then `set_branches`.
  - Choosing a branch: if a task's checkout is already on it, focus that task. Otherwise open a
    run `sh1ft_git::switch_branch(&task, name)` in the background, then open a shell task in
    the root. If the switch fails (for example local changes), the shell still opens, and git's
    message shows through the existing `show_banner`. Nothing is stashed or discarded.
- **Merge requests.**
  - For each open task's branch with a host token in `sh1ft_forge::store::KeychainStore`, use the
    existing `source_branch` lookup.
  - At most 4 concurrent, a 5 s timeout each, results cached per branch for the session, and
    dropped when the palette closes.
  - Choosing one opens the URL with the existing open-URL path, only if the scheme is `https`
    and the host equals the forge host.
- **Task actions.**
  - ReviewDiff: same as the sidebar's diff control.
  - OpenMr: `open_mr_of`.
  - ReplyToAgent: focus the agent pane.
  - Shelve and Close: the existing commands.
- **Start a task.** It runs `start_task_recipe` in the current task's folder: the focused
  terminal's cwd, else the agent pane's, else home. The new task gets focus.

- [ ] **Step 1: Write the failing tests:**

```rust
// crates/sh1ft-git/tests/repo.rs
#[test]
fn local_branches_lists_heads() { /* init repo, create main and "fix/date-picker", assert both listed */ }
#[test]
fn a_branch_name_with_shell_characters_is_listed_verbatim() { /* branch "a$b;c" round-trips */ }
#[test]
fn switching_refuses_an_option_like_name() { /* switch_branch(&task, "-f") is an error and HEAD is unchanged */ }

// palette/sources.rs
#[test]
fn agents_on_path_finds_only_executables() { /* temp dir with executable claude, non-executable codex: [claude] */ }
#[test]
fn the_query_follows_a_double_dash() {
    let r = start_task_recipe(Some(&CLAUDE), "--help me", "/x".into());
    assert_eq!(r.argv, ["claude", "--", "--help me"]);
}
#[test]
fn no_agent_starts_a_shell() { assert!(start_task_recipe(None, "x", "/x".into()).argv.is_empty()); }
#[test]
fn a_lookup_that_times_out_adds_nothing() { /* MR loader with a fake that never answers: after the timeout, no MergeRequest entry */ }
#[test]
fn only_https_urls_on_the_forge_host_open() { /* http://, other host, javascript: refused; https://gitlab.example.invalid/... accepted */ }
```

  The timeout test needs the MR loader behind a small trait or a closure, so a fake can stand in.
  Keep that seam in `sources.rs`.
- [ ] **Step 2: Run** them. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run all checks.**
- [ ] **Step 5: Commit**: `feat(ui): search branches and merge requests and start tasks`.

### Task 10: Launcher view and keys

**Files:**
- Modify: `crates/sh1ft/src/palette/view.rs`, `crates/sh1ft/src/window.rs` (key handling for
  the palette: `tab`, `back`, `cmd-enter`).

**Interfaces:**
- Consumes: Task 8's `Palette::groups`, `tab` and `back`; Task 5's `kbd`; Task 7's `AgentIcon`.

**Look, from the spec's §8:**

- **Scrim.** Over the whole window: `#0A090E` at 55% in dark, `text` at 22% in light.
- **Panel.** 680 wide, 120 from the top, radius 12, `card` fill, 1 px `hairline` ring, `shadow`.
- **Input row.** 52 high: the magnifying-glass icon, the scope chip (when scoped: 24 high,
  `raised`, radius 6, semibold, the task's title), the query in 15 px, and an `esc` cap.
- **Groups.** Header in 11 px semibold `muted`. Rows 40 high, radius 8; the selected row is
  `raised`.
- **Each row.** An icon tile (24, radius 6, `chip`; `accent` fill with a `card` icon for
  StartNew), the project dot when the entry has a project, the title (medium; semibold for
  StartNew), the subtitle (12 px `muted`), and the caps (`KbdSize::Large`).
- **StartNew row.** Agent chips: 24 high, padding 0 8, radius 6. The chosen one has a 1 px
  `accent` ring, the others a 1 px `hairline` ring.
- **Footer.** 36 high, a top `hairline`, `window` fill. Its hints change with the state:
  - empty query: `↑↓ Move`, `↩ Open`, `Tab Actions on a task`;
  - typed query: `↑↓ Move`, `↩ Open`, `Tab Actions, or switch agent`;
  - scoped: `↩ Run`, `⌫ Back to everything`.

**Keys:**

- `tab` calls `Palette::tab`.
- `backspace` on an empty query calls `back()`; if that returns false, it is a normal backspace.
- `escape` leaves the scope when scoped, else closes.
- `cmd-enter` runs the StartNew row from anywhere in the list.
- `enter` runs the selected entry.

- [ ] **Step 1: Write the failing test** in `crates/sh1ft/tests/window.rs`, using the existing
  window harness:

  `palette_tab_scopes_and_escape_unscopes`: open the palette, select task 1, send `tab`, and
  assert the palette's scope is task 1. Send `escape`: the palette is still open and unscoped.
  Send `escape` again: the palette is closed.
- [ ] **Step 2: Run** it. Expected: FAIL.
- [ ] **Step 3: Implement** the view and the keys.
- [ ] **Step 4: Run all checks.** Then do a GUI pass in the bundle, dark and light:
  - open with `⌘⇧P`;
  - type "date picker";
  - `Tab` on a task, `⌫`;
  - type "fix the login" and `⌘↩` with Claude Code.

  Expected: the result matches the `Palette` board, and the new task runs `claude -- fix the
  login` in the focused task's folder.
- [ ] **Step 5: Commit**: `feat(ui): draw the launcher and its keys`.

### Task 11: Docs, owner config and end-to-end pass

**Files:**
- Modify: `docs/integrations/config.md`: the `ui` block with its role table, the removed keys,
  the starter example on `sh1ft-light` and `sh1ft-dark`.
- Modify: `docs/integrations/agents.md`: agent icons and starting a task from the palette.
- Modify: `docs/architecture/overview.md`, only if it mentions glass or the old chrome
  derivation.
- Owner's machine, not versioned: back up `~/.config/sh1ft/settings.json` to
  `settings.json.before-theme`, then edit it per the spec's §9. Keep font, cursor, clipboard,
  scrollback and keymap; set theme to `{ "mode": "system", "light": "sh1ft-light", "dark":
  "sh1ft-dark" }`; set `window` to `{ "padding": [10, 8] }`.
- Memory: update `liquid-glass-later.md` to say there is no glass on terminals, and that a
  translucent sidebar is a possible later spike.

- [ ] **Step 1:** Update the docs.
  - `grep -rn -i "glass\|opacity\|catppuccin-macchiato" docs crates --include=*.md` should show
    only historical specs and plans.
- [ ] **Step 2:** Reset the owner's config, with the backup first. Launch the bundle and check:
  - no config problems in the palette;
  - light, dark and system each switch from the palette.
- [ ] **Step 3: End-to-end pass**, with invented repos `vaulnaire-booking`, `marnegrise-site`
  and `brumelonde-api` under the scratchpad:
  - one Claude Code task, one Codex task if installed, one shell;
  - screenshots in dark and light;
  - the palette searched, scoped and used to start a task;
  - a pane minimized, filled and restored.
  - Say what was clicked and what was scripted.
- [ ] **Step 4:** Run all checks.
- [ ] **Step 5: Commit**: `docs(ui): describe the theme roles and the launcher`.
