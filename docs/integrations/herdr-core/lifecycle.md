# herdr-core lifecycle and isolation

Checked against herdr-core v0.1.23: `src/paths.rs`, `src/platform/macos_launchd.rs`, `src/help.txt`.

## Binary

`cargo install --git https://github.com/herdrdev/herdr-core --tag v0.1.23 --locked herdr-core`
builds one executable, `herdr-core`, which answers as `hc 0.1.23`. Cargo fetches the
`vendor/ghostty` submodule itself; the build needs Zig 0.16 ([toolchain](../../build/toolchain.md)).
Release build: 6.8 MB.

## Where a core lives

`Paths::from_env` resolves, per session:

| What | Source, first match wins |
| --- | --- |
| Session name | `HC_SESSION` (isolates a core) |
| State | `$XDG_STATE_HOME/herdr-core/<session>`, else the platform default |
| Config | `$XDG_CONFIG_HOME/herdr-core/config.toml` (**shared by all sessions**) |
| Socket | `HC_SOCKET`, else `socket` in config, else `$XDG_RUNTIME_DIR/herdr-core/<session>.sock`, else `<state>/<session>.sock` (macOS has no `XDG_RUNTIME_DIR` by default) |
| Holder socket | beside the socket, extension replaced: `c.sock` gives `c.holder.sock`; holders on `c.holder.<id>.sock` |

The socket path, holder suffix included, must fit the platform limit (`sun_path` minus one: 103 bytes on macOS), or the
core refuses to start with a "socket path too long" error.

**For sh1ft:** the session name and socket (`HC_SESSION`, `HC_SOCKET`) are sh1ft's own, so the
bundled core never answers on a user's own Herdr socket. `XDG_STATE_HOME` and `XDG_CONFIG_HOME`
are **not** set yet: the state lives in `~/.local/state/herdr-core/sh1ft` (apart from other
sessions by its name) and a user's `~/.config/herdr-core/config.toml`, if any, is read by
sh1ft's core too. Setting them on the core may pass them on to every shell it starts, where nvim
and others read `XDG_CONFIG_HOME`: to check before setting them.

## Starting and stopping

