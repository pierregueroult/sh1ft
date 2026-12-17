# Agents know they run in sh1ft

Date: 2026-12-17 - Status: approved by the owner on 2026-12-17

Part of the [agent harness vision](2026-12-16-agent-harness-vision-design.md), which said agents
would learn the `sh1ft` command "from a skill". This design replaces that line.

## Intent

An agent started in a sh1ft pane has `sh1ft` on its `PATH` but no idea it exists. The owner wants
every agent in sh1ft to use the app the way it is meant to be used, without being told each time:

1. When its work is done and committed, it opens its diff beside its pane (`sh1ft diff`).
2. When it opens a merge request, it goes through sh1ft (`sh1ft mr open`), not `glab` or `gh`.
3. It starts its children as sub-agents that sh1ft shows under it.
4. It runs a dev server in a terminal beside its own.

Points 3 and 4 need a command that does not exist yet, `sh1ft run`, designed in parallel by
another lot (sub-agents in the sidebar). The two lots ship as **two separate merge requests**
(owner's choice, 2026-12-17): this one delivers the mechanism and the text for points 1 and 2;
the other adds the paragraph on `sh1ft run` to the same text once its syntax is approved.

## Goals

- Every Claude Code and Codex session started in a sh1ft pane gets a short sh1ft context, whether
  it was started from the palette, typed by hand, resumed, cleared or compacted.
- The context ships inside the app and changes with it: updating sh1ft updates what agents read,
  with no change to the user's files.
- Outside sh1ft, nothing changes: no output, no error, no delay worth noticing.

## Non-goals

- Mistral Vibe in this lot (see Constraints).
- Teaching agents `sh1ft run`: the other lot's merge request does it.
- The MCP layer of the vision's workstream 4.

## Anti-goals

- Touching anything the user wrote in an agent's config: other hooks, other keys, their order.
- A file sh1ft cannot parse gets overwritten: sh1ft refuses and says so instead.
- Writing into an agent's config without the owner's explicit action.
- Context that outlives sh1ft: an uninstall (or the "Remove" action) leaves no trace, and a hook
  left behind after sh1ft is deleted stays silent.

## Constraints

- One `.dmg`, nothing else to install ([0003](../../architecture/decisions/0003-single-dmg-distribution.md)):
  the hook's command is the `sh1ft` binary already linked in `<run folder>/bin`, nothing new on
  disk besides the config entry.
- The user's login profile may put its own folders ahead of `<run folder>/bin` in `PATH`
  (observed: `~/.local/bin`, where `claude` and `codex` live), so sh1ft cannot shadow an agent's
  binary. That is why this design uses hooks, not wrappers.
- Facts from the agents' docs (read 2026-12-17):
  - Claude Code: `SessionStart` hook in `~/.claude/settings.json`, matchers `startup`, `resume`,
    `clear`, `compact`, `fork`; plain stdout goes into the context; 10,000 characters at most;
    run through `sh -c` with the session's environment. https://code.claude.com/docs/en/hooks
  - Codex: `SessionStart` hook in `$CODEX_HOME/hooks.json` (default `~/.codex`), same matchers,
    plain stdout added as developer context, default limit about 2,500 tokens. Hooks are on by
    default (`[features] hooks = false` turns them off; the settings row does not read it yet). A hook outside
    managed config runs only once the user trusts it in `/hooks`; trust is tied to the hook's
    hash, so a changed command must be trusted again. https://developers.openai.com/codex/hooks
  - Mistral Vibe: `session_start` hook in `~/.vibe/hooks.toml`, stdout must be JSON
    (`hook_specific_output.additional_context`), no example for that event in the docs, and
    `vibe` is not installed here to test. Left to a later lot.
- Herdr's integration is the precedent ([agents](../../integrations/agents.md#how-herdr-does-it)):
  one `SessionStart` entry in the user's `~/.claude/settings.json` beside the user's own, inert
  unless `HERDR_ENV=1`.

## Approaches

1. **Flag added when sh1ft launches the agent** (`--append-system-prompt-file` for Claude Code,
   `-c developer_instructions` for Codex). Simple, but an agent typed by hand gets nothing, and
   Codex's `-c` is deprecated.
2. **Wrappers `claude` and `codex` in `<run folder>/bin`** that add the flag. Covers hand-typed
   agents only if `<run folder>/bin` comes first in `PATH`, which the owner's own profile breaks.
   Making it work needs a shell integration (`ZDOTDIR` and its bash and fish variants).
3. **A managed `SessionStart` hook in each agent's user config, as Herdr does (chosen by the
   owner, 2026-12-17).** Covers every launch, survives compaction, independent of `PATH` order.
   Costs one entry written into the user's agent config, and one trust step in Codex.

A skill was ruled out: it loads only on demand, so nothing guarantees the agent opens its diff
at the end. The MCP server of workstream 4 needs the same config entry for much more work.

## Design

### `sh1ft context`

A new subcommand of `sh1ft-cli`: `sh1ft context [--agent claude|codex]`.

- Prints the context text on stdout and exits 0. The text is a Markdown file embedded in the
  binary at build time: `crates/sh1ft-cli/src/context.md` (`include_str!`). This file is the
  one the other lot extends with `sh1ft run`.
