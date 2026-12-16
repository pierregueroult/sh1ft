# Lot 1 - local API, diff and merge request - Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Quitting sh1ft stops its terminals; every sh1ft pane gets a `sh1ft` command talking to a
local API that shows an agent's diff in a native review pane, sends line comments back to the
agent, and opens the GitLab merge request.

**Architecture:** Four new crates with no GPUI in them (`sh1ft-api` wire types and client,
`sh1ft-git` over the system `git`, `sh1ft-forge` GitLab and tokens, `sh1ft-cli` the command), and
in the app an `api` module (token registry, socket server, handlers) plus a `diff` module (the
review pane). The app owns the socket; handlers that touch the UI reach the window through a
channel.

**Tech Stack:** Rust 2024, GPUI 0.2.2, smol, serde_json, system `git`, GitLab REST v4, macOS
Keychain.

**Spec:** `docs/superpowers/specs/2026-12-16-lot-1-api-diff-mr-design.md` (parent:
`docs/superpowers/specs/2026-12-16-agent-harness-vision-design.md`). Read both before any task.

## Global Constraints

- Code, comments, commits in English; conventional commits, scope from `runtime`, `terminal`,
  `ui`, `context`, `deps`, `repo`; no em dash anywhere.
- One `.dmg`, nothing installed system-wide; the command exists only inside sh1ft panes.
- The API never pushes to the default branch, never force pushes, never merges, never commits.
- The identity "owner" is never reachable through the socket.
- Run folder: the parent of `CorePaths::socket` (0700, checked by `core::socket_dir`); `api.sock`
  0600 in it.
- Limits: 5,000 changed lines or 300 files before hunks load on demand; untracked files over
  1 MB (1,048,576 bytes) show as "too large"; quit waits 10 s at most for work in flight.
- Keychain service `dev.sh1ft.gitlab`, account = host; tokens never in a sh1ft file or a log.
- GitLab token scope stated to the user: `api`.
- **New crates need the owner's approval before Task 2 starts** (see Dependencies). Read each
  crate's docs for the exact version taken from `Cargo.lock` before using it.
- Verification before each commit: `cargo build --workspace`, `cargo test --workspace`,
  `cargo clippy --workspace --all-targets -- -D warnings`.

## Dependencies to approve

| Crate | Why | Already in `Cargo.lock` |
| --- | --- | --- |
| `security-framework` | Keychain read and write | yes (3.7.0, through GPUI) |
| `getrandom` | per-pane tokens | yes |
| `ureq` (rustls, no default TLS) | blocking HTTPS to GitLab, run off the UI thread | no (`rustls`, `http`, `url` are) |
| a YAML reader for `glab`'s `config.yml` (`serde_norway` or `yaml-rust2`, pick the better maintained after checking crates.io) | the token offer | no |
| `percent-encoding` | GitLab project path in URLs | yes |

No CLI framework: `sh1ft-cli` parses its few arguments by hand.

## Review Focus

1. **A repository whose `origin/HEAD` is unset and has neither `main` nor `master`**: the diff
   falls back to uncommitted changes only and says "no default branch found"; `mr.open` refuses
   with that reason. Test in Task 5.
2. **A pane that reattached after a crash** holds a token issued by the previous run: it must
   still work. Test in Task 3 (registry reloaded from file).
3. **A file renamed and modified, and a file name with spaces or non-UTF-8 bytes**: listed once
   with both names, never splits the parse. Test in Task 5 (`-z` output).
4. **Sending comments while the agent is `blocked`** on a permission dialog: `terminal.send`
   refuses without `force`; sh1ft must show the refusal, never force. Test in Task 7.
5. **`sh1ft mr open` run twice**: the second returns the same URL with `created: false`. Test in
   Task 8.

---

### Task 1: Clean quit stops the terminals (decision 0005)