- `hc server start|stop|status|restart`. `stop` parks kept terminals; the next `start` resumes them
  (sh1ft removes them first when it quits, see [Quitting](#quitting)).
- On macOS, a core started by an app runs as a **one-shot launchd job**, so it gets its own
  coalition: with `setsid` alone, macOS can kill it when the app quits (module comment in
  `macos_launchd.rs`). In spike 01, after `server stop`, `launchctl list` showed nothing left.
- A separate **holder** process (`holder.rs`, `holder.sock`) holds the PTYs; that it keeps them
  across a core restart is read from the source, not exercised yet.
- `hc update` replaces the binary from upstream releases (`HERDR_RELEASES_URL`). The bundled core
  must never do that ([decision 0003](../../architecture/decisions/0003-single-dmg-distribution.md)).

## Restart adoption (what sh1ft does on a version mismatch)

- `server.restart` (RPC, params `{}`) saves the core's environment, hands its programs to the
  holder and exits; the reply comes first, then the connection closes. Upstream `hc` waits for
  that end of stream with a 30 s read timeout (`cli/server.rs`, `wait_closed`).
- The **holder** then launches the next core from the old core's own executable path
  (`platform::resume_executable`, `current_exe`), not from whichever binary asked for the restart.
  Inside a replaced `.app` that path holds the new binary; elsewhere the old version comes back.
  So sh1ft runs `server start` with the bundled binary afterwards (a no-op if the successor is
  up), reconnects and compares versions again: still different is an error, never a loop.
- Checked in `crates/sh1ft/tests/core.rs`: a terminal started before the restart is still live
  in the next core, and a reattach repaints its screen. Without the RPC, the old core keeps
  answering and the test fails.
- `hc --version` prints `hc <version>`; `hello.version` is the bare version.

## sh1ft's core

- Session `sh1ft`, socket `~/Library/Application Support/sh1ft/run/hc.sock`. When that path plus
  the holder suffix (`.holder.` + 8 + `.sock`) passes 103 bytes, the socket goes to
  `<per-user temp>/sh1ft-<uid>/hc.sock`, the per-user temp folder from
  `confstr(_CS_DARWIN_USER_TEMP_DIR)` (`/var/folders/.../T`), never the shared `/tmp`.
- The socket folder is created with mode 0700 and refused unless it is a real folder owned by
  the user with no group or world access (a symlink is refused).
- The core is started with the user's login environment (`$SHELL -l -c '/usr/bin/env -0'`, 5 s
  timeout, the app's own environment as fallback), so shells get the user's `PATH` even when
  sh1ft is launched from the Finder.
- Every shell the core starts gets `TERM_PROGRAM=ghostty` and `TERM_PROGRAM_VERSION` set to
  its libghostty-vt version (`child_env` in `api/run.rs`), whatever the client asks for unless it
  overrides them. sh1ft keeps that identity on purpose: tools turn on their Ghostty features
  (kitty keyboard, graphics) from it, and asking every library to learn `sh1ft` is not an
  option. The cost: a profile that keys on Ghostty also runs inside sh1ft, such as
  `[[ "$TERM_PROGRAM" == "ghostty" ]] && exec tmux new-session`. Such a profile tells sh1ft apart
  with `SH1FT_TERMINAL=1`, which sh1ft sets on every shell it opens:
  `[[ -z "$SH1FT_TERMINAL" ]]`.
- Every shell sh1ft opens (new task, split, `+ Add`) also gets the local API's variables
  (`api::shell_env`): `SH1FT_SOCKET` (`<run folder>/api.sock`), `SH1FT_TOKEN` (32 random bytes
  in hex, its own) and `PATH=<run folder>/bin:<login PATH>`. At launch sh1ft links
  `<run folder>/bin/sh1ft` to `Contents/Helpers/bin/sh1ft-cli`, or to `sh1ft-cli` beside the
  executable in a dev build (left dangling while that binary is not built). A login shell's
  `path_helper` moves the system folders ahead of `<run folder>/bin`; `sh1ft` is still found,
  no system folder has one. Terminals sh1ft did not start (adopted) get no token.
- The tokens (`api::tokens`) map token to terminal in `<run folder>/api-tokens.json`, 0600,
  written through a temporary file and a rename. Once known, a token's entry also holds its
  repository (`{"terminal": ..., "repo": <canonical git-common-dir>}`; a bare terminal string
  until then), saved the same way and dropped with the token. A token is issued before `terminal.run`, bound
  to the address it returns, dropped if it fails. A pane that goes drops its terminal's tokens;
  a clean quit clears them all after the stop, before `clean-quit`. After a crash the file
  keeps the tokens of the terminals the core still runs (reattached shells still hold theirs);
  the others go at launch, so a new core reusing an address never inherits an old token.
- The local API's server (`api::server`) starts once the core runs, on `<run folder>/api.sock`:
  bound under a temporary name, set 0600, then renamed over the path. A stale socket there is
  replaced; a link, any other file, or a socket another process still answers on is refused (no
  server, the panes' `sh1ft` cannot connect). One request line per connection, 64 KiB at most,
  10 s to send it. Checked in order: the `version` (`version_mismatch`), the shape
  (`bad_request`), the token bound to a terminal, and that terminal in the core's live list
  (`terminal.list`, asked by the window on its current connection): else `unauthorized`. The
  word `owner` is just an unknown token: the owner's identity exists only in-process. At most
  64 connections are served at once; the next waits in the socket's backlog for a slot.
- A call naming a folder (`diff.show`, `diff.get`, `mr.open`; the command sends its own working
  folder, absolute) acts only on that folder's repository when it is the one bound to the
  token (`api::handlers::task_for`), else `outside_task`; any worktree of it is the same
  repository. The handler acts through the token the request presented (`Caller::Terminal`
  carries it), never a lookup by address: a token from an old core may still name an
  address a new core gave again. The binding is the repository of the terminal's spawn folder (`TerminalInfo.cwd`
  from `terminal.list`, asked by the window; never `foreground.cwd`, which is the command
  itself when it runs; read with `sh1ft_git::common_dir`, so a detached HEAD there still
  binds), else, when git says that folder is in no repository (a shell opened in `$HOME`),
  the repository of the first request that names one. When the spawn folder cannot be told
  (the window cannot say within 5 s, the folder is gone or renamed, git refuses it), the
  request is refused, `internal` "this pane's repository could not be resolved: try again",
  and binds nothing. Outside a repository: `not_in_repo`; on a detached HEAD: `detached_head`. A call that runs
  git answers `internal` "git did not answer in 30 seconds" past that deadline; the git process
  already started still runs to its end on the blocking pool. `mr.open` has 120 s (its push runs
  pre-push hooks), one at a time per work tree (`busy`); see [forge.md](../forge.md).
- The `child.*` calls (`run`, `ls`, `read`, `wait`, `send`, `interrupt`, `stop`) are a pane's
  only (the owner gets `bad_request`); the handler passes them to the window
  (`window::children`), which holds the panes and the core client. Every call but `run` and
  `ls` names a child by address, else by the name of one of the caller's descendants
  (`Workspace::resolve_child`), and acts only on what that resolves to when it descends from
  the caller: anything else, unknown included, is `not_a_child` and nothing reaches the core.
  `child.run` needs a program and an absolute folder; the child gets a pane's environment and
  its own token, sh1ft's label, `parent` = the caller, and with `pane` a split waits for it
  beside the caller (or its nearest ancestor a task holds) without selecting that task. The
  record the run returns is applied as its `created` event at once (unless the window already
  has it, or saw the core remove it: the workspace remembers the last 256 removed addresses,
  never reused within one core lifetime, forgotten at each new connection; nor when a snapshot
  came since the run started, the core's truth then, or the window has reconnected), so a call naming the child right after the answer finds it. With
  `pane`, a child whose `created` came first opens beside the caller at once. A run whose wait fails
  still answers with the child, `wait` null: the caller can `child.wait` it again.
  A pane and its children (theirs included) are one family with one repository, kept in a
  family record keyed by the root's token (`api::tokens`, persisted with the tokens); each
  child's token names it, every read and bind of a member goes to it, and the first repository
  any member binds is the family's. The record outlives the root pane (its token is then no
  credential) while a member lives, so an `outlive` child keeps its access, and goes with the
  last member. So a child's `cwd` never chooses the repository its calls act on. A
  run in a family not bound yet binds it first to the caller's spawn folder's repository, or
  when that is in no repository the run `cwd`'s, as the caller's own first request would;
  neither in one leaves it unbound until a member's first request. A member whose family
  record is missing (a damaged file) is refused (`unauthorized`), never bound alone. A run whose caller's folder
  is unknown (the window or git cannot say within 5 s, looked up before the run's own
  deadline) is refused, `internal`. "In no repository" is only git's own answer for an existing
  folder (`sh1ft_git::common_dir`); a missing folder or any other git refusal is unknown.
  `wait` (and `run` with `wait`) asks `terminal.wait` with a 170 s check-in (`working: true`
  then), within 180 s; the rest within 10 s, else `internal`. A finished child is still read
  and waited on (at once); `send` and `interrupt` refuse it (`bad_request`), `stop` succeeds
  without the core. A core refusal is `bad_request` with its message, a lost core `internal`.
- The `sh1ft` command (crate `sh1ft-cli`): `sh1ft hello`, `sh1ft diff` (`diff.show`),
  `sh1ft diff --print` (`diff.get`, prints the unified diff), `sh1ft mr open [--title T]
  [--description D] [--draft]` (prints the URL, then the project it is on), and the child
  commands: `sh1ft run [--name N] [--pane] [--rm] [--outlive] [--cwd DIR] [--wait] -- <argv>`
  (`child.run`, `--cwd` resolved against the current folder; prints `address  name`, or with
  `--wait` the child's output), `sh1ft ls` (`child.ls`, one `address  name  agent|command
  state  exit` line per child, `-` for none), `sh1ft read <child> [--lines N]` (200 by
  default), `sh1ft wait <child>`, `sh1ft send <child> <text>`, `sh1ft interrupt <child>` and
  `sh1ft stop <child>`, where `<child>` is an address or a name; `--` ends the options, a
  child's text is printed without control characters, and a wait that checks in with the child
  still working exits 1 with `sh1ft: <child> is still working`. `--json` prints
  the raw result instead of plain text, never colored. Exit codes: 0 success, 1 refused or
  failed (`sh1ft: <message> (<code>)` on stderr), 2 usage, 3 no `SH1FT_SOCKET` or
  `SH1FT_TOKEN` (`sh1ft: run this inside a sh1ft pane`). A wait (`sh1ft wait`,
  `sh1ft run --wait`) that sees the child's program end prints its screen and exits with the
  child's code instead (non-zero clamped to 1-255, 1 without a code, as after a signal); a child
  that stopped working without ending exits 0; with `--json` it always exits 0.
- `sh1ft browser <command>` (`browser`, with `command`, `intent` and `timeout_ms`) drives the
  pane's task's browser; `sh1ft browser help`
  prints the commands without the app. Every command takes `--intent`, `--timeout` (milliseconds,
  10000 by default, `open` and `goto` add 30 s) and `--json`. It prints `Page: <url> - <title>`,
  then `File: <path>` when it wrote a file. Exit 1 carries the reason, for example
  `owner_has_control` or `browser_closed` ([browser](../browser.md)).
- A test that is killed (a hung mutation run) skips its `Drop` and leaves its isolated core
  running under `/tmp/hc*`: stop it with that folder's `HC_SOCKET`, `HC_SESSION` (the name under
  `state/herdr-core/`) and `XDG_STATE_HOME`, then `herdr-core server stop`.

## Quitting

Decision [0005](../../architecture/decisions/0005-quitting-stops-the-terminals.md).

- Before stopping, the quit waits for the local API's work in flight (`api_work_settled`):
  requests read and not yet answered, 10 s at most; while a merge request is at work (counted by
  the handler until its blocking job ends, the owner's own `m` included, served socket or not)
  up to `MR_DEADLINE`, 120 s. The first time the wait sees a merge request at work, the
  window's notice says "Waiting for the merge request push to finish…".
- The quit asks first while an agent works or a diff pane holds unsent review comments, one
  question for both ("1 agent is still working and 2 unsent comments will be discarded. Quit
  anyway?").
- A quit (`Quit` or closing the window) runs `core::stop_everything`: `terminal.list` with
  `all`, then for each terminal `terminal.kill` (unless finished) and `terminal.rm`, then
  `server.stop`, then it waits for the core to hang up. `server.stop` alone would park kept
  terminals (sh1ft's shells are `keep: true`) and the next start would give them new shells.
- A terminal the window already removed answers `not_found`: that counts as stopped.
- Once the stop has begun the window starts no terminal (new task, split, `+ Add`): one
  created after `terminal.list` would be parked by `server.stop` and come back at the next start.
- After a clean stop, sh1ft writes `clean-quit` in the run folder (`core::run_dir`, the socket's
  folder). The next launch takes it (`core::take_clean_quit`) and drops the terminals saved in
  `ui.json`, so a new core reusing an address (`t1`) is never mistaken for an old one.
- Stopping is bounded by `STOP_TIMEOUT` (10 s): a core that fails or hangs gets no marker, and
  the next launch reattaches what still runs, as after a crash.
- Checked against isolated cores in `crates/sh1ft/tests/core.rs` and `tests/window.rs`. Not
  yet checked by hand in the bundled app: quit then relaunch, and `kill -9` then relaunch.

## Not checked yet

- The platform default state directory on macOS when `XDG_STATE_HOME` is unset (`platform::data_dirs`).
- What the launchd job does when the binary lives inside a signed, notarized app bundle.
- Behavior across logout (`keeps_running_after_logout` is `null` in `server.status`).
