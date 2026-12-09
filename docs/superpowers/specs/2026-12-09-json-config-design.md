# sh1ft's own JSON config

## Why

sh1ft reads Ghostty's config files today, then its own file, all in Ghostty's `key = value`
syntax. The user also runs Ghostty and wants sh1ft's configuration independent: a change in
Ghostty must not change sh1ft. They prefer JSON, organized like Zed's: `settings.json`,
`keymap.json` and `themes/<name>.json`, with a JSON schema so an editor completes and checks keys.

## Goals

- Three kinds of files under `$XDG_CONFIG_HOME/sh1ft/` (`~/.config/sh1ft/` without the variable):
  `settings.json`, `keymap.json`, `themes/<name>.json`.
- Keys named for what they do, grouped (option B of the conversation), not Ghostty's names.
- A JSON schema per kind of file, generated from the Rust types, so it cannot drift.
- JSON with comments and trailing commas, as Zed accepts.
- The existing rule stays: nothing here fails. A value sh1ft cannot use becomes a problem shown
  in the app, with its path in the file (`font.size: expected a number`), and only that value
  falls back to its default. An unknown key is a problem too. A file that is not JSON at all is
  one problem, and that whole file counts as absent.
- Live reload as today: `reload_config`, and when the window comes back to the front if a file
  changed. `themes/` files are watched as well.

## Non-goals

- Reading any Ghostty file or theme folder, including Ghostty.app's bundled themes.
- Importing or converting Ghostty themes (maybe later, as a command).
- A settings UI that writes the files. sh1ft writes only the schemas, and a starter
  `settings.json` when the user asks to open it.
- Chrome colors in themes: the sidebar and window chrome keep deriving from the terminal colors.

## Anti-goals

- A typo in one value must not drop the rest of the file.
- No second, hand-written description of the settings beside the Rust types.

## Approaches

1. **Typed structs deserialized in one go** (serde + `serde_json_lenient`, schema by `schemars`).
   Shortest, but one bad value fails the whole file. Rejected: breaks the problem rule.
2. **Hand walk of a JSON tree, hand-written schema.** Tolerant, but two descriptions to keep in
   step. Rejected: they drift.
3. **Typed structs, read field by field** (chosen by the user). The Rust structs are the one
   source: `schemars` derives the schema with each field's doc comment as its description. Each
   field is read on its own from the parsed tree; a field that fails to read is a problem with
   its path and keeps its default; keys the struct does not know are problems.

Dependencies: `serde_json_lenient` (Zed's JSONC parser) and `schemars` 1.x, both already in
`Cargo.lock` through GPUI, become direct dependencies of `sh1ft-config` along with `serde` and
`serde_json`. Approved in principle by choosing approach 3; confirm the exact versions match the
lock so nothing new is downloaded.

## Files

### `settings.json`

```jsonc
{
  "$schema": "./schemas/settings.json",
  "font": { "family": "JetBrains Mono", "size": 13, "line_height": 0 },
  "theme": { "mode": "system", "light": "sh1ft-light", "dark": "sh1ft-dark" },
  "colors": { "background": "#1e1e2e" },
  "window": { "opacity": 0.8, "background": "glass", "padding": [8, 6] },
  "cursor": { "style": "bar", "blink": true, "opacity": 1 },
  "clipboard": { "copy_on_select": false, "osc52_write": true, "paste_protection": true },
  "scrollback_lines": 10000,
  "keymap": { "mode": "prefix", "prefix": "ctrl-a", "repeat_ms": 500 }
}
```

Mapping to today's `Config` (the app keeps consuming `Config`; field types may be renamed where
the old Ghostty shape no longer fits):