**Files:**
- Create: `docs/architecture/decisions/0005-quitting-stops-the-terminals.md`
- Modify: `crates/sh1ft/src/core.rs`, `crates/sh1ft/src/main.rs`, `crates/sh1ft/src/window.rs`
- Modify: `docs/architecture/overview.md` (the "client is disposable" bullet),
  `docs/integrations/herdr-core/lifecycle.md` (new "Quitting" section), `docs/risks.md` if it
  mentions surviving terminals
- Test: `crates/sh1ft/tests/core.rs`, unit tests in `core.rs`

**Interfaces:**
- Produces: `core::run_dir(paths: &CorePaths) -> PathBuf` (parent of the socket);
  `core::mark_clean_quit(run: &Path) -> io::Result<()>`; `core::take_clean_quit(run: &Path) -> bool`
  (true and removes the marker `clean-quit` when present);
  `core::stop_everything(client: &Client) -> impl Future<Output = Result<()>>` (for every
  terminal in `list(true)`: `kill` then `rm`, then `server.stop`).
- Produces: `WorkspaceWindow::busy_agents(&self) -> usize` (panes with status `working` or
  `blocked`).
- Produces: a `Client::server_stop()` method in `crates/sh1ft-hc/src/client.rs` calling
  `server.stop` with `{}`.

- [ ] **Step 1: Failing tests.** `core::tests::clean_quit_marker_round_trip` (mark, take is true,
  take again is false). `tests/core.rs::stop_everything_leaves_nothing`: isolated core, run two
  shells with `keep: true`, `stop_everything`, start the core again with `ensure_core`, assert
  `list(true)` is empty. `tests/core.rs::killed_client_keeps_terminals` already covered by the
  existing reattach test: check it still passes.
