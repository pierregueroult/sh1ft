# Pinned Terminals Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Pin long-lived terminals as recipes shown as tiles at the top of the sidebar.

**Architecture:** A pin is a recipe (argv, folder) plus the address of the terminal running it.
A tab whose pane is a pin's terminal is a pin tab: the tab list, its numbering and next/prev skip
it, the tile row selects it. When the terminal finishes, the tab goes as usual but the pin stays;
a click runs the recipe again and the new terminal becomes the pin's.

**Tech Stack:** Rust, GPUI 0.2.2, herdr-core protocol (`sh1ft-hc`).

**Spec:** `docs/superpowers/specs/2026-12-09-pinned-terminals-design.md`

## Global Constraints

- Code, comments and commits in English; no em dashes.
- Commit scope from: `runtime`, `terminal`, `ui`, `context`, `deps`, `repo`.
- No new crate.
- `ui.json` stays version 2: pins are a new field read with `#[serde(default)]`.
- Build and test with `PATH="$(brew --prefix zig@0.15)/bin:$PATH"`:
  `cargo test -q -p sh1ft -p sh1ft-term -p sh1ft-hc -p sh1ft-config`,
  `cargo clippy -q -p sh1ft -p sh1ft-term -p sh1ft-hc -p sh1ft-config --all-targets`.

## Review Focus

- Pinning the only pane of a split tab's sibling: the pane leaves its tab, the tab keeps the rest.
- A pin whose terminal finished while sh1ft was closed: loads as stopped, no stale tab.
- `⌘W` / `⌘⇧W` on a pin never kills its program.
- `⌘1…9`, next and prev never land on a pin tab; with only pin tabs they do nothing.
- A recipe argument holding a single quote runs unchanged (shell quoting).

---

### Task 1: Recipes

**Files:**
- Create: `crates/sh1ft/src/pins.rs` (and `pub mod pins;` in `lib.rs`)
- Modify: `crates/sh1ft/src/workspace.rs` (`Pane.command`)

**Interfaces:**
- Produces: `pins::Recipe { argv: Vec<String>, cwd: PathBuf }` (serde, `argv` empty = shell),
  `pins::launch_argv(shell: &str, recipe: &Recipe) -> Vec<String>`,
  `pins::label(recipe: &Recipe) -> String` (program basename, else the folder's name),
  `Pane.command: Option<Vec<String>>` (the foreground argv when the foreground is not the
  terminal's own program, i.e. `foreground.pid != info.pid`).

- [ ] Tests: `launch_argv("/bin/zsh", shell recipe) == ["/bin/zsh", "-l"]`;
  `htop -d 10` gives `["/bin/zsh", "-l", "-c", "'htop' '-d' '10'"]`; an argument `it's` is quoted
  `'it'\''s'`; `label` gives `htop` for `/opt/homebrew/bin/htop` and `proj` for a shell in `/x/proj`;
  a pane whose foreground pid equals the terminal pid has `command == None`, else its argv.
- [ ] Run, see them fail; implement; run, see them pass.

### Task 2: Pins in the workspace

**Files:**
- Modify: `crates/sh1ft/src/workspace.rs`, `crates/sh1ft/src/sections.rs` (`folder_groups`,
  tab order skip pin tabs)

**Interfaces:**
- Consumes: Task 1.
- Produces: `Pin { recipe: Recipe, address: Option<String> }`, `Workspace.pins: Vec<Pin>`,
  `is_pin_tab(&Tab) -> bool`, `listed_tabs() -> impl Iterator<Item = &Tab>`,
  `pin_focused() -> bool` (false when no focused pane), `unpin(i: usize)`,
  `pin_of_selected() -> Option<usize>`, `select_pin(i) -> bool` (false when stopped),
  `pin_started(i, address)`, `leave_pin()` (selects the last listed tab selected, else the first),
  `pin_running(i) -> bool`.

- [ ] Tests:
  - pinning a single-pane tab keeps the tab, now skipped by `listed_tabs`, `select_index`,
    `select_next/prev`, `folder_groups`;
  - pinning a pane of a split tab moves it to a tab of its own, the old tab keeps the rest;
  - the pin's terminal finishing drops its tab and keeps the pin, not running;
  - `pin_started` then the terminal's snapshot makes it the pin's tab, selected;
  - `leave_pin` goes back to the last listed tab selected;
  - `unpin` lists the tab again;
  - save then load keeps pins (recipe and address); a file without `pins` loads none;
  - a loaded pin whose address the snapshot does not know is stopped, no tab.
- [ ] Run, see them fail; implement; run, see them pass.

### Task 3: Actions, keys, palette

**Files:**
- Modify: `crates/sh1ft-config/src/keys.rs` (`toggle_pin`), `crates/sh1ft/src/keymap.rs`
  (`cmd-shift-b`, prefix `b`), `crates/sh1ft/src/palette.rs` ("Pin or Unpin Terminal"),
  `crates/sh1ft/src/window.rs`

**Interfaces:**
- Produces: action `TogglePin`; `WorkspaceWindow::open_pin(i, window, cx)` (selects a running pin,
  else runs its recipe with `launch_argv` and `keep: true`, then `pin_started`);
  `close_pane`/`close_tab` call `leave_pin` on a pin tab instead of killing.
- [ ] Tests: keymap spec lists the new binds; config and app know the same actions.
- [ ] Run, see them fail; implement; run, see them pass.

### Task 4: Tile row

**Files:**
- Create: `crates/sh1ft/src/sidebar/pins.rs`
- Modify: `crates/sh1ft/src/sidebar.rs`

**Interfaces:**
- Consumes: Tasks 2 and 3.
- Tiles under the traffic lights, above the view switch, only when there are pins: two letters
  (`sections::initials(label)`), tinted `c.tint(label)`, selected highlighted with
  `c.card_selected`, stopped at half opacity, the waiting dot of `sections::waiting` on the pin
  tab; left click `open_pin`, right click unpin.
- [ ] Bundle, pin `htop` in the e2e home, screenshot the tile, quit `htop`, click, see it again.

### Task 5: Docs

- [ ] `docs/integrations/config.md`: `toggle_pin`, its keys; `ui.json` pins.
