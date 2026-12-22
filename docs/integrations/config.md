# Configuration

sh1ft has its own config, independent of Ghostty's: three kinds of JSON file under
`$XDG_CONFIG_HOME/sh1ft` (`~/.config/sh1ft` without the variable), shaped like Zed's. The reader
lives in `crates/sh1ft-config`. Comments and trailing commas are accepted
(`serde_json_lenient`). Reading writes nothing, and a value sh1ft cannot use becomes a problem
that keeps its default: the rest of the file still applies.

| File | What |
| --- | --- |
| `settings.json` | Every setting, grouped by key (below) |
| `keymap.json` | Bindings, in blocks by context under `bindings` |
| `themes/<name>.json` | A theme: terminal colors, and optionally the chrome's in a `ui` block; wins over a built-in theme of the same name |
| `schemas/*.json` | Written by sh1ft for editors: `settings.json`, `keymap.json`, `theme.json` |

Built-in themes: `sh1ft-dark`, `sh1ft-light`, `catppuccin-latte`, `catppuccin-frappe`,
`catppuccin-macchiato`, `catppuccin-mocha` (`crates/sh1ft-config/src/themes`).

The `config` file sh1ft read before, in Ghostty's syntax, is no longer read: while it exists it is
a problem that says so. Ghostty's own files are not read at all.

"Open config file" and "Open keymap file" in the palette create the file when missing (pointing
to its schema), write the schemas, then open the file in the default editor. At startup the
schemas are written again when the folder exists, each one only when its text changed.

The config reloads with `cmd-shift-,` (`reload_config`, `⌘⇧;` on a French Mac) and each time the
window comes back to the front if a file changed (modification times are kept per file, the
theme files named in `theme` included).

## Reading one value at a time

The structs in `settings.rs` are the file's only description: their serde shape is the reader and
their `schemars` derive is the schema, doc comments included. `lenient::read` tries each value
alone against the struct, inside an otherwise empty tree: a value refused is dropped with its
path (`font.size: invalid type...`) and an unknown key too (`deny_unknown_fields`). Ranges and
colors are checked after, field by field. A file that is not JSON at all is one problem and
applies nothing; the other files still apply.

## settings.json

```jsonc
{
  "$schema": "./schemas/settings.json",
  "font": { "family": "JetBrains Mono", "size": 14, "line_height": 2 },
  "theme": { "mode": "system", "light": "sh1ft-light", "dark": "sh1ft-dark" },
  "colors": { "background": "#1e1e2e", "palette": { "1": "#ff5555" } },
  "window": { "padding": [10, 8] },
  "cursor": { "style": "bar", "blink": true, "opacity": 0.8 },
  "clipboard": { "copy_on_select": true, "osc52_write": true, "paste_protection": true },
  "scrollback_lines": 10000,
  "keymap": { "mode": "prefix", "prefix": "ctrl-a", "repeat_ms": 500 }
}
```

| Key | Default | Notes |
| --- | --- | --- |
| `font.family` | system monospace | An installed family; case, spaces, `-` and `_` ignored |
| `font.size` | `13` | 4 to 200 |
| `font.line_height` | `0` | Points to add to each line, or a percentage such as `"10%"` |
| `theme` | `sh1ft-light` / `sh1ft-dark` | A name, or `{ mode, light, dark }`; `mode` is `system` (follows macOS), `light` or `dark` |
| `colors` | none | `background`, `foreground`, `cursor`, `selection_background`, `selection_foreground`, and `palette` by index (`"0"` to `"255"`), over the theme |
| `window.padding` | `[8, 6]` | `[horizontal, vertical]` points, 0 to 200. Terminals are always opaque: the retired `window.opacity` and `window.background` are ignored, with a problem each while they stay in the file |
| `cursor.style` | `block` | `block`, `bar`, `underline` |
| `cursor.blink`, `cursor.opacity` | `true`, `1` | |
| `clipboard.copy_on_select` | `false` | Copies the selection to the clipboard |
| `clipboard.osc52_write` | `true` | Programs may write the clipboard |
| `clipboard.paste_protection` | `true` | A multi-line paste without bracketed paste waits for Paste or Cancel |
| `scrollback_lines` | `10000` | 1 000 to 100 000 |
| `keymap.mode` | `default` | `default` (cmd keys) or `prefix` (tmux-style, cmd keys kept) |
| `keymap.prefix` | `ctrl-a` | The prefix key, in keymap syntax |
| `keymap.repeat_ms` | `500` | How long a resize key repeats without the prefix again |

