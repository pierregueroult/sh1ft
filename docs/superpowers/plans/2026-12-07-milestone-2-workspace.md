# Milestone 2 - Usable Terminal Workspace Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Ship `sh1ft.app` / `sh1ft.dmg`: a native GPUI workspace with a vertical tab list of herdr-core terminals and live agent status, a real terminal view, and an Integrations settings page.

**Architecture:** Five crates in one Cargo workspace. `sh1ft-hc` speaks herdr-core's framed protocol (no UI, no ghostty); `sh1ft-term` wraps libghostty-vt and draws it in a GPUI element (bytes in, bytes out, no herdr-core knowledge); `sh1ft-agents` detects agents and manages status hooks (no UI); `sh1ft` is the app (native GPUI chrome, core lifecycle, wiring); `xtask` builds herdr-core, the `.app` and the `.dmg`.

**Tech Stack:** Rust 2024, `gpui` 0.2.2, `libghostty-vt` 0.2.2, herdr-core v0.1.23 (separate process), `futures`, `serde`/`serde_json`, `toml_edit` (Task 10 only).

**Spec:** `docs/superpowers/specs/2026-12-07-milestone-2-workspace-design.md`. Read it with this plan; read `AGENTS.md` and the `docs/` pages each task names.

## Global Constraints

- macOS only, Apple Silicon first. No Linux work.
- Pinned: `gpui = "=0.2.2"`, `libghostty-vt = "=0.2.2"`, herdr-core built with `cargo install --git https://github.com/herdrdev/herdr-core --rev d21484342a1431b018f41e753b328ad049983649 --locked herdr-core` (the commit of tag `v0.1.23`, pinned by rev, not tag).
- Build: Zig 0.15 first in `PATH` for the workspace, Zig 0.16 for herdr-core, Xcode Metal Toolchain via `.cargo/config.toml` `DEVELOPER_DIR` (`docs/build/toolchain.md`).
- Never depend on the `herdr-core` crate, never import from `repos/`, never edit `repos/`.
- New third-party crates only where a task names them with a reason. Already allowed: `futures`, `serde`, `serde_json`, `anyhow`, `thiserror`, `smol` (all already pulled by `gpui`), `toml_edit`, `tempfile` (dev only).
- No polling loops, no full-screen redraws, no synthesized OS keystrokes in tests (drive input through the core API).
- Isolated core in tests: own `HC_SESSION`, `HC_SOCKET`, `XDG_STATE_HOME`, `XDG_CONFIG_HOME` in a temp dir; never the user's Herdr.
- Terminal ids: herdr-core address strings like `t7`; names unique among live terminals.
- Commits: conventional, scope from `runtime`, `terminal`, `ui`, `context`, `deps`, `repo`; three audits before each commit (code, security, performance) on the frozen staged diff.
- Paths: app data root `~/Library/Application Support/sh1ft/`; socket `<root>/run/hc.sock`; UI state `<root>/ui.json`.
- Every new fact learned about an upstream goes into the matching `docs/` page in the same commit.

## Review Focus

1. Long home path (long username): socket plus holder suffix past 103 bytes. Expected: falls back to a short path under `$TMPDIR`, app still starts. Test in Task 11.
2. A core from an older sh1ft still running at launch (version mismatch). Expected: restart adoption, every live terminal and its screen survive. Test in Task 11.
3. Output flood (`yes | head -c 50000000`, `cat` of a large file) in a tab. Expected: all bytes arrive in order, client memory bounded by credit, UI stays responsive, other tabs keep updating. Test in Task 3 (protocol) and Task 7 (one notify per drained batch).
4. Terminal that finished while the app was closed, or stale entries in `ui.json`. Expected: on reopen the tab is gone, `terminal.rm` called, `ui.json` pruned, the selected tab falls back to a neighbor. Test in Task 12.
5. Agent config file missing, malformed, or already holding Herdr's entries. Expected: install creates or extends without touching other entries, backs up first, refuses with a clear error on a parse failure. Test in Task 10.

---

## File Structure