| Setting | Values, default | Today |
| --- | --- | --- |
| `font.family` | string, none (system monospace) | `font-family` |
| `font.size` | 4 to 200, 13 | `font-size` |
| `font.line_height` | extra points, or a string `"10%"`; 0 | `adjust-cell-height` |
| `theme` | a name (one theme), or `{mode: "system"|"light"|"dark", light, dark}`; system with `sh1ft-light`/`sh1ft-dark` | `theme` |
| `colors` | `background`, `foreground`, `cursor`, `selection_background`, `selection_foreground` as `#rrggbb`, and `palette` an object from index (`"0"`..`"255"`) to color; over the theme | color keys |
| `window.opacity` | 0 to 1, 1 | `background-opacity` |
| `window.background` | `"opaque"`, `"blur"`, `"glass"`, `"glass_clear"`; `"opaque"`. Blur and glass need opacity below 1, as today | `background-blur` |
| `window.padding` | `[x, y]` points, `[8, 6]` | `window-padding-x/y` |
| `cursor.style` | `"block"`, `"bar"`, `"underline"`; block | `cursor-style` |
| `cursor.blink`, `cursor.opacity` | true; 0 to 1, 1 | same |
| `clipboard.copy_on_select` | bool, false (macOS has no primary selection) | `copy-on-select` |
| `clipboard.osc52_write` | bool, true | `clipboard-write` |
| `clipboard.paste_protection` | bool, true | `clipboard-paste-protection` |
| `scrollback_lines` | 1 000 to 100 000, 10 000 (lines now, not Ghostty's bytes) | `scrollback-limit` |
| `keymap.mode` | `"default"` or `"prefix"`; default | `keymap` |
| `keymap.prefix` | a key in GPUI syntax, `"ctrl-a"` | `prefix` |
| `keymap.repeat_ms` | ms, 500 | `prefix-repeat-ms` |

`"system"` for the theme mode follows the macOS appearance, as `light:..,dark:..` does today.

### `keymap.json`

Zed's blocks, each a context and its bindings, inside an object under `bindings` so the file can
name its `$schema` (a bare array cannot; decided with the owner after the first version).

```jsonc
{
  "$schema": "./schemas/keymap.json",
  "bindings": [
    { "context": "Workspace", "bindings": { "cmd-t": "new_tab", "cmd-shift-1": ["goto_tab", 1] } },
    { "context": "Prefix", "bindings": { "v": "split_right", "x": null, "y": ["send_text", "yes\n"] } }
  ]
}
```

- `Workspace`: keys bound in both keymap modes (today's `keybind`). `Prefix`: keys after the
  prefix (today's `prefix-bind`).
- Keys in GPUI syntax (`cmd-shift-p`): modifiers `cmd`, `ctrl`, `alt`, `shift` joined by `-`,
  the last segment is the key, so `cmd--` is cmd and minus. GPUI's key names (`enter`, `escape`,
  `left`, `f1`...) or the character itself. `Trigger::parse` is rewritten for this syntax and
  Ghostty's spellings (`ctrl+a`, `super`, `bracket_left`) are dropped. (Builder's call, recorded.)
- An action is a name from `ACTIONS`, or `[name, argument]` for `goto_tab` (1 to 10) and
  `send_text` (a JSON string: JSON escapes replace Zig's `text:` escapes). `null` removes the
  default binding of that key.
- The user's blocks layer over the defaults; later blocks win over earlier ones.
- `prefix-bind = clear` (drop every prefix default) is not carried over; `null` per key does it.
- A bad binding (unknown action, bad key, `goto_tab` out of 1 to 10, wrong argument shape) is one
  problem and only that binding is dropped; the rest of its block stays. An unknown context
  drops its block, with one problem. (Our call, recorded.)

### `themes/<name>.json`

```jsonc
{
  "$schema": "../schemas/theme.json",
  "name": "Nord",
  "appearance": "dark",
  "colors": { "background": "#2e3440", "foreground": "#d8dee9", "cursor": "#eceff4",
              "selection_background": "#4c566a", "selection_foreground": "#eceff4",
              "palette": ["#3b4252", "#bf616a", "..."] }
}
```

- The file name is the theme's id (`"theme": "nord"` reads `themes/nord.json`); `name` is for
  display.
- `palette`: an array, 16 entries usually, up to 256.
- Built-in themes, embedded in the binary: `sh1ft-light`, `sh1ft-dark` and the four Catppuccin
  ones already shipped, converted from their `.conf` files to JSON. A file in `themes/` with the
  same id wins over a built-in one.
- A missing theme is a problem and the built-in default for the appearance is used, as today.
- A theme file that is not JSON counts as a missing theme. Inside a readable theme, a bad color
  is a problem and that color is left to the default theme's.
- `theme` as an object with `light` but no `dark` (or the reverse): the missing side is the
  built-in default for it, without a problem. The schema expresses string-or-object as `anyOf`.
- `colors.palette` in settings is sparse (an object by index) on purpose, while a theme's
  `palette` is a full array: an override sets a few slots, a theme sets them all.

## Schemas

- Generated by `schemars` from the same structs the reader uses, with each field's doc comment
  as its description and the allowed values as enums or ranges.
- Written by sh1ft at launch into `~/.config/sh1ft/schemas/` (`settings.json`, `keymap.json`,
  `theme.json`), only when their content differs, so editors following `$schema` see the version
  of the running sh1ft.
- A test checks each schema is valid JSON Schema and that the example files above validate.

## Writing and opening

- "Open config file" in the palette opens `settings.json`, creating it if missing with only
  `"$schema"` and an empty body. A palette entry "Open keymap file" does the same for
  `keymap.json` (its `$schema` and two empty blocks).
- sh1ft never rewrites a user file.

## Migration

- The old `~/.config/sh1ft/config` is no longer read. If it exists, a problem says so once per
  launch: "`config` is no longer read: move its settings to `settings.json`".
- No automatic conversion. The user's three lines (`keymap = prefix`, `prefix = ctrl+a`,
  `background-blur = macos-glass-regular`) are moved by hand to `settings.json` at the end, a
  write outside the repo done only once the user has agreed to it.

## Left to the builder

- The field-by-field reading mechanism (for example a generic helper that walks a struct's
  schema-known fields over the parsed `Value`, or per-field `Value` then `T` conversion).
- Exact problem wording, and whether problems carry a line number (`serde_json_lenient` gives
  positions for parse errors; per-field problems may give the JSON path only).
- Module layout inside `sh1ft-config`; deleting `parse.rs` and the Ghostty parts of `keys.rs` and
  `theme.rs`.
- Updating `docs/integrations/config.md` (rewritten for the new files) and the tests.
