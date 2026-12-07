# Spike 01 - headless attach

Date: 2026-12-07 - Code: `spikes/headless-attach` (throwaway) - Result: **passed**

## Question

Can a Rust client start a session in herdr-core, render its stream with libghostty-vt, type into
it, resize it, drop the connection and get the exact screen back, with no UI in the way?

## Setup

- herdr-core v0.1.23 built from source, run isolated: `HC_SESSION=sh1ft-spike`, `HC_SOCKET`,
  `XDG_STATE_HOME` and `XDG_CONFIG_HOME` all in a scratch directory.
- Client: about 200 lines, depends only on `libghostty-vt` 0.2.2 and `serde_json`.

```bash
export HC_SESSION=sh1ft-spike HC_SOCKET=<dir>/c.sock XDG_STATE_HOME=<dir>/state XDG_CONFIG_HOME=<dir>/config
herdr-core server start
PATH="$(brew --prefix zig@0.15)/bin:$PATH" cargo run -p headless-attach -- "$HC_SOCKET"
herdr-core server stop
```

## Results

| Milestone step | Result |
| --- | --- |
| 1. Start a session through herdr-core | `terminal.run` with `argv: ["/bin/sh"]` returns `t1` |
| 2. Receive output | `terminal.attach` channel; first paint 263 bytes fed into an 80x24 `Terminal` |
| 3. Render in GPUI | not covered: spike 02 |
| 4. Forward keyboard input | `echo sh1ft-marker-42\r` as DATA; marker echoed on screen |
| 5. Resize | RESIZE frame + local `resize`; `stty size` prints `30 100` |
| 6. Disconnect and reconnect | socket shut down, new connection, **empty** `Terminal`: 359-byte repaint gives the same screen, cursor at 7,4; the shell still answers |

After `server stop`, no core process and no launchd job were left.

## What it taught

- Reattach needs no client-side state: the core repaints
  ([protocol](../integrations/herdr-core/protocol.md#reattach)).
- The client must speak the protocol itself
  ([decision 0002](../architecture/decisions/0002-client-speaks-the-core-protocol.md)).
- Two Zig versions on the build machine ([toolchain](../build/toolchain.md)).
- `XDG_CONFIG_HOME` must be isolated too, or the bundled core shares the user's Herdr config
  ([lifecycle](../integrations/herdr-core/lifecycle.md)).

## Left out on purpose

Terminal replies as AUTOMATIC_INPUT, FOCUS and FACTS frames, `events.subscribe`, full-screen
programs (alternate screen), error handling.
