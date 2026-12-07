# 0002 - The client speaks the herdr-core protocol itself

Date: 2026-12-07 - Status: accepted

## Context

The `herdr-core` crate exposes a library (`client`, `attach`, `wire` modules) next to its binary.
Reusing it would save writing a client. But the crate depends on its own `ghostty-vt` binding,
which links a static `libghostty-vt.a` built from ghostty `1e5cdb86` (submodule
`vendor/ghostty`). The client also links a static `libghostty-vt.a`, from ghostty `a887df42`
(pinned by `libghostty-vt-sys` 0.2.2). Both export the same `ghostty_*` C symbols.

## Decision

The client does not depend on the `herdr-core` crate. It implements the small wire protocol
itself ([protocol](../../integrations/herdr-core/protocol.md)): a 9-byte frame header, JSON-RPC
on channel 0, raw bytes on stream channels. The headless spike does it in under 100 of its 200 lines.

## Consequences

- No duplicate-symbol or mismatched-ABI risk inside one binary.
- The client follows protocol changes by hand: re-read `repos/herdr-core/crates/herdr-core/src/wire.rs`
  and `repos/herdr-core/schema/hc.openrpc.json` on each herdr-core update.
- The core and client screens come from different ghostty commits. The client only renders what
  the stream says, so a difference shows as a rendering bug, never as lost state.

## Alternatives considered

- **Link the crate and align ghostty.** Needs both sides on one ghostty commit, which neither
  upstream controls; rejected for now.
- **Run `hc` as a subprocess and parse its CLI output.** Loses the framed stream and flow
  control; rejected.
