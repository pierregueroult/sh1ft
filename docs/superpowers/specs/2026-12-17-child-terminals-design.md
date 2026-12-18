# Child terminals: agents and commands under their parent task

Date: 2026-12-17 - Status: approved by the owner (2026-12-17); sidebar look revised by the owner
(2026-12-18, see "Sidebar look")

Follows [the task view](2026-12-16-task-view-design.md) and prepares the coordinator of
[the agent harness vision](2026-12-16-agent-harness-vision-design.md). Runs beside the agent
context lot (`feat/agent-context`, `docs/superpowers/specs/2026-12-17-agent-context-design.md`),
which owns how agents learn to use sh1ft.

## Intent

Agents in sh1ft start other work: a second agent to review, a test run, a dev server. Today a
terminal started from a pane shows up as a task of its own (`foreign_terminal_becomes_a_tab` in
`workspace.rs`), so the sidebar fills with work cut off from the task it serves. The owner wants
that work visible where its parent lives, without a second task list.

Success: an agent starts two child agents and a dev server; the sidebar shows them under its task,
the owner sees at a glance which child waits for them, opens it with one click, and closes its pane
without stopping it.

## Goals

1. **`sh1ft run`** starts a child terminal of the calling pane, through sh1ft's API, and a few
   more commands let the parent work with its children (owner, 2026-12-17: "the hc commands that
   can be useful to it, only the useful ones").
2. **Children belong to their parent's task**, never to a task of their own.
3. **Child agents get a line each** under the task row, most urgent first, then `+ N done`.
4. **Child commands share one compact line of chips**: running, succeeded, failed, then `+N`.
5. **A waiting child agent raises its task to "Needs you".** A failed command does not.
6. **A click on a child line or chip opens its terminal as a pane** in the parent's task.
7. **Closing a child's pane does not stop it**: it goes back to its line or chip.

## Non-goals

- Agent-internal subagents (Claude Code's `Task` tool, through hooks): a later, optional extra.
- A tree of descendants in the sidebar: all descendants are flat under the task.
- Child terminals on another machine (`hc run --on`).
- The text that tells agents when to use `sh1ft run`: the agent context lot owns the mechanism;
  this lot only adds its paragraph (below).

## Anti-goals

- A sidebar turned noisy by short commands: commands never take more than one line per task.
- A child agent killed because the owner closed its pane to make room.
- Two sources of truth for who belongs where that can disagree after a restart.

## Constraints

- The client speaks the core protocol and never links `herdr-core` (ADR 0002).
- `hc` and `HC_SOCKET` are not on the panes' environment (`core.rs` strips `HC_*`); panes have
  `sh1ft`, `SH1FT_SOCKET`, `SH1FT_TOKEN` and `SH1FT_TERMINAL` (`api/shell_env.rs`).
- The API knows which terminal calls it: each pane's token is bound to its terminal
  (`api/tokens.rs`).
- herdr-core records `parent` once at start (`terminal.run` param, terminal record field). By
  default children end with their parent (`outlive_parent` keeps them) and the parent gets notes
  typed into it about its children (`no_notify` turns that off).
- `TerminalInfo` in `sh1ft-hc` has no `parent` field yet.
- Through the API, `terminal.run`'s default `cwd` is the core's, not the caller's.
- `context.md` (agent context lot) must stay under 2000 characters in total (Codex limit).

## Approaches considered

- **A. Membership derived from `parent`, nothing stored (chosen by the owner).** A terminal whose
  parent sits in a task, and which is not itself a pane of a layout, is a child of that task. The
  sidebar computes it from the core's records. Opening a child inserts it in the layout tree;
  closing its pane takes it out of the tree without killing it, and it falls back to a child
  line. One source of truth (the core), no `ui.json` change, survives a restart.
- **B. Children as shelf entries flagged "child".** Reuses minimize and restore, but the shelf is
  saved in `ui.json` while `parent` lives in the core, so the two can disagree after a restart;
  the top bar would need filtering, and the shelf would lose its meaning ("what I put aside").
- **C. Put `hc` on the panes' `PATH` and let agents call `hc run`.** Rejected: it bypasses the
  API, which is where the coordinator's trust rules will be enforced, and gives agents two
  commands to learn in a 2000-character text.

## Decided

- **Command: `sh1ft run`** over a new API method that calls `terminal.run` with `parent` set to
  the caller's terminal (from its token) and `cwd` defaulting to the caller's current folder.
  `--pane` opens the child at once as a pane beside the caller, in the caller's task (the dev
  server case).
- **Child agents vs commands:** a child is an agent when it reports OSC 7501 status (as the task
  rows already tell agents from shells); anything else is a command.
- **Agent lines:** under the task row, up to 2-3 lines, most urgent first (the existing section
  order: Attention, Working, Settled), each with the agent's name, its title, its state and age.
  Finished child agents fold into `+ N done`.
- **Command chips:** one line, one chip per command: ● running, ✓ exited 0, ✗ exited non-zero;
  then `+N` past what fits. A failed command only turns its chip red: the parent agent already
  gets herdr-core's note about it.
- **Sections:** a child agent counts as one of the task's agents when the task's section is
  computed, so a waiting child puts its task in "Needs you". Commands never move the task.
- **Click** on a line or chip opens the child as a pane in the parent's task, beside the parent's
  pane when it is visible, and focuses it.
- **Descendants are flat:** a grandchild belongs to the task of its nearest ancestor that sits in
  a task, and is listed like a direct child.
- **Parent gone:** children end with it by default. A child started with `outlive_parent` whose
  parent is gone becomes a task of its own, as foreign terminals do today.
- **Origin does not matter:** any terminal whose parent is in a task is a child, whether an agent
  or the owner started it.
- **Closing a child's pane** (`cmd-w`) takes it out of the tree only; it goes back under its
  parent. Stopping it is an explicit gesture.
- **Finished commands** keep their chip while the core keeps their record; a command started with
  `--rm` disappears when it exits.
- **Context text:** this lot adds the `sh1ft run` paragraph to `crates/sh1ft-cli/src/context.md`
  (agent context lot, commit `0399e70` on `feat/agent-context`), in English, imperative, placed
  before its last line (`Run sh1ft help for every command.`). The file is 1014 characters and its
  test `context_prints_the_text_in_a_pane` holds it under 2000, so the paragraph has about 900.

### Commands for the parent

The owner asked for the core's commands a parent agent can use, keeping only the useful ones; the
pass over the core's methods is the builder's call below. Every command but `run` and `ls` takes
a child by name or address, and acts only on the caller's own descendants: the API refuses any
other terminal.

| Command | Core method | Why it stays |
| --- | --- | --- |
| `sh1ft run [--wait] ... -- <argv>` | `terminal.run` | start a child; `--wait` returns its output once it stops working |
| `sh1ft ls` | `terminal.list` (`all`), filtered | the caller's children: name, agent or command, state, exit code |
| `sh1ft read <child>` | `terminal.read` | a child's screen and history, e.g. a reviewer's report |
| `sh1ft wait <child>` | `terminal.wait` | wait for a child started without `--wait` |
| `sh1ft send <child> <text>` | `terminal.send` | a follow-up to a child agent |
| `sh1ft interrupt <child>` | `terminal.interrupt` | stop a child's current turn without ending it |
| `sh1ft stop <child>` | `terminal.kill` | end a child (the dev server once done) |

Left out, with the reason:

- `terminal.keys`: a parent never answers its child's approval prompt; that is the owner's,
  through "Needs you". `interrupt` covers stopping a turn.
- `terminal.rm`, `keep`, `label`, `attach`: sh1ft handles them itself.
- `terminal.put`: pasting files into a child is not a parent's need.
- `templates.list`: sh1ft's isolated core has no templates.
- `file.*`, `machine.*`, `doc.*`, `server.*`, `events.subscribe`, `machine.exec`: agents have
  their own file and shell tools; other machines are out of scope; the rest is sh1ft's own.

## Sidebar look (decided by the owner, 2026-12-18)

The first drawing (agent lines, `+ N more`, `+ N done`, one chip per command) worked but read as
a first pass. From three mockups (thread, crew, drawer) the owner chose the **crew**, and faces
for agents. It replaces the "Agent lines" and "Command chips" bullets of "Decided" for the
drawing; their rules (who is an agent, what moves the task, a failed command never raises the
task) stand.

- **Waiting line:** each child agent that is `blocked` gets a line under the row, in the
  attention colour: its face, its name, its status title, and `Open ↵` on the right. A click (or
  the key) opens it. Past one, the line shows the most urgent and `+N waiting`.
- **Crew line:** one line under it. Left, the child agents' faces stacked and overlapping, most
  urgent first; a ring gives the state (attention colour when blocked, accent when working, none
  when idle), a finished agent's face is faded. Then `N agents`, and `· K waiting` in the
  attention colour when K > 0. Right, the commands as a segmented bar, one cell per command
  (running: accent, succeeded: green, failed: error colour, stopped: neutral), with
  `N cmd` and `· K failed` below. A click on a live face or cell opens that child (a finished
  one only shows its tip); hovering shows its name, provider, state and age.
- **A stopped command is not a failure:** a command ended by a signal (the owner's or the
  parent's stop) is neutral; only a non-zero exit is red.
- **A command is named by its program** (the core record's foreground program or `argv[0]`
  basename), never by its address.
- **The task keeps its own title:** a blocked child no longer renames the row; the row's state
  reads `1 child waiting` (`N children waiting`) in the attention colour instead.
- **An opened child stays in the crew**, its face marked as open, instead of leaving the line.
- **Faces:** every agent gets a generated face instead of its provider's logo, children and task
  rows alike (a shell keeps the shell tile). Style "little heads": a theme-tuned background colour,
  a light head shape (circle, square, triangle, diamond, each with its own light tint, kept
  apart so they read at sidebar size), two eyes (dots or
  dashes) and a mouth (smile, flat, small o), all drawn from a hash of the terminal's name when
  it has one, else its address, so the same agent always has the same face. Drawn by sh1ft, no
  file stored, no network.
- **The provider moves:** the provider pip on the task tile and the waiting face; a crew face
  shows it in its hover (`C` Claude Code, `X` Codex, `V` Vibe, `?` another agent), the full name in the hover and in the pane header
  (`reviewer · Claude Code`).
- **Restraint:** the crew is one line whatever the number of children; the waiting line appears
  only when something waits.

## Left to the builder

- How lines and chips are drawn in each theme, within the task view's restraint.
- How many agent lines show before `+ N`, and how many chips before `+N`, at each sidebar width.
- Keys for reaching children (focus a child line, open it): wanted, since nothing is mouse-only in
  the task view, but their choice is the builder's.

## Builder's calls (open to the owner's correction)

- **The command list above** (which core methods stay, and that they act only on the caller's
  descendants).
- **`sh1ft run` surface:** the program as argv after `--` (`sh1ft run [options] -- <argv...>`);
  `--name`, `--pane`, `--rm`, `--outlive` (`outlive_parent`), `--wait`; it returns at once
  unless `--wait`, since a parent that wants the result says so. `cwd` is the caller's current
  folder, `--cwd` overrides it. Notes to the parent stay on: `terminal.run`'s `no_notify`
  defaults to false, so the API leaves it unset. The child's address (or name) is printed.
- **A child's environment** is a pane's: its own `SH1FT_TOKEN` through the existing issue-then-bind
  path, `SH1FT_SOCKET`, `SH1FT_TERMINAL`, the `sh1ft` command first on `PATH`, so a child agent can
  call `sh1ft diff`, `sh1ft mr open` and `sh1ft run` itself, and the agent context hook fires.
  Unlike a pane, a finished child is not removed from the core at once (its chip must show ✓ or
  ✗): sh1ft removes the finished children's records when their task closes.
- **Agent or command:** a child is an agent once it reported an OSC 7501 status, or from its
  start when its foreground program is a known agent (`claude`, `codex`, `vibe`), so a fresh
  agent does not flash as a chip first. The classification is sticky: an agent stays an agent.
- **Ended child agents** fold into `+ N done`, whatever their exit code; one whose last status is
  `error` follows the existing section rules (unseen error is Attention) until seen.
- **Seen:** a child follows the same rules as a pane: opening it marks it seen, so an opened
  child stops holding its task in "Needs you" once looked at, as any pane does.
- **Shelf:** a terminal on a task's shelf sits in that task; its children belong to that task.
- **Where a child opens:** a click selects the parent's task and opens the child beside the
  parent's pane; when the parent is on the shelf, beside the focused pane (the shelf's own
  restore rule). `--pane` inserts the child in the parent's task without switching the selected
  task, so a background agent never steals the owner's focus.
- **`parent` on events:** the field is added to `TerminalInfo`; the builder checks that the
  pinned core (v0.1.23) sends it on `created` events, else reads it with `terminal.get` once per
  new terminal.