```
Cargo.toml                         workspace: members crates/*, xtask, spikes/*; exclude repos
.cargo/config.toml                 + alias xtask = "run -p xtask --"
xtask/src/main.rs                  subcommands: core, bundle, dmg
xtask/src/{core,bundle,dmg,zig}.rs one per subcommand, zig.rs = Homebrew Zig lookup
crates/sh1ft-hc/src/
  lib.rs        pub use; Client
  wire.rs       frame encode/decode (9-byte header, 16 MiB cap)
  client.rs     connection, reader thread, demux, call()
  types.rs      Hello, TerminalInfo, Status, RunRequest, AttachRequest, CoreEvent...
  stream.rs     Stream (attached terminal)
  events.rs     EventStream (events.subscribe channel, JSON lines)
  error.rs      HcError
crates/sh1ft-hc/tests/support/mod.rs   IsolatedCore test helper
crates/sh1ft-hc/tests/{call,stream,events}.rs
crates/sh1ft-term/src/
  lib.rs
  model.rs      TerminalModel: Terminal + RenderState + replies + scroll + selection
  rows.rs       RowCache, RowLine, CellRun (dirty-row snapshot, wide chars)
  keys.rs       KeyInput -> bytes via libghostty-vt key::Encoder; paste
  view.rs       TerminalView (GPUI entity), TermIo
  element.rs    TerminalElement (GPUI Element, cell grid paint)
crates/sh1ft-agents/src/
  lib.rs, registry.rs, detect.rs, state.rs, hook.rs, vibe.rs
crates/sh1ft-agents/tests/fixtures/    agent config fixtures
crates/sh1ft/src/
  main.rs       app entry, keybindings, windows
  core.rs       CorePaths, login env, ensure_core
  workspace.rs  Workspace model (tabs, reducer, persistence)
  window.rs     WorkspaceWindow (sidebar + center)
  sidebar.rs    Sidebar view (native GPUI)
  settings.rs   SettingsWindow, Integrations section
docs/integrations/agents.md, docs/build/toolchain.md, docs/integrations/herdr-core/*.md  updated as facts land
```

---

### Task 1: Workspace layout and `cargo xtask core`

**Files:**
- Modify: `Cargo.toml`, `.cargo/config.toml`, `docs/build/toolchain.md`
- Create: `xtask/Cargo.toml`, `xtask/src/main.rs`, `xtask/src/core.rs`, `xtask/src/zig.rs`, empty crates `crates/{sh1ft-hc,sh1ft-term,sh1ft-agents,sh1ft}` with `Cargo.toml` + `src/lib.rs` / `src/main.rs`

**Interfaces:**
- Produces: `cargo xtask core` builds herdr-core at the pinned rev into `target/herdr-core/bin/herdr-core` (skips when that binary exists and `--version` prints `hc 0.1.23`). `xtask::zig::zig_bin_dir(version: &str) -> Result<PathBuf>` returns `$(brew --prefix zig@<version>)/bin` or an error naming the `brew install` command.
- Produces: env var `SH1FT_TEST_HC_BIN` documented as the binary tests use (default `target/herdr-core/bin/herdr-core`).

- [ ] **Step 1:** Workspace `members = ["crates/*", "xtask", "spikes/*"]`, `exclude = ["repos"]`; add `[alias] xtask = "run -p xtask --"` to `.cargo/config.toml`.
- [ ] **Step 2:** Implement `xtask core` with `std::process::Command` only (no new crates), Zig 0.16 prepended to `PATH`.
- [ ] **Step 3:** Run `cargo xtask core` then `target/herdr-core/bin/herdr-core --version`. Expected: `hc 0.1.23`. Run it again: returns immediately.
- [ ] **Step 4:** Run `cargo build --workspace` (Zig 0.15 in `PATH`). Expected: builds.
- [ ] **Step 5:** Document `cargo xtask core` in `docs/build/toolchain.md`; commit `build(repo): add the crate layout and the herdr-core build task`.

### Task 2: `sh1ft-hc` connection, frames and calls

**Files:**
- Create: `crates/sh1ft-hc/src/{wire,client,types,error}.rs`, `crates/sh1ft-hc/tests/support/mod.rs`, `crates/sh1ft-hc/tests/call.rs`

**Interfaces:**
- Produces: `wire::encode(channel: u32, kind: u8, payload: &[u8]) -> Vec<u8>`, `wire::read_frame(r: &mut impl Read) -> Result<Option<Frame>, HcError>` with `Frame { channel: u32, kind: u8, payload: Vec<u8> }`, constants `DATA=0, CREDIT=1, CLOSE=2, RESIZE=3, FOCUS=4, FACTS=5, AUTOMATIC_INPUT=6`, `MAX_PAYLOAD = 16 << 20`.
- Produces: `Client::connect(socket: &Path) -> Result<Client, HcError>` (blocking connect, hello line, framed mode, spawns one reader thread); `Client` is `Clone + Send + Sync`. `client.hello() -> &Hello { version: String, features: Vec<String>, generation: u64 }`. `async fn call<P: Serialize, R: DeserializeOwned>(&self, method: &str, params: P) -> Result<R, HcError>`. `async fn server_status(&self) -> Result<ServerStatus, HcError>`.
- Produces: `HcError::{Io(io::Error), Protocol(String), Rpc { kind: String, message: String, hint: String }, Closed}`.
- Produces: `support::IsolatedCore::start() -> IsolatedCore` (temp dir, env set, `server start` with `SH1FT_TEST_HC_BIN`), `.socket() -> &Path`, `.hc(args: &[&str]) -> std::process::Output`, `Drop` runs `server stop`.

