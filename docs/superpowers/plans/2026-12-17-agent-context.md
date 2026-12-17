# Agent Context Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Every Claude Code and Codex session started in a sh1ft pane learns, through a managed
`SessionStart` hook that runs `sh1ft context`, how to use sh1ft (`sh1ft diff`, `sh1ft mr open`).

**Architecture:** `sh1ft-cli` gains a `context` subcommand printing an embedded Markdown text. A
new `hooks` module in `sh1ft-agents` adds or removes one marked hook group in the agent's user
config (pure functions over `serde_json::Value`, plus an atomic write). The settings page shows,
per agent, whether the hook is set up, with "Set up" and "Remove".

**Tech Stack:** Rust, GPUI 0.2.2, serde_json.

**Spec:** `docs/superpowers/specs/2026-12-17-agent-context-design.md`

## Global Constraints

- Branch `feat/agent-context`; one merge request. Commits conventional, scope from `runtime`,
  `terminal`, `ui`, `context`, `deps`, `repo`; English; no em dash anywhere; three audits (code,
  security, performance) on the frozen staged diff before each commit.
- Marker in every registered command: `# managed by sh1ft`.
- Registered commands, fixed forever (Codex trust is per hash):
  - Claude Code: `[ -z "$SH1FT_TERMINAL" ] || ! command -v sh1ft >/dev/null 2>&1 || sh1ft context --agent claude # managed by sh1ft`
  - Codex: the same with `--agent codex`.
- Group shape, both agents: `{"matcher": "^(startup|resume|clear|compact)$", "hooks": [{"type": "command", "command": <above>, "timeout": 10}]}` appended to `hooks.SessionStart`.
- Files: Claude Code `$CLAUDE_CONFIG_DIR/settings.json`, else `~/.claude/settings.json`; Codex
  `$CODEX_HOME/hooks.json`, else `~/.codex/hooks.json`, both variables read from the login
  environment (`core::login_env`), not the app's own.
- Context text under 2,000 characters, English, in `crates/sh1ft-cli/src/context.md`.
- Never write unless the owner clicks; never overwrite a file that does not parse as a JSON object.
- Tests never touch the owner's real `~/.claude` or `~/.codex`.
- Vibe: out of scope.

## Review Focus

1. **`settings.json` holding the owner's own hooks and Herdr's entry**: set up appends one group,
   every other byte of meaning (keys, order, other groups) unchanged. Test in Task 2.
2. **A file being edited by the agent at the same moment / unreadable / not an object
   (`[]`, `null`, comments)**: refuse, file untouched. Test in Task 2.
3. **Set up clicked twice, or after an older manual copy of the entry**: one group, never two.
   Test in Task 2.
4. **`sh1ft context` in an adopted terminal (no token) or a plain terminal**: empty stdout,
   exit 0, so the agent sees nothing and no error. Test in Task 1.
5. **The config folder missing (`~/.codex` never created) or `settings.json` a symlink (dotfiles
   repos)**: create the folder 0700 and the file; write through the link's target, not over the
   link. Test in Task 2.

---

### Task 1: `sh1ft context`

**Files:**
- Create: `crates/sh1ft-cli/src/context.md`
- Modify: `crates/sh1ft-cli/src/args.rs` (`Command::Context { agent: Option<String> }`, `USAGE`)
- Modify: `crates/sh1ft-cli/src/main.rs` (handle `Context` before the socket check)
- Test: `crates/sh1ft-cli/tests/command.rs`, unit tests in `args.rs`

**Interfaces:**
- Produces: the command line `sh1ft context [--agent claude|codex]`, used verbatim by Task 2.

- [ ] **Step 1: Write the failing tests**

In `args.rs` tests: `parsed(&["context"]) == Ok(Command::Context { agent: None })`;
`parsed(&["context", "--agent", "codex"]) == Ok(Command::Context { agent: Some("codex".into()) })`;
`parsed(&["context", "--agent", "vibe"])` is `Err` containing `"unknown agent 'vibe'"`;
`parsed(&["context", "--json"])` is `Err` (no JSON form).

In `tests/command.rs`:
- `context_prints_the_text_in_a_pane`: with `SH1FT_SOCKET` and `SH1FT_TOKEN` set (no server
  needed), exit 0, stdout contains `sh1ft diff` and `sh1ft mr open`, stdout length < 2000.
- `context_is_silent_outside_a_pane`: without them, exit 0, stdout and stderr empty.
- `context_with_agent_prints_the_same_text`: `--agent claude` and `--agent codex` print the same
  stdout as no flag.
