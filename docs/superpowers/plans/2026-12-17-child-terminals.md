# Child terminals Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Let an agent in a sh1ft pane start and drive child terminals (`sh1ft run`, `ls`, `read`, `wait`, `send`, `interrupt`, `stop`), and show those children under their parent's task in the sidebar instead of as tasks of their own.

**Architecture:** Children are ordinary `Pane` records that carry the core's `parent`; their task is derived from the parent each time (nothing new in `ui.json`). A child sits in a layout only when opened; otherwise the sidebar draws it under its task, as an agent line or a command chip. The CLI sends new API calls; the API handler asks the window (which holds the core client, the shell env and the tokens) through new `UiRequest` variants, and the window checks the target is a descendant of the caller before calling the core.

**Tech Stack:** Rust, GPUI 0.2.2, herdr-core v0.1.23 protocol (`sh1ft-hc`), the local API (`sh1ft-api`), the `sh1ft` command (`sh1ft-cli`).

**Spec:** `docs/superpowers/specs/2026-12-17-child-terminals-design.md`

## Global Constraints

- Branch `feat/child-terminals` off `main`; commits `type(scope): subject`, scope from `runtime`, `terminal`, `ui`, `context`, `deps`, `repo`; 72-character header.
- Before each commit the lead runs the three audits (code, security, performance) on the staged diff; implementers never commit or audit.
- The client never links `herdr-core` (ADR 0002); `hc` stays off the panes' `PATH`.
- Do not edit `repos/`. Read the core's method shapes in `repos/herdr-core/schema/hc.openrpc.json`.
- `ui.json` stays at version 3, no new field.
- Every command but `run` and `ls` acts only on the caller's own descendants; anything else is refused with `ErrorCode::NotAChild`.
- `crates/sh1ft-cli/src/context.md` (from `feat/agent-context`) stays under 2000 characters in total.
- No `unwrap` added outside tests, no debug output left, no unused code.
- Workspace check after every task: `cargo test --workspace` and `cargo clippy --workspace --all-targets -- -D warnings` green.

## Review Focus

1. **A pane targeting a terminal that is not its descendant** (a sibling task, its own parent, a typo): refused with `not_a_child`, nothing reaches the core. Test in Task 5.
2. **sh1ft relaunched while children run:** the snapshot puts each child back under its parent's task, not in a task of its own. Test in Task 2.
3. **The parent's pane is on the shelf, or its task is not selected, when a child starts with `--pane` or is clicked:** the child opens in the parent's task, beside the focused pane, without stealing the selection for `--pane`. Test in Task 2.
4. **A child opened as a pane finishes, or its pane is closed:** it leaves the tree and goes back under its task (done or chip); closing never kills it. Tests in Tasks 2 and 4.
5. **A `wait` longer than the API's deadline:** the CLI gets a clear "still working" answer, never a socket timeout. Test in Task 6.

---

### Task 1: The core's parent link and the calls a parent needs

**Files:**
- Modify: `crates/sh1ft-hc/src/types.rs` (`TerminalInfo`, `RunRequest`)
- Modify: `crates/sh1ft-hc/src/client.rs` (new methods beside `send`)
- Test: the existing `#[cfg(test)]` modules of those files

**Interfaces:**
- Produces:
  - `TerminalInfo.parent: Option<String>`
  - `RunRequest` gains `parent: Option<String>`, `outlive_parent: bool`, `rm: bool` (all `skip_serializing_if` default)
  - `Client::get(&self, terminal: &str) -> Result<TerminalInfo, HcError>`
  - `Client::read(&self, terminal: &str, lines: u32) -> Result<String, HcError>` (the `text` of `ReadResult`)
  - `Client::wait(&self, terminal: &str, timeout_s: u32) -> Result<WaitOutcome, HcError>`, `WaitOutcome { working: bool, state: String, exit_code: Option<i32>, output: String }`, built from the schema's `WaitResult` with `output: true`
  - `Client::interrupt(&self, terminal: &str) -> Result<(), HcError>`