- [ ] **Step 1: Failing tests** in `tests/call.rs`: `hello_reports_framed_and_version` (`hello().features` contains `"framed"` and `"attach"`, `version == "0.1.23"`); `server_status_answers` (`pid > 0`); `unknown_method_is_rpc_error` (`call::<_, Value>("nope", json!({}))` gives `HcError::Rpc` with non-empty `kind`). Plus unit tests in `wire.rs`: round-trip of `encode`/`read_frame`, `read_frame` on a 16 MiB + 1 header returns `HcError::Protocol`, clean EOF returns `Ok(None)`.
- [ ] **Step 2:** Run `cargo test -p sh1ft-hc`. Expected: compile errors / FAIL.
- [ ] **Step 3:** Implement. Reader thread routes channel-0 DATA replies by `id` to `futures::channel::oneshot` senders in a `Mutex<HashMap<u64, _>>`; other channels go to per-channel `futures::channel::mpsc::UnboundedSender<Frame>` registered by later tasks. Socket loss fails every pending call with `HcError::Closed`.
- [ ] **Step 4:** Run `cargo test -p sh1ft-hc`. Expected: PASS.
- [ ] **Step 5:** Commit `feat(runtime): add the herdr-core protocol client`.

### Task 3: Terminals and attached streams

**Files:**
- Create: `crates/sh1ft-hc/src/stream.rs`, `crates/sh1ft-hc/tests/stream.rs`; modify `types.rs`, `client.rs`

**Interfaces:**
- Consumes: Task 2 `Client`, `call`, `IsolatedCore`.
- Produces: `RunRequest { argv: Vec<String>, name: Option<String>, cwd: Option<PathBuf>, env: BTreeMap<String, String>, labels: BTreeMap<String, String>, keep: bool }` (labels serialize as an object); `async fn run(&self, req: RunRequest) -> Result<TerminalInfo, HcError>`; `async fn list(&self, all: bool) -> Result<Vec<TerminalInfo>, HcError>`; `async fn kill(&self, terminal: &str)`, `async fn rm(&self, terminal: &str)`.
- Produces: `TerminalInfo { address: String, name: Option<String>, state: String, title: String, cwd: Option<PathBuf>, cols: u16, rows: u16, status: Option<Status>, turn: u64, exit_code: Option<i32>, foreground: Option<Foreground> }`, `Status { state: String, kind: Option<String>, app: String, title: String, msg: String }` (unknown fields ignored, missing fields defaulted).
- Produces: `AttachRequest { terminal: String, cols: u16, rows: u16, history: u32 }`; `async fn attach(&self, req: AttachRequest) -> Result<Stream, HcError>`; `Stream { pub output: UnboundedReceiver<StreamEvent> }` with `StreamEvent::{Data(Vec<u8>), Closed(Option<serde_json::Value>)}` and methods `write(&self, bytes: &[u8])`, `write_automatic(&self, bytes: &[u8])`, `resize(&self, cols: u16, rows: u16)`, `focus(&self, focused: bool)`, `credit(&self, consumed: usize)`, `close(self)`. Frames that arrive before the attach reply are delivered first, in order.
- `write_automatic` sends kind 6 only when `hello.features` contains `automatic_input` and the attach reply has `automatic_input: true`; otherwise it sends DATA (`repos/herdr-core/schema/README.md`, framed section). Unit test `automatic_falls_back_to_data`.

- [ ] **Step 1: Failing tests** in `tests/stream.rs`: `run_attach_echo` (run `["/bin/sh"]` with env `PS1="hc$ "`, attach 80x24, write `"echo sh1ft-marker\r"`, collect Data until it contains `sh1ft-marker` twice, crediting each chunk); `resize_reaches_program` (resize 100x30, write `"stty size\r"`, output contains `"30 100"`); `reattach_repaints` (drop the stream, attach again, first Data contains the marker); `flood_arrives_whole` (write `"head -c 20000000 /dev/zero | tr '\\0' 'x'; echo END\r"`, count `x` bytes == 20000000 and `END` seen, crediting as consumed; Review Focus 3); `labels_are_an_object` (run with label `app=sh1ft`, `list` shows it).
- [ ] **Step 2:** Run `cargo test -p sh1ft-hc --test stream`. Expected: FAIL.
- [ ] **Step 3:** Implement. CREDIT is never sent by the reader; only `Stream::credit` sends it.
- [ ] **Step 4:** Run `cargo test -p sh1ft-hc`. Expected: PASS.
- [ ] **Step 5:** Commit `feat(runtime): attach to terminals with flow control`.

### Task 4: Event subscription

**Files:**
- Create: `crates/sh1ft-hc/src/events.rs`, `crates/sh1ft-hc/tests/events.rs`; modify `types.rs`, `client.rs`

**Interfaces:**
- Consumes: Tasks 2-3.
- Produces: `async fn subscribe(&self, filter: SubscribeFilter) -> Result<EventStream, HcError>` with `SubscribeFilter { labels: BTreeMap<String, String>, terminal: Option<String> }`; `EventStream { pub events: UnboundedReceiver<CoreEvent> }`; `CoreEvent::{Snapshot(Vec<TerminalInfo>), Created(TerminalInfo), Status { terminal: String, status: Option<Status> }, Title { terminal: String, title: String }, Finished { terminal: String, exit_code: Option<i32> }, Removed { terminal: String }, Turn { terminal: String, turn: u64 }, Lost { terminal: String }, Restarted(TerminalInfo), Other { terminal: Option<String>, kind: String }, Missed, Heartbeat, Closed}`. A `Missed` is always followed by a `Snapshot`.
- Doc events carry no `terminal` and unknown `type`s may appear: both become `Other`, never a protocol error (`repos/herdr-core/schema/README.md`, events table and doc events).
- The subscription has its own stream channel carrying JSON lines; the event stream splits lines across frames and credits bytes as it parses them.