- Prints nothing and exits 0 when the pane cannot reach sh1ft: `SH1FT_SOCKET` or `SH1FT_TOKEN`
  missing (an adopted terminal has no token, so the commands the text names would fail there).
  It makes no API call: a hook must not wait on the socket.
- Does not read stdin (both agents send the hook's JSON there; ignoring it is allowed).
- `--agent` is accepted now and changes nothing for Claude Code and Codex. It is the hook for
  Vibe's JSON output later, so the registered command never has to change (Codex trust).
- Listed in `sh1ft help`.

### The text

English, short (under 2,000 characters, well inside Codex's limit), imperative. It says:

- You run inside a sh1ft pane; the `sh1ft` command talks to the app; `sh1ft help` lists it.
- When your work is done and committed, run `sh1ft diff` so the owner reviews it beside you.
  Their comments come back to you as a pasted message: address them, commit, run it again.
- To open a merge request, commit your work, then run `sh1ft mr open` (with `--title`,
  `--description`, `--draft` as needed). Do not use `glab` or `gh` for it. It never pushes the
  default branch and refuses uncommitted changes.
- Merging stays the owner's act.

The exact wording is the builder's, within those points and the vision's anti-goals.

### The hook entries

The registered command is fixed, the same in every version, and carries a marker so sh1ft can
find its own entry among the user's:

```sh
[ -z "$SH1FT_TERMINAL" ] || ! command -v sh1ft >/dev/null 2>&1 || sh1ft context --agent claude # managed by sh1ft
```

It exits 0 with no output outside sh1ft and when `sh1ft` is gone (app deleted, `PATH` without
it). Codex gets the same line with `--agent codex`.

- Claude Code: one group in `hooks.SessionStart` of `~/.claude/settings.json`, matcher
  `^(startup|resume|clear|compact)$`, one `command` handler, `timeout` 10.
- Codex: one group in `hooks.SessionStart` of `$CODEX_HOME/hooks.json` (`~/.codex` when unset),
  same matcher and handler. The file is created if missing.

`fork` is left out: a forked conversation already carries the context.

### Installing and removing

- Nothing is written until the owner asks. The settings page, which already has one row per
  agent, gets on each installed agent's row a line "sh1ft context: not set up" with a "Set up"
  button, or "set up" with "Remove". Codex's row adds: "Approve it once in Codex with `/hooks`."
- Set up: read the file; if it does not parse as a JSON object, refuse with the path and the
  parse error. Otherwise add the group if no handler's command contains `# managed by sh1ft`,
  and write through a temporary file in the same folder and a rename, keeping the file's mode.
  Every other key, hook and their order stay as they were.
- Remove: drop each handler whose command contains the marker, then each group left empty. An
  empty `SessionStart` array or `hooks` object is left as is: sh1ft does not track whether it
  was there before.
- State shown on the row comes from reading the file when the page opens, never from memory.
- Where the code lives: the file editing in `crates/sh1ft-agents` (a new module beside
  `detect` and `state`, pure functions over a `serde_json::Value` plus a small write helper),
  the buttons in `crates/sh1ft/src/settings.rs`.

### Documentation

- `docs/integrations/agents.md`: a section "Agents know they run in sh1ft": the hook per agent,
  the command, the trust step in Codex, how to remove it, and the facts with their sources.
- Decision `0006` in `docs/architecture/decisions/`: sh1ft writes one managed entry into an
  agent's user config, on the owner's action only.
- The vision spec's "agents learn it from a skill" line points to this design.

## Verification

- Unit tests: `sh1ft context` with and without the variables; set up and remove on fixtures
  (no file, empty object, the owner's real shape with Herdr's entry and other hooks beside it,
  a file that does not parse, set up twice, remove when absent); the user's keys and order
  unchanged byte for byte outside the added group where the serializer allows it.
- End to end on this machine with throwaway homes (`HOME` or `CODEX_HOME` pointed at a temporary
  folder, never the owner's real config): set up from the settings page, start `claude` in a
  sh1ft pane, ask it what sh1ft tells it to do when done, check it names `sh1ft diff`; the same
  `claude` in a plain terminal gets nothing. Codex the same, after approving the hook in `/hooks`.
- `cargo test --workspace`, clippy with `-D warnings`, fmt check.

## Left to the builder

- The text's exact wording, within the points above.
- The user's key order: `serde_json`'s `preserve_order` feature is already on in the app's
  build (gpui turns it on), so declaring it on `sh1ft-agents`' own `serde_json` adds no
  package and changes nothing in the app; it makes the crate's tests see the same order.
- The exact settings row layout, following the existing rows.

## Calls made while writing (open to the owner's correction)

- **Explicit set up, not automatic.** Writing into another tool's config is visible to the
  owner; the vision's anti-goals ask before anything of that kind.
- **Vibe left out.** Its output format for `session_start` is not documented by example and it
  cannot be tested here.
- **No script file**, unlike Herdr: the logic lives in the `sh1ft` binary, so the registered line
  never changes and Codex's trust is asked once.
- **The text lives in the CLI crate**, embedded: one source for the hook and for anyone who runs
  `sh1ft context` by hand.
