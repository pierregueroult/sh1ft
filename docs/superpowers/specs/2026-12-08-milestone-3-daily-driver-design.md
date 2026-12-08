# Milestone 3 - a terminal the owner lives in

Date: 2026-12-08 - Status: approved by the owner on 2026-12-08 ("GOGOGO", details left to the
builder)

## Intent

Milestone 2 gave a working workspace. The owner still runs Ghostty with tmux (and Herdr inside
it) every day. Milestone 3 makes sh1ft good enough to replace that pair, for the owner first and
for anyone coming from Ghostty or tmux: splits, a keyboard model for both newcomers and power
users, the mouse and the clipboard working the way terminal programs expect, a vi copy mode, a
command palette, the user's own look, and a UI polished enough to want to use every day.

The agent (AI assistant) and the context engine are set aside: the owner is rethinking them.
Distribution (signing, notarization) comes last, except the update system, which is a later
milestone of its own.

Order after this one: milestone 4 workspaces per project with native notifications, milestone 5
the update system, then the agent and the context engine.

## Goals

1. **Splits** inside a tab, kept across relaunches. A new split opens in the focused pane's
   folder.
2. **Two keyboard modes on one action list.** The default mode uses `cmd` shortcuts, Ghostty's.
   The prefix mode adds a tmux-style prefix followed by vim-like keys, for power users. The prefix,
   every binding and the mode are configurable.
3. **Mouse and clipboard as programs expect:** mouse reporting (vim, tmux, htop), the wheel in
   less and vim (alternate scroll), word and line selection, copy on select, OSC 52 copy.
4. **A vi copy mode** over the scrollback, and a `cmd-f` search that shares its engine.
5. **A command palette** listing every action with its binding in the active mode, and the tabs.
6. **The user's look without setup:** sh1ft reads the Ghostty config (font, theme with light and
   dark, opacity, blur, padding, cursor), then its own file on top.
7. **A polished UI** in the spirit of Dia and T3 Code: restraint, one obvious way per task,
   glass surfaces, compact geometry, hover-only controls, chrome colored from the terminal theme.
8. The milestone 2 minors that would stop the owner from living in it are fixed.

## Non-goals

Workspaces per project, notifications, quick terminal, the agent, the context engine, mentions,
themes editor UI, a settings UI for the config (the file is the interface; the palette opens it),
ligatures, images (kitty graphics), Linux, signing, notarization, update system.

## Anti-goals

- Writing into the user's Ghostty config, or any file of theirs. sh1ft reads Ghostty's config and
  writes only its own.
- A mode the user has to learn before typing: the default mode works with nothing configured.
- Changing what programs see: `TERM_PROGRAM` stays `ghostty` (see `docs/integrations/herdr-core/lifecycle.md`).
- Clipboard reads by programs (OSC 52 read): a program in the terminal never reads the clipboard.
- Polling loops, timers that redraw when nothing changes (a blinking cursor redraws only its cell
  area, and stops when the window is not focused).
- Anything from the milestone 2 anti-goals.

## Constraints

- Everything from milestone 2 still holds: one `.dmg`, the core owns the PTYs, the client speaks
  the protocol, no product code on spikes.
- herdr-core has no layout concept: splits are client-side, kept in `ui.json`. Each pane is one
  core terminal.
- Ghostty's config syntax is `key = value` lines, `#` comments, repeated keys allowed
  (`keybind`), `config-file` includes. sh1ft supports a documented subset and ignores the rest.
- Theme files: Ghostty's syntax (`palette = N=#rrggbb`, `background`, `foreground`,
  `cursor-color`, `selection-background`, `selection-foreground`); any other key in a theme file
  is ignored (a downloaded theme never binds keys or includes files). Looked up by the name as
  written, then with `.conf` added or removed, in
  `~/.config/sh1ft/themes`, `~/.config/ghostty/themes`, then the installed Ghostty.app's
  `Contents/Resources/ghostty/themes`. sh1ft ships a small built-in set (Catppuccin Latte,
  Frappé, Macchiato, Mocha, MIT licensed, and its own default dark and light).
- New dependencies need the owner's approval: a fuzzy matcher and a file watcher are written in
  house (the matcher is small; the watcher reuses GPUI's executor with a modification-time check
  on window focus and on `reload_config`).

## Approaches

