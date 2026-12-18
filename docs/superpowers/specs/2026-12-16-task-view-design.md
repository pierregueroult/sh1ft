# Task view: one sidebar row per task, its panes as a split

Date: 2026-12-16 - Status: draft, to be approved by the owner

Workstream 2 of [the agent harness vision](2026-12-16-agent-harness-vision-design.md). Mockup:
artboard E on the "Classique" page of the owner's design canvas ("sh1ft - trois directions
radicales"), `layout` tweak included.

## Intent

The owner does not use sh1ft yet: day to day they run Herdr and Claude Code, with git and neovim
poorly tied in. sh1ft today lists terminals, by folder or by agent status, behind a view switch.
The owner wants the unit to be the task, in a clean, classic sidebar, and the window to work the
way Dia's new Splits do: one sidebar row holds several panes side by side, each pane has its own
bar, and a pane can be folded up out of the way and brought back.

Success: the owner can run four agents for a day in sh1ft, with their diff and nvim beside them,
and never lose track of which one waits for them.

## Goals

1. **The sidebar lists tasks.** A task is one row, whatever number of panes it holds.
2. **Grouped by what they need from the owner**, as the Agents view does today: "Needs you",
   "Shells" on top, "Working" and "Settled" folding at the bottom, then `+ New task`.
3. **A task is a split.** Its panes (agent, diff, nvim, shell) sit side by side, stacked, or both.
4. **Each pane has its own bar.** Drag handle, title, a short status, fill, minimize, close.
5. **Minimize sends a pane to the shelf.** The shelf sits in the top bar, right of the task's
   title chip and left of `+ Add`. A click on a shelved pane brings it back where it was.
6. **`+ Add` adds a pane to the task.** Diff, nvim, a shell, or another task's pane.
7. **Everything above has a key.** Nothing is mouse-only.
8. **Light, dark, or the system's.** The new chrome (sidebar, pane cards and bars, shelf, title
   chip) has a light and a dark version, and follows the existing `theme.mode`: `system`
   (follows macOS, switching live when macOS does), `light` or `dark`.

## Non-goals

