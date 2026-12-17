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
- **Isolated from a user's own Herdr.** The bundled core runs with its own `HC_SESSION` and
  `HC_SOCKET`. It still shares `~/.config/herdr-core/config.toml` with a user's own herdr-core,
  since `XDG_CONFIG_HOME` is not set yet ([lifecycle](../../integrations/herdr-core/lifecycle.md)).
- **Bundle layout** (`cargo xtask bundle`, then `cargo xtask dmg`):

  ```text
  sh1ft.app/Contents/
    Info.plist                       dev.sh1ft.app
    MacOS/sh1ft                      release client
    Resources/AppIcon.icns           the app icon (`CFBundleIconFile`)
    Helpers/bin/sh1ft-cli            the `sh1ft` command, linked into each pane's PATH
    Helpers/Herdr Core.app/Contents/
      Info.plist                     dev.sh1ft.herdr-core, LSUIElement: no Dock icon
      MacOS/herdr-core               from `cargo xtask core`
  ```

  The core is a helper app so it carries its own bundle id and stays out of the Dock; the client
  finds it at `../Helpers/Herdr Core.app/Contents/MacOS/herdr-core` from its own executable
  (`SH1FT_HC_BIN` overrides it in development). The launchd job relaunches the core from that
  path. Checked on 2026-12-07: app copied out of the mounted dmg and opened through Launch
  Services, the core ran from inside the bundle and only `dev.sh1ft.app` was registered as an app.
- **No self-update of the bundled core.** `hc update` must never replace the bundled binary;
  updates ship with the app.
- **libghostty-vt linked statically.** `libghostty-vt-sys` links `libghostty-vt.a`: no dylib to ship.
- **Zig is build-time only.** Two versions are needed on the build machine
  ([toolchain](../../build/toolchain.md)).
- **Signing and notarization: not done.** The binaries carry only the linker's ad-hoc signature
  and the bundle is not signed. A dmg downloaded from the web gets quarantined and Gatekeeper
  refuses the app until it is signed with a Developer ID (helper first, then the app, hardened
  runtime) and notarized. A dmg built and opened on the same machine runs.
