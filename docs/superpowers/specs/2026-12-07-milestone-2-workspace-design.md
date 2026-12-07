# Milestone 2 - a usable terminal workspace

Date: 2026-12-07 - Status: approved by the owner on 2026-12-07

## Intent

Milestone 1 proved `herdr-core -> libghostty-vt -> GPUI` with throwaway spikes
([01](../../spikes/01-headless-attach.md), [02](../../spikes/02-gpui-terminal.md)). Milestone 2 turns
that into the first real sh1ft: an app the owner can use every day instead of their current
terminal, built on the code structure the context engine will plug into next. The context engine
is the product's differentiator; this milestone exists so it has live terminals, live agent status
and a clean protocol client to build on.

## Goals

1. `sh1ft.app` starts its own bundled, isolated herdr-core. The user installs nothing else.
2. A vertical tab list shows every terminal of sh1ft's core with live agent status.
3. Create, close and switch terminals from the keyboard.
4. A real terminal view: redraws only dirty rows, keys through libghostty-vt's key encoder,
   correct wide characters, scrollback, mouse selection and copy.
5. Quit and reopen the app: every terminal is still there, screens and scrollback intact.
6. An Integrations settings page, as in Herdr: compatible agents (Claude Code, Codex, Mistral
   Vibe), whether each is installed, whether sh1ft's status hook is set up, install/remove.
7. One `.app` and one `.dmg` at the end, however many crates the workspace has.

## Non-goals

Splits, multiple workspaces, the AI assistant, the context engine, mentions, command palette,
notifications, other settings, themes, Linux, code signing and notarization, auto-update.

## Anti-goals

- Anything the user must install or configure besides the `.dmg` (agent hooks are offered, never
  required, and only written after the user clicks install).
- Touching the user's own Herdr: its socket, state, config, terminals or hook scripts.
- Changing the environment the user's tools see in sh1ft shells (config dirs, `TERM_PROGRAM`...).
- Building product code on the spikes, or linking the `herdr-core` crate
  ([decision 0002](../../architecture/decisions/0002-client-speaks-the-core-protocol.md)).
- Polling loops or full-screen redraws in the product (the spike shortcuts).
- Guessing agent status from screen text.

## Constraints

- macOS only, Apple Silicon first ([0004](../../architecture/decisions/0004-macos-first.md)).
- Pinned: `gpui` 0.2.2, `libghostty-vt` 0.2.2, herdr-core v0.1.23 (binary built from the tag).
  Each move updates `repos/` in the same change ([AGENTS.md](../../../AGENTS.md)).
- Build toolchain: Zig 0.15 (client), Zig 0.16 (herdr-core), Xcode with the Metal Toolchain
  ([toolchain](../../build/toolchain.md)).
- New third-party crates need a reason in the plan; prefer what `gpui` already pulls in
  (`futures`, `smol`, `anyhow`, `serde`).
- Agent hook mechanisms are checked against each agent's current official docs before coding.

## Approaches considered

| Approach | Trade-off | Verdict |
| --- | --- | --- |
| **A. Several crates: protocol client, terminal, agent integrations, app, packaging** | Decoupled as the brief asks; the context engine reuses the client without GPUI | **Chosen** (owner: "as many crates as you want, as long as there is one .app / .dmg") |
| B. One crate with modules | Fastest now; costly split when the context engine needs the client | Rejected |
| C. Client generated from the OpenRPC schema | In sync, but a generator for about ten methods | Rejected for now |

Agent status: the owner chose to follow Herdr (installed hooks per agent, managed from a settings
page) over leaving status empty or guessing from the screen.

## Design

### Crates

```
crates/
  sh1ft-hc/       herdr-core client: connection, frames, JSON-RPC, streams, events. No UI, no ghostty.
  sh1ft-term/     one terminal: libghostty-vt Terminal, key/mouse/paste encoding, GPUI element.
  sh1ft-agents/   agent integrations: detection, hook install/remove/status. No UI.
  sh1ft/          the app binary: windows, tab list, settings page, core lifecycle, wiring.
xtask/            build the .app and .dmg (cargo xtask bundle | dmg). Not shipped.
spikes/           unchanged, throwaway
```

`sh1ft -> sh1ft-term -> (gpui, libghostty-vt)`, `sh1ft -> sh1ft-hc`, `sh1ft -> sh1ft-agents`.
`sh1ft-term` does not know herdr-core: bytes in, bytes out (keys, terminal replies).

### sh1ft-hc - protocol client

Facts from `repos/herdr-core/schema/README.md`, `schema/hc.openrpc.json`, `src/wire.rs`, `src/api/`.

- One connection per app: hello, framed mode, one reader thread that demultiplexes frames by
  channel. JSON-RPC calls on channel 0 are async (`futures` oneshot per request id).
- Streams: `attach(terminal, cols, rows, history) -> Stream` with an async receiver of output and
  `write`, `write_automatic` (AUTOMATIC_INPUT), `resize`, `focus`, `close`. CREDIT is sent after
  the consumer applied a chunk, so flow control reflects real consumption.
