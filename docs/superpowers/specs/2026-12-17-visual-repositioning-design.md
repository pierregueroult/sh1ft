# Visual repositioning - design

Status: draft for the owner's approval (2026-12-17).
Mockup: the design canvas "sh1ft - trois directions radicales", page "Thème" (boards
`ThemeDark`, `ThemeLight`, `Redesign`, `Palette`). The owner approved every board on that page.

## Intent

sh1ft does not look like its own product yet. Today it looks like Catppuccin, because the owner's
`settings.json` picks Catppuccin. Liquid Glass sits under the terminals, which makes them hard to
read and paints pale bands on every card after the first. Paddings drifted lot after lot. The
command palette is a short list that nobody has a reason to open.

This lot gives sh1ft:

- its own art direction: Rosé Pine, less pink, with neutral grounds;
- opaque terminals;
- the spacing of the approved mockup;
- real key caps;
- a real icon set;
- a more visual sidebar;
- a palette that becomes the place to go anywhere and to start work.

## Goals

1. **Default theme pair.** `sh1ft-dark` and `sh1ft-light` become the approved palette, terminal
   colors and chrome both. They stay the defaults when `theme` is unset.
2. **Opaque terminals.** No transparency, blur or Liquid Glass behind the terminals, ever.
3. **Spacing.** Sidebar, top bar, cards and pane bars follow the mockup's measurements.
4. **Key caps.** Every shortcut the UI shows is drawn as key caps, one cap per key.
5. **Pane bar buttons.** The order becomes minimize, fill, close. The bar is 28 px high.
6. **Icons.** Phosphor replaces the hand-copied Lucide icons. Agent logos come from Simple Icons.
7. **Sidebar rows.** Each row shows its agent's icon and a color dot for its project. The colors
   come from the theme.
8. **The palette becomes a launcher.**
   - One query searches tasks, panes, branches, merge requests and commands.
   - `Tab` on a task opens that task's actions.
   - The last row always offers to start a task with the typed text as the first message, with
     a choice of agent.
9. **The owner's config** is reset to the new theme.

## Non-goals

- **A translucent sidebar.** The owner may want to try one later, as a separate spike on the
  chrome only and never behind a terminal. Not in this lot.
- **Real Liquid Glass on chrome.** The `liquid-glass-later` idea is dropped for terminals. It is
  not revived here.
- **Creating a worktree when the palette starts a task.** The task starts in an existing folder.
- **Profiles, favorites, subagents in the sidebar.** All set aside earlier.
- **A theme editor, or theme switching beyond the existing light/dark/system entries.**
- **Removing the Catppuccin built-ins.** They stay selectable. They get derived chrome, see
  below.

## Anti-goals

- **Garish project colors.** A project color that clashes with the theme, or that reads as an
  error (red), is a failure even if it is "distinct".
- **A blocking palette.** A palette that freezes the window while it lists branches or asks
  GitLab is a failure. Results that arrive late are fine.
- **Breaking user themes.** A theme file written for the current format must still load, with
  sensible chrome.

## Approaches considered

### Where the chrome colors come from

Today every chrome color is a mix of the terminal background and foreground (`theme::chrome`).
In the mockup, the window is darker than the cards in dark mode, and darker than them in light
mode as well. A mix of `bg` toward `fg` cannot produce that.

- **A. Tune the mixes.** Keep one derivation and pick factors that land near the mockup.
  - Pros: no format change.
  - Cons: approximate, and one formula cannot fit both "window under cards" and the old
    behavior. The approved colors would not be hit.
- **B. Optional `ui` block in theme files (chosen).** A theme may name its chrome roles. The
  built-ins name all of them, exactly as approved. A theme without the block (Catppuccin, user
  themes) keeps a derivation, adjusted so the window sits below the cards.
  - Pros: exact for the default, compatible for the rest.
  - Cons: a schema addition.
- **C. A separate chrome theme file.**
  - Pros: clean separation.
  - Cons: two files to keep in step for one look, and a second setting.

B, because the owner approved exact colors and A cannot hit them, while C adds a setting nobody
asked for.

### Palette direction

The owner was offered three directions:

- a launcher that searches everything;
- context actions on what is in front of you;
- start work from a sentence.

They picked **the launcher with "start from a sentence" inside it**. Context actions come through
`Tab` on a result.

### Icon set

- **Phosphor (chosen, MIT).** About 1,500 icons, consistent, with regular and fill weights that
  can tell states apart.
- **Lucide.** Already used for 8 icons, but plainer.