**Config.** (a) Read Ghostty's config directly, sh1ft keys in a separate file. (b) sh1ft's own
file only, with a one-time import from Ghostty. (c) sh1ft's own file in Ghostty syntax, layered on
top of the Ghostty config. Chosen: (c). Zero setup for a Ghostty user, one syntax to learn, and
the user can override any Ghostty value for sh1ft only. (b) goes stale the day the user changes
Ghostty; (a) gives two syntaxes.

**Prefix mode.** (a) GPUI multi-keystroke bindings (`ctrl-a -`). (b) A prefix state machine in
the workspace, on the capture phase of key down. Chosen: (b). GPUI's pending-keystroke timeout
and replay cannot express tmux's repeat (`bind -r`), and the machine needs layout-independent
digits (AZERTY `&é"'(`). (a) would need both bolted on.

**Splits.** (a) A binary tree of splits. (b) An n-ary tree with ratios, like tmux. Chosen: (a),
each node a direction and a ratio, which makes resize and removal trivial and is what Ghostty
does. Three equal columns are two nested splits; equalize is a later action.

## Design

### Config (`sh1ft-config` crate, pure)

- Files read in order, later wins: Ghostty's (`$XDG_CONFIG_HOME/ghostty/config`, else
  `~/.config/ghostty/config`, then `~/Library/Application Support/com.mitchellh.ghostty/config`),
  then `~/.config/sh1ft/config`. `config-file` includes are followed (relative to the including
  file, `?` prefix means optional, depth capped at 8, cycles refused).
- Keys used from Ghostty: `font-family`, `font-size`, `adjust-cell-height` (points or `%`),
  `theme` (`name` or `light:a,dark:b`), `background`, `foreground`, `palette`, `cursor-color`,
  `selection-background`, `selection-foreground`, `background-opacity`, `background-blur-radius`
  (any value above 0 means blurred), `window-padding-x`, `window-padding-y`, `cursor-style`
  (`block`, `bar`, `underline`), `cursor-style-blink`, `cursor-opacity`, `copy-on-select`
  (`false`, `true`, `clipboard`), `mouse-hide-while-typing`, `clipboard-write` (`allow`, `deny`,
  `ask`; default `allow`; sh1ft has no prompt, so `ask` means `deny`), `clipboard-paste-protection`, `scrollback-limit` (bytes in Ghostty: sh1ft
  converts at 100 bytes a line, clamped to 1 000 .. 100 000 lines), `keybind`.
- sh1ft-only keys: `keymap = default | prefix`, `prefix = ctrl+a`, `prefix-repeat-ms = 500`,
  `prefix-bind = <key>=<action>` (repeatable, `prefix-bind = clear` drops the defaults).
- `keybind = <trigger>=<action>`: triggers in Ghostty syntax (`cmd+shift+d`, `ctrl+a`,
  `shift+enter`), actions are sh1ft's action names (below) plus `text:<escaped text>` and
  `unbind`. A Ghostty action sh1ft does not know is ignored, not an error, so a Ghostty config
  keeps working.
- Errors (unknown sh1ft action, bad color, unreadable include) are collected with file and line,
  never fatal. The palette shows them under "Config problems", the window shows a one-line
  notice with a count.
- Reload: on `reload_config` (`cmd-shift-,`) and when the window gains focus and a file's
  modification time changed. Appearance and bindings apply at once to every pane.

### Appearance

- Terminal: font family and size, cell height adjustment, palette, default foreground and
  background, cursor color, style, blink (blink only while the pane is focused and the window
  active), selection colors, padding around the grid.
- Light and dark: `theme = light:a,dark:b` follows the system appearance live (GPUI
  `observe_window_appearance`).
- Window: `background-opacity < 1` makes the terminal background translucent, the window
  `Blurred` when `background-blur-radius > 0`, else `Transparent`. Titlebar transparent with the
  traffic lights over the sidebar (`appears_transparent`).

### Chrome (in the spirit of Dia and T3 Code)

- Tokens in one module (`theme.rs`): radius 8 px for controls and rows, 6 px for chips, 11 px
  smallest text, 13 px body, compact insets (8 px sidebar inset, 10 px row inset), 1 px hairline
  borders at low alpha instead of shadows, one shadow for overlays (`0 24 64 -24` at 65 %).
- Colors derived from the terminal theme, so the chrome belongs to the terminal (Dia extends the
  page color into its tab): surface = background mixed toward foreground by 4 %, hairline 8 %,
  hover 6 %, selected row 10 %, muted text = foreground at 55 %. The sidebar is the same glass as
  the terminal (opacity and blur shared), never a different gray.