- [ ] **Step 1: Write the failing tests**
  - `terminal_info_reads_its_parent`: deserialize `{"address":"t4","state":"live","parent":"t1"}`, assert `parent == Some("t1")`; without the field, `None`.
  - `run_request_sends_parent_only_when_set`: `serde_json::to_value(RunRequest { parent: Some("t1".into()), rm: true, ..Default::default() })` has `"parent":"t1"`, `"rm":true`, and no `"outlive_parent"` key; the default request has none of the three keys.
  - `wait_outcome_reads_the_core_reply`: parse a `WaitResult` JSON copied from the schema's example into `WaitOutcome`.
- [ ] **Step 2: Run** `cargo test -p sh1ft-hc` - Expected: the three tests fail to compile.
- [ ] **Step 3: Implement** the fields and methods; each method is a `self.call("terminal.<name>", json!({...}))` like `kill`. Check the param names against the schema (`terminal.read`: `terminal`, `lines`; `terminal.wait`: `terminal`, `timeout`, `output`).
- [ ] **Step 4: Verify against the pinned core** that `created` events carry `parent`: run the dev build's core (`docs/build/toolchain.md`), subscribe with `Client::subscribe` in a throwaway test or the `hc` events command (`repos/herdr-core/docs/commands.md`), then `hc run --bg -- sleep 30` from inside one of its terminals and look for `parent` in the `created` record. If it is missing, note it in `docs/integrations/herdr-core/protocol.md` and make `Workspace` ask `Client::get` for a new terminal without one (Task 2 then takes `parent` from that reply).
- [ ] **Step 5: Run** `cargo test -p sh1ft-hc` - Expected: PASS.
- [ ] **Step 6: Commit** `feat(runtime): read the parent of a terminal from the core`

### Task 2: Children belong to their parent's task

**Files:**
- Modify: `crates/sh1ft/src/workspace.rs`
- Test: its `#[cfg(test)]` module

**Interfaces:**
- Consumes: `TerminalInfo.parent` (Task 1).
- Produces:
  - `Pane.parent: Option<String>`, `Pane.exit_code: Option<i32>`, `Pane.finished: bool`
  - `Workspace::task_of_child(&self, address: &str) -> Option<u64>`: the tab holding the nearest ancestor that sits in a tab (layout or shelf); `None` when the terminal is itself in a tab or has no placed ancestor.
  - `Workspace::children_of(&self, tab: u64) -> Vec<&Pane>`: every pane whose `task_of_child` is `tab`, in arrival order.
  - `Workspace::is_descendant(&self, ancestor: &str, address: &str) -> bool`
  - `Workspace::open_child(&mut self, address: &str, select: bool) -> bool`: inserts it in its task beside the parent's leaf when the parent is in the layout, else beside the focused leaf (`Dir::Row`), focuses it there, selects the task only when `select`.
  - `Workspace::hide_child(&mut self, address: &str) -> bool`: takes a child's leaf out of the tree without dropping its `Pane`; false for a terminal that is no child.
  - `Effect::Remove` is also emitted for a task's finished children when that task goes.

Rules (from the spec):
- `place` does not make a tab for a pane whose `task_of_child` is `Some` and that has no pending split; a pending split (the `--pane` case) still places it.
- A child whose parent is gone and that is still live is placed as a task of its own (the `outlive_parent` case); a finished orphan is removed (`Effect::Remove` when it carries `LABEL`).
- `Finished` on a child: if its leaf is in a tree, the leaf leaves the tree; the `Pane` stays with `finished = true` and `exit_code`; no `Effect::Remove` yet.
- The snapshot keeps finished children whose task exists (it drops other finished terminals as today).
- `Removed` drops the child's `Pane`.

