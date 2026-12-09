# sh1ft JSON Config Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Replace the Ghostty-format config with sh1ft's own `settings.json`, `keymap.json` and
`themes/<name>.json`, with generated JSON schemas.

**Architecture:** `sh1ft-config` keeps producing the same `Config` the app consumes. Typed serde
structs (all fields defaulted, `deny_unknown_fields`) describe each file and derive their schema
with `schemars`. A generic lenient reader tests each value of the user's JSON tree on its own
against the struct, drops what fails with a problem carrying its JSON path, then deserializes
the rest.

**Tech Stack:** Rust 2024, serde, `serde_json_lenient` 0.2.4 (`from_str_lenient`, its own
`Value`), `schemars` 1.2.3 (derive), GPUI keystroke syntax.

**Spec:** `docs/superpowers/specs/2026-12-09-json-config-design.md`

## Global Constraints

- Only `$XDG_CONFIG_HOME/sh1ft/` (`~/.config/sh1ft/` without it) is read; no Ghostty path.
- Dependency versions must match `Cargo.lock`: `serde_json_lenient = "0.2.4"`,
  `schemars = "1.2.3"`; nothing new downloaded (`cargo build --offline` passes).
- Nothing fails: a bad value is a `Problem` with its path, only that value falls back.
- sh1ft writes only `schemas/*.json` and, on "Open ... file", a missing starter file.
- Key syntax: GPUI's, `cmd`/`ctrl`/`alt`/`shift` joined by `-`, last segment the key (`cmd--`).
- Code and comments in English; commits `type(scope): subject`, scopes from AGENTS.md.

## Review Focus

1. A value of the wrong type inside a nested group (`"font": {"size": "big"}`): only
   `font.size` falls back, `font.family` still applies.
2. A file that is not JSON (missing brace): one problem, that file counts as absent, the other
   files still apply.
3. Comments and trailing commas in every file are accepted.
4. `cmd--` and `cmd-shift-=` parse to the minus and equal keys; `-` alone is the minus key.
5. The old `~/.config/sh1ft/config` present: a problem says it is no longer read; nothing else
   changes.

---

### Task 1: Lenient reader and `settings.json`

**Files:**
- Modify: `Cargo.toml` workspace deps if used there, `crates/sh1ft-config/Cargo.toml`
- Create: `crates/sh1ft-config/src/lenient.rs`, `crates/sh1ft-config/src/settings.rs`
- Modify: `crates/sh1ft-config/src/lib.rs` (`Sources`, `load`, remove Ghostty `apply`)
- Delete: `crates/sh1ft-config/src/parse.rs` (keep `read_bounded` in `lib.rs`)
- Test: `crates/sh1ft-config/tests/config.rs` (rewritten)

**Interfaces:**
- Produces: `lenient::read<T: DeserializeOwned + Default>(text: &str, file: &Path) -> (T, Vec<Problem>)`;
  `Sources { dir: PathBuf }` with `settings()`, `keymap()`, `themes()`, `schemas()`, `legacy()`
  path methods and `Sources::for_home(home, xdg)`; `load(&Sources) -> Config` unchanged in shape.
  `Config.clear_prefix_defaults` is removed. `CopyOnSelect` keeps `Off`/`Clipboard` only.

- [ ] Write tests: `settings_apply_over_defaults` (each row of the spec's table maps to its
  `Config` field), `a_bad_nested_value_falls_back_alone` (`{"font":{"size":"big","family":"X"}}`
  gives `font_size == 13`, `font_family == Some("X")`, one problem whose message contains
  `font.size`), `unknown_keys_are_problems`, `comments_and_trailing_commas_are_accepted`,
  `a_broken_file_is_one_problem_and_absent`, `out_of_range_values_are_problems` (font size 300,
  opacity 2), `the_old_config_file_is_reported`, `changed_sees_a_new_mtime`.
- [ ] Run `cargo test -p sh1ft-config`: fails to compile.
- [ ] Implement. Reader algorithm, in `lenient.rs`:

```text
parse text with from_str_lenient::<Value>; error -> one problem, return T::default()
walk(path, value): for each (key, v) of an object:
  probe = minimal tree holding only path/key = {} (when v is an object) or v
  if v is object and from_value::<T>(probe with {}) is ok -> walk(path/key, v)
  else if from_value::<T>(probe with v) is ok -> keep
  else -> problem "<path.key>: <serde message>", remove key
finally from_value::<T>(pruned); error -> problem, T::default()
```

  `Settings` structs: one per group, every field `Option<T>` or `#[serde(default)]`,
  `#[serde(deny_unknown_fields)]`, doc comments on every field (they become schema text).
  `theme` is an untagged enum `Name(String) | Pair { mode, light, dark }`. Range checks happen
  when mapping `Settings` to `Config`, each failure a problem naming the path.
- [ ] Run tests: pass. `cargo clippy -p sh1ft-config --all-targets`: clean.
- [ ] Commit `feat(context): read settings from settings.json`.

### Task 2: `keymap.json` and GPUI key syntax