GPUI has no icon crate, so either set is vendored as SVG files. The owner accepted Phosphor.

## Design

### 1. Theme and chrome

**Theme files gain an optional `ui` object** (`crates/sh1ft-config/src/theme.rs`, JSON schema
updated). Every key is optional, and each value is a color:

| Role | Use | Dark | Light |
| --- | --- | --- | --- |
| `window` | behind the sidebar and around cards | `#17161D` | `#ECE9E6` |
| `card` | pane cards; same as the terminal background | `#1F1E27` | `#FBFAF8` |
| `raised` | selected row, top-bar task pill | `#2A2833` | `#E3DFDC` |
| `chip` | chips, key caps | `#25232E` | `#F4F2EF` |
| `hairline` | borders and dividers | `#2E2C38` | `#D9D5D2` |
| `divider` | pane bar bottom border | `#2A2833` | `#E6E2DF` |
| `text` | body text | `#E2E0EA` | `#36334A` |
| `muted` | secondary text | `#9A97A8` | `#625F76` |
| `faint` | grips, disabled | `#5D5A6A` | `#A8A4B4` |
| `accent` | focus ring, primary button, links | `#8CC3CC` | `#286983` |
| `attention` | "Needs you" | `#F0B46E` | `#A8650F` |
| `success` | done, added lines | `#8FC79A` | `#3D7A4F` |
| `danger` | failed, removed lines | `#E0707C` | `#B04452` |
| `added_bg` | added line background | `#1F2C26` | `#E3EFE4` |
| `warm` | the Claude Code logo | `#E8A98C` | `#B5614A` |
| `removed_bg` | removed line background | `#33212A` | `#F6E4E6` |
| `shadow` | card shadow | `#00000080` | `#36334A1F` |
| `projects` | list of project colors (below) | see §5 | see §5 |

Decision made during implementation: the sidebar's selected row is drawn `card` with `shadow`,
not `raised`; `raised` stays for the top-bar pill and the palette's selected row.

`shadow` accepts `#rrggbbaa`, through a separate `parse_color_alpha` used only by the `ui` block
(our call: `parse_color` and the terminal colors stay as they are).

**`Chrome` gets one field per role** above (`projects` as a list), and both paths fill the same
struct. A `ui` block may be partial: each role it lacks falls back to that role's derivation,
one role at a time (our call).

**Terminal colors of the built-ins.**

- Background = `card`, foreground = `text`, cursor = `accent`.
- Selection: `#2E3A44` in dark, `#D3E2E8` in light. This is a call, open to tuning in the app.
- The 16-color palette is the Rosé Pine palette pulled toward the approved accents, so that
  `ls`, git and prompts match the chrome:
  - red = `danger`, green = `success`, yellow = `attention`;
  - blue = the Rosé Pine pine/foam pair;
  - magenta = iris (`#B8A2E0` / `#7A62A3`), cyan = `accent`;
  - bright variants a step lighter in dark and a step darker in light;
  - black and white from the grounds.

  The exact 16 hex values per side are the builder's to pick under one constraint: each color
  reaches at least 4.5:1 contrast on `card`, except slots 0 and 8 (black and bright black).

**Without a `ui` block**, `chrome()` derives:

- `card` = the terminal background;
- `window` = the background mixed 4% toward black in dark, 6% toward black in light;
- every other role as today's mixes and palette slots: accent = palette 4,
  attention = palette 3, warm = palette 9, and so on.

This replaces the `glass` and `glass_alpha` fields of `Chrome`.

**Defaults.** `sh1ft-dark` and `sh1ft-light` remain `default_theme(dark)`. The Catppuccin themes
stay built in, without a `ui` block.

### 2. No transparency behind terminals

- **Config.** `window.opacity` and `window.background` are removed from the settings model
  (`blur` only ever came from `window.background`, so no other key exists).
  - A settings file that still has them loads without error. It gets one problem per key in the
    palette's problems list: "`window.opacity` is no longer supported: terminals are always
    opaque". The value is ignored.
  - The problems are reported on every load while the keys remain, like any other problem.
  - `Config::glass`, `Config::blur`, the `Glass` enum and `background_opacity` < 1 paths go away.
- **Code.**
  - Delete `GlassLayer` and `glass_available` from `macos.rs`, along with the native glass views.
  - Delete `sync_glass` in `window.rs`, and `glass`, `glass_tint` and `window_background`'s
    translucent arms in `appearance.rs`.
  - The window background is always `WindowBackgroundAppearance::Opaque`.
  - `.bg(c.glass)` call sites take `c.card`.