- [ ] **Step 1: Write the failing tests**
  - `a_child_stays_in_its_parent_task`: snapshot `t1`; `Created` `t2` with `parent: t1`; `tabs.len() == 1`, `task_of_child("t2") == Some(tabs[0].id)`, `children_of(tabs[0].id)` holds `t2`.
  - `a_grandchild_belongs_to_the_same_task`: `t3` with `parent: t2` lands under `t1`'s task.
  - `a_relaunch_puts_children_back_under_their_task`: load a saved `ui.json` with `t1` alone, snapshot `[t1, t2 (parent t1)]`: one tab, `t2` a child.
  - `a_child_on_a_shelved_parent_stays_in_the_task`: `t1`, `t5` in one task, `t1` minimized; `t2 (parent t1)` belongs to that task.
  - `a_finished_child_keeps_its_exit_code_until_the_task_goes`: `Finished { t2, Some(1) }` keeps `t2` with `exit_code == Some(1)`, effects empty; finishing `t1` (last pane) closes the task and emits `Effect::Remove("t2")`.
  - `an_orphan_that_outlives_its_parent_becomes_a_task`: `t2 (parent t1)` live, `t1` finished: `t2` gets its own tab.
  - `opening_a_child_puts_it_beside_its_parent`: `open_child("t2", true)` puts `t2` right of `t1`, focused, task selected; `hide_child("t2")` takes it out, `t2` still in `panes` and still in `children_of`.
  - `opening_a_child_in_the_background_keeps_the_selection`: two tasks, second selected; `open_child` on a child of the first with `select: false` leaves `selected` on the second.
  - `a_child_of_a_shelved_parent_opens_beside_the_focused_pane`.
  - `is_descendant_follows_the_chain`: `t1 > t2 > t3`; true for `(t1, t3)`, false for `(t3, t1)`, `(t2, t9)`, `(t1, t1)`.
- [ ] **Step 2: Run** `cargo test -p sh1ft workspace::` - Expected: the new tests fail.
- [ ] **Step 3: Implement** the fields, the rules above and the five methods. `task_of_child` walks `parent` through `panes` (stop on a cycle or after 32 steps).
- [ ] **Step 4: Run** `cargo test -p sh1ft` - Expected: PASS, including `foreign_terminal_becomes_a_tab` (a terminal without parent still gets a tab).
- [ ] **Step 5: Commit** `feat(ui): keep child terminals in their parent's task`

### Task 3: Agent or command, and what a task's children say

**Files:**
- Modify: `crates/sh1ft/src/sections.rs`, `crates/sh1ft/src/workspace.rs` (`Pane.agent: bool`)
- Test: `sections.rs` tests

**Interfaces:**
- Consumes: `Workspace::children_of` (Task 2).
- Produces:
  - `Pane.agent: bool`, sticky: set once the pane reports a status or its foreground `program` is one of `claude`, `codex`, `vibe`; never cleared.
  - `pub(crate) struct TaskChildren<'a> { pub agents: Vec<&'a Pane>, pub done: usize, pub commands: Vec<Chip> }`
  - `pub(crate) struct Chip { pub address: String, pub label: String, pub state: ChipState }`, `pub(crate) enum ChipState { Running, Succeeded, Failed }`; `label` is the program name (`cargo`, `pnpm`), else the title.
  - `pub(crate) fn task_children(ws: &Workspace, tab: &Tab) -> TaskChildren<'_>`: live child agents not in the tree, most urgent first (Attention, Working, Settled, then arrival order); finished agents counted in `done`; commands not in the tree in arrival order.
- Changes: `task_sections`, `waiting_in` and `next_waiting` count child agents that are not in the tree beside the task's own panes. A command never changes the task's section.