- `context_ignores_stdin`: stdin piped with a JSON object and left open is not read (the command
  returns; use `Stdio::piped()` and do not close it).

- [ ] **Step 2: Run them, see them fail**

Run: `cargo test -p sh1ft-cli context`
Expected: FAIL (unknown command 'context').

- [ ] **Step 3: Implement**

`args.rs`: verb `context`, option `--agent <claude|codex>` (`value`), help line
`context [--agent A]          what agents in sh1ft should know (run by their hooks)`.
`main.rs`: `Command::Context { .. }` returns `print(include_str!("context.md"))` when both
variables are set and non-empty, else returns 0 with no output; it never builds a `Request`.
Update the file header's exit-code comment (`context` never exits 3).

`context.md`: the four points of the spec's "The text" section, imperative, under 2,000
characters, ending with `Run \`sh1ft help\` for every command.`

- [ ] **Step 4: Run them, see them pass**

Run: `cargo test -p sh1ft-cli`
Expected: PASS, the existing `outside_a_pane_exits_3` unchanged.

- [ ] **Step 5: Commit** `feat(context): tell agents how to use sh1ft with sh1ft context`

### Task 2: Hook entries in `sh1ft-agents`

**Files:**
- Create: `crates/sh1ft-agents/src/hooks.rs`
- Modify: `crates/sh1ft-agents/src/lib.rs` (`pub mod hooks;` re-exports below)
- Modify: `crates/sh1ft-agents/Cargo.toml`: `serde_json = { version = "1", features = ["preserve_order"] }` (already on in the app through gpui; no new package)
- Test: unit tests in `hooks.rs`

**Interfaces:**
- Produces:
  - `pub enum HookAgent { Claude, Codex }` with `fn for_id(AgentId) -> Option<HookAgent>` (Vibe: `None`).
  - `pub const MARKER: &str = "# managed by sh1ft";`
  - `pub fn command(agent: HookAgent) -> &'static str` (the exact strings of Global Constraints).
  - `pub fn config_file(agent: HookAgent, env: &HashMap<String, String>) -> Option<PathBuf>` (`HOME` required).
  - `pub fn is_set_up(doc: &serde_json::Value) -> bool`
  - `pub fn with_hook(doc: serde_json::Value, agent: HookAgent) -> Result<serde_json::Value, HookError>`
  - `pub fn without_hook(doc: serde_json::Value) -> serde_json::Value`
  - `pub fn read(path: &Path) -> Result<Option<serde_json::Value>, HookError>` (`Ok(None)`: no file)
  - `pub fn set_up(path: &Path, agent: HookAgent) -> Result<(), HookError>` and `pub fn remove(path: &Path) -> Result<(), HookError>`: read, transform, write.
  - `pub enum HookError { Io(String), NotAnObject { path: PathBuf, reason: String } }` with `Display` naming the path.

- [ ] **Step 1: Write the failing tests**

- `command_strings_are_frozen`: `command(Claude)` and `command(Codex)` equal the literal strings of
  Global Constraints, both end with `MARKER`.
- `adds_one_group_to_an_empty_object`: `with_hook(json!({}), Claude)` equals
  `json!({"hooks": {"SessionStart": [<group>]}})`.