- Sidebar: tab rows with the status dot, title, and on hover only a close button and the pane
  count; the `working` dot pulses (opacity, 1.2 s, stops when the window is not active); a
  `blocked` row shows its reason as a chip in the dot's color. Header: 52 px including the
  traffic lights area, empty on purpose. Footer: a single "+" that opens a terminal.
- Panes: a 1 px hairline divider, 6 px hit area for drag resize; the unfocused panes dim their
  text to 80 % (configurable later), the focused pane has no frame.
- Overlays (palette, search, copy-mode indicator, config notice): glass, 8 px radius, one shadow,
  appear and leave with a 120 ms ease (`cubic-bezier(0.32, 0.72, 0, 1)`). GPUI 0.2.2 exposes no
  reduced-motion setting: honoring it is left for later.
- Empty state: one line, centered, the shortcut of the active mode.
- A final UI pass with the owner comes after the milestone; this one sets the tokens and the
  structure that pass will tune.

### Splits

- `Tab { panes: Layout, focused: PaneId, zoomed: bool }`, `Layout` a binary tree:
  `Leaf(address)` or `Split { dir: Row | Column, ratio: f32, a, b }`. A tab's terminals are its
  leaves. The sidebar row is the tab: its title is the focused pane's, its status the most urgent
  of its panes (blocked, error, working, done, idle).
