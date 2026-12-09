# Configuration

sh1ft reads Ghostty's config files, then its own, all in Ghostty's syntax (`key = value`, `#`
comments, `config-file` includes). The parser lives in `crates/sh1ft-config`; it never writes a
file, and a value it cannot use becomes a problem, never an error.

## Files and layering

Read in this order, each one over the ones before (`Sources::for_home`):

1. `$XDG_CONFIG_HOME/ghostty/config`, then `config.ghostty` (`~/.config` without the variable)
2. `~/Library/Application Support/com.mitchellh.ghostty/config`, then `config.ghostty`
3. `$XDG_CONFIG_HOME/sh1ft/config`: sh1ft's own file, read last

Themes are looked up in `sh1ft/themes`, `ghostty/themes`, Ghostty.app's bundled themes, then the
built-in `sh1ft-light` and `sh1ft-dark`.

sh1ft writes only its own file, and only when the user asks: "Open config file" in the palette
creates it with a three-line comment header if missing, then opens it in the default editor.

The config reloads with `cmd-shift-,` (`reload_config`, `⌘⇧;` on a French Mac) and each time the window comes back to
the front if a file changed (modification times are kept per file).

## Ghostty keys sh1ft uses

| Key | Notes |
| --- | --- |
| `font-family` | The first line of a file is the font; Ghostty's extra lines (fallbacks) are skipped |
| `font-size` | 4 to 200, default 13 |
| `adjust-cell-height` | Points or `%` |
| `theme` | One name, or `light:<name>,dark:<name>`; follows the system appearance |
| `background`, `foreground`, `cursor-color`, `selection-background`, `selection-foreground`, `palette` | Over the theme |
| `background-opacity` | 0 to 1 |
| `background-blur`, `background-blur-radius` | On or off only. `macos-glass-regular` and `macos-glass-clear` put real Liquid Glass (macOS 26) under each terminal card, tinted with the theme background at `background-opacity`; below 1 only, else a plain blur |
| `window-padding-x`, `window-padding-y` | Points |
| `cursor-style`, `cursor-style-blink`, `cursor-opacity` | `block_hollow` draws as `block` |
| `copy-on-select` | `true` and `clipboard` both copy to the clipboard: macOS has no primary selection |
| `clipboard-write` | OSC 52; `ask` means `deny` (no prompt yet) |
| `clipboard-paste-protection` | A multi-line paste without bracketed paste waits for Paste or Cancel |
| `scrollback-limit` | Ghostty counts bytes; sh1ft keeps `bytes / 100` lines, 1 000 to 100 000 |
| `keybind` | Triggers and actions from the list below; others are Ghostty's and skipped silently |

Every other Ghostty key is skipped without a problem: the file is Ghostty's first.

## sh1ft keys

Only read from sh1ft's own file. In that file an unknown action or a bad value is a problem.

| Key | Default | Notes |
| --- | --- | --- |
| `keymap` | `default` | `default` (cmd keys) or `prefix` (tmux-style) |
| `prefix` | `ctrl+a` | The prefix key in `prefix` mode |
| `prefix-repeat-ms` | `500` | How long a resize bind takes another resize key without the prefix |
| `prefix-bind` | see below | `key=action`; `prefix-bind = clear` drops the defaults first |

## Actions

`new_tab`, `close_pane`, `close_tab`, `split_right`, `split_down`, `focus_left|down|up|right`,
`resize_left|down|up|right`, `zoom`, `next_tab`, `prev_tab`, `goto_tab:N` (1 to 10),
`copy_mode`, `search`, `palette`, `copy`, `paste`, `reload_config`, `open_config`, `settings`,
`quit`, `next_waiting`, `toggle_sidebar_view`, `toggle_pin`, `keep_awake`, plus `text:<string>` (Zig escapes, as in Ghostty) and `unbind`.

## Default mode

| Keys | Action |
| --- | --- |
| `cmd-t` / `cmd-w` / `cmd-shift-w` | new tab / close pane / close tab |
| `cmd-d` / `cmd-shift-d` | split right / split down |
| `cmd-alt-<arrow>` | focus |
| `cmd-ctrl-<arrow>` | resize |
| `cmd-shift-enter` | zoom |
| `cmd-shift-]`, `cmd-shift-[`, `ctrl-tab`, `ctrl-shift-tab` | next / previous tab |
| `cmd-1` .. `cmd-9` | go to tab |
| `cmd-f` / `cmd-shift-c` / `cmd-shift-p` | search / copy mode / palette |
| `cmd-c` / `cmd-v` | copy / paste |
| `cmd-,` / `cmd-shift-,` / `cmd-q` | settings / reload config / quit |
| `cmd-shift-a` | go to the next agent waiting for you |
| `cmd-shift-e` | switch the sidebar between terminals and agents |
| `cmd-shift-b` | pin the focused terminal, or unpin the selected pin |

`keep_awake` has no default key: the sidebar's cup and the palette cycle it.

These default keys sit where Ghostty's do on a US keyboard, and move with the key on another
layout: on a French Mac `cmd-1` is `⌘&`, `cmd-shift-]` is `⌘⇧$` and `cmd-shift-,` is `⌘⇧;`
(GPUI's key equivalents, `keymap::key_bindings`). A `keybind` from a config file stays the
character it names. The bindings are installed again when the keyboard layout changes.

## Prefix mode

The cmd keys above stay bound. After the prefix:

| Key | Action | Key | Action |
| --- | --- | --- | --- |
| `c` | new tab | `x` | close pane |
| `-` | split right | `_` | split down |
| `h` `j` `k` `l` | focus | `H` `J` `K` `L` | resize (repeatable) |
| `z` | zoom | `n` / `p` | next / previous tab |
| `[` | copy mode | `/` | search |
| `:` | palette | `r` | reload config |
| `a` | next agent waiting | `s` | switch sidebar view |
| `b` | pin or unpin | | |
| `1` .. `0` | go to tab 1 .. 10 | `&` `é` `"` `'` `(` `§` `è` `!` `ç` `à` | the same on AZERTY |

The prefix twice sends it to the program; `escape` cancels. The pane shows a chip with the prefix
while it waits.

## Copy mode

`h j k l`, arrows, `w b e`, `0 ^ $`, `gg G`, `H M L`, `ctrl-u ctrl-d ctrl-b ctrl-f`, counts,
`v` / `V` for a selection, `y` copies and leaves, `/` and `?` search, `n` / `N` repeat,
`escape` or `q` leave.

## Problems

Problems carry a file and a line. The header shows "N config problems" on the right while there
are any (the core reconnecting notice takes its place meanwhile); a click on it, or "Show Config
Problems (N)" in the palette, lists them. The config keeps every other value.