## keymap.json

```jsonc
{
  "$schema": "./schemas/keymap.json",
  "bindings": [
    { "context": "Workspace", "bindings": { "cmd-k": "zoom", "cmd-d": null } },
    { "context": "Prefix", "bindings": { "y": ["send_text", "yes\n"], "-": "split_down" } }
  ]
}
```

- `Workspace` binds direct keys, `Prefix` the keys after the prefix. Each binding goes over the
  defaults: `null` removes the default of that key.
- A key is GPUI's syntax: modifiers (`cmd`, `ctrl`, `alt`, `shift`) and the key joined by `-`
  (`cmd-shift-p`, `alt-enter`); `cmd--` is cmd and minus, `-` alone is minus. A key is one
  character (case kept: `H` is shift-h) or `enter`, `escape`, `tab`, `space`, `backspace`,
  `delete`, `insert`, the arrows, `home`, `end`, `pageup`, `pagedown`, `f1` to `f12`.
- The blocks sit in an object under `bindings`, unlike Zed's bare array, so the file can name its
  schema with `$schema`. A bare array is a problem that says to wrap it.

## Actions

`new_tab`, `close_pane`, `close_tab`, `split_right`, `split_down`, `focus_left|down|up|right`,
`resize_left|down|up|right`, `move_pane_left|down|up|right`, `zoom`, `next_tab`, `prev_tab`, `copy_mode`, `search`, `palette`,
`copy`, `paste`, `reload_config`, `open_config`, `open_keymap`, `settings`, `quit`,
`next_waiting`, `keep_awake`, `show_diff`, `add_pane`, `minimize_pane`, `toggle_sidebar`,
`toggle_control`;
`["goto_tab", N]` (the task numbered N, 1 to 9), `["restore_pane", N]` (the Nth chip of the
shelf, 1 to 9) and `["send_text", "..."]` (JSON escapes).