- [ ] **Step 1: Failing tests**: `snapshot_then_created` (subscribe, run a terminal, receive `Snapshot` then `Created` with its address); `status_event_from_osc7501` (run `["/bin/sh","-c","printf '\\033]7501;state=working:app=t\\033\\\\'; sleep 1; printf '\\033]7501;state=done:app=t\\033\\\\'; sleep 5"]`, receive `Status` working then done); `finished_then_removed` (kill, then rm: `Finished`, `Removed`); `kept_terminal_survives_signal` (run `/bin/sh` with `keep: true`, `kill -9` its pid: `Lost` then `Restarted`, no `Finished`, the attached stream closes and a new attach works); unit tests `lines_split_across_frames_parse_once`, `doc_and_unknown_events_are_other`.
- [ ] **Step 2:** Run `cargo test -p sh1ft-hc --test events`. Expected: FAIL.
- [ ] **Step 3:** Implement per `repos/herdr-core/schema/README.md` (events section) and `api/types.rs`.
- [ ] **Step 4:** Run `cargo test -p sh1ft-hc`. Expected: PASS.
- [ ] **Step 5:** Update `docs/integrations/herdr-core/protocol.md` (events channel); commit `feat(runtime): follow terminal events`.

### Task 5: `TerminalModel` and dirty-row snapshots

**Files:**
- Create: `crates/sh1ft-term/src/{model,rows}.rs`, tests inline (`#[cfg(test)]`)

**Interfaces:**
- Produces: `TerminalModel::new(cols: u16, rows: u16, scrollback: usize) -> Result<Self>`; `feed(&mut self, bytes: &[u8])`; `take_replies(&mut self) -> Vec<u8>` (bytes libghostty-vt wants written back, captured with `on_pty_write`); `resize(&mut self, cols: u16, rows: u16, cell_w: u32, cell_h: u32) -> Result<()>`; `scroll(&mut self, delta_rows: isize)`; `scroll_to_bottom(&mut self)`; `title(&self) -> Option<String>`; `size(&self) -> (u16, u16)`.
- Produces: `RowCache` with `update(&mut self, model: &mut TerminalModel) -> RowUpdate` where `RowUpdate { full: bool, dirty: Vec<usize>, cursor: Option<CursorInfo> }`, `rows(&self) -> &[RowLine]`; `RowLine { cells: Vec<CellRun> }`; `CellRun { col: u16, width: u16, text: String, fg: Rgb, bg: Option<Rgb>, bold: bool, italic: bool, underline: bool }` with inverse already applied; `CursorInfo { col: u16, row: u16, shape: CursorShape, visible: bool }`; `Rgb { r: u8, g: u8, b: u8 }`. Default colors come from the render snapshot's `colors()` (`Snapshot`, not `RenderState`).

- [ ] **Step 1: Failing tests**: `plain_text_one_run` (`feed(b"hello")`, row 0 has one run `"hello"` at col 0); `colors_and_inverse` (`\x1b[31mR\x1b[7mI\x1b[0m`: R fg red-ish, I has bg = previous fg); `wide_char_takes_two_cells` (`"日x"`: run `"日"` width 2 at col 0, `"x"` at col 2, no extra space); `only_changed_rows_dirty` (fill 3 rows, update, feed `"\x1b[2;1Hz"`, update: `dirty == [1]`, `full == false`); `resize_marks_full`; `device_attributes_reply` (`feed(b"\x1b[c")`, `take_replies()` non-empty and starts with `\x1b[?`).
- [ ] **Step 2:** Run `cargo test -p sh1ft-term`. Expected: FAIL.
- [ ] **Step 3:** Implement with `render::{RenderState, RowIterator, CellIterator}`; dirty rows from `RowIteration::dirty()` and `RenderState::dirty()`; reset row dirty flags after reading (`set_dirty(false)`). Reference: `repos/libghostty-rs/example/ghostling_rs/src/main.rs` (`render_terminal`).
- [ ] **Step 4:** Run `cargo test -p sh1ft-term`. Expected: PASS.
- [ ] **Step 5:** Commit `feat(terminal): model terminals with dirty-row snapshots`.

### Task 6: Keys and paste

**Files:**
- Create: `crates/sh1ft-term/src/keys.rs` (tests inline)