**Files:**
- Create: `crates/sh1ft-config/src/keymap.rs`
- Modify: `crates/sh1ft-config/src/keys.rs` (`Trigger::parse` dash syntax, drop Ghostty key
  names and `split_binding`, `BindAction::Ignored`, `strict`)
- Modify: `crates/sh1ft/src/keymap.rs`, `hints.rs`, `palette.rs` tests (`"alt+x"` -> `"alt-x"`,
  drop `clear_prefix_defaults`)
- Test: `crates/sh1ft-config/tests/config.rs`

**Interfaces:**
- Consumes: `Sources::keymap()`, `Problem`.
- Produces: `keymap::read(text, file) -> (Vec<(Trigger, BindAction)>, Vec<(Trigger, BindAction)>, Vec<Problem>)`
  (Workspace binds, Prefix binds). `BindAction::{Action(String, Option<u32>), Text(String), Unbind}`.

- [ ] Write tests: `triggers_in_gpui_syntax` (`cmd-shift-p`, `ctrl-a`, `cmd--` is minus, `-`
  is minus, `cmd-shift-=`, `H` keeps case, unknown modifier is an error),
  `keymap_blocks_by_context` (Workspace and Prefix, `["goto_tab", 3]`, `["send_text", "a\n"]`,
  `null` is `Unbind`), `a_bad_binding_drops_alone` (unknown action, `["goto_tab", 11]`, bad key:
  one problem each, the other bindings of the block kept), `an_unknown_context_drops_its_block`.
- [ ] Run: fail. Implement. Run `cargo test -p sh1ft-config -p sh1ft`: pass; clippy clean.
- [ ] Commit `feat(context): read key bindings from keymap.json`.

### Task 3: JSON themes

**Files:**
- Modify: `crates/sh1ft-config/src/theme.rs`
- Create: `crates/sh1ft-config/src/themes/*.json` (six built-ins converted from the `.conf`
  files, which are deleted; `LICENSE-catppuccin` kept)
- Test: `crates/sh1ft-config/tests/config.rs`

**Interfaces:**
- Produces: `resolve_theme(config: &Config, dark: bool, themes: &Path) -> (Colors, Vec<Problem>)`;
  `BUILT_IN`, `default_theme(dark)` keep their names.

- [ ] Write tests: `built_in_themes_match_their_old_colors` (for each built-in, the JSON gives the
  colors the `.conf` gave: assert on background, foreground and palette 0..15, values copied from
  the `.conf` files before deleting them), `a_user_theme_wins_over_a_built_in_one`,
  `a_missing_theme_falls_back_with_a_problem`, `a_bad_color_keeps_the_default_one`,
  `a_pair_missing_one_side_uses_the_built_in_default`, `overrides_layer_on_theme` (sparse
  `colors.palette` by index).
- [ ] Run: fail. Implement. Run: pass; clippy clean.
- [ ] Commit `feat(context): read themes from JSON files`.

### Task 4: Schemas, starter files and app wiring

**Files:**
- Create: `crates/sh1ft-config/src/schema.rs`
- Modify: `crates/sh1ft/src/main.rs`, `appearance.rs` (`Sources` use, `resolve_theme`),
  `window.rs` (`open_config`, new `open_keymap`), `palette.rs` (`ensure_config_file` starter
  text, "Open Keymap File" entry `open_keymap`), `crates/sh1ft-config/src/keys.rs` `ACTIONS`,
  `crates/sh1ft/src/keymap.rs` action map

**Interfaces:**
- Produces: `schema::all() -> [(&'static str, String); 3]` (file name, pretty JSON);
  `schema::write(dir: &Path) -> std::io::Result<()>` writing only changed files.

- [ ] Write tests: `schemas_are_json_with_descriptions` (each parses, `settings` mentions
  `font` and a field description), `the_spec_examples_read_without_problems` (the three
  examples of the spec through the readers give no problem), `schemas_are_written_only_when_changed`
  (mtime kept on a second write), `the_starter_settings_file_points_to_its_schema`.
- [ ] Run: fail. Implement; the app writes the schemas at launch beside loading the config,
  ignoring an I/O error. Run full suite and clippy.
- [ ] Commit `feat(ui): write the config schemas and open the keymap file`.

### Task 5: Docs, migration, end to end

**Files:**
- Modify: `docs/integrations/config.md` (rewritten for the new files), `AGENTS.md` doc list line
  if its description changes
- Outside the repo, approved by the user: `~/.config/sh1ft/settings.json`

- [ ] Rewrite `config.md`: files, layering, every setting, keymap format, themes, schemas,
  problems, migration note.
- [ ] Write the user's `settings.json`: `$schema`, `"keymap": {"mode": "prefix", "prefix":
  "ctrl-a"}`, `"window": {"background": "glass"}` (their opacity stays the default, as today:
  check the old file sets none). Leave the old `config` file in place.
- [ ] End to end in a temp HOME: a `settings.json` with a bad value and a comment, a
  `keymap.json` binding, a theme file; launch the bundle, read the problems notice, check the
  schemas folder appears. Screenshots only of the test window, frontmost-checked.
- [ ] Commit `docs(context): document the JSON config`.