- Actions: split right, split down (new shell in the focused pane's folder), focus left, down,
  up, right (geometric: the nearest pane in that direction from the focused pane's center),
  resize (ratio step 5 % of the tab, clamped so no pane falls under 10 columns or 3 rows), zoom
  toggle, close pane (kills its terminal; a tab with no pane left goes).
- A pane whose terminal finished leaves the tree; its sibling takes its place.
- A terminal the core has that no tab holds (started by another client, or after a lost
  `ui.json`) becomes a new tab, as today.
- `ui.json` v2: `{ "version": 2, "tabs": [{ "layout": ..., "focused": "..." }], "selected": n }`.
  A v1 file (list of addresses) loads as one single-pane tab per address.

### Keyboard

- One action list (names used in `keybind` and `prefix-bind`): `new_tab`, `close_pane`,
  `close_tab`, `split_right`, `split_down`, `focus_left|down|up|right`,
  `resize_left|down|up|right`, `zoom`, `next_tab`, `prev_tab`, `goto_tab:N` (1..10),
  `copy_mode`, `search`, `palette`, `copy`, `paste`, `reload_config`, `open_config`,
  `settings`, `quit`, `text:...`.
- Default mode bindings (Ghostty's): `cmd-t` new tab, `cmd-w` close pane, `cmd-shift-w` close
  tab, `cmd-d` split right, `cmd-shift-d` split down, `cmd-alt-arrows` focus,
  `cmd-ctrl-arrows` resize, `cmd-shift-enter` zoom, `cmd-shift-]` / `cmd-shift-[` /
  `ctrl-tab` / `ctrl-shift-tab` tabs, `cmd-1..9` tabs, `cmd-f` search, `cmd-shift-c` copy mode,
  `cmd-shift-p` palette, `cmd-c`, `cmd-v`, `cmd-,` settings, `cmd-shift-,` reload config,
  `cmd-q`.
- Prefix mode: every default binding still works (they do not reach the shell anyway), plus the
  prefix (default `ctrl+a`) then: `c` new tab, `x` close pane, `-` split right, `_` split down
  (the owner's tmux), `h j k l` focus, `H J K L` resize (repeatable), `z` zoom, `n` / `p` tabs,
  `1..9 0` and the AZERTY row `& é " ' ( § è ! ç à` tabs 1..10, `[` copy mode, `/` search,
  `:` palette, `r` reload config, the prefix again sends the prefix key to the program, `Escape`
  cancels. An unbound key after the prefix cancels and is dropped (tmux's behavior).
- Repeat: after a repeatable action, its key works again without the prefix for
  `prefix-repeat-ms`.
- While the prefix is pending, the focused pane shows a small chip (`^A`) in its corner.
- Option as Alt: `option+space` and other option keys send `ESC` + key when the kitty keyboard
  protocol is off, and the alt modifier when on (milestone 2 minor).

### Mouse and clipboard

- When the program asks for mouse tracking, clicks, drags, motion and the wheel go to it through
  libghostty-vt's mouse encoder (modes and format from the terminal). `shift` held forces local
  selection, as in every terminal.
- Wheel on the alternate screen without mouse tracking: arrow keys (alternate scroll mode,
  `?1007`, on by default), so less and vim scroll.
- Selection anchored to the text, not the screen: it follows the content when output scrolls,
  and survives scrollback movement. Double click selects a word, triple click a line. Copy on
  select per `copy-on-select`. `cmd-c` copies.
- `mouse-hide-while-typing` is read and ignored: GPUI 0.2.2 has no hidden cursor style, and
  calling `NSCursor` directly would need a new dependency. Later.
- `cmd`-click on a URL under the pointer opens `http` and `https` links; a `file://` link is
  revealed in the Finder, never opened (a program could print a link to an app or a script);
  `cmd` held underlines it.
- OSC 52 write sets the system clipboard when `clipboard-write = allow` (bounded to 1 MiB);
  reads are always refused.
- Paste: bracketed when the program asked for it; with `clipboard-paste-protection` on, a paste
  that holds a newline into a program without bracketed paste asks for confirmation in a small
  overlay.

### Copy mode and search

- Copy mode (`[` after the prefix, `cmd-shift-c`): a cursor over the scrollback and screen, the
  program keeps running and the view stops following output (an "n new lines" chip shows output
  that arrived). Keys: `h j k l`, `w b e`, `0 ^ $`, `g g`, `G`, `ctrl-u ctrl-d`, `ctrl-b ctrl-f`,
  `H M L`, `v` (character), `V` (line), `y` (copy and leave), `/ ?` search forward and back,
  `n N`, `Escape` or `q` leaves. A count prefix (`5j`) works for motions.
- Search (`cmd-f`): a small field in the pane's top right; matches highlighted, the current one
  stronger, `enter` / `shift-enter` next and previous, `escape` closes. Plain text,
  case-insensitive unless the query has an uppercase letter. Same engine as copy mode's `/`.
- The engine reads text from libghostty-vt through the model (rows of the scrollback and screen),
  never from the screen paint.

### Command palette

- `cmd-shift-p` (or prefix `:`): a centered overlay over the window, a field and a list. Entries:
  every action with its binding in the active mode, every tab (title and folder), "Open config
  file", "Config problems" when there are some.
- Fuzzy match in house: subsequence match, scored by consecutive runs, word starts and
  shortness; ties keep the list order. Arrow keys and `ctrl-n` / `ctrl-p` move, `enter` runs,
  `escape` closes.

### Milestone 2 minors fixed here

- `option+space` loses alt under kitty keys.
- `hello` and `server_restart` without a timeout (10 s each, then the connecting screen says so).
- `HC_*` and `HERDR_*` variables leak into the core's environment when sh1ft is launched from a
  terminal: removed from the environment given to the core.
- A core disconnect is silent: the window shows a notice and reconnects (ensure_core again),
  then reattaches every pane.
- Two fast `cmd-t` overwrite `pending`: pending becomes a set.
- Focus reapplied on every event: only when the focused pane changed.
- Selection pinned to cells: anchored to text (above).
- No alternate scroll: above.

## Testing

- `sh1ft-config`: parsing, layering, includes and cycles, themes and their lookup order, light
  and dark, keybind triggers and actions, error collection.
- Layout: split, close, focus by direction on a few fixed trees, resize clamps, zoom, ui.json v1
  to v2 migration, v2 round trip.
- Keymap: the prefix machine (prefix then key, repeat window, prefix twice, unknown key,
  escape, AZERTY digits), default bindings resolution, user overrides and `unbind`.
- Mouse: encoder output for a click, a drag and the wheel in each tracking mode, alternate
  scroll arrows, word and line selection, selection kept across scroll.
- Copy mode and search: motions on a fixed screen, counts, visual selections and the copied text,
  search forward, back, wrap, case rule.
- Palette: the matcher's ranking on fixed lists.
- Window tests against a real isolated core (as milestone 2): split then type in each pane, close
  a pane, relaunch keeps the layout, a pane whose shell exits leaves the tree.
- End to end with the bundled app and a temp HOME, keystrokes only with the frontmost check:
  splits, prefix mode, vim mouse, copy mode, palette, the owner's Ghostty config applied.

## Left to the builder

Exact pixel values beyond the tokens above, the dim level, the order of palette entries, the
URL detection pattern, the built-in default theme colors (a calm dark and light, not pure black
or white), how the palette's fuzzy score weighs its factors.
