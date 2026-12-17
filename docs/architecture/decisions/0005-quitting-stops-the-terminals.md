# 0005 - Quitting sh1ft stops the terminals

Date: 2026-12-16 - Status: accepted

## Context

Until now the client was disposable: closing sh1ft left every terminal running in herdr-core,
and the next launch reattached them. Agents kept working with no window to show them, the core
outlived the app, and a quit could not be told from a crash. sh1ft starts its shells with
`keep: true`, so even `server.stop` alone is not an end: the core parks kept terminals and gives
them new shells at its next start.

## Decision

- **A quit stops everything.** `Quit` (`cmd-q`, the palette) and closing the window, sh1ft's
  only one, kill every terminal (`terminal.kill`: hangup, then terminate, then kill), remove it
  (`terminal.rm`), stop the core (`server.stop`) and wait for it to exit.
- **Agents at work ask first.** When a pane reports `working` or `blocked`, the window asks
  "{n} agents are still working. Quit anyway?" (enter quits, escape stays).
- **A marker tells a quit from a crash.** After a clean stop, sh1ft writes `clean-quit` in its run
  folder (the socket's folder). On launch, a marker means nothing is left to reattach: the
  terminals saved in `ui.json` are dropped (pins keep their recipes, the sidebar and Keep Awake
  stay) and the marker is removed. No marker means the last run crashed or was killed: sh1ft
  reattaches whatever the core still runs, as before.
- **A crash keeps the terminals.** Nothing changes for `kill -9`, a panic or a lost connection.

## Consequences

- The quit waits for the local API's work in flight (10 s at most) before the terminals stop:
  `api_work_settled` in `window.rs` waits until the server's `in_flight()` is 0.
- A core that fails or takes more than 10 s to stop (`STOP_TIMEOUT`) gets no marker: sh1ft quits
  anyway, and the next launch reattaches what still runs.
- While the quit runs, the window does not start the core again when it goes away.
- A quit that bypasses the `Quit` action (the Dock menu's Quit, a logout) goes straight to
  `NSApplication terminate:`. GPUI 0.2.2's app delegate does not answer
  `applicationShouldTerminate:`, so sh1ft cannot hold it yet: it behaves like a crash.
- Pinned terminals are recipes and do not change: a pin opens its recipe again.
- Checked in `crates/sh1ft/tests/core.rs` (`stop_everything_leaves_nothing`,
  `killed_client_keeps_terminals`) and `crates/sh1ft/tests/window.rs` (`quit_stops_every_terminal`,
  `quit_with_a_working_agent_asks_first`), against isolated cores.

## Note (2026-12-17)

Pinned terminals were dropped by the task view (`docs/superpowers/specs/2026-12-16-task-view-design.md`):
the mentions of pins above no longer apply. A clean quit drops every saved terminal, and a pin
saved in an older `ui.json` loads as an ordinary task.
