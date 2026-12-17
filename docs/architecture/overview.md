# Architecture overview

Status: proof of concept. Facts below were checked against the vendored sources and the spikes
([01 headless attach](../spikes/01-headless-attach.md), [02 GPUI terminal](../spikes/02-gpui-terminal.md)).

## Processes

```
sh1ft.app (one .dmg, nothing else to install)
├── sh1ft            GPUI client: windows, input, rendering
│   └── libghostty-vt   one Terminal per attached stream (static library, same thread as its owner)
│   └── api.sock        local API for the programs in its panes (the `sh1ft` command)
└── herdr-core       bundled server binary, started by the client
        │  Unix socket, framed JSON-RPC + raw terminal streams
        ▼
    herdr-core core  owns PTYs, sessions, agent status, its own libghostty-vt screen state
    └── holder       holds the PTYs (meant to outlive core restarts, not exercised yet)
```

- **herdr-core is the single owner of PTYs.** The client never spawns shells itself.
- **Quitting stops the terminals, a crash keeps them.** Quitting sh1ft or closing its window
  kills every terminal and stops the core, after asking when agents still work
  ([decision 0005](decisions/0005-quitting-stops-the-terminals.md)). A crash or `kill -9` leaves
  every terminal running; the next launch reattaches them and the core repaints each one
  ([protocol](../integrations/herdr-core/protocol.md#reattach)).
- **Two terminal emulators, one per process.** The core keeps the authoritative screen with its
  own ghostty build; the client keeps a view-side `Terminal` fed by the stream. They are built
  from different ghostty commits ([decision 0002](decisions/0002-client-speaks-the-core-protocol.md)).

## Layers

| Layer | Crate / binary | Owns |
| --- | --- | --- |
| Runtime | `herdr-core` (separate process) | PTYs, lifecycle, status (OSC 7501), persistence |
| Terminal | `libghostty-vt` | VT parsing, screen, scrollback, key encoding |
| UI | `gpui` | windows, layout, text rendering, input events |
| Local API | `sh1ft-api`, `sh1ft-cli` | the `sh1ft` command's wire format and binary; one token per pane ([lifecycle](../integrations/herdr-core/lifecycle.md)) |
| Git | `sh1ft-git` | a task's diff against the default branch, the guarded push |
| Forge | `sh1ft-forge` | GitLab merge requests over REST, the token in the Keychain ([forge](../integrations/forge.md)) |
| Config | `sh1ft-config` | sh1ft's JSON settings, keymap and themes ([config](../integrations/config.md)) |
| Context engine | not started | indexing and cross-session context |

Crates: `sh1ft` (app, window, panes, palette, keymap), `sh1ft-term` (terminal view, selection,
copy mode, search), `sh1ft-hc` (core protocol client), `sh1ft-config`, `sh1ft-agents` (agent
hooks), `sh1ft-api` and `sh1ft-cli` (local API and the `sh1ft` command), `sh1ft-git`,
`sh1ft-forge`. A tab is a tree of splits (`layout.rs`); each leaf is one core terminal, and the tab
order and layouts are kept in `ui.json`. The window shows a tab as a task: one sidebar row per
task, grouped by what it needs from the user (Needs you, Shells, Working, Settled), and its panes
as cards with their own bars, a minimized pane waiting on the shelf in the top bar
([gpui](../integrations/gpui.md), [config](../integrations/config.md)).

The layers stay decoupled: the runtime is reached only through its socket protocol, the terminal
layer only sees bytes in and screen state out, and the UI only talks to the terminal layer.

## Decisions

- [0001 - Vendor dependencies as read-only reference](decisions/0001-vendor-dependencies.md)
- [0002 - The client speaks the herdr-core protocol itself](decisions/0002-client-speaks-the-core-protocol.md)
- [0003 - One .dmg, nothing else to install](decisions/0003-single-dmg-distribution.md)
- [0004 - macOS first](decisions/0004-macos-first.md)
- [0005 - Quitting stops the terminals](decisions/0005-quitting-stops-the-terminals.md)
- [0006 - sh1ft writes one managed hook into an agent's config](decisions/0006-managed-agent-hooks.md)