- **Tests.** The tests on glass and blur are deleted with their code. New tests cover the
  ignored-key problems.
- **Effect.** This also removes the pre-existing "pale bands on non-first cards" bug.

### 3. Spacing

From the mockup. Constants live in `crates/sh1ft/src/theme.rs`.

| Thing | Value |
| --- | --- |
| Sidebar width | 272 |
| Sidebar padding | 14 top, 12 sides, 12 bottom |
| Gap between sidebar sections | 16 |
| Section header | padding 0 8 6, 12 px semibold, count right-aligned in `muted` |
| Task row | padding 8 10, radius 8, gap 10 between icon and text, line gap 3 |
| Row lines | 12 (project, state, keys), 13 semibold (title), 11 (branch in mono, extra) |
| Bottom dock | top hairline, padding-top 8, gap 4; "New task" 32 high |
| Main area padding | 10 top, 10 right, 10 bottom, 0 left |
| Gap between cards, and between top bar and cards | 8 |
| Top bar | 32 high; task pill 30 high, padding 0 12, radius 8, `raised` |
| Shelf chips | 30 high, padding 0 10, radius 8, `chip`, `shadow` |
| `+ Add` | 30 high, `accent` fill, `card` text, semibold, with its key caps |
| Card | radius 10, `card`; focused: 1.5 px `accent` ring; others: 1 px blur `shadow` |
| Pane bar | 28 high, padding 0 4 0 8, gap 8, bottom border `divider`, 12 px text |
| Pane bar buttons | 24 × 24, radius 6, icon 13 |
| Palette | 680 wide, 120 from top, radius 12, input row 52, rows 40, footer 36 |

`PANE_BAR` splits into `PANE_BAR = 28` and `TOP_BAR = 32`. `PANE_RADIUS` becomes 10. Every
terminal gains 4 px of height; tests with pixel-exact expectations (`tests/window.rs`, row
fitting, `bar_fit`) get new expected values.

**The pane title.** Its 40 px floor (`TITLE_MIN`) stops pushing the subtitle away from short
titles: the floor applies to the title and subtitle together, so "zsh" sits right next to its
folder.

**Traffic lights.** They stay where macOS draws them. The band above the sidebar content keeps
its height.

### 4. Key caps

- **`keymap::key_parts`.** `keymap::key_parts(keystroke) -> Vec<String>` splits a binding into
  caps, in macOS order: ⌃ ⌥ ⇧ ⌘, then the key. `cmd-shift-a` gives `["⇧", "⌘", "A"]`.
  `key_label` stays for places that need one string (menus).
- **`theme::kbd`.** `theme::kbd(parts, c) -> Div` draws one cap per part:
  - minimum 16 × 16 (18 × 18 in the palette), padding 0 4;
  - 1 px `hairline` border, 2 px bottom border, radius 4;
  - `chip` fill, `muted` text, 10 px medium.

  On the accent button the caps use the button's text color for border and text, with no fill.
- **Where caps show.** Wherever a binding is shown today, plus:
  - each task row: its `⌘1`-`⌘9` number, which already exists;
  - "New task", `+ Add`, palette rows and palette footer hints.
- **Bindings follow the keymap.** A binding the user rebound shows the new keys. In prefix
  mode, the caps show the prefix then the key (`⌃A` `1`).

### 5. Sidebar rows

The approved row has three lines:

1. **Project and state.** Project dot, then the project name (ellipsized), then the state
   ("Waiting 4m" in `attention`, "Done" in `success`, the age otherwise), then the key caps.
2. **The task title.** Semibold.
3. **Branch and extra.** The branch in mono, then the extra ("diff", "3 panes").

On the left of the three lines, a 24 × 24 tile (radius 6, `raised`) holds the agent's icon:

| Agent | Icon |
| --- | --- |
| Claude Code | Simple Icons "claude", in `warm` |
| Codex | Simple Icons "openai", in `text` |
| Vibe | Simple Icons "mistralai", in `attention` |
| Any other agent | Phosphor "robot", in `muted` |
| A shell (no agent) | Phosphor "terminal-window", in `muted` |

Decision made during implementation: Codex uses Phosphor "brackets-curly", as Simple Icons no
longer ships an OpenAI logo.

The agent comes from `sections::agent_name`, keyed on the OSC 7501 `app`. The table maps that
name to an icon, in one function next to `agent_name`.

**Project colors.**