**Interfaces:**
- Consumes: Task 5 `TerminalModel` (encoder options come from its terminal).
- Produces: `KeyInput { key: String, key_char: Option<String>, ctrl: bool, alt: bool, shift: bool, cmd: bool }` (GPUI-shaped, mapped in Task 7); `TerminalModel::encode_key(&mut self, input: &KeyInput) -> Option<Vec<u8>>` (None for `cmd`); `TerminalModel::encode_paste(&self, text: &str) -> Vec<u8>` (bracketed when the program enabled it).
- Option composes characters on macOS (`set_macos_option_as_alt` off); when Option typed the bare key itself, send ESC-prefixed.

- [ ] **Step 1: Failing tests**: `ctrl_c_is_etx` (`[0x03]`); `enter_is_cr`; `option_composed_bracket` (key `"5"`, key_char `"["`, alt: `b"["`); `option_bare_is_meta` (key `"b"`, key_char `"b"`, alt: `b"\x1bb"`; the encoder returns nothing here with option-as-alt off, so `encode_key` builds ESC + key itself); `arrow_follows_cursor_mode` (default `\x1b[A`; after `feed(b"\x1b[?1h")`: `\x1bOA`); `cmd_is_app` (None); `paste_bracketed_when_enabled` (after `\x1b[?2004h`: wrapped in `\x1b[200~`…`\x1b[201~`).
- [ ] **Step 2:** Run `cargo test -p sh1ft-term keys`. Expected: FAIL.
- [ ] **Step 3:** Implement with `key::{Encoder, Event, Key, Mods}` (`set_options_from_terminal`) and `paste::encode`; map GPUI key names to `key::Key` in one `match`.
- [ ] **Step 4:** Run tests. Expected: PASS.
- [ ] **Step 5:** Commit `feat(terminal): encode keys and paste with libghostty-vt`.

### Task 7: GPUI terminal view and element

**Files:**
- Create: `crates/sh1ft-term/src/{view,element}.rs`; modify `crates/sh1ft-term/Cargo.toml` (`gpui = "=0.2.2"`, dev `gpui` with `test-support`)