- [ ] **Step 1: Write the failing tests**
  - `a_child_starting_claude_is_an_agent_before_its_first_status`: foreground `claude`, no status: in `agents`, not in `commands`.
  - `an_agent_stays_an_agent_after_its_program_changes`.
  - `a_waiting_child_puts_its_task_in_needs_you`: parent `working`, child `blocked`: task in `attention`; `waiting_in` returns the child.
  - `a_failed_command_leaves_the_task_where_it_was`: child command finished with `exit_code: Some(1)`: chip `Failed`, task stays `working`.
  - `child_agents_are_listed_most_urgent_first`: `working`, `blocked`, `idle` (worked) children order as `blocked`, `working`, `idle`.
  - `finished_child_agents_fold_into_done`: two finished agents give `done == 2`, `agents` empty.
  - `an_opened_child_is_no_longer_listed`: a child in the tree is a pane, not in `TaskChildren`.
- [ ] **Step 2: Run** `cargo test -p sh1ft sections::` - Expected: FAIL.
- [ ] **Step 3: Implement** `Pane.agent` (set in `Pane::update`, `set_status`, `set_foreground`) and `task_children`; extend the three functions above.
- [ ] **Step 4: Run** `cargo test -p sh1ft` - Expected: PASS.
- [ ] **Step 5: Commit** `feat(ui): tell child agents from child commands`

### Task 4: Child lines and chips in the sidebar, open and close

**Files:**
- Modify: `crates/sh1ft/src/sidebar/tasks.rs` (under `task_row`), `crates/sh1ft/src/window.rs` (`close_leaf_now`, a new `open_child` handler)
- Modify: `docs/superpowers/specs/2026-12-16-task-view-design.md` only if a fact it states changes (it does not list children; leave it otherwise)

**Interfaces:**
- Consumes: `task_children`, `Chip`, `ChipState` (Task 3); `Workspace::open_child`, `hide_child` (Task 2).
- Produces: `WorkspaceWindow::open_child(&mut self, address: &str, window: &mut Window, cx: &mut Context<Self>)` (select: true, then the usual `after_change`).