- [ ] **Step 2:** `cargo test -p sh1ft --test core stop_everything` fails (no function).
- [ ] **Step 3: Implement.** The functions above. On launch, `take_clean_quit` true means: do not
  reattach saved terminals (clear the layout's terminals, keep pins and sidebar prefs). On
  `Quit` and on the last window closing: if `busy_agents() > 0`, a confirm in the header's
  existing confirm style, text `"{n} agents are still working. Quit anyway?"` (singular for 1);
  then wait at most 10 s for in-flight API work (Task 4 exposes a counter; until then, none),
  `stop_everything`, `mark_clean_quit`, `cx.quit()`.
- [ ] **Step 4:** Tests pass; run sh1ft by hand, open two shells, quit, relaunch: no terminal
  comes back; `kill -9` sh1ft with two shells, relaunch: both reattach.
- [ ] **Step 5:** Write decision 0005 (Context, Decision, Consequences, as 0003) and the doc
  updates. Commit `feat(runtime): stop every terminal when sh1ft quits`.

### Task 2: Wire format and client (`sh1ft-api`)

**Files:**
- Create: `crates/sh1ft-api/{Cargo.toml,src/lib.rs,src/wire.rs,src/client.rs}`

**Interfaces:**
- Produces (all `Serialize + Deserialize`, `rename_all = "snake_case"`):
  - `pub const PROTOCOL_VERSION: u32 = 1;`
  - `pub struct Request { pub version: u32, pub token: String, #[serde(flatten)] pub call: Call }`
  - `#[serde(tag = "method", content = "params")] pub enum Call { #[serde(rename = "hello")] Hello, #[serde(rename = "diff.show")] DiffShow { cwd: PathBuf }, #[serde(rename = "diff.get")] DiffGet { cwd: PathBuf }, #[serde(rename = "mr.open")] MrOpen { cwd: PathBuf, title: Option<String>, description: Option<String>, draft: bool } }`
  - `pub struct Response { pub result: Option<serde_json::Value>, pub error: Option<ApiError> }`
  - `pub struct ApiError { pub code: ErrorCode, pub message: String }`
  - `pub enum ErrorCode { Unauthorized, BadRequest, VersionMismatch, NotInRepo, DetachedHead, OutsideTask, DefaultBranch, NoDefaultBranch, NoOrigin, NoForgeToken, UncommittedChanges, Busy, Git, Forge, Internal }`
  - Results: `HelloResult { version: u32, terminal: String }`, `DiffShowResult { opened: bool }`,
    `DiffGetResult { unified: String, files: Vec<FileStat> }`,
    `FileStat { path: String, added: u32, removed: u32 }`, `MrOpenResult { url: String, created: bool }`.
  - `pub fn call(socket: &Path, request: &Request, timeout: Duration) -> Result<Response, ClientError>`:
    one JSON line out, one JSON line back, over `std::os::unix::net::UnixStream`.
  - Env names: `pub const ENV_SOCKET: &str = "SH1FT_SOCKET"; pub const ENV_TOKEN: &str = "SH1FT_TOKEN";`

- [ ] **Step 1: Failing tests** in `wire.rs`: `request_wire_shape` asserts
  `{"version":1,"token":"t","method":"mr.open","params":{"cwd":"/r","title":null,"description":null,"draft":false}}`
  round-trips; `error_code_is_snake_case` asserts `"no_forge_token"`; `client.rs::call_round_trip`
  with a `UnixListener` in a tempdir echoing a fixed `Response`.
- [ ] **Step 2:** `cargo test -p sh1ft-api` fails.
- [ ] **Step 3:** Implement; no GPUI, no smol.
- [ ] **Step 4:** Tests pass. Commit `feat(runtime): add the local API wire format`.

### Task 3: Tokens and the pane environment

**Files:**
- Create: `crates/sh1ft/src/api/mod.rs`, `crates/sh1ft/src/api/tokens.rs`,
  `crates/sh1ft/src/api/shell_env.rs`
- Modify: `crates/sh1ft/src/window.rs` (`start_shell`, `open_pin`: the two `RunRequest` sites),
  `crates/sh1ft/src/main.rs`, `crates/sh1ft/src/lib.rs`

**Interfaces:**
- Produces: `pub struct Tokens` with `Tokens::load(file: PathBuf) -> Tokens` (missing or bad file
  = empty), `issue(&mut self) -> String` (32 random bytes, hex), `bind(&mut self, token: &str,
  terminal: &str) -> io::Result<()>` (persists), `terminal_of(&self, token: &str) -> Option<&str>`,
  `forget_terminal(&mut self, terminal: &str)`, `clear(&mut self)` (clean quit). File
  `<run>/api-tokens.json`, written 0600 through a temp file and rename.
- Produces: `pub struct ShellEnv { pub socket: PathBuf, pub bin_dir: PathBuf, pub path: String }`
  (gpui `Global`), `ShellEnv::vars(&self, token: &str) -> BTreeMap<String, String>` returning
  `SH1FT_TERMINAL=1`, `SH1FT_SOCKET`, `SH1FT_TOKEN`, `PATH=<bin_dir>:<path>`;
  `shell_env::link_cli(bin_dir: &Path) -> io::Result<()>` making `<bin_dir>/sh1ft` a symlink to
  `Helpers/bin/sh1ft-cli` (bundle) else `sh1ft-cli` beside `current_exe()` (dev), replaced if
  stale.
- `path` is the `PATH` of `core::login_env`, already computed when the core starts: keep it.
- A token is issued before `client.run`, bound to `info.address` when it returns, dropped if the
  run fails. `forget_terminal` when a pane is removed. Terminals sh1ft did not start (adopted)
  get no token.

- [ ] **Step 1: Failing tests.** `tokens::tests::reload_keeps_bindings` (issue, bind, new
  `Tokens::load` of the same file finds it: Review Focus 2); `file_is_0600`;
  `unknown_token_is_none`; `shell_env::tests::vars_prepend_bin_dir`.
- [ ] **Step 2:** Fail. **Step 3:** Implement and wire into both `RunRequest`s.
- [ ] **Step 4:** Tests pass; by hand, in a new pane `echo $SH1FT_SOCKET $SH1FT_TOKEN` prints both
  and `command -v sh1ft` prints `<run>/bin/sh1ft` (also after the login shell's `path_helper`).
  Commit `feat(runtime): give each pane its API token`.

### Task 4: The socket server

**Files:**
- Create: `crates/sh1ft/src/api/server.rs`, `crates/sh1ft/src/api/handlers.rs`
- Modify: `crates/sh1ft/src/window.rs` (receive UI requests), `crates/sh1ft/src/main.rs`
- Test: `crates/sh1ft/tests/api.rs`

**Interfaces:**
- Consumes: Task 2 types, Task 3 `Tokens`.
- Produces: `pub enum Caller { Owner, Terminal(String) }` (`Owner` built only in-process);
  `server::serve(socket: PathBuf, tokens: Arc<Mutex<Tokens>>, handler: Arc<dyn Handler>)
  -> io::Result<ServerHandle>` (removes a stale socket file, binds, sets 0600, one smol task per
  connection, one request per connection); `pub trait Handler: Send + Sync { fn handle(&self,
  caller: Caller, call: Call) -> BoxFuture<'static, Response>; }`; `ServerHandle::in_flight(&self)
  -> usize` (Task 1 waits on it).
- `handlers.rs` holds the real `Handler`: `Hello` answers here; `DiffShow`, `MrOpen` send a
  `UiRequest` on a `smol::channel` to the window and await a `oneshot` reply; `DiffGet` runs
  `sh1ft-git` on a blocking thread.
- Refusals: wrong `version` -> `VersionMismatch`; unknown token -> `Unauthorized`; a token the
  request names as `"owner"` is just an unknown token.

- [ ] **Step 1: Failing tests** (`tests/api.rs`, a stub `Handler`): `unknown_token_refused`,
  `owner_word_is_not_a_token`, `hello_names_the_terminal`, `socket_is_0600`,
  `stale_socket_is_replaced`.
- [ ] **Step 2:** Fail. **Step 3:** Implement; start the server in `main.rs` after the core.
- [ ] **Step 4:** Pass. Commit `feat(runtime): serve the local API`.

### Task 5: Git layer (`sh1ft-git`)

**Files:**
- Create: `crates/sh1ft-git/{Cargo.toml,src/lib.rs,src/repo.rs,src/diff.rs,src/parse.rs,src/push.rs}`
- Test: `crates/sh1ft-git/tests/repo.rs` (temporary repositories, real `git`)

**Interfaces:**
- Produces:
  - `pub struct Task { pub root: PathBuf, pub common_dir: PathBuf, pub branch: String }`
  - `pub enum GitError { NotInRepo, DetachedHead, NoDefaultBranch, DefaultBranch, NoOrigin, Failed(String) }`
  - `pub fn resolve(cwd: &Path) -> Result<Task, GitError>` (`rev-parse --show-toplevel
    --git-common-dir`, `symbolic-ref --short HEAD`)
  - `pub fn same_repository(a: &Task, b: &Task) -> bool` (canonical `common_dir` equal)
  - `pub fn default_branch(task: &Task) -> Result<String, GitError>` (`origin/HEAD`, else local
    `main`, else `master`)
  - `pub struct Limits { pub max_lines: u32, pub max_files: usize, pub max_untracked_bytes: u64 }`
    with `Limits::DEFAULT` = 5000, 300, 1_048_576
  - `pub enum FileStatus { Added, Modified, Deleted, Renamed, Untracked }`
  - `pub struct FileDiff { pub path: String, pub old_path: Option<String>, pub status: FileStatus, pub binary: bool, pub too_large: bool, pub added: u32, pub removed: u32, pub hunks: Option<Vec<Hunk>> }`
  - `pub struct Hunk { pub header: String, pub lines: Vec<DiffLine> }`,
    `pub struct DiffLine { pub kind: LineKind, pub old_no: Option<u32>, pub new_no: Option<u32>, pub text: String }`,
    `pub enum LineKind { Context, Added, Removed }`
  - `pub struct Diff { pub base: Option<String>, pub files: Vec<FileDiff>, pub on_demand: bool }`
  - `pub fn diff(task: &Task, limits: &Limits) -> Result<Diff, GitError>`: base = merge-base of
    HEAD and the default branch (none on the default branch itself or when there is no default
    branch: uncommitted only); one `git diff <base> -z --numstat` pass for sizes, hunks loaded
    unless over the limits (`on_demand: true`, `hunks: None`); untracked from
    `ls-files --others --exclude-standard -z`, shown as added, `too_large` over the byte limit;
    sizes from `symlink_metadata` (a symlink shows as its target path, never followed).
  - `pub fn file_hunks(task: &Task, base: Option<&str>, path: &str) -> Result<Vec<Hunk>, GitError>`
    (`--` before the path)
  - `pub fn unified(task: &Task) -> Result<String, GitError>`
  - `pub fn is_dirty(task: &Task) -> Result<bool, GitError>` (untracked counts)
  - `pub fn origin_url(task: &Task) -> Result<String, GitError>`
  - `pub fn commit_subjects(task: &Task, base: &str) -> Result<Vec<String>, GitError>` (oldest first)
  - `pub fn push(task: &Task, default_branch: &str) -> Result<(), GitError>`: refuses
    `DefaultBranch` when `task.branch == default_branch`; runs
    `git push -u origin -- <branch>`; never `--force`.
- Every `git` call: `Command::new("git").arg("-C").arg(&root)`, `GIT_TERMINAL_PROMPT=0`, no
  shell.

- [ ] **Step 1: Failing tests:** `resolve_refuses_outside_repo`, `resolve_refuses_detached_head`,
  `worktree_is_same_repository`, `other_repo_is_not_same_repository`,
  `diff_against_merge_base_plus_dirty_plus_untracked` (branch commit + edit + new file: three
  files, statuses Modified/Modified/Untracked), `no_default_branch_gives_uncommitted_only`
  (Review Focus 1, `base: None`), `rename_and_spaces_parse` (Review Focus 3: `a b.txt` renamed to
  `c d.txt` and edited, one entry with `old_path`), `large_diff_goes_on_demand` (301 files),
  `big_untracked_is_too_large`, `push_refuses_default_branch`,
  `push_sets_upstream_on_bare_origin` (a bare repo as `origin`), `branch_named_dash_is_safe`
  (branch `-x`: push succeeds, no option parsed).
- [ ] **Step 2:** Fail. **Step 3:** Implement. **Step 4:** Pass. Commit
  `feat(runtime): read a task's diff from git`.

### Task 6: The `sh1ft` command (`sh1ft-cli`) and `diff.get`

**Files:**
- Create: `crates/sh1ft-cli/{Cargo.toml,src/main.rs,src/args.rs,src/output.rs}` (bin name
  `sh1ft-cli`)
- Modify: `xtask/src/bundle.rs` (build `sh1ft-cli` release, place at
  `Contents/Helpers/bin/sh1ft-cli`, update the layout comment), `crates/sh1ft/src/api/handlers.rs`
  (`DiffGet`: resolve the folder, check it against the token's terminal, return `DiffGetResult`)

**Interfaces:**
- Consumes: Task 2 `call`, `Request`, `Call`; Task 5 `resolve`, `same_repository`, `unified`, `diff`.
- Produces: `args::parse(args: &[String]) -> Result<Command, String>` with
  `enum Command { Hello, Diff { print: bool }, MrOpen { title: Option<String>, description: Option<String>, draft: bool }, Help }`
  and a `json: bool` flag on all. `sh1ft diff` sends `DiffShow`, `sh1ft diff --print` sends
  `DiffGet` and prints `unified`. The request's `cwd` is `std::env::current_dir()`.
- Folder check in the handler (`api/handlers.rs::task_for(caller, cwd)`, used by `DiffShow`,
  `DiffGet` and `MrOpen`): each token is bound to one repository (`common_dir`), stored in
  `Tokens` next to the terminal (`Tokens::bind_repo(token, common_dir)`,
  `Tokens::repo_of(token) -> Option<&Path>`, persisted). The binding is the repository of the
  terminal's spawn folder (`TerminalInfo.cwd`, never `foreground.cwd`: when the command runs from
  a shell, the foreground process is the command itself) when that folder is in a repository,
  else the repository of the first request that resolves one. Afterwards the request's folder
  must be `same_repository`, else `OutsideTask`.
- Exit codes: 0 success, 1 refusal (message `sh1ft: <message> (<code>)` on stderr), 2 usage, 3 no
  `SH1FT_SOCKET` (message `sh1ft: run this inside a sh1ft pane`).

- [ ] **Step 1: Failing tests:** `args::tests` for each form and an unknown flag;
  `tests/api.rs::diff_get_refuses_other_repository`, `diff_get_accepts_worktree`,
  `outside_task_when_cli_is_foreground` (shell spawned in repository A, request from B:
  `OutsideTask`), `first_request_binds_a_home_shell` (shell spawned in `$HOME`, first request
  from A binds A, a later one from B is refused), `diff_show_checks_the_repository`.
- [ ] **Step 2:** Fail. **Step 3:** Implement. **Step 4:** Pass; by hand in a pane:
  `sh1ft hello`, `sh1ft diff --print`, `sh1ft diff --print --json`, and outside sh1ft exit 3.
  `cargo xtask bundle` then check `Contents/Helpers/bin/sh1ft-cli` exists. Commit
  `feat(runtime): add the sh1ft command`.

### Task 7: The diff pane and the review loop

**Files:**
- Create: `crates/sh1ft/src/diff/mod.rs` (state, navigation), `crates/sh1ft/src/diff/view.rs`
  (GPUI render), `crates/sh1ft/src/diff/review.rs` (comments, formatting, sanitizing)
- Modify: `crates/sh1ft/src/workspace.rs`, `crates/sh1ft/src/layout.rs` (only if a helper is
  needed), `crates/sh1ft/src/window.rs`, `crates/sh1ft/src/keymap.rs`,
  `crates/sh1ft/src/palette.rs`, `crates/sh1ft/src/sidebar/agents.rs`,
  `crates/sh1ft/src/api/handlers.rs` (`DiffShow`)
- Modify: `crates/sh1ft-hc/src/client.rs` (`send(terminal, text) -> Result<(), HcError>` over
  `terminal.send`, never `force`)

**Interfaces:**
- Consumes: Task 5 `Diff`, `file_hunks`; Task 4 `UiRequest`.
- Produces:
  - A diff leaf is `Layout::Leaf(format!("diff:{address}"))`; `pub fn diff_leaf(address: &str) ->
    String` and `pub fn diff_target(leaf: &str) -> Option<&str>` in `diff/mod.rs`. Workspace code
    that looks a leaf up in `panes` skips diff leaves; `Saved` drops them (never restored).
  - `pub struct DiffState { pub terminal: String, pub diff: Diff, pub file: usize, pub hunk: usize, pub line: usize, pub comments: Vec<Comment> }`
    with `next_file`, `prev_file`, `next_hunk`, `prev_hunk` (wrap at ends: no), `add_comment(text)`.
  - `pub struct Comment { pub path: String, pub line_no: Option<u32>, pub quoted: String, pub text: String }`
  - `pub fn sanitize(s: &str) -> String`: drops C0 except `\t`, `\x1b`, `\x7f`, C1 (U+0080..U+009F).
  - `pub fn format_comments(comments: &[Comment]) -> String`, exact shape:
    ```
    Review comments on your changes:
    - crates/sh1ft/src/sidebar.rs:44 (+ let label = task.name().truncate(32);)
      keep the full name on hover
    ```
    (`+`/`-`/` ` prefix from the line kind; path, quote and text all through `sanitize`).
  - Actions, context `DiffView`, both keyboard modes: `diff::NextFile` `j`, `diff::PrevFile` `k`,
    `diff::NextHunk` `n`, `diff::PrevHunk` `p`, `diff::Comment` `c`, `diff::Send` `r`,
    `diff::OpenMr` `m`, `diff::Refresh` `g`, `diff::Close` `escape`; workspace action `ShowDiff`
    listed in the palette as "Show diff" (no default key).
- Behavior: opens beside the task's pane (split right of it); one diff pane per terminal (a
  second open focuses it). Comment input reuses the palette's text input. Send to a `working`
  terminal asks first ("The agent is working. Send anyway?"); a `send` refusal (blocked: Review
  Focus 4) shows in the header notice and keeps the comments. Terminal gone: header says
  "terminal closed", `r` and `m` do nothing. Status moving to `done` refreshes. Computing runs on
  `cx.background_spawn`. Sidebar Agents view: a "diff" control on rows in `done` state.

- [ ] **Step 1: Failing tests:** `review::tests::sanitize_strips_escape_and_c1`
  (`"a\x1b[201~b\u{9b}c\td"` -> `"a[201~bc\td"`), `format_matches_spec_shape`,
  `diff::tests::navigation_stops_at_ends`, `workspace` test `diff_leaf_not_saved`,
  `diff_leaf_skipped_by_pane_lookup`, `second_show_focuses_existing`; a GPUI test in
  `tests/window.rs` `blocked_send_keeps_comments` with a stub client refusal.
- [ ] **Step 2:** Fail. **Step 3:** Implement. **Step 4:** Pass; by hand with a running Claude
  Code on an invented repo: `sh1ft diff`, navigate, comment two lines, `r`, the agent receives
  the text; take a screenshot of the pane. Commit `feat(ui): review an agent's diff in a pane`.

### Task 8: GitLab and tokens (`sh1ft-forge`)

**Files:**
- Create: `crates/sh1ft-forge/{Cargo.toml,src/lib.rs,src/remote.rs,src/store.rs,src/glab.rs,src/gitlab.rs}`
- Test: `crates/sh1ft-forge/tests/gitlab.rs` (an HTTP stub on `127.0.0.1` with `std::net::TcpListener`)

**Interfaces:**
- Produces:
  - `pub struct Remote { pub host: String, pub project: String }`;
    `pub fn parse_remote(url: &str) -> Option<Remote>` for `git@host:group/sub/proj.git`,
    `ssh://git@host:2222/group/proj.git`, `https://host/group/proj(.git)`; port dropped from the
    host for SSH, kept for HTTPS. `None` when the host is empty or still holds `@`, `/` or a
    second `:`.
  - `pub trait TokenStore: Send + Sync { fn get(&self, host: &str) -> Option<String>; fn set(&self, host: &str, token: &str) -> Result<(), ForgeError>; fn remove(&self, host: &str) -> Result<(), ForgeError>; fn hosts(&self) -> Vec<String>; }`
    and `KeychainStore` (service `dev.sh1ft.gitlab`). `hosts` comes from a non-secret list in
    `ui.json` or the Keychain's own query (builder's pick; never the token).
  - `pub fn glab_token(host: &str, files: &[PathBuf]) -> Option<String>` reading
    `hosts.<host>.token` from `~/Library/Application Support/glab-cli/config.yml` then
    `~/.config/glab-cli/config.yml`; `None` when the token field is absent or empty (keyring
    case). Never runs `glab`.
  - `pub struct GitLab { base: String, token: String }`, `GitLab::for_host(host, token)` with base
    `https://<host>/api/v4`, `GitLab::with_base(base, token)` for tests only (`#[cfg(test)]` or a
    `testing` feature);
    `fn open_mr(&self, project: &str, source: &str) -> Result<Option<String>, ForgeError>`
    (`GET /projects/:id/merge_requests?state=opened&source_branch=`, returns `web_url`);
    `fn create_mr(&self, project: &str, source: &str, target: &str, title: &str, description: &str, draft: bool) -> Result<String, ForgeError>`
    (`POST /projects/:id/merge_requests`; draft prefixes the title `Draft: `). Header
    `PRIVATE-TOKEN`. `:id` is the percent-encoded project path.
  - `ForgeError` never contains the token in its message.
  - Redirects are not followed (`ureq` configured with `max_redirects(0)`): a redirect is a
    `ForgeError`, so `PRIVATE-TOKEN` never reaches another host.

