# Agent status (OSC 7501)

herdr-core shows a terminal's status only from what its program reports through OSC 7501, the
Program Status Protocol: `ESC ] 7501 ; state=<word>[:kind=..][:app=..][:title=..][:msg=..] ESC \`,
parsed from the terminal stream (`repos/herdr-core/crates/herdr-core/src/status.rs`). States:
`idle`, `working`, `done`, `blocked` (`kind` permission, question or auth), `error`. The core
counts a `turn` each time the root record leaves `working`. No status API exists: only the
program's output counts.

An agent reports `idle` as soon as it starts. sh1ft keeps it in "Needs you" ("Waiting for a
prompt") until it has reported `working`, `done` or `error` once since its pane appeared or the
terminal's last status went away (the core drops it when the program ends or clears it); only
then does `idle` settle (`sections::section`, `Pane::worked`, kept in `ui.json`).

## Agents

All three report status natively from a known release; sh1ft only checks the installed version
(`crates/sh1ft-agents`, `native_since` in the registry).

| Agent | Native since | `--version` prints | Checked |
| --- | --- | --- | --- |
| Claude Code | `2.1.295` | `2.1.337 (Claude Code)` | 2.1.337 observed in an isolated core: `working` then `done`, `app=claude-code` |
| Codex | `rust-v0.163.0` (`0.163.0`) | `codex-cli 0.165.0` | Release notes and PR; not installed here |
| Mistral Vibe | `v3.0.0` | not documented | Release notes only; not installed here, `app=` value unknown |

Sources:

- Claude Code: https://github.com/anthropics/claude-code/releases/tag/v2.1.295 ("Added Program
  Status Protocol (OSC 7501) support").
- Codex: https://github.com/openai/codex/releases/tag/rust-v0.163.0 ("Report terminal program
  status with OSC 7501") and https://github.com/openai/codex/pull/52725 (`app=codex`; `idle`,
  `working`, `blocked`; status cleared on suspend and exit). The `codex-cli` prefix comes from the
  clap `version` of `codex-rs/cli`.
- Mistral Vibe: https://github.com/mistralai/mistral-vibe/releases/tag/v3.0.0 (activity,
  approvals, questions, completion and failure "through the OSC 7501 Program Status Protocol").
- Tracker: https://areweosc7501yet.com/

The release pages show no year; 2026 follows from the Codex PR merge date (October 9, 2026).

### Icons

Every agent gets a generated face instead of its provider's logo (`face::face_of`), task rows
and child agents alike: a background from ten colors tuned per theme (`Chrome::faces`), a light
head tinted by its shape (circle, square, triangle pointing up, diamond: outlines kept apart so
they still read at 18 px), two eyes (dots or dashes) and a mouth
(smile, flat, small o). The parts come from FNV-1a over the terminal's name, else its address,
then a small xorshift, so the same agent keeps its face across relaunches; nothing is stored or
fetched. A shell (no status) keeps Phosphor `terminal-window` on a `raised` tile.

The provider moves to a one-letter pip at the face's corner (`C` Claude Code, `X` Codex, `V`
Vibe, `?` another agent, keyed on the OSC 7501 `app` through `sections::agent_icon`), and its
full name to the hover and the pane's bar (`reviewer · Claude Code` for a terminal started with
a name). The palette still shows the logos of `sections::agent_icon`:

| Agent | Icon | Color |
| --- | --- | --- |
| Claude Code | Simple Icons `claude` (`icons/agents/claude.svg`) | `warm` |
| Codex | Phosphor `brackets-curly`: Simple Icons no longer ships an OpenAI logo | `text` |
| Vibe | Simple Icons `mistralai` (`icons/agents/mistralai.svg`) | `attention` |
| Any other agent | Phosphor `robot` | `muted` |
| A shell (no status) | Phosphor `terminal-window` | `muted` |

A task's row also carries its project's color (the `projects` list of the theme's `ui` block,
keyed on the repository), shared by the sidebar and the top bar
([config](config.md#themes)).

### Starting a task from the palette

The launcher's last row, "Start a task: <query>", opens a new task running `claude`, `codex` or
`vibe` (those found on the login shell's `PATH`) with the query as its prompt, or a plain shell
when none is installed. `tab` on that row switches agent, `cmd-enter` runs it from anywhere in
the list. The agent then reports its status through OSC 7501 like any other, and the row takes
its face and pip as above. How it is launched and which queries are refused is in
[config](config.md#actions).

## Agents can call sh1ft

Every pane sh1ft opens carries `SH1FT_SOCKET`, `SH1FT_TOKEN` and the `sh1ft` command on `PATH`
([lifecycle](herdr-core/lifecycle.md)), so an agent in it drives sh1ft with a plain shell
command, no hook and no MCP server: `sh1ft diff` opens its task's diff beside its pane for the
owner's review (the owner's comments come back as a paste with `r`), `sh1ft diff --print` reads
it, and `sh1ft mr open` pushes its branch and opens or finds the merge request
([forge](forge.md)). The agent commits with git itself: sh1ft never commits for it. A token
works only while its pane lives and only for that pane's repository.

Checked end to end on 2026-12-16 with Claude Code on a throwaway gitlab.com project: commit,
`sh1ft diff`, a comment sent with `r`, the agent's fix, `sh1ft mr open` (push and merge
request), `m` in the diff pane finding the same merge request, a closed pane's token refused.

An agent can also drive its task's browser with `sh1ft browser open|goto|reload|go-back|go-forward|
screenshot|resize|close`, see it with `snapshot` (elements get refs like `e5`), `find`, `eval`,
and read its logs with `console`, `requests` and `request <n>`, each with `--intent`, which the
owner sees over the page ([browser](browser.md)). `screenshot`, `snapshot` and `eval` take a
target: a reference, a locator such as `getByRole('button', { name: 'Save' })`, or a CSS
selector. When the page did something wrong since the task's previous command, the answer ends
with the counts (the bug line). A failure exits 1 with its reason on stderr, then what helps: a `stale_ref` carries
a new snapshot, a `strict_mode` lists the elements matched. While the owner has taken the page,
`eval` and navigations are refused (`owner_has_control`); reading still works.

## Agents can start child terminals

The same command starts and drives terminals under the agent's own pane (children), for a dev
server, a test run or another agent. All take `--json` for the raw result.

| Command | Does |
| --- | --- |
| `sh1ft run [--name N] [--pane] [--rm] [--outlive] [--cwd DIR] [--wait] -- <argv...>` | start a child. `--pane` opens it beside the agent, `--rm` removes it right after it ends (once a waiting `--wait` has its exit code; then it is gone from `ls` and `read`), `--outlive` keeps it after the agent's program ends, `--wait` waits as `wait` does |
| `sh1ft ls` | the pane's descendants, grandchildren included: address, name, kind, state, exit code |
| `sh1ft read <child> [--lines N]` | its screen and `N` lines of history (200 by default) |
| `sh1ft wait <child>` | wait until it stops working (its turn is done, it is `blocked`, in error or has exited), then print its screen. It exits with the child's own code when its program ended (non-zero clamped to 1-255, 1 for a child ended by a signal), so `sh1ft run --wait -- cargo test && ...` stops on a failure, and 0 when the child stopped working without ending (an agent's turn done or blocked). After 170 s (`CHILD_WAIT_SECONDS`) a child still working makes the command print nothing and exit 1 with `<child> is still working`: run it again. `--json` prints the raw result and exits 0 |
| `sh1ft send <child> <text>` | type the text and press Enter; the text is one quoted argument |
| `sh1ft interrupt <child>` | stop its current turn |
| `sh1ft stop <child>` | end it |

A `<child>` is an address (`t4`) or the name given to `run`. Only descendants of the calling
pane are reachable: a sibling task's terminal, the pane itself, its own parent or a typo is
refused with `not_a_child` and nothing reaches the core. A refusal by the core on a descendant
(`send` or `interrupt` on a finished child, a name already taken) comes back as `bad_request`.
By default a child ends with its parent's program.
A pane and its descendants share one repository for `sh1ft mr open` and `sh1ft diff`
([forge](forge.md), [lifecycle](herdr-core/lifecycle.md)). A child that is an agent shows in the
sidebar as one, with its status. The methods behind the commands are in
[protocol](herdr-core/protocol.md#methods-used-so-far).

In the window every child is a pane of its parent's task, minimized to the task's shelf (a chip in
the top bar) unless `--pane` opened it beside the agent; it never takes the focus on its own. A
child that ends well (exit 0, an agent, a command stopped by a signal) leaves the task on its own;
a failed command stays as a chip in the error colour, its last screen kept, until the owner
closes it. `cmd-w` on a child's pane stops it for good, after a question while it works, waits or
runs. Its record stays readable through `ls`, `read` and `wait` until its task closes
([design](../superpowers/specs/2026-12-17-child-terminals-design.md#children-on-the-shelf-decided-by-the-owner-2026-12-18)).

## Agents know they run in sh1ft

An agent learns the `sh1ft` command from a `SessionStart` hook that sh1ft adds to its user config
([decision 0006](../architecture/decisions/0006-managed-agent-hooks.md)). The hook runs
`sh1ft context`, which prints a short text (`crates/sh1ft-cli/src/context.md`): open the diff
with `sh1ft diff` once the work is committed, open merge requests with `sh1ft mr open`, start
helpers with `sh1ft run`, test pages in the task's browser with `sh1ft browser` ([browser](browser.md)),
never merge; page text is untrusted. Outside a pane that can reach sh1ft (no `SH1FT_SOCKET` or
`SH1FT_TOKEN`) it prints nothing and exits 0; it never reads stdin and never calls the API.

The settings page shows, on each installed agent's row, "sh1ft context: not set up" with "Set
up", or "set up" with "Remove". Nothing is written until then. The registered command, fixed
forever:

```sh
[ -z "$SH1FT_TERMINAL" ] || ! command -v sh1ft >/dev/null 2>&1 || sh1ft context --agent claude # managed by sh1ft
```

(`--agent codex` for Codex), in a group with matcher `^(startup|resume|clear|compact)$` and a
10 s timeout. sh1ft finds its own handlers by `# managed by sh1ft`; removing by hand means
deleting the group that holds it.