**Interfaces:**
- Consumes: Tasks 5-6.
- Produces: `TermIo { output: UnboundedReceiver<Vec<u8>>, input: Box<dyn Fn(TermInput) + 'static> }` with `TermInput::{Data(Vec<u8>), Automatic(Vec<u8>), Resize { cols: u16, rows: u16 }, Consumed(usize), Focus(bool)}`; `TerminalView::new(io: TermIo, scrollback: usize, cx: &mut Context<Self>) -> Self`; `TerminalView::focus_handle(&self) -> FocusHandle`; event `TerminalEvent::{TitleChanged(String), Closed}` via `EventEmitter`.
- One GPUI task awaits `output`, drains what is ready (`try_next` loop) until the batch reaches 256 KiB (the core's credit window; checked after adding a chunk, so a batch may pass it by one chunk), feeds the model, sends replies as `Automatic`, then sends one `Consumed(total)` and calls `cx.notify()` once, and yields before the next batch. Credit returns only after the batch, so one pass never feeds more than the window and a flood cannot hold the UI thread.
- `TerminalElement` paints a cell grid: cell width from the font advance of `m`, line height fixed; backgrounds as quads, text per `CellRun` shaped once and cached per row until that row is dirty; cursor block/bar/underline. Resize emits `TermInput::Resize` once per layout change.
- Wheel scrolls (`model.scroll`), any key snaps to bottom; drag selection; `cmd-c` copies selection text, `cmd-v` sends `encode_paste`. Mouse reporting to programs is a stretch goal for this task: implement if `mouse::Encoder` maps cleanly, else note it in `docs/spikes/` follow-ups.

- [ ] **Step 1: Failing tests** (`#[gpui::test]`): `drained_batch_notifies_once` (send 50 chunks of 1 KiB before the task runs: one notify, one `Consumed(51200)`; Review Focus 3); `flood_is_cut_into_budgeted_batches` (send 40 chunks of 64 KiB: no batch feeds more than 256 KiB, a notify after each batch, total `Consumed` equals 2621440); `replies_go_back_as_automatic` (send `b"\x1b[c"`, observe `TermInput::Automatic`); `resize_emitted_once_per_size`.
- [ ] **Step 2:** Run `cargo test -p sh1ft-term`. Expected: FAIL.
- [ ] **Step 3:** Implement view, then element.
- [ ] **Step 4:** Run tests. Expected: PASS. The real window is checked in Task 13.
- [ ] **Step 5:** Commit `feat(terminal): draw terminals in a GPUI element`.

### Task 8: Agent research and registry with native detection

**Files:**
- Modify: `docs/integrations/agents.md`
- Create: `crates/sh1ft-agents/src/{registry,detect,state}.rs` (tests inline)

**Interfaces:**
- Produces: `AgentId::{ClaudeCode, Codex, MistralVibe}`; `AgentSpec { id, name: &'static str, binary: &'static str, config_dir: &'static str, native_since: Option<&'static str>, hook: Option<HookKind>, install_hint: &'static str }`; `registry() -> &'static [AgentSpec]`.
- Produces: `detect(spec: &AgentSpec, path: &OsStr) -> Detection { binary: Option<PathBuf>, version: Option<String> }` (runs `<binary> --version` with a 2 s timeout, parses the first semver-like token); `state(spec: &AgentSpec, detection: &Detection, home: &Path) -> IntegrationState` with `IntegrationState::{NotInstalled, Native { version }, NeedsUpdate { version, min }, HookMissing, HookInstalled { version: u32 }, HookOutdated { installed: u32, current: u32 }}`.

- [ ] **Step 1: Research** (no code): from official sources only, record in `docs/integrations/agents.md`: Codex's first version emitting OSC 7501 (release notes) and its version output format; Mistral Vibe's hook events and `hooks.toml` schema (https://docs.mistral.ai/vibe/code/cli/hooks), whether Vibe emits OSC 7501; Claude Code's first native version if documented (else keep "2.1.337 observed"). Cite every URL.
- [ ] **Step 2: Failing tests**: `claude_native_when_recent` (fake `claude` script in a temp `PATH` printing `2.1.337 (Claude Code)`: `Native`); `codex_needs_update_below_min` (version under the recorded minimum: `NeedsUpdate`); `missing_binary_not_installed`; `vibe_without_hook_is_hook_missing`.
- [ ] **Step 3:** Run `cargo test -p sh1ft-agents`. Expected: FAIL. Implement. Run again. Expected: PASS.
- [ ] **Step 4:** Commit `feat(runtime): detect agents and their status support`.

### Task 9: Prove the tty hook path

**Files:**
- Modify: `docs/integrations/agents.md`

- [ ] **Step 1:** In an isolated core (`IsolatedCore` or the spike setup), start Claude Code with `claude --settings <tmp settings.json>` whose `UserPromptSubmit` hook runs a script that resolves the agent's tty (`ps -o tty= -p $PPID`, walking up parents until a tty that is not `??` or empty) and writes `\033]7501;state=working:app=hooktest\033\\` to `/dev/<tty>`. Send a prompt with `hc send`.
- [ ] **Step 2:** Check `hc get <terminal> --json`: `status.app == "hooktest"` at some point (events log). Expected: seen. If not seen, record the failure and the alternative tried in `agents.md`, and mark Task 10's hook as blocked; stop and report.
- [ ] **Step 3:** Record the working recipe (or the blocker) in `agents.md`; commit `docs(runtime): record how hooks reach the agent tty`.

### Task 10: Hook install and remove (Mistral Vibe)

**Files:**
- Create: `crates/sh1ft-agents/src/{hook,vibe}.rs`, `crates/sh1ft-agents/tests/fixtures/vibe/*.toml`, `crates/sh1ft-agents/tests/vibe.rs`; add `toml_edit` (preserves the user's formatting and comments, required by "unrelated config untouched").

**Interfaces:**
- Consumes: Task 8 registry/state, Task 9 recipe.
- Produces: `install(spec: &AgentSpec, home: &Path) -> Result<(), HookError>`, `remove(spec: &AgentSpec, home: &Path) -> Result<(), HookError>`; script at `<home>/.vibe/sh1ft/sh1ft-agent-state.sh` (mode 0755), header `# managed by sh1ft`, `# SH1FT_INTEGRATION_ID=mistral-vibe`, `# SH1FT_INTEGRATION_VERSION=1`; exits 0 unless `SH1FT_TERMINAL=1`; writes only fixed words (`state`, `kind`, `app=mistral-vibe`), never agent-provided text. Backup `<file>.sh1ft-backup` before the first write. `HookError::{Parse { path, message }, Io(io::Error)}`.

- [ ] **Step 1: Failing tests** (temp `home` from fixtures): `install_into_missing_file_creates_it`; `install_keeps_other_entries_byte_for_byte` (fixture with a comment and a Herdr entry: only sh1ft's entries added, rest identical); `install_twice_is_idempotent`; `remove_restores_original` (install then remove equals the fixture); `malformed_file_refused` (`HookError::Parse`, file unchanged; Review Focus 5); `script_is_inert_outside_sh1ft` (run the script with `SH1FT_TERMINAL` unset: exit 0, writes nothing).
- [ ] **Step 2:** Run `cargo test -p sh1ft-agents`. Expected: FAIL. Implement with the event names and schema recorded in Task 8. Run again. Expected: PASS.
- [ ] **Step 3:** Commit `feat(runtime): install and remove the Mistral Vibe status hook`.

### Task 11: Core lifecycle

**Files:**
- Create: `crates/sh1ft/src/core.rs` (unit tests inline), `crates/sh1ft/tests/core.rs`

**Interfaces:**
- Consumes: `sh1ft-hc` `Client`.
- Produces: `CorePaths::new(home: &Path, tmpdir: &Path) -> CorePaths { root: PathBuf, socket: PathBuf, session: &'static str }` (`session = "sh1ft"`, socket `<root>/run/hc.sock`, or `<tmpdir>/sh1ft-<uid>/hc.sock` when socket length + `".holder.".len() + 8 + ".sock".len()` > 103); `login_env(shell: &Path) -> HashMap<String, String>` (`$SHELL -l -c env -0`, 5 s timeout, falls back to the current env); `hc_binary() -> PathBuf` (`SH1FT_HC_BIN`, else `../Helpers/Herdr Core.app/Contents/MacOS/herdr-core` from `current_exe`); `async fn ensure_core(bin: &Path, paths: &CorePaths, env: &HashMap<String, String>) -> Result<Client>`: connect, else `server start` then connect; on `hello.version` != `bundled_version(bin)` (`bin --version` with the `hc ` prefix and trailing whitespace stripped, like `older()` in upstream `cli/update.rs`; output without that prefix is an error), `server.restart` RPC, then wait for that connection's EOF (`HcError::Closed`, 30 s timeout, like upstream `wait_closed` in `cli/server.rs`), then `server start`, reconnect, re-run `bundled_version(bin)` and compare it with the new `hello.version`: still different is an error, never a loop. The fallback socket dir comes from `confstr(_CS_DARWIN_USER_TEMP_DIR)`, never `/tmp`; create the fallback dir with mode 0700 when it is missing, then before any connect `lstat` the socket dir and refuse it unless it is a real directory owned by `getuid()` with `mode & 0o077 == 0`.

- [ ] **Step 1: Failing tests**: `long_home_falls_back_to_tmpdir` (home of 90 chars: socket under tmpdir, total ≤ 103; Review Focus 1); `short_home_uses_app_support`; `bundled_version_strips_prefix` (`"hc 0.1.23\n"` gives `"0.1.23"`, `"0.1.23"` without prefix is an error); `fallback_dir_owned_and_private` (a dir with mode 0755, or a symlink: refused); integration `ensure_core_starts_then_reuses` (isolated paths: first call starts, second call reuses the same `pid`); integration `version_mismatch_adopts_terminals` (start a core, run a terminal with a marker on screen, call `ensure_core` with a wrapper script whose first `--version` prints `hc 0.0.0` (counter file in the temp dir) and later ones the real version, other args forwarded to the real binary: after it returns, the core pid changed, the terminal is live and a reattach shows the marker; Review Focus 2); integration `version_still_different_is_an_error` (wrapper always prints `hc 0.0.0`: `ensure_core` returns an error after one restart, no loop).
- [ ] **Step 2:** Run `cargo test -p sh1ft core`. Expected: FAIL. Implement. Run again. Expected: PASS.
- [ ] **Step 3:** Commit `feat(runtime): start and adopt the bundled core`.

### Task 12: Workspace model

**Files:**
- Create: `crates/sh1ft/src/workspace.rs` (tests inline)

**Interfaces:**
- Consumes: `sh1ft-hc` `CoreEvent`, `TerminalInfo`, `Status`.
- Produces: `Workspace { tabs: Vec<Tab>, selected: Option<String> }`, `Tab { address: String, title: String, cwd: Option<PathBuf>, status: Option<Status>, live: bool }`; `Workspace::load(path: &Path) -> Workspace` (missing or broken file = empty); `save(&self, path: &Path) -> io::Result<()>` (write temp then rename); `apply(&mut self, event: &CoreEvent) -> Vec<Effect>` with `Effect::{Remove(String), Attach(String), Detach(String)}`; `select(&mut self, address: &str)`, `select_index(&mut self, i: usize)`, `select_next(&mut self)`, `select_prev(&mut self)`; `display_title(tab: &Tab, info: Option<&TerminalInfo>) -> String` (OSC title, else foreground program name, else address).
- Rules: `Snapshot` replaces the set, keeps saved order for known addresses, appends new ones, drops unknown saved ones, and emits `Remove` for finished terminals; `Finished` emits `Remove`; `Lost` keeps the tab live and emits `Detach`; `Restarted` updates the tab and emits `Attach` when the tab had a view; a `Snapshot` emits `Attach` for every live tab that had a view and is detached (covers a `Restarted` lost in a `missed` window); removing the selected tab selects the next, else the previous, else none.

- [ ] **Step 1: Failing tests**: `snapshot_keeps_saved_order_and_appends_new`; `stale_saved_entries_dropped` (Review Focus 4); `finished_in_snapshot_emits_remove`; `finished_event_removes_and_reselects_neighbor`; `status_event_updates_tab`; `lost_then_restarted_reattaches` (`Detach` then `Attach`, tab stays, selection unchanged); `snapshot_reattaches_detached_tab` (`Lost`, then `Missed` + `Snapshot` with the terminal live: `Attach`); `save_then_load_round_trips`; `broken_file_loads_empty`.
- [ ] **Step 2:** Run `cargo test -p sh1ft workspace`. Expected: FAIL. Implement. Run again. Expected: PASS.
- [ ] **Step 3:** Commit `feat(ui): model the workspace tabs`.

### Task 13: Main window: native sidebar and center terminal

**Files:**
- Create: `crates/sh1ft/src/{window,sidebar}.rs`; modify `crates/sh1ft/src/main.rs`

**Interfaces:**
- Consumes: Tasks 3, 4, 7, 11, 12.
- Produces: `WorkspaceWindow::new(client: Client, workspace: Workspace, cx)`; GPUI actions `NewTerminal`, `CloseTerminal`, `SelectTab(usize)`, `NextTab`, `PrevTab`, `OpenSettings`, bound to `cmd-t`, `cmd-w`, `cmd-1`..`cmd-9`, `cmd-shift-]` / `ctrl-tab`, `cmd-shift-[` / `ctrl-shift-tab`, `cmd-,`.
- The sidebar is a native GPUI view (never a terminal): one row per tab with title, status dot (`idle` grey, `working` blue, `done` green, `blocked` orange with `kind` text, `error` red, none = hollow), selected row highlighted.
- Center: the selected tab's `TerminalView`. Attach lazily: only the selected tab at launch; a tab gets its view when first selected, and keeps it afterwards. `history` = 10 000.
- New terminal: `RunRequest { argv: [$SHELL, "-l"], cwd: selected tab's cwd or home, env: {"SH1FT_TERMINAL": "1"}, keep: true }`. Close: `kill`, then `rm` on `Finished`. Window close quits the app; terminals keep running in the core. A `TerminalEvent::Closed` on a tab that is still live does not close the tab: the view waits for the `Attach` effect from `Restarted`.

- [ ] **Step 1: Failing test** (`#[gpui::test]` with a real isolated core): `new_terminal_appears_selected_and_attached` (dispatch `NewTerminal`: a tab appears from the events, is selected, its view receives output after `hc send <address> 'echo ok'`).
- [ ] **Step 2:** Run `cargo test -p sh1ft window`. Expected: FAIL. Implement. Run again. Expected: PASS.
- [ ] **Step 3: End-to-end on the real app** with an isolated core and invented content: launch `cargo run -p sh1ft` with `SH1FT_HC_BIN`; drive input through `hc send` only; screenshots after checking the frontmost pid. Check: new tab, colors in `ls -G`, vim, `日本語`, quit and relaunch restores tabs, screens and scrollback, Claude Code in a tab shows working then done. Record what was clicked and what was scripted in the commit body.
- [ ] **Step 4:** Commit `feat(ui): add the workspace window with native tabs`.

### Task 14: Settings window: Integrations

**Files:**
- Create: `crates/sh1ft/src/settings.rs`

**Interfaces:**
- Consumes: Task 8 `registry`, `detect`, `state`; Task 10 `install`, `remove`; Task 11 `login_env` (for `PATH`).
- Produces: `SettingsWindow` opened by `OpenSettings` (single instance), one section "Integrations": per agent its name, `Not installed` (greyed, install hint link) / version, status support line (`Reports status natively`, `Update to X for status`, `Hook not set up`, `Hook installed (vN)`, `Hook outdated`), one button when a hook applies (`Install`, `Update`, `Remove`) and the file it changes. State re-read each time the window opens and after each button.

- [ ] **Step 1: Failing test** (`#[gpui::test]`, temp `HOME`, fake `PATH`): `rows_reflect_state` (Claude native, Codex not installed, Vibe hook missing: three rows with those labels); `install_button_installs_then_shows_installed`.
- [ ] **Step 2:** Run `cargo test -p sh1ft settings`. Expected: FAIL. Implement. Run again. Expected: PASS.
- [ ] **Step 3:** Commit `feat(ui): add the integrations settings page`.

### Task 15: Bundle and dmg

**Files:**
- Create: `xtask/src/{bundle,dmg}.rs`, `crates/sh1ft/resources/Info.plist`, `crates/sh1ft/resources/HerdrCore-Info.plist`
- Modify: `docs/build/toolchain.md`, `docs/architecture/decisions/0003-single-dmg-distribution.md`, `docs/risks.md`

**Interfaces:**
- Produces: `cargo xtask bundle` -> `target/sh1ft.app` with `Contents/MacOS/sh1ft` (release), `Contents/Helpers/Herdr Core.app/Contents/MacOS/herdr-core` (from `cargo xtask core`), both `Info.plist` (`CFBundleIdentifier` `dev.sh1ft.app` and `dev.sh1ft.herdr-core`, `LSUIElement` true for the helper); `cargo xtask dmg` -> `target/sh1ft.dmg` via `hdiutil create -volname sh1ft -srcfolder target/sh1ft.app -ov -format UDZO`.

- [ ] **Step 1:** Implement both subcommands.
- [ ] **Step 2:** Run `cargo xtask dmg`, mount it, copy `sh1ft.app` to a temp folder and launch it (app data cannot be redirected, so this uses the real `~/Library/Application Support/sh1ft/`). Check: shell opens; `ps` shows `herdr-core` from inside the bundle; no Dock icon for it; `~/Library/Application Support/sh1ft/run/hc.sock` exists; the user's Herdr still lists only its own terminals.
- [ ] **Step 3:** Hand the `.dmg` to the owner with the spec's acceptance list (1-6).
- [ ] **Step 4:** Update docs (bundle layout, helper naming, what remains for signing); commit `build(repo): bundle the app and its core into a dmg`.