- The project key is the task's folder: the git root when there is one, the folder otherwise.
  `Chrome::tint` already hashes a folder key with FNV-1a, so the same project keeps its color on
  every launch.
- `ui.projects` gives the list to pick from:
  - built-in dark: `#8CC3CC #B8A2E0 #F0B46E #8FC79A #DC9BD2 #9DB4E8`;
  - built-in light: `#286983 #7A62A3 #A8650F #3D7A4F #94457F #3F63A8`.
  - Changed after the lot (2026-12-17 polish): orchid replaced peach, which sat too close to
    gold and to the Claude Code logo (`warm`) to tell two projects apart.
- Without the block, the list is palette slots 2-6, as today. Red is never in the list.
- The dot is 7 px. The same dot appears before the task title in the top bar's task pill.

### 6. Pane bar

- **Layout.** Grip, title (semibold), subtitle (`muted`, ellipsized), then the buttons: minimize
  (Phosphor "minus"), fill (Phosphor "corners-out"; "corners-in" when filled, on a `raised`
  background), close (Phosphor "x").
- **Behavior.** It stays as shipped in the task view lot: fill and unfill, shelf, close, narrow
  cards fit by `bar_fit`. `bar_fit`'s base width is recomputed for the new sizes.

### 7. Icons

- **Vendored set.** Phosphor regular SVGs are vendored under `crates/sh1ft/assets/icons/`, with
  Phosphor's MIT `LICENSE`. Only the icons the app draws are copied.
- **Lucide goes away.** Its 8 icons and its `LICENSE` are removed.
- **Agent logos.** Simple Icons SVGs go under `assets/icons/agents/`, with a note that Simple
  Icons is CC0 and that the logos remain their owners' trademarks, used only to name the agent.
- **Assets.** `assets.rs` lists them as today. Its test checks that every listed icon loads as
  SVG.
- **Colors.** Icons draw with `currentColor` or are recolored by GPUI's `svg().text_color`, as
  today.

### 8. The palette as a launcher

**Opening.** The existing `palette` binding opens it (`⌘⇧P`, `:` in prefix mode; unchanged, since `⌘K` clears the screen in most terminals), on the window, over a scrim:

- dark: `#0A090E` at 55%;
- light: `text` at 22%.

**Empty query.** It shows, in this order:

1. **Tasks:** every open task, in sidebar order, each with its project dot, agent icon, state
   and `⌘N` caps.
2. **Commands:** the existing actions with their bindings.

**Typed query.** All terms must match: the title plus its words (task title, project, branch,
command label). Results are grouped in this order: **Tasks, Panes, Branches, Merge requests,
Commands**. Each group shows at most 5, and at most 7 results show in total before the last row.

- **Panes:** every pane of every task, by its bar title, with its task's name as subtitle.
- **Branches:** local branches of the git roots of open tasks (`git for-each-ref refs/heads`,
  through a new `sh1ft-git` helper `local_branches(task) -> Result<Vec<String>, GitError>`; no
  such helper exists yet).
  - Listed off the UI thread when the palette opens, cached for the palette's life; not
    refreshed while it is open (our call).
  - Choosing one opens a shell task in that repo on that branch. If a task is already on that
    branch, it goes to that task.
- **Merge requests:** for each open task's branch, the merge request the forge already finds
  for it (the `source_branch` lookup of lot 1), when a token exists for that host.
  - The token is read from the existing Keychain storage (`sh1ft_forge::store::KeychainStore`), with no prompt.
  - Fetched off the UI thread, results added as they arrive.
  - No token or no network: the group is absent, with no error.
  - Lookups are cached per branch for the session, at most 4 at a time, each with a timeout,
    and dropped when the palette closes.
  - Choosing one opens its web URL, only if it is `https` on the forge's own host.
- **Commands:** as today, fuzzy-matched (`fuzzy.rs`).

**Last row, always present when the query is not empty.** "Start a task: <query>", with the
project of the current task as subtitle ("in vaulnaire-booking").

- On the right, one chip per agent found on the login shell's `PATH`, among `claude` (Claude
  Code), `codex` (Codex) and `vibe` (Vibe), in that order. The commands are fixed in this lot.
  With none, the row says "Start a shell task" and runs a shell.
