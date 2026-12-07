# Technical risks

The risks listed in the project brief, with what is known so far. Updated after each spike.

| Risk | Status | Notes |
| --- | --- | --- |
| herdr-core and libghostty compatibility | **Mitigated** | Separate processes, protocol spoken by the client ([0002](architecture/decisions/0002-client-speaks-the-core-protocol.md)). Core and client use different ghostty commits |
| Ownership of PTYs | **Resolved** | herdr-core owns them through its holder process; survival across a core restart not exercised yet |
| Access to raw terminal streams | **Resolved** | `terminal.attach` gives raw bytes per channel, with flow control |
| Terminal state after reconnection | **Resolved** | The core repaints on attach ([spike 01](spikes/01-headless-attach.md)) |
| Accurate TUI rendering | Open | Alternate screen, colors, wide characters untested; the ghostty commit mismatch could show here |
| GPUI and libghostty API stability | Open | Both pre-1.0. GPUI standalone repo not published yet ([gpui](integrations/gpui.md)) |
| Agent lifecycle detection | Promising | Programs report status through OSC 7501; `events.subscribe` streams it. Not exercised yet |
| Semantic context from terminal output | Open | `terminal.read` gives text; native agent history adapters may still be needed |
| Secret filtering | Open | Nothing done |
| Prompt injection through terminal output | Open | Terminal output must be treated as untrusted data by the context engine |
| Single .dmg distribution | Open | Bundled core, signing and notarization untried ([0003](architecture/decisions/0003-single-dmg-distribution.md)) |
