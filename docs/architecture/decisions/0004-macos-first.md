# 0004 - macOS first

Date: 2026-12-07 - Status: accepted

## Decision

The MVP targets macOS only. Linux comes later; Windows is not planned.

## Consequences

- One GPUI platform backend (Metal) and one Zig toolchain to validate in the proof of concept.
- herdr-core already has a macOS path for being started by a GUI app (one-shot launchd job), see
  [lifecycle](../../integrations/herdr-core/lifecycle.md).
- Code stays portable where it costs nothing (Unix socket client, no AppKit outside the UI layer),
  but no Linux-specific work is done before the MVP.
