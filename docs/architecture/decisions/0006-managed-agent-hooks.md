# 0006 - sh1ft writes one managed hook into an agent's config

Date: 2026-12-17 - Status: accepted

## Context

Every pane has the `sh1ft` command on its `PATH`, but an agent started in it does not know the
command exists, so it never opens its diff for review or its merge request through sh1ft. The
agent must learn it at every session start, whoever started it (the palette, a hand-typed
`claude`, a resume), and after a compaction.

Adding a flag when sh1ft launches the agent misses the agents typed by hand. Wrappers named
`claude` and `codex` in `<run folder>/bin` are skipped when the login profile puts its own
folders first (the owner's puts `~/.local/bin` ahead). A skill loads only on demand. Herdr solves
the same problem with one hook entry in the agent's user config, inert outside Herdr.

## Decision

- **One `SessionStart` hook per agent**, in the agent's user config: `settings.json` for Claude
  Code (`CLAUDE_CONFIG_DIR` or `~/.claude`), `hooks.json` for Codex (`CODEX_HOME` or
  `~/.codex`). Its command runs `sh1ft context` inside a sh1ft pane and nothing elsewhere.
- **The command never changes.** The text lives in the `sh1ft` binary and changes with the app.
  Codex asks the owner to trust a hook again whenever its definition changes; a fixed line is
  trusted once.
- **Only on the owner's action.** The settings page sets it up and removes it. Nothing is written
  at launch.
- **The owner's file stays theirs.** sh1ft adds one group, finds it again by the marker
  `# managed by sh1ft`, keeps every other key and their order, and refuses a file it cannot
  parse.

## Consequences

- sh1ft now writes outside its own folders, in files other tools own. Each write reads the file
  just before, writes a temporary file beside it and renames it over; a link is followed.
- The file is rewritten with two-space indentation, and a write by the agent in the same
  milliseconds would be lost. Both are accepted for an action taken on a click.
- Codex needs one approval in `/hooks` after the set up.
- A hook left behind after sh1ft is deleted stays silent: its command checks `SH1FT_TERMINAL` and
  that `sh1ft` exists.
- Mistral Vibe has no hook yet: its `session_start` output must be JSON and the docs give no
  example for it.
