# 0003 - One .dmg, nothing else to install

Date: 2026-12-07 - Status: accepted

## Context

herdr-core runs as a separate process and the build needs Zig. Both could easily leak into what
an end user has to install.

## Decision

The end user installs only the sh1ft `.dmg`. Everything the app runs ships inside `sh1ft.app`.

## Consequences

- **herdr-core binary inside the bundle.** The `herdr-core` executable (6.8 MB release build of
  v0.1.23) ships in the app, and the client starts it.
- **Isolated from a user's own Herdr.** The bundled core runs with its own `HC_SESSION`,
  `HC_SOCKET`, `XDG_STATE_HOME` and `XDG_CONFIG_HOME`; without the last one it would share
  `~/.config/herdr-core/config.toml` ([lifecycle](../../integrations/herdr-core/lifecycle.md)).
- **No self-update of the bundled core.** `hc update` must never replace the bundled binary;
  updates ship with the app.
- **libghostty-vt linked statically.** `libghostty-vt-sys` links `libghostty-vt.a`: no dylib to ship.
- **Zig is build-time only.** Two versions are needed on the build machine
  ([toolchain](../../build/toolchain.md)).
- **Notarization.** Every embedded executable must be signed with the hardened runtime. Not tried yet.