- Events: `events.subscribe` returns its **own channel** carrying JSON lines with credit (not
  channel 0). The client credits it the same way; `missed` brings a fresh snapshot.
- Typed wrappers for: `hello`, `server.status`, `server.restart`, `terminal.run`,
  `terminal.attach`, `terminal.list`, `terminal.kill`, `terminal.rm`, `events.subscribe`.
  `labels` is an object (`{"key": "value"}`), never an array. Unknown fields are ignored.
- Payloads capped at 16 MiB; protocol errors close the connection with a typed error.
- No GPUI dependency; wakeups through `futures` channels, so UI tasks await, never poll.

### Core lifecycle (in `sh1ft`)

- **Layout.** `sh1ft.app/Contents/Helpers/Herdr Core.app/Contents/MacOS/herdr-core`: herdr-core
  turns on its macOS bundle mode (accessory app for holders, responsibility lookup) only under a
  `Herdr Core.app` bundle (`src/platform/macos_bundle.rs`). Privacy prompts for programs run in
  shells will name it. `SH1FT_HC_BIN` overrides the path in development.
- **Isolation.** The core is started with `HC_SESSION=sh1ft` and `HC_SOCKET` under
  `~/Library/Application Support/sh1ft/run/` (short `$TMPDIR` path if the holder socket would pass
  103 bytes). No `XDG_*` override: the core reuses `~/.config/herdr-core/config.toml` if the user
  has one; accepted, since the core would otherwise pass sh1ft paths to every shell.
- **Environment of shells.** The core passes its environment to programs, and `HC_SESSION` is
  forced into every terminal (`src/api/run.rs`). So `hc` run inside a sh1ft shell talks to sh1ft's
  core and its terminals appear as tabs: wanted, agents spawning helpers show up. The app starts
  the core with the user's login environment (resolved once from `$SHELL -l -c env`), not
  launchd's bare one when launched from Finder.
- **Start.** Connect; if no core answers, run `herdr-core server start` (one-shot launchd job,
  survives the app), then connect.
- **Version.** If `hello.version` differs from the bundled binary: call `server.restart` over RPC
  (programs keep running, the next core adopts them), then `herdr-core server start` with the
  bundled binary, then reconnect.
- Updates are never delegated to the core (`hc update` is not used).

### Terminals

- Created with `terminal.run`: the user's login shell (`$SHELL -l`), `cwd` = home or the focused
  terminal's cwd, `keep: true`, env `SH1FT_TERMINAL=1` (lets sh1ft's agent hooks recognize their
  terminals). The terminal identity stays `ghostty`.
- `keep: true` means: after a reboot, logout or `server stop`, the tab comes back with a fresh
  shell under its last screen. A core restart keeps programs running regardless.
- A shell that exits on its own closes its tab (`terminal.rm` once `finished`), like Ghostty.
  Closing the last tab leaves an empty window that offers `cmd-t`.
- Tab order and selection persist in `~/Library/Application Support/sh1ft/ui.json`; the core is
  the source of truth for which terminals exist.

### Tab list

- **Native GPUI views, never a terminal.** The tab list, the settings page and every piece of app
  chrome are GPUI elements. A terminal renders only in the center pane, for shells and agents
  (unlike Herdr, whose sidebar is a TUI).
- Left column, one row per live terminal of sh1ft's core: title (OSC title, else program name,
  else address), status from the root 7501 record (`idle`, `working`, `done`, `blocked`,
  `error`), a needs-you mark on `blocked` (with `kind` permission/question/auth when given).
