# herdr-core client protocol

Checked against herdr-core v0.1.23: `repos/herdr-core/crates/herdr-core/src/wire.rs`,
`src/attach.rs` and `repos/herdr-core/schema/hc.openrpc.json` (also printed by `hc schema`). Exercised end to end
by the [headless spike](../../spikes/01-headless-attach.md).

## Connection

1. Connect to the core's Unix socket (see [lifecycle](lifecycle.md) for its path).
2. Send one plain JSON-RPC line, newline-terminated:
   `{"jsonrpc":"2.0","id":0,"method":"hello","params":{"framed":true}}`
3. Read one reply line. It lists `features` (`framed`, `attach`, `events`, `status`,
   `resize_notifications`, `automatic_input`...), `methods`, `version` and `generation`.
4. From then on, everything is framed in both directions.

## Frames

```
[channel u32 LE][kind u8][len u32 LE][payload]     header = 9 bytes, payload <= 16 MiB
```

Channel 0 carries JSON-RPC requests, replies and notifications (`kind` DATA). Each attached
terminal gets its own channel, returned by `terminal.attach`.

| Kind | Value | Direction | Payload |
| --- | --- | --- | --- |
| DATA | 0 | both | JSON-RPC on channel 0; terminal bytes on a stream (output, or keys typed by the viewer) |
| CREDIT | 1 | viewer -> core | u32 LE: bytes consumed; the core may send that much more |
| CLOSE | 2 | both | stream over (JSON reason from the core, empty from a client) |
| RESIZE | 3 | viewer -> core; core -> observer | u16 LE cols, u16 LE rows |
| FOCUS | 4 | viewer -> core | 1 = gained focus, 0 = lost it |
| FACTS | 5 | viewer -> core | JSON display facts (colors, cell size) |
| AUTOMATIC_INPUT | 6 | viewer -> core | terminal-generated replies, not human activity |

**Flow control.** A stream starts with 256 KiB of credit. The viewer sends CREDIT for each DATA
it consumed. Past 4 MiB of output pending for a viewer that stopped reading, the core drops it
and sends a repaint instead: a slow client loses intermediate frames, never the final screen.

**Terminal replies.** Answers the client's terminal emulator generates (device attributes,
cursor position reports...) should go back as AUTOMATIC_INPUT, not DATA, so the core does not
count them as a person typing. Not done in the spike yet.

## Methods used so far

| Method | Use |
| --- | --- |
| `terminal.run` | start a program: `argv` or `line`, `name`, `cwd`, `env`, `labels`, `size`... Returns the terminal (`address` like `t1`, `cols`, `rows`, `identity`...) |
| `terminal.attach` | open a stream: `terminal`, `cols`, `rows`, `display`, `history`, `observe`, `resumed`. Result has `channel` |
| `terminal.kill` | end a terminal's program |
| `events.subscribe` | snapshot then ordered `event` notifications (created, lost, restarted, finished, status, turn, title, size...), `heartbeat` every 15 s, `missed` + fresh snapshot when behind. Feeds the tab list and agent status (`sh1ft-hc` `subscribe`) |
| `terminal.list`, `terminal.rm` | list (`{terminals: [...]}`, `all` adds finished ones); remove a finished terminal |
| `terminal.read` | screen plus `lines` of history as text (`Client::read`; `Client::wait` also reads the screen after `terminal.wait`) |
| `terminal.get`, `terminal.wait`, `terminal.interrupt` | one terminal's record; wait until it stops working (`ended: false` on timeout); press its stop key. `Client::get`, `wait`, `interrupt` |
| `server.status`, `server.restart` | pid and version; hand programs to the next core and exit, the connection closes after the reply (`Client::closed` resolves). See [lifecycle](lifecycle.md) |

Every terminal record carries `parent` (the terminal that started it, set once): `terminal.list`,
`terminal.get`, `terminal.run` and the `created` event all serialize the same record
(`TerminalInfo.parent`). `terminal.run` takes `parent` (the core defaults it to the caller's own
terminal; sh1ft sends it explicitly), `outlive_parent` and `rm`. Without `outlive_parent` a child ends with its
parent's program, and its record reports `die_with_parent: true`. The `die_with_parent` request
parameter is ignored by the core, so the client never sends it. `sh1ft-hc` models these in
`RunRequest` and `TerminalInfo`; `sh1ft ls` and the descendant check read `parent` from the
records. `terminal.wait` is called with `timeout: 170`, under the core's default of 180 s.

New terminals run with a default headless size of 200x120 until a viewer attaches and sets its own.
The reported terminal `identity` is `ghostty 1.3.2-dev`.

## Reattach

The attach stream starts with a **first paint** of the current screen, then live bytes. A client
that lost its connection, or a brand new client, reattaches and feeds the stream into an empty
`Terminal`: the screen comes back exactly, cursor included. The client never reconstructs state.
`resumed: true` marks an attach after a dropped line, so the core resizes only once the viewer is
active again. Loss of a terminal ends its stream even when it is kept; reattach after the
`restarted` event.

## Keyboard

Keys go as DATA on the stream channel, already encoded by the client (libghostty-vt's key
encoder follows the program's keyboard modes). `terminal.keys` and `terminal.send` exist for
agents and scripts: they wait for quiet before typing, so they are not for interactive input.
sh1ft uses `terminal.send` for the diff pane's review comments (`Client::send`), never with
`force`: a `blocked` program, which may be showing a permission dialog, refuses it with an error
of kind `blocked`.

## Events channel

In framed mode `events.subscribe` replies `{seq, terminals, channel}`: the snapshot comes in the
reply, the events on their own stream channel as JSON lines, which may be split across frames.
That channel has credit like an attach stream; `sh1ft-hc` credits the bytes it has parsed.
After `missed` (fresh `terminals` and a new `seq`), events whose `seq` is not above it are stale.

- Doc events (`type: "doc"`) carry no `terminal`; unknown types may appear. Both are kept as
  `Other`, never a protocol error.
- `foreground` is read about twice a second: right after a run it is still absent. The record's
  `pid` is set at spawn.
- A kept terminal whose shell dies by signal sends `lost` then `restarted`, never `finished`; its
  attach stream closes and a new attach works after `restarted` (test
  `kept_terminal_survives_signal`).
- Stream channel numbers come from a per-connection counter that only goes up
  (`Conn::new_channel` in `wire.rs`): a closed channel's number is never reused.