Drawing (values from the spec, the rest left to the builder in the task view's restraint):
- Under the row, at most 3 agent lines: `↳ <agent name> · <title>` left, `<state> <age>` right (`state_label`, `age`, the attention colour for Attention); then `+ N more` for live agents past 3 (a click opens the first of them), then `+ N done` when `done > 0`.
- One chip line: `●` running, `✓` succeeded, `✗` failed (failed in the theme's error colour), label after the glyph, `+N` past what fits the width.
- A click on a line or chip calls `open_child`. Rows keep their own click (`select_tab`).

Closing:
- `close_leaf_now` on a terminal that `task_of_child` resolves (it is a child) calls `Workspace::hide_child` and returns: no `kill`.
- A palette command `Stop Child Terminal` kills the focused child (explicit stop); add it where the palette lists pane commands.

- [ ] **Step 1: Write the failing tests** (pure, in `tasks.rs` tests, beside `drawn_rows_match_the_list_with_settled_folded`)
  - `child_lines_show_at_most_three_agents`: a task with 5 live child agents and 2 finished ones gives 3 agent lines, then `+ 2 more`, then `+ 2 done`; assert on a `child_lines(ws: &Workspace, tab: &Tab) -> Vec<ChildLine>` helper the renderer uses (`ChildLine::Agent(address)`, `ChildLine::More(usize)`, `ChildLine::Done(usize)`).
  - `chips_fold_past_the_width`: 6 commands at the default width give the visible chips plus `+N` with the right N (`chips_shown(chips, width) -> (usize, usize)`).
  - In `window.rs` there is no GUI test harness: cover `hide_child` through Task 2's tests, and the close path in Step 4.
- [ ] **Step 2: Run** `cargo test -p sh1ft sidebar::` - Expected: FAIL.
- [ ] **Step 3: Implement** the helpers, the drawing and the close rule.
- [ ] **Step 4: End-to-end check in the app** (frontmost-PID check before any keystroke, window-id screenshots). `sh1ft run` comes in Task 6, so start the children from outside with the bundled core's `hc` (`HC_SOCKET` of sh1ft's core, see `docs/integrations/herdr-core/lifecycle.md`): `hc run --parent <a pane's terminal> --bg -- sleep 600` and `hc run --parent <same> --bg -- sh -c 'exit 1'`. Expected: still one task, a `●` and a `✗` chip under it; click `●`: the pane opens beside the parent; `cmd-w`: the pane goes, the chip stays, and `hc ls` shows `sleep` still live. Screenshot both states.
- [ ] **Step 5: Run** `cargo test --workspace` and clippy - Expected: PASS.
- [ ] **Step 6: Commit** `feat(ui): list child terminals under their task`

### Task 5: The API calls and the descendant rule

**Files:**
- Modify: `crates/sh1ft-api/src/wire.rs`, `crates/sh1ft-api/src/lib.rs` (exports)
- Modify: `crates/sh1ft/src/api/handlers.rs` (`UiRequest`, `Handler::handle`)
- Modify: `crates/sh1ft/src/window.rs` (`on_ui_request`)
- Test: `wire.rs` tests, `handlers.rs` tests

**Interfaces:**
- Consumes: Task 1's client methods; Task 2's `is_descendant`, `open_child`, the pending split; `new_shell_env`, `run_with_token` (`window.rs`).
- Produces (wire, method names in `serde(rename)`):
  - `Call::Run { cwd: PathBuf, argv: Vec<String>, name: Option<String>, pane: bool, rm: bool, outlive: bool, wait: bool }` as `"child.run"`
  - `Call::Ls` as `"child.ls"`; `Call::Read { child: String, lines: u32 }` as `"child.read"`; `Call::Wait { child: String }` as `"child.wait"`; `Call::Send { child: String, text: String }` as `"child.send"`; `Call::Interrupt { child: String }` as `"child.interrupt"`; `Call::Stop { child: String }` as `"child.stop"`
  - `ChildInfo { address: String, name: Option<String>, agent: bool, state: String, exit_code: Option<i32>, parent: String }`; `RunResult { child: ChildInfo, wait: Option<WaitReply> }`; `LsResult { children: Vec<ChildInfo> }`; `ReadResult { text: String }`; `WaitReply { working: bool, state: String, exit_code: Option<i32>, output: String }`
  - `ErrorCode::NotAChild`
  - `UiRequest::Child { caller: String, call: Call, reply: oneshot::Sender<Result<serde_json::Value, ApiError>> }`

Rules:
- The handler answers every `child.*` call by sending `UiRequest::Child` for a `Caller::Terminal`; `Caller::Owner` is refused with `BadRequest`.
- `child` names a terminal by address or name; the window resolves it against its panes and refuses with `NotAChild` unless `is_descendant(caller, resolved)`.
- `run`: argv must not be empty (`BadRequest`); `cwd` must be absolute; env from `new_shell_env` (token issued, bound on success, discarded on failure); labels `LABEL`; `parent: Some(caller)`; `pane: true` registers a pending split beside the caller (`Dir::Row`) so `place` puts it in the caller's task without selecting it (`open_child(.., false)` semantics).
- `run` with `wait`, and `wait`: `Client::wait` with a 170 s timeout; `working: true` when it checked in still working.
- `ls`: the caller's descendants among the window's panes, finished included.
- `stop` is `Client::kill`; `interrupt`, `send`, `read` call their core methods.

- [ ] **Step 1: Write the failing tests**
  - `wire.rs`: one round-trip per new `Call` against a fixed JSON string, like `MR_OPEN_JSON`; `not_a_child` serializes as `"not_a_child"`.
  - `handlers.rs`: `child_calls_from_the_owner_are_refused`; `a_child_call_goes_to_the_window` (a fake `ui` channel receives `UiRequest::Child` with the caller's terminal).
  - `window.rs` has no harness: the descendant rule is the pure `Workspace::is_descendant` (Task 2); add `a_child_call_resolves_names_and_refuses_strangers` in `workspace.rs` for a new `Workspace::resolve_child(&self, caller: &str, child: &str) -> Result<String, ErrorCode>` that the window calls.
- [ ] **Step 2: Run** `cargo test -p sh1ft-api -p sh1ft` - Expected: FAIL.
- [ ] **Step 3: Implement** wire types, handler routing, `resolve_child`, and the window's `on_ui_request` arm (core calls on `cx.background_spawn`, `run` through `run_with_token`).
- [ ] **Step 4: Run** `cargo test --workspace` - Expected: PASS.
- [ ] **Step 5: Commit** `feat(runtime): let a pane start and drive its child terminals`

### Task 6: The `sh1ft` subcommands

**Files:**
- Modify: `crates/sh1ft-cli/src/args.rs`, `main.rs`, `output.rs`
- Test: their test modules

**Interfaces:**
- Consumes: Task 5's `Call` variants and results.
- Produces: `Command::{Run { argv, name, pane, rm, outlive, wait, json }, Ls { json }, Read { child, lines, json }, Wait { child, json }, Send { child, text, json }, Interrupt { child, json }, Stop { child, json }}`.

Syntax (spec): `sh1ft run [--name N] [--pane] [--rm] [--outlive] [--cwd DIR] [--wait] -- <argv...>`, `sh1ft ls`, `sh1ft read <child> [--lines N]` (default 200), `sh1ft wait <child>`, `sh1ft send <child> <text>`, `sh1ft interrupt <child>`, `sh1ft stop <child>`; every command takes `--json`. `--cwd` replaces the current folder sent as `cwd`.

Output: `run` prints the child's address (and name); with `--wait`, its output, then exits 0, or 1 with `sh1ft: <child> is still working` when `working`. `ls` prints one line per child: `address  name  agent|command  state  exit`. `read` and `wait` print the text. Timeouts in `timeout()`: `child.run` with wait and `child.wait` 190 s, the rest 15 s.

- [ ] **Step 1: Write the failing tests**
  - `run_takes_its_program_after_the_double_dash`: `["run","--pane","--name","web","--","pnpm","dev"]` parses to `Run { argv: ["pnpm","dev"], name: Some("web"), pane: true, .. }`.
  - `run_without_a_program_is_a_usage_error`.
  - `send_takes_the_child_then_the_text`.
  - `a_wait_still_working_says_so`: `output::render` of a `WaitReply { working: true, .. }` is `Err("sh1ft: t4 is still working")`.
  - `usage_lists_the_child_commands`: `USAGE` contains `run`, `ls`, `read`, `wait`, `send`, `interrupt`, `stop`.
- [ ] **Step 2: Run** `cargo test -p sh1ft-cli` - Expected: FAIL.
- [ ] **Step 3: Implement** parsing, `call_of`, `timeout`, rendering, `USAGE`.
- [ ] **Step 4: End-to-end in the app**: relaunch sh1ft; in a pane, `sh1ft run --name web --pane -- sh -c 'echo up; sleep 600'` opens a pane beside without changing the selected task when another task is selected; `sh1ft ls` lists `web`; `sh1ft read web` prints `up`; `sh1ft run --wait -- sh -c 'echo ok'` prints `ok`; `sh1ft stop web` ends it; from a second task's pane, `sh1ft read web` fails with `not_a_child`. Then start `sh1ft run -- claude` and check its line appears as an agent at once, and `blocked` raises the task to "Needs you".
- [ ] **Step 5: Commit** `feat(runtime): add the sh1ft child commands`

### Task 7: Tell the agents, and the docs

**Files:**
- Modify: `crates/sh1ft-cli/src/context.md` (exists once `feat/agent-context` is merged; rebase on `main` first, else coordinate with that lot through `herdr agent prompt`)
- Modify: `docs/integrations/agents.md` (the `sh1ft` command section), `docs/integrations/herdr-core/protocol.md` (`parent`, the methods used)

- [ ] **Step 1:** Add the paragraph before the last line (`Run sh1ft help for every command.`), English, imperative, one line per command, e.g. `Start helpers as children: sh1ft run [--pane] [--wait] -- <cmd> (--pane for a dev server). Then sh1ft ls, read, wait, send, interrupt, stop <child>.`
- [ ] **Step 2: Run** `cargo test -p sh1ft-cli context_prints_the_text_in_a_pane` - Expected: PASS (under 2000 characters).
- [ ] **Step 3:** Document the commands, the descendant rule and `not_a_child` in `agents.md`; the `parent` field and the core methods in `protocol.md`.
- [ ] **Step 4: Commit** `docs(context): tell agents how to start child terminals`

### Task 8: The crew line and agent faces

Added 2026-12-18 from the owner's choice (spec, "Sidebar look"). Runs after Task 5, before Task 6.

**Files:**
- Create: `crates/sh1ft/src/face.rs` (the face model, pure) and its drawing next to the sidebar's other elements
- Modify: `crates/sh1ft/src/sidebar/tasks.rs` (replace the agent lines, `+ N more`, `+ N done` and chips with the waiting line and the crew line), `crates/sh1ft/src/sections.rs` (`TaskChildren.done` becomes `Vec<&Pane>` so a finished agent keeps its face, `Chip` state `Stopped`, chip label from the program, the row state for waiting children), the pane header (provider name), the task row tile
- Modify: `docs/integrations/agents.md` (the tile paragraph: faces and the provider pip)

**Interfaces:**
- Consumes: `TaskChildren`, `Chip` (Task 3), `child_lines`/`chips_shown` (Task 4, replaced), `agent_icon` (provider), `open_child` (Task 4).
- Produces: `face::Face { bg: usize, head: Head, eyes: Eyes, mouth: Mouth }`, `face::face_of(seed: &str) -> Face` (FNV-1a over the seed, then a small xorshift), `Head::{Circle, Square, Triangle, Squircle}`, `Eyes::{Dots, Dashes}`, `Mouth::{Smile, Flat, O}`; `ChipState::Stopped`; `TaskChildren.done: Vec<&Pane>` (finished child agents, arrival order); `crew(kids: &TaskChildren) -> Crew` (pure: faces in order, waiting count, command cells, failed count).

- [ ] **Step 1: Write the failing tests**
  - `face.rs`: `the_same_seed_gives_the_same_face`; `faces_vary` (over 50 seeds `t1`..`t50`: every head, eyes and mouth variant appears, at least 8 of the 10 backgrounds).
  - `sections.rs`: `a_command_ended_by_a_signal_is_stopped` (exit code None with a finished record: `Stopped`; non-zero: `Failed`; zero: `Succeeded`); `a_command_is_named_by_its_program` (a finished command whose foreground was never seen takes the basename of the record's `argv[0]`, never its address).
  - `tasks.rs`: `the_crew_counts_agents_waiting_and_failed` (2 live agents of which 1 blocked, 1 finished, commands running/ok/failed/stopped: 3 faces with the finished last, `N agents` counting the 3, waiting 1, 4 cells in order, failed 1); `a_blocked_child_does_not_rename_its_task` (the row title stays the task's own, the state text reads `1 child waiting`).
- [ ] **Step 2: Run** `cargo test -p sh1ft face:: sections:: sidebar::` - Expected: FAIL.
- [ ] **Step 3: Implement** the face model and its drawing (GPUI paths or quads within a square; the palette tuned per theme, light and dark), the waiting line, the crew line, hover and click on faces and cells, the open mark, the provider pip and the pane header's provider name. Remove the code Task 4's drawing no longer needs.
- [ ] **Step 4: End-to-end check in the app** (controller): the Task 4 setup plus a fake child agent reporting `working` then `blocked` through OSC 7501, and `hc kill` on a running command. Expected: the waiting line with `Open ↵`; the crew with faces and rings; the killed command neutral, the `exit 1` red; the row keeps its title; the same agent keeps its face after a relaunch. Screenshot each state.
- [ ] **Step 5: Run** `cargo test --workspace` and clippy - Expected: PASS.
- [ ] **Step 6: Commit** `feat(ui): show a task's children as a crew with faces`