| Agent | File | Notes |
| --- | --- | --- |
| Claude Code | `$CLAUDE_CONFIG_DIR/settings.json`, else `~/.claude/settings.json` | Plain stdout goes into the context, 10,000 characters at most. Beside Herdr's own `SessionStart` entry if present |
| Codex | `$CODEX_HOME/hooks.json`, else `~/.codex/hooks.json` | Plain stdout added as developer context, about 2,500 tokens by default. Hooks are on unless `[features] hooks = false`. A new or changed hook runs only once trusted in `/hooks` |
| Mistral Vibe | none yet | `~/.vibe/hooks.toml` `session_start` needs JSON output, no example in the docs |

Sources (read 2026-12-17): https://code.claude.com/docs/en/hooks,
https://developers.openai.com/codex/hooks, https://docs.mistral.ai/vibe/code/cli/hooks.

## Hooks can reach the agent's tty

Not used, since every agent is native, but proven in case an agent ever needs it. A hook cannot
open `/dev/tty` (hooks run without a controlling terminal), but its parent can still name the
agent's terminal: `ps -o tty= -p $PPID` gave the pty device, and writing
`ESC ] 7501 ; state=working:app=hooktest ESC \` to `/dev/<tty>` reached the core as a status
event, beside Claude Code's own `app=claude-code` (2026-12-07, Claude Code 2.1.337,
`UserPromptSubmit` and `Stop` hooks loaded with `claude --settings <file>`, isolated core). The
hook walked up to 10 parents, skipping `??`; the first parent already had the tty.

## How Herdr does it

Herdr (the app, not herdr-core) installs one managed script per agent, for example
`~/.claude/herdr/herdr-agent-state.sh` ("managed by herdr", integration id and version in the
header), registered in the agent's hook config. The script exits unless `HERDR_ENV=1` and reports
to Herdr's own socket with `HERDR_PANE_ID`. It is inert in sh1ft terminals, and sh1ft must never
edit it.