- Profiles or spaces (Dia's dots at the bottom of the sidebar): one profile for now, later maybe.
- A grid of launchers or favorites at the top of the sidebar: the owner found it uninspiring.
- The browser pane and the notes pane (workstream 3 and later). `+ Add` lists only what exists.
- Creating a worktree or a branch for a new task: a new task is a new shell, as `cmd-t` is today.
- A chat view: the agent's pane is its terminal.

## Anti-goals

- A sidebar that needs a view switch to find a waiting agent.
- A pane that only the mouse can reach, or that a key can lose (a shelved pane must stay listed).
- Busy chrome: the mockup's restraint (one accent, white pane cards, quiet labels) is the target.

## Constraints

- GPUI 0.2.2 and the current workspace model: a tab is a binary tree of splits
  (`layout.rs`, `Dir::Row` and `Dir::Column`), one pane focused, one zoomed. Both orientations and
  their mix already exist; this design keeps that tree.
- The diff pane already lives in the tree as a `diff:<address>` leaf (`diff/mod.rs`).
- `ui.json` is versioned (`VERSION = 2`): anything new it stores needs a version 3 that still
  loads version 2 files.
- Themes stay as they are (`sh1ft-light`, `sh1ft-dark`, Catppuccin, glass backgrounds), and so
  does `theme` in `settings.json`: a name, or `{ mode, light, dark }` with `mode` one of
  `system`, `light`, `dark` (`docs/integrations/config.md`).
- Default keys must not take a key an agent or nvim commonly needs without `cmd`.

## Approaches considered

The owner saw five directions on the canvas:

- **A. Tracks** (tasks as timeline lanes), **B. Table** (an infinite canvas of terminals) and
  **C. Platform** (a departures board): rejected as too far from a terminal, "le bordel".
- **D. Classic sidebar with each task's panes listed under it**: close, but busier than needed.
- **E. Dia's Splits**: one row per task, panes as cards with their own bar, minimized panes on a
  shelf in the top bar. **Chosen**, without the launcher grid and the profile dots, and with
  stacked splits kept beside side-by-side ones.

## Decided

- **Task = today's tab.** No new object: a tab and its layout tree are the task. Its name is the
  git branch of its first terminal's checkout when there is one, else that terminal's folder name
  as today. (Builder's call, open to the owner.)
- **Sidebar, as T3 Code groups it:** window buttons; at the top, "Needs you", then "Shells" for
  tasks with no agent; docked at the bottom, above a thin rule, "Working" (open by default) and
  "Settled" (folded by default), each a header with its count and a chevron that folds it; then
  `+ New task` (`cmd-t`) last. The section rules are the Agents view's of today. The selected task
  is a white card. Folding is remembered in `ui.json`.
- **A task row has three lines, as T3 Code draws them, with only what sh1ft knows:**
  1. the repository's name, no badge or initials (`No project` outside a repository), then the state on the
     right (`Waiting 4m` in the attention colour, `Done`, else the age of the current state from
     `since`), then the task's key (`⌘2`);
  2. the title: the agent terminal's own title (Claude Code and Codex set it to what they work
     on), else the shell's;
  3. the branch, else the folder; on the right one fact when there is one (`4 panes`, `MR !14`)
     and the agent's name in plain muted text (`Claude Code`, `Codex`, `Vibe`), nothing for a shell.
- **Pinned terminals are removed** (owner, 2026-12-16): the tiles go, `toggle_pin` and
  `cmd-shift-b` go, and pins saved in `ui.json` load as ordinary tasks.
- **A task keeps its number** (owner, 2026-12-16): `cmd-<n>` is given when the task is created,
  the lowest free one, and stays while it moves between sections. The row shows it.
- **The Terminals and Agents views and their switch (`cmd-shift-e`) go**, replaced by this list.
- **Top bar of the content:** the task's title chip (name, then agent and branch muted), the shelf,
  then `+ Add`.
- **Pane bar:** drag handle, title (`Claude Code`, `Diff`, `nvim`, `zsh`), a muted line (status
  and age for an agent, `against main` for a diff, the file for nvim, `in this worktree` for a
  shell), then fill, minimize and close. The focused pane carries a 1.5 px accent ring.
- **Fill button** (a square, left of minimize, owner's request): the pane fills the task's whole
  area and every other pane of the task folds up to the shelf; the same button, now drawn as two
  squares, brings them all back where they were. It is today's zoom (`cmd-shift-enter`), now
  shown, with the hidden panes on the shelf.
- **Minimize** takes the pane out of the tree and onto the shelf; its terminal keeps running.
  Restoring puts it back beside the pane it left, in the same direction. Shelved panes are saved
  in `ui.json` with their tab.
- **The diff pane's own bar keeps its keys** (`n`, `c`, `r`, `m`), and its file arrows go in its
  bar, as Dia puts back and forward in a page's bar.

- **Appearance:** the chrome takes its colors from the active theme's appearance, light or dark,
  never from a fixed palette, so a Catppuccin theme gets a Catppuccin sidebar. The mockup's
  `appearance` tweak shows both. The palette gets three commands, `Appearance: System`,
  `Appearance: Light`, `Appearance: Dark`. The choice is kept in the app's own `ui.json`
  (`appearance`), not written to `settings.json`: the app never rewrites a file the user edits by
  hand (its comments and layout would be lost), and the override lives with the other state the
  app writes. With a light/dark pair whose `theme.mode` is `system` (the default), the commands
  are listed, the mode in force marked; the saved choice wins over macOS, and `Appearance:
  System` follows macOS again. With a pair `theme.mode` forces to `light` or `dark`, or a single
  theme, the hand-written choice wins: the commands are hidden and the saved choice is ignored,
  but kept for when the pair follows the system again. (Commands are the builder's call, open to
  the owner; the owner accepted keeping the choice in `ui.json`.)

### Keys (default keymap)

| Key | Action | New |
| --- | --- | --- |
| `cmd-1` to `cmd-9` | Go to the task holding that number | |
| `cmd-shift-a` | Next task that waits for you | |
| `cmd-alt-s` | `+ Add`: pick a pane to add to this task | yes |
| `cmd-d`, `cmd-shift-d` | Split right, split down (a shell) | |
| `cmd-alt-arrows` | Focus the pane in that direction | |
| `cmd-shift-m` | Minimize the focused pane to the shelf | yes |
| `cmd-alt-1` to `cmd-alt-9` | Bring back the nth shelved pane | yes |
| `cmd-shift-enter` | Fill: the focused pane takes the whole task, the others fold up; again to undo | |
| `cmd-w`, `cmd-shift-w` | Close the pane, close the task | |

`toggle_sidebar_view` (`cmd-shift-e`) and `toggle_pin` (`cmd-shift-b`) are removed. The prefix mode gets the same actions.

## Left to the builder

- How the pane cards, the shelf chips and the title chip are drawn in each theme, and how they
  sit on a glass background.
- Drag and drop: reordering panes by their handle, dropping a sidebar row onto the content to add
  that task's pane. Wanted, not required for the first cut; the keys are.
- What `+ Add` lists first and how it filters, as long as it covers diff, nvim, shell and another
  task.

## Builder's calls (open to the owner's correction)

- **Task name:** the git branch of the task's agent pane, else of its first leaf in tree order,
  else that pane's folder name. It is live: it follows `git switch` as pane branches do today.
  Two tasks with the same name show their folder after it. No renaming in this cut.
- **Sections** use exactly the Agents view's rules of today, no new state, with a task in the
  section of its most urgent agent. A shelved pane counts: its task goes to "Needs you" and its
  shelf chip carries the orange dot.
- **Row facts** come only from what sh1ft already knows: `N panes`, the folder of a plain shell,
  `MR !N` once sh1ft opened or found the task's merge request. No test or CI status in this cut.
  (`N panes` removed on 2026-12-18: children fill a task's shelf, see
  [child terminals](2026-12-17-child-terminals-design.md#children-on-the-shelf-decided-by-the-owner-2026-12-18).)
- **Shelf:** chips in the order panes were minimized. Restoring puts the pane back beside the pane
  it left, in the same direction; when that pane is gone, to the right of the focused pane. The
  last visible pane of a task cannot be minimized (the key does nothing, the button is dimmed).
- **Another task's pane in `+ Add` moves that pane** into this task, as Dia moves a tab into a
  split. A task left with no pane disappears, as closing its last pane does today.
- **The diff pane's header becomes its pane bar:** title `Diff`, `against <base>`, the file
  arrows, minimize and close. Its single keys stay.
- **`cmd-alt-<n>` and `cmd-alt-s`** must be checked on a French layout, where `alt` digits type
  characters: if the keymap cannot take them by physical key, the builder picks `cmd-ctrl-<n>`
  and says so in `config.md`.