- `palette` opens the launcher (`crates/sh1ft/src/palette/`). A blank query lists the open
  tasks, then the commands. A typed query (every term must match) lists, in groups of at most 5
  and 7 rows in all: tasks (title, project folder, else the focused terminal's folder, branch),
  every pane of every task (bar title and task title), the local branches of the open tasks'
  repositories (listed off the UI thread at opening, once per repository), the merge requests
  GitLab finds for their branches ([forge](forge.md#in-the-launcher)), the commands; then "Start
  a task: <query>". That row runs `claude`, `codex` or `vibe` (those on the login shell's
  `PATH`, looked up once per session; the choice is kept for the session) as `<agent> --
  <query>` in the current task's folder (else home). The agent is resolved to an absolute path
  on the login shell's `PATH` and run as `Launch::Args` (`crates/sh1ft/src/recipe.rs`): sh,
  bash, zsh, dash and ksh get the constant script `$SHELL -l -c 'exec "$@"' <name> <agent> --
  <query>`, fish `$SHELL -l -c 'exec $argv' <agent> -- <query>` (its `-c` takes the extra
  arguments as `$argv`, https://fishshell.com/docs/current/cmds/fish.html), any other shell the
  argv itself. The login profile applies, and the query is a positional parameter no shell ever
  parses. A query starting with `-` is refused, since no agent's `--help` documents `--`, and so
  is a one-word query naming one of the agent's subcommands (`claude update`, `codex exec`:
  their parsers dispatch on it even after `--`; the list is `palette::sources::subcommands`,
  taken from each `--help`). Without an agent it opens a shell. Scoped to a task, Shelve shows
  only with more than one pane in view and minimizes the focused one. Choosing a branch goes to
  the open task already on it, else opens a shell task in the repository's main checkout,
  switched first (`git switch --no-guess`, never forced, stashed or discarded; a refusal shows
  git's message) unless an open task uses that checkout or may use it (a task of that repository
  with a terminal whose folder is not known yet, or a task showing no repository at all), which
  the notice then says.

  The launcher's own keys are fixed, not in `keymap.json`: `↑`/`↓` (or `ctrl-p`/`ctrl-n`)
  move, `enter` runs the highlighted row, `cmd-enter` runs the start row from anywhere in the
  list, `tab` scopes the list to the highlighted task (on the start row it switches agent),
  `backspace` on an empty query and `escape` leave the scope, and `escape` unscoped closes.
  The footer shows the keys that apply as caps.
- `add_pane` opens the palette in its Add mode (the top bar's `+ Add` does the same): the diff
  of a terminal in view that has a folder (the task's agent, else the focused terminal, else the
  first terminal in view, each only if it has a folder; absent without one), `nvim` and a
  `Shell` right of the focused pane (a diff pane too) in its terminal's folder, then every
  terminal of the other tasks (its title, then its task's): picking one moves it into this
  task with its diff pane, and a task left with no pane goes.
- `minimize_pane` takes the focused pane to the task's shelf, in the top bar; its terminal keeps
  running. The last pane in view stays. Closing the last pane in view brings the first shelved
  pane back in its place (`Tab::forget`).
- `restore_pane` brings a shelf chip's pane back where it was, focused. While a pane fills the
  task (`zoom`, `Fill pane` in the palette), the other panes show as chips after the shelf's:
  restoring one ends the fill and focuses it. The palette lists each chip as `Restore pane:
  <title>`.
- Restoring is exact only when the pane's neighbour was a single pane. When it was a split, the
  pane comes back beside that split's first pane alone, in the same direction and side, so the
  tree can differ from before; when that pane is gone, it comes back right of the focused pane.
  Panes brought back in another order than they left can land elsewhere too.
- `toggle_sidebar` hides the sidebar or shows it again at its last width; the state is saved in
  `ui.json`. Collapsed, a "Show sidebar" button opens the top bar, with an amber dot while a task
  needs you. `cmd-b` is free for it: macOS terminals do not pass `cmd` chords to programs.

Pins and the sidebar's Terminals/Agents switch are gone. `ui.json`, where the window keeps its
tabs, is at version 3; a version 2 file still loads: a pin whose terminal was running is an
ordinary task, its tab where it was, and the pins and the view switch are dropped.

## Themes

```json
{
  "$schema": "../schemas/theme.json",
  "name": "Nord",
  "appearance": "dark",
  "colors": {
    "background": "#2e3440", "foreground": "#d8dee9", "cursor": "#d8dee9",
    "selection_background": "#4c566a", "selection_foreground": "#eceff4",
    "palette": ["#3b4252", "#bf616a", "..."]
  }
}
```

The file name without `.json` is the name settings use. A color a theme lacks or gets wrong is
the default theme's for that appearance; a theme not found is the default with a problem.

An optional `ui` block names the chrome's colors by role: `window`, `card`, `raised`, `chip`,
`hairline`, `divider`, `text`, `muted`, `faint`, `accent`, `attention`, `success`, `danger`,
`warm`, `added_bg`, `removed_bg`, `shadow`, and `projects`, a list of colors projects pick from.
Every key is optional. Colors are `#rrggbb` or `#rgb`; `shadow` alone also takes `#rrggbbaa`
(`parse_color_alpha`). An unknown key or a bad color in `ui` is a problem of that file, and the
rest of the block applies. Unlike the terminal colors, a role the block lacks is never the
default theme's: a theme's `ui` comes only from its own file, so a user theme (even one named
`sh1ft-dark`) and the Catppuccin themes, which have no block, keep their chrome derived from
their terminal colors. The settings' `colors` leave the theme's `ui` as it is.

The derivation (`theme::chrome`), one role at a time, from the terminal background `bg` and
foreground `fg`: `card` is `bg`; `window` is `bg` 4% toward black in dark, 6% in light (light
when `bg` is brighter than `fg`); `raised`, `chip`, `hairline`, `divider`, `muted` and `faint`
mix `bg` toward `fg` by 10, 5, 12, 8, 60 and 35%; `text` is `fg`; `accent`, `attention`,
`success`, `danger` and `warm` are palette slots 4, 3, 2, 1 and 9; `added_bg` and `removed_bg`
mix `bg` 15% toward slots 2 and 1; `shadow` is black at 50% in dark, 12% in light; `projects` are
slots 2 to 6. `hover` is always derived (`bg` 6% toward `fg`). A `projects` list keeps its first
six colors.

`sh1ft-dark` and `sh1ft-light` carry a full `ui` block (a Rosé Pine-derived palette): their
terminal background is `card`, the foreground `text`, the cursor `accent`, and each of palette
slots 1-7 and 9-15 reads at 4.5:1 or more on `card`.

The palette's `Appearance: system`, `Appearance: light` and `Appearance: dark` pick a side of the
light/dark pair, so they are listed only while `theme` is a pair whose `mode` is `system` (the
default); the mode in force is in the accent. The choice is kept in `ui.json` (`appearance`:
`system`, `light` or `dark`; absent in an older file, read as `system`), never in
`settings.json`: sh1ft does not rewrite a file edited by hand, whose comments and layout would be
lost. `theme.mode` stays the default; once picked from the palette, the saved side wins over
macOS, and `Appearance: system` follows macOS again. One function resolves the side
(`appearance::resolved_dark`): with a pair, the palette's mode over macOS; with a single theme
(a name, or a pair whose `mode` is `light` or `dark`), macOS as before, the saved choice
ignored but kept. The saved side is read before the first frame.

## Default mode

| Keys | Action |
| --- | --- |
| `cmd-t` / `cmd-w` / `cmd-shift-w` | new tab / close pane / close tab |
| `cmd-d` / `cmd-shift-d` | split right / split down |
| `cmd-alt-<arrow>` | focus |
| `cmd-ctrl-<arrow>` | resize |
| `cmd-alt-shift-<arrow>` | move: the focused pane swaps places with its neighbor (`Move pane left`...) |
| `cmd-shift-enter` | fill: the focused pane takes the task, again to undo (`Fill pane`) |
| `cmd-shift-]`, `cmd-shift-[`, `ctrl-tab`, `ctrl-shift-tab` | next / previous tab |
| `cmd-1` .. `cmd-9` | go to the task holding that number |
| `cmd-f` / `cmd-shift-c` / `cmd-shift-p` | search / copy mode / palette |
| `cmd-c` / `cmd-v` | copy / paste |
| `cmd-,` / `cmd-shift-,` / `cmd-q` | settings / reload config / quit |
| `cmd-shift-a` | go to the next agent waiting for you |
| `cmd-alt-s` | `+ Add`: a pane for this task |
| `cmd-shift-m` | minimize the focused pane to the shelf |
| `cmd-alt-1` .. `cmd-alt-9` | bring back the shelf's 1st .. 9th chip |
| `cmd-b` | hide or show the sidebar (`Toggle sidebar` in the palette) |
| `cmd-alt-enter` | take the selected task's browser page from the agents, or give it back (`toggle_control`); the spec's `cmd-shift-enter` is `zoom` |

`keep_awake` has no default key: the top bar's cup and the palette cycle it. `show_diff` has
none either: the palette ("Show diff"), `sh1ft diff` in a pane and the "diff" control on a
finished agent's row open the diff pane beside the terminal.

These default keys sit where Ghostty's do on a US keyboard, and move with the key on another
layout: on a French Mac `cmd-1` is `⌘&`, `cmd-shift-]` is `⌘⇧$` and `cmd-shift-,` is `⌘⇧;`
(GPUI's key equivalents, `keymap::key_bindings`). A binding from `keymap.json` stays the
character it names. `cmd-alt-<n>` moves the same way: with cmd down, GPUI on macOS names
the key by what cmd alone types on the layout, alt left out (`parse_keystroke` in GPUI's
`platform/mac/events.rs`), so on a French Mac `cmd-alt-1` is `⌥⌘&`, never the character alt
types there; it needs no `cmd-ctrl-<n>` fallback. `cmd-alt-s` is the same key on both
layouts. The bindings are installed again when the keyboard layout changes.

## Prefix mode

The cmd keys above stay bound. After the prefix:

| Key | Action | Key | Action |
| --- | --- | --- | --- |
| `c` | new tab | `x` | close pane |
| `-` | split right | `_` | split down |
| `h` `j` `k` `l` | focus | `H` `J` `K` `L` | resize (repeatable) |
| `z` | fill (zoom) | `n` / `p` | next / previous tab |
| `[` | copy mode | `/` | search |
| `:` | palette | `r` | reload config |
| `a` | next agent waiting | `+` | `+ Add` |
| `m` | minimize the pane | `ctrl-h` `ctrl-j` `ctrl-k` `ctrl-l` | move the pane (repeatable) |
| `1` .. `9` | go to task 1 .. 9 | `&` `é` `"` `'` `(` `§` `è` `!` `ç` | the same on AZERTY |

The shelf's chips have no key after the prefix: click them, use `cmd-alt-<n>`, or pick
`Restore pane: <title>` in the palette.

The prefix twice sends it to the program; `escape` cancels. The pane shows a chip with the prefix
while it waits.

## Diff pane

Fixed keys, the same in both modes, live only while a diff pane has the focus. After the prefix
a key goes to the prefix, not to the diff pane.

| Key | Action | Key | Action |
| --- | --- | --- | --- |
| `j` / `k` | next / previous file | `n` / `p` | next / previous hunk |
| `down` / `up` | next / previous line | `c` | comment the line under the cursor |
| `r` | send the comments to the agent | `m` | open the merge request |
| `g` | read the diff again | `escape` | close the diff pane |

`r` pastes the comments into the terminal with `terminal.send`, never forced: an agent that is
`blocked` refuses them, the refusal shows under the pane's bar and the comments stay. To an
agent that is `working` the pane asks first. A terminal gone leaves the pane open with
"terminal closed"; `r` and `m` then do nothing. The diff is read again when the agent's status
moves to `done`. Diff panes are never saved in `ui.json`. A file whose patch is over 4 MiB
(`UNIFIED_BUDGET`, git is stopped there), or an untracked file over 1 MB, shows as "too large to
show"; when the whole patch is over 4 MiB, the files are read one by one within one shared
4 MiB, and those past it show as "too large to show" too.

The pane's bar reads `against <base branch>` (or "uncommitted changes" without one) and counts
the comments waiting to be sent. A comment whose line a refresh no longer shows is still sent
and listed under "Earlier comments" at the end. Closing a diff pane that holds unsent comments
(`escape`, close pane, or the sidebar's close button) asks "Discard N unsent comments?" first.
Close tab asks the same once, before anything of the tab closes, N being the unsent comments of
all its diff panes: escape keeps the whole tab (its terminals keep running), enter kills its
terminals and closes its diff panes. One question at a time: a close asked while another
question waits does nothing, everything stays open, ask it again once the first is answered (the
dialog takes the keys and the clicks, so this matters only to closes that do not come from
them). Without unsent comments every close is immediate. Quitting folds the count into its own
question.

## Copy mode

`h j k l`, arrows, `w b e`, `0 ^ $`, `gg G`, `H M L`, `ctrl-u ctrl-d ctrl-b ctrl-f`, counts,
`v` / `V` for a selection, `y` copies and leaves, `/` and `?` search, `n` / `N` repeat,
`escape` or `q` leave.

## Problems

Problems carry their file and, inside it, the path of the value (`font.size: ...`). The header shows "N config problems" on the right while there
are any (the core reconnecting notice takes its place meanwhile); a click on it, or "Show Config
Problems (N)" in the palette, lists them. The config keeps every other value.