- [ ] **Step 1: Failing tests:** `remote` table test (the three forms plus a GitHub URL parsed the
  same way, and `https://a@b:c/x` refused); `redirect_is_refused` (stub answers 302); `glab::tests` with a temp config (token present, empty, host missing);
  `gitlab.rs::finds_open_mr`, `creates_draft_mr` (stub asserts the `Draft: ` title and the
  header), `error_hides_token`.
- [ ] **Step 2:** Fail. **Step 3:** Implement. **Step 4:** Pass. Commit
  `feat(runtime): talk to GitLab merge requests`.

### Task 9: `mr.open`, the `m` key and the token settings

**Files:**
- Modify: `crates/sh1ft/src/api/handlers.rs` (`MrOpen`), `crates/sh1ft/src/diff/view.rs` (`m`),
  `crates/sh1ft/src/window.rs` (notice with URL, `cmd`-click opens), `crates/sh1ft/src/settings.rs`
  (a "GitLab" section: hosts with a token, remove; add through the palette text input, stating
  scope `api`), `crates/sh1ft-cli/src/main.rs` (`mr open` output)
- Modify: `docs/integrations/` new page `forge.md` (GitLab access, token storage, glab reuse) and
  the AGENTS.md documentation list
- Test: `crates/sh1ft/tests/api.rs`