- `Tab` on this row switches the agent. The choice is remembered for the session.
- `⌘↩` (or `↩` on the row) creates a task in the current task's folder (home without one). It
  runs `claude -- <query>`, `codex -- <query>` or `vibe -- <query>` through `Recipe`, with the
  query as one argument after `--` (so a query starting with `-` is never read as an option;
  `launch_argv` quotes it). Which agents are on `PATH` is checked once per session, not on
  every opening.
  Decision made during implementation: a query starting with `-` (`--help me`) is refused
  with a message instead, as the agents do not document `--` as the end of their options
  (Review Focus item 3).
- The new task is focused. Its title follows the agent's OSC 7501 status as usual.

**Actions on a task.** `Tab` on a task row scopes the palette to that task: a chip with the
task's title appears before the input. The list becomes its actions, each with key caps:

- Review the diff (opens the diff pane, as the sidebar's "diff");
- Open the merge request, when one is already recorded for the task's terminal
  (`record_mr`, lot 1); no lookup from the scoped list, so the list never changes under you;
- Reply to the agent (focuses its pane), when the task has an agent;
- Shelve the task;
- Close the task.

`⌫` on an empty query, or `esc`, leaves the scope.

**Keys.**

- `↑↓` moves.
- `↩` opens: task → focus it; pane → focus it; branch → as above; merge request → open it;
  command → run it.
- `esc` closes.
- The footer shows the keys that apply, as caps.

**Add mode.** `+ Add` keeps its own list (Diff, nvim, Shell, other panes). It takes the new row
style and caps, nothing else.

**Which task is current.** The focused task. Its folder is the focused terminal's cwd, as the
sidebar row already resolves it (`sections::focused_terminal`, else the agent pane); the project
name shown is that folder's git root name, else the folder name (our call).

**Look.**

- Container: `card` fill, 1 px `hairline` ring, `shadow`.
- Rows: 40 high, radius 8; the selected row is `raised`.
- Each row has a 24 × 24 icon tile, then the title (medium), the subtitle (`muted`, 12 px) and
  the caps on the right.
- Group headers: 11 px semibold `muted`, in sentence case.

### 9. The owner's config

`~/.config/sh1ft/settings.json` is rewritten once, by hand, during this lot's end-to-end pass. It
is not touched by the app.

- `theme` becomes `{ "mode": "system", "light": "sh1ft-light", "dark": "sh1ft-dark" }`.
- `window` keeps only `padding`.
- `font`, `cursor`, `clipboard`, `scrollback_lines` and `keymap` stay as they are.
- A copy of the old file is kept beside it as `settings.json.before-theme`.

### Docs to update in the same change

- **`docs/integrations/config.md`:** themes, `ui` block, removed `window.*` keys, the
  starter example.
- **`docs/integrations/agents.md`:** agent icons.
- **`docs/architecture/overview.md`:** if it mentions glass.
- **`docs/risks.md`:** close the pale-bands risk.
- **Memory `liquid-glass-later`:** no glass on terminals. Updated at the end of the lot.

## Constraints

- GPUI 0.2.2. Read `repos/gpui/examples` for any new element pattern (scrim, scoped input).
- Nothing may block the UI thread:
  - branch listing and forge lookups run in background tasks;
  - git is run through the existing `sh1ft-git` helpers where they exist.
- A prompt typed in the palette only ever reaches the agent as one quoted argv entry. It is
  never interpolated into a shell string.
- No new runtime dependency.
  - SVGs are vendored files.
  - If the builder finds a crate is needed, they ask first.
- The end user installs nothing new (single `.dmg`).
- Tests: `cargo test --workspace`, clippy with `-D warnings`, fmt check, as in `AGENTS.md` and
  `docs/build/toolchain.md`.
- Real end-to-end pass in the bundled app before the last commit, with invented project names
  (`vaulnaire-booking`, `marnegrise-site`, `brumelonde-api`):
  - screenshots in dark and light;
  - the palette searched, scoped with `Tab`, and a task started from it.

## Left to the builder

- **Terminal palette.** The 16 exact terminal colors per side, under the contrast rule in §1.
- **Task order.** How the work splits into tasks. Theme and glass removal first makes every
  later screenshot meaningful.
- **Problem wording.** The exact wording of the ignored-key problems, within the style of
  existing problems.
- **Agent detection.** How "found on `PATH`" is checked, through the login shell's `PATH`, which
  the API's `shell_env` already resolves.
- **Branch names** only ever reach git as argv entries, never inside a shell string.
- **Branch checkout.** Whether a branch result checks the branch out in a new shell or only
  `cd`s there when the branch is already checked out in a worktree. Never discard local changes:
  if the checkout would fail, open the shell in the repo and show git's message.
