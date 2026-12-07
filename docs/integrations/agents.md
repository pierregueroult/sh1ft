# Agent status (OSC 7501)

herdr-core shows a terminal's status only from what its program reports through OSC 7501, the
Program Status Protocol: `ESC ] 7501 ; state=<word>[:kind=..][:app=..][:title=..][:msg=..] ESC \`,
parsed from the terminal stream (`repos/herdr-core/crates/herdr-core/src/status.rs`). States:
`idle`, `working`, `done`, `blocked` (`kind` permission, question or auth), `error`. The core
counts a `turn` each time the root record leaves `working`. No status API exists: only the
program's output counts.

## Agents

| Agent | Native OSC 7501 | Hooks | Checked |
| --- | --- | --- | --- |
| Claude Code | **Yes**: 2.1.337 reports `working` then `done`, `app=claude-code` | `settings.json` hooks | 2026-12-07, in an isolated core |
| Codex | Reportedly since `rust-v0.163.0` | `~/.codex/hooks.json` or `[hooks]` in `config.toml` | Secondary source only, to confirm |
| Mistral Vibe | Not known | `~/.vibe/hooks.toml` | Docs only, not installed here |

Sources: Claude Code observed directly; Codex from
https://dev.to/roidayan/osc-7501-your-coding-agent-can-now-tell-your-terminal-it-needs-you-29a;
hooks from https://developers.openai.com/codex/hooks and https://docs.mistral.ai/vibe/code/cli/hooks.

## Hooks cannot write to /dev/tty

A test hook registered for Claude Code (`UserPromptSubmit`, `Stop`, loaded with
`claude --settings <file>` so the user's config stayed untouched) ran on each event but could not
open `/dev/tty`: hooks run without a controlling terminal. A hook that reports status must write
to the agent process's own tty device (for example from `ps -o tty= -p $PPID`), which still has to
be proven per agent.

## How Herdr does it

Herdr (the app, not herdr-core) installs one managed script per agent, for example
`~/.claude/herdr/herdr-agent-state.sh` ("managed by herdr", integration id and version in the
header), registered in the agent's hook config. The script exits unless `HERDR_ENV=1` and reports
to Herdr's own socket with `HERDR_PANE_ID`. It is inert in sh1ft terminals, and sh1ft must never
edit it.