- `keeps_the_owners_hooks_and_order`: fixture with keys `"model"`, `"hooks"` (`SessionStart`:
  Herdr's group `{"matcher": "^(startup|resume|clear|compact|fork)$", "hooks": [{"type": "command", "command": "bash '/x/herdr-agent-state.sh' session", "timeout": 10}]}` and one other; `PostToolUse`: one group), `"permissions"`: after `with_hook`, top-level keys in the same order, the existing groups unchanged and first, ours last.
- `set_up_twice_adds_one_group` and `a_hand_copied_entry_counts`: any handler whose `command`
  contains `MARKER` makes `is_set_up` true and `with_hook` a no-op.
- `refuses_what_is_not_an_object`: `json!([])`, `json!(null)`, `{"hooks": []}`,
  `{"hooks": {"SessionStart": {}}}` give `HookError::NotAnObject`.
- `without_hook_drops_only_ours`: a group holding ours plus another handler keeps the other; a
  group holding only ours goes; `SessionStart` left as `[]`; Herdr's group stays.
- With `tempfile`: `set_up_creates_folder_and_file` (folder created 0700, file parses back);
  `set_up_keeps_the_file_mode` (0600 stays 0600); `set_up_writes_through_a_symlink` (link still
  a link, target changed); `unparsable_file_is_untouched` (`{ "a": ` stays byte-identical, error
  names the path); `remove_without_file_is_ok`.
- `config_file_paths`: `CLAUDE_CONFIG_DIR` wins over `HOME/.claude`, `CODEX_HOME` over
  `HOME/.codex`, file names `settings.json` and `hooks.json`; no `HOME` gives `None`.

- [ ] **Step 2: Run them, see them fail**

Run: `cargo test -p sh1ft-agents hooks`
Expected: FAIL (module missing).

- [ ] **Step 3: Implement**

Write: resolve the symlink (`fs::canonicalize` if the path is a link), serialize with
`serde_json::to_string_pretty` plus a trailing newline, write to a temporary file in the target's
folder, copy the old file's permissions (new file: 0600), `rename` over the target. Read the file
just before transforming; no caching.

- [ ] **Step 4: Run them, see them pass**

Run: `cargo test -p sh1ft-agents`
Expected: PASS.

- [ ] **Step 5: Commit** `feat(context): add and remove the sh1ft hook in agent configs`

### Task 3: Settings page, docs, decision

**Files:**
- Modify: `crates/sh1ft/src/app.rs:98-110` (store the login env's `HOME`, `CLAUDE_CONFIG_DIR`, `CODEX_HOME` as a global `AgentEnv(HashMap<String, String>)` beside `AgentPath`)
- Modify: `crates/sh1ft/src/settings.rs` (`row`: hook line and button; state read off the UI thread with `check`)
- Create: `docs/architecture/decisions/0006-managed-agent-hooks.md` (Context, Decision, Consequences, as 0005)
- Modify: `docs/integrations/agents.md` (section "Agents know they run in sh1ft"), `docs/superpowers/specs/2026-12-16-agent-harness-vision-design.md` (the "learn it from a skill" line points to the new spec), `AGENTS.md` decisions list if it names them
- Test: unit tests in `settings.rs`

**Interfaces:**
- Consumes: Task 2's `HookAgent`, `config_file`, `read`, `is_set_up`, `set_up`, `remove`, `HookError`.
- Produces: `pub fn hook_line(state: Option<&HookState>) -> String` and
  `pub enum HookState { Unsupported, NotSetUp, SetUp, Broken(String) }` in `settings.rs`.

- [ ] **Step 1: Write the failing tests**

`hook_line` returns: `None` → `"Checking…"`; `NotSetUp` → `"sh1ft context: not set up"`;
`SetUp` → `"sh1ft context: set up"`; `Broken(m)` → `"sh1ft context: " + m`; `Unsupported` → `""`
(no line drawn). A test that a Codex row in `SetUp` adds the hint
`"Approve it once in Codex with /hooks."`.

- [ ] **Step 2: Run them, see them fail**

Run: `cargo test -p sh1ft settings`
Expected: FAIL.

- [ ] **Step 3: Implement**

Only installed agents with a `HookAgent` get the line. Button "Set up" when `NotSetUp`,
"Remove" when `SetUp`, none when `Broken`; the click runs `set_up` or `remove` with
`background_spawn`, then re-reads the state; an error shows as `Broken`. Style from the existing
`install-hint` element.

Docs: facts and sources from the spec's Constraints; the Codex `/hooks` trust step and
`[features] hooks = false`; how to remove (button, or delete the group holding the marker).

- [ ] **Step 4: Run the whole suite**

Run: `cargo test --workspace && cargo clippy --workspace --all-targets -- -D warnings && cargo fmt --all --check`
Expected: all pass.

- [ ] **Step 5: End-to-end check, throwaway homes**

Build and run sh1ft with `HOME` (Claude: `CLAUDE_CONFIG_DIR`) and `CODEX_HOME` pointed at a
temporary folder, logged-in copies of the credentials only if needed and deleted after. Click
"Set up" for both; in a sh1ft pane start `claude` and ask "What does sh1ft tell you to do when
your work is done?": the answer names `sh1ft diff`. Same `claude` in Terminal.app: no sh1ft
mention, no hook error. Codex: approve in `/hooks`, same question. Click "Remove": the group is
gone, the rest of the file unchanged (`diff` before and after). Report what was clicked and what
was scripted.

- [ ] **Step 6: Commit** `feat(ui): set up the sh1ft hook from the settings page` and
  `docs(context): record managed agent hooks` (decision 0006 and docs, separate commit)