**Interfaces:**
- Consumes: Task 5 (`resolve`, `default_branch`, `is_dirty`, `push`, `origin_url`,
  `commit_subjects`), Task 8 (`parse_remote`, `TokenStore`, `glab_token`, `GitLab`).
- Order inside the handler, each step's refusal code in brackets: resolve + folder check
  [`NotInRepo`, `DetachedHead`, `OutsideTask`]; default branch [`NoDefaultBranch`]; on it
  [`DefaultBranch`]; origin and host [`NoOrigin`]; token [`NoForgeToken`, message says how to add
  one; from the UI, offers the `glab` token when `glab_token` finds one, one confirmation];
  dirty [`UncommittedChanges`; from the UI, offers to send "Please commit your changes." to the
  agent]; existing MR -> `{url, created: false}` without pushing again only if the branch is up to
  date with its upstream, else push first; push [`Git`]; create [`Forge`].
  Title: `--title`, else the only commit's subject, else the branch name. Description:
  `--description`, else `- <subject>` per commit.
- All git and HTTP work on a blocking thread; counted by `ServerHandle::in_flight`.

- [ ] **Step 1: Failing tests** (bare `origin`, stub GitLab, in-memory `TokenStore`):
  `mr_open_refuses_default_branch`, `mr_open_refuses_dirty_tree`, `mr_open_refuses_no_token`,
  `mr_open_pushes_and_creates`, `mr_open_twice_returns_same_url` (Review Focus 5),
  `mr_open_never_commits` (HEAD unchanged, index unchanged).
- [ ] **Step 2:** Fail. **Step 3:** Implement. **Step 4:** Pass. Commit
  `feat(ui): open the merge request from sh1ft`.

### Task 10: End to end and docs

**Files:**
- Modify: `docs/architecture/overview.md` (layers table: API, git, forge crates; crates list),
  `AGENTS.md` (doc list), `docs/integrations/agents.md` (agents can call `sh1ft`)

- [ ] **Step 1:** On an invented repository (`hotel-vaulnaire-demo`) pushed to a throwaway GitLab
  project the owner creates, never a client one: in sh1ft, start Claude Code, ask it for a small
  change on a branch; `sh1ft diff`; comment; `r`; the agent fixes; it commits; `sh1ft mr open`;
  the MR appears; run `sh1ft mr open` again: same URL. Quit with the agent working: the confirm
  shows; confirm; relaunch: no terminal. Say what was clicked and what was scripted.
- [ ] **Step 2:** Update the docs above. Commit `docs(repo): document the local API and the sh1ft command`.