- Fed by `events.subscribe` (no label filter: the core is sh1ft's own).
- Keyboard: `cmd-t` new, `cmd-w` close (kill then rm), `cmd-1..9` select, `cmd-shift-[` /
  `cmd-shift-]` and `ctrl-tab` / `ctrl-shift-tab` previous and next, `cmd-,` settings.

### sh1ft-term - terminal view

- A `TerminalView` entity owns `Terminal`, `RenderState`, iterators and encoders (all `!Send`, on
  the UI thread). Output arrives through a channel; a GPUI task awaits it, applies all pending
  chunks, then notifies once.
- Rendering: a custom GPUI `Element` laying out a fixed cell grid, caching shaped lines per row,
  reshaping only rows `RenderState` marks dirty. Wide characters take two cells; spacer tails draw
  nothing. Cursor shape from `cursor_visual_style`.
- Keys: GPUI `KeyDownEvent` to libghostty-vt `key::Event`, encoded by `key::Encoder` configured
  with `set_options_from_terminal`; Option composes characters on macOS. `cmd-*` stays with the
  app. IME is a stretch goal.
- Scrollback: attach with `history` = the local scrollback limit (10 000 lines) so reopening
  restores it; wheel and trackpad scroll the viewport, typing snaps back.
- Mouse: selection via libghostty-vt's selection API, `cmd-c` copy, `cmd-v` paste through the
  paste encoder (bracketed when enabled); mouse reporting to programs that request it.
- Terminal replies (`on_pty_write`) go back as AUTOMATIC_INPUT.

### sh1ft-agents - integrations

What decides the design ([agents](../../integrations/agents.md)):

- herdr-core shows only what a program reports through OSC 7501; it never guesses.
- **Claude Code reports natively** (checked with 2.1.337: `working`, then `done`, `app=claude-code`).
  Codex reportedly does since `rust-v0.163.0` (secondary source, to confirm). Mistral Vibe does
  not, but has hooks (`~/.vibe/hooks.toml`).
- **A hook cannot write to `/dev/tty`**: Claude Code ran a test hook, which found no controlling
  terminal. A hook that must report has to write to the agent process's own tty device instead
  (resolved from its parent pid), to be proven per agent before it ships.

So, per compatible agent, `sh1ft-agents` knows:

- **Detection**: binary on the login `PATH`, version (`--version`), config dir.
- **Native support**: the first version that emits OSC 7501, if any. A native agent needs nothing
  installed; an older version shows "update to X for status".
- **Hook fallback** (agents without native support, Mistral Vibe today): a managed script written
  under the agent's config dir (`~/.vibe/sh1ft/sh1ft-agent-state.sh`), headed `# managed by sh1ft`
  with an integration id and version, registered beside existing entries in the agent's hook
  config after a backup. It exits at once unless `SH1FT_TERMINAL=1`, maps the agent's events to
  states (prompt -> `working`, permission -> `blocked:permission`, turn end -> `done`) and writes
  `ESC ] 7501 ; state=<word>[:kind=<k>]:app=<agent> ESC \` to the agent's tty. Remove deletes only
  sh1ft's entries and script. Both idempotent; unrelated config untouched.
- **States shown**: not installed / native (version) / needs update / hook not set up / hook
  installed (version) / hook outdated. Read from disk each time the page opens.

The registry starts with Claude Code (native), Codex (native if confirmed, else hook through its
`hooks.json` / `config.toml` hooks), Mistral Vibe (hook). Hook event names and file formats come
from each agent's current official docs (first plan task).

### Settings page

- `cmd-,` opens a Settings window with one section for now: Integrations.
- One row per compatible agent: name, installed or not (with version), status support (native,
  needs update, hook), one button when a hook applies (Install, Update, Remove) and a line saying
  which file it changes.
- Agents that are not installed are listed, greyed, with their install hint link.

### Packaging (`xtask`)

- `cargo xtask bundle`: builds `sh1ft` (release, Zig 0.15), builds `herdr-core` at the pinned tag
  (`cargo install --git ... --tag v0.1.23 --locked`, Zig 0.16), assembles `target/sh1ft.app` with
  the nested `Herdr Core.app`, `Info.plist` files and an icon placeholder.
- `cargo xtask dmg`: `hdiutil create` from the `.app`. Unsigned for this milestone.
- Zig chosen per step from Homebrew prefixes, with a clear error when missing.

## Acceptance

Checked by the owner on the built `.dmg`, on their machine:

1. Install from the `.dmg` into `/Applications`, launch: a shell opens. No other install.
2. The user's own Herdr keeps working, its hooks untouched, and does not see sh1ft's terminals.
3. Settings > Integrations lists Claude Code (installed, native), Codex and Mistral Vibe (not
   installed, with what each would need). Claude Code in a sh1ft tab shows working, then done or
   blocked, with nothing installed. Herdr's own Claude Code hook is untouched. The Vibe hook
   install/remove path is covered by automated tests on fixture configs, since Vibe is not
   installed on the owner's machine.
4. vim, htop, less, git log with colors, `日本語` text, nvim and git still find their config, a long
   scrollback, select and copy.
5. Quit sh1ft while an agent works; reopen: same tabs, same screens and scrollback, the agent kept
   working.
6. `herdr-core` is never a separate install, Dock icon or login item.

Automated: protocol client tests against a real isolated core (start, run, attach, resize,
reattach, events, restart adoption), key encoding tests, row-cache tests, hook install/remove
tests on fixture config files. Test input goes through the core API, never synthesized OS
keystrokes.

## Left to the builder

Module layout inside each crate, error types, font and colors (Menlo-like default, dark), visuals
of the tab list and settings page, async plumbing details, test harness shape, how `xtask` invokes
tools.

## Calls made without the owner (correct any)

- Login shell `$SHELL -l` for new terminals, like other terminals; `zsh -f` was spike-only.
- `keep: true` on every terminal: tabs survive a reboot as fresh shells under their last screen.
- A shell exiting closes its tab; closing a tab kills its program.
- Scrollback restored on reopen (`history` = 10 000 lines).
- No `XDG_*` isolation: sh1ft's core may read the user's `~/.config/herdr-core/config.toml`.
- `hc` inside sh1ft shells targets sh1ft's core, and every terminal of that core is a tab.
- Nested `Herdr Core.app` helper, named as upstream requires.
- `.dmg` unsigned in this milestone.
- No hook for agents that report natively; hooks only where the agent cannot report itself.
