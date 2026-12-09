# Pinned terminals

## Intent

Long-lived terminals (`htop`, a database console, a log tail) stay at hand without cluttering the
tab list, the way pinned tabs or Dia's favorites do. A pin is a recipe: it survives a reboot of
the Mac, when herdr-core and every program die with it.

## Goals

- A row of tiles at the top of the sidebar, in both views (Terminals and Agents).
- A pin is a recipe: a command and a folder. When its terminal no longer exists, a click runs the
  recipe again.
- A pinned terminal is not in the tab list. A click on its tile selects it like a tab: it fills
  the center and its tile shows as selected.

## Non-goals

- No number shortcut for pins at first: `⌘1…9` and `^A 1…9` keep counting tabs only.
- No recipe editor in the UI: the recipe is taken from the running terminal; editing it by hand
  in `ui.json` is enough for now.

## Anti-goals

- A pin must never kill a program by surprise: closing its view leaves the program running.

## Approaches

1. **A pin is a tab marked pinned** (chosen). The tab carries its recipe in `ui.json`; the tab
   list and the tab numbering skip it, only the tile row shows it. Selection, the center,
   splits, attach and saving are reused as they are. Running the recipe again recreates the
   tab's terminal.
2. A separate list of pins beside the tabs: cleaner on paper, but selection, display, focus and
   saving would exist twice, with a "selected tab or selected pin" rule to arbitrate.
3. The recipe in herdr-core's terminal labels: dropped, it dies with the core at reboot, the very
   case pins are for.

## Design

- **Pinning**: "Pin Terminal" in the palette, and a shortcut. The recipe is the focused pane's
  foreground program (`argv` and `cwd` from herdr-core's `foreground`). A bare shell gives a
  "shell in this folder" recipe.
- **Running a recipe**: the login shell runs the command (`$SHELL -l -c '<quoted argv>'`), so the
  user's `PATH` applies; a shell recipe runs `$SHELL -l` in its folder.
- **Tile**: two letters of the program's name, tinted like its folder; the selected pin is
  highlighted; an agent waiting inside shows its dot on the tile.
- **Unpinning**: right click on the tile, or "Unpin Terminal" in the palette; the terminal goes
  back to being an ordinary tab.
- **`⌘W` on a pin**: back to the previous tab; the program keeps running.
- **Program exits** (`q` in `htop`): the tile stays; the next click runs the recipe again.
- **Saving**: the recipes live in `ui.json`, with the sidebar's other preferences.
- **Agents**: an agent started inside a pin still shows in the Agents view.

## Left to the builder

- The pin shortcut's keys (one free `cmd-` key and one prefix key).
- How a tile shows a pin whose program has exited (dimmed or not).
- The `ui.json` version bump and reading older files.
