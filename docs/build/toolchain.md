# Build toolchain (macOS)

Build machine only: none of this reaches the end user
([decision 0003](../architecture/decisions/0003-single-dmg-distribution.md)).

| Tool | Version | Why | Install |
| --- | --- | --- | --- |
| Rust | 1.100.1 used; herdr-core CI pins 1.95.0, libghostty-rs needs >= 1.90 | everything | rustup |
| Zig | 0.15.x (0.15.2 tested) | client: ghostty `a887df42` built by `libghostty-vt-sys` | `brew install zig@0.15` |
| Zig | 0.16.0 | herdr-core and its own ghostty | `brew install zig@0.16` |
| Xcode + Metal Toolchain | Xcode 26, Metal Toolchain 17C7003j | `gpui` compiles its Metal shaders at build time (`xcrun metal`) | Xcode, then `DEVELOPER_DIR=/Applications/Xcode.app/Contents/Developer xcodebuild -downloadComponent MetalToolchain` (about 700 MB) |
| pnpm + Node | any recent | commit hooks only | - |

Both Zig formulae are keg-only: neither replaces the other, pick one per command through `PATH`.

## Commands

```bash
# Client (workspace root): Zig 0.15 first in PATH
PATH="$(brew --prefix zig@0.15)/bin:$PATH" cargo build

# herdr-core binary at the pinned commit (tag v0.1.23), into target/herdr-core/bin/herdr-core.
# Finds Zig 0.16 through Homebrew itself; returns at once when the binary is already there.
cargo xtask core

# The pinned ungoogled-chromium (xtask/chromium.toml) into target/chromium/<tag>/Chromium.app.
# Downloads about 157 MB the first time; returns at once when the app and its stamp are there.
cargo xtask chromium

# Playwright's injected script, LICENSE and NOTICE into crates/sh1ft-browser/vendor/playwright/,
# from the pin there (docs/integrations/browser.md). Committed: run it only to move the pin.
# --check rebuilds them into target/playwright-check/ and fails if they differ.
cargo xtask playwright [--check]

# target/sh1ft.app: release client (Zig 0.15 found through Homebrew) plus the core and Chromium
# as helper apps, both sh1ft Info.plist checked with plutil, and the licenses Chromium and
# Playwright's script need. Layout in decision 0003. Not signed.
cargo xtask bundle

# target/sh1ft.dmg (UDZO) holding sh1ft.app; runs bundle first, then signs the bundle ad hoc,
# inside-out, and checks it with `codesign --verify --deep --strict`.
cargo xtask dmg
```

`cargo xtask chromium` reads `tag`, `url`, `sha256`, `upstream_checksum` and `team_id` from
`xtask/chromium.toml` (the two sums must be equal), downloads the asset with `curl -fL` (https
only, redirects included) to `target/chromium/<tag>/chromium.dmg`, and refuses it unless
`shasum -a 256` gives the pinned sum. It mounts the dmg read-only (always detached, on error too;
a mount left by an interrupted run is detached first), copies `Chromium.app` into a scratch
folder, runs `xattr -cr`, then `codesign --verify --deep --strict -R=<requirement>`: the upstream
signature must still hold and chain to a Developer ID Application certificate of `team_id`. It
then moves the app into place and writes `Chromium.app.sha256` last: an app without its stamp is
unpacked again. Moving the pin is its own change: see "The pinned release and how to move it" in
the [embedded browser design](../superpowers/specs/2026-12-18-embedded-browser-design.md).
From the engine work onward, debug builds of the client take the Chromium executable from
`SH1FT_CHROMIUM` instead of the bundle (as `SH1FT_HC_BIN` for the core); release builds always
use the bundled one.

`crates/sh1ft/resources/chromium/LICENSE` (shipped as `Resources/chromium/LICENSE`) holds
Chromium's and ungoogled-chromium-macos's licenses at the pinned tags; the third-party credits ship
inside the binary at `chrome://credits`, and moving the pin means refreshing this file.

`cargo xtask dmg` signs ad hoc, inside-out: Chromium's libraries, helper tools, helper apps, its
framework and `Chromium.app`, with the hardened runtime (`--options runtime,kill`), Chromium's own
entitlements (the app's `app-entitlements.plist`; `allow-jit` on the Renderer and GPU helpers and
their Aperitif twins; none on the rest) plus `disable-library-validation` on every component, and
no `restrict` flag ([spike 03](../spikes/03-chromium-pipe.md): an ad-hoc copy signed as
`parts.py` does cannot load its own framework). The plists are written to
`target/chromium/entitlements/`. Then `Helpers/bin/sh1ft-cli`, `Herdr Core.app` and `sh1ft.app`
itself, without options.

`hdiutil create` and `attach` print a deprecation warning in favor of `diskutil image`; they still
work on macOS 27.

`cargo xtask core` runs `cargo install --git https://github.com/herdrdev/herdr-core --rev
d21484342a1431b018f41e753b328ad049983649 --locked` (the commit of `v0.1.23`, pinned by rev so a
moved tag cannot change the build). It runs from outside the workspace and drops
`GHOSTTY_SOURCE_DIR`, so the client's ghostty never leaks into herdr-core's own build. The tests
of `sh1ft-hc` and `sh1ft` use that binary, or the one named by `SH1FT_TEST_HC_BIN`.

## Notes

- `.cargo/config.toml` sets `GHOSTTY_SOURCE_DIR=repos/ghostty`, so the client compiles the
  vendored ghostty instead of fetching it.
- `.cargo/config.toml` also sets `DEVELOPER_DIR` to Xcode, so `xcrun metal` works even when
  `xcode-select` points at Command Line Tools. A `DEVELOPER_DIR` already in the environment wins.
  Without Xcode or the component, `gpui`'s `runtime_shaders` feature compiles shaders at app
  launch instead; then also export a valid `DEVELOPER_DIR` (`DEVELOPER_DIR=$(xcode-select -p)`),
  since every build script, ghostty's Zig build included, inherits the configured one.
- With the wrong Zig, the ghostty build stops with
  `Your Zig version v0.16.0 does not meet the required build version of v0.15.2`.
- The ghostty build writes its package cache to `repos/ghostty/zig-pkg/` (ignored by git).
- First client build: about 35 s on an Apple Silicon laptop, mostly ghostty.
- `xcode-select -p` pointing at Command Line Tools means no `metal` tool: `gpui` fails with
  `metal shader compilation failed ... unable to find utility "metal"`. With Xcode selected but
  the component missing: `cannot execute tool 'metal' due to missing Metal Toolchain`.
- The app icon is committed, not built: `crates/sh1ft/resources/AppIcon.icns`, drawn from
  `AppIcon.svg` next to it. Render it with a browser engine: ImageMagick's own SVG renderer
  (MSVG) does not draw its gradients and drop shadow, and `qlmanage -t` draws them but flattens
  the transparent corners on white. Headless Chrome keeps both: for each size N in 16, 32, 64,
  128, 256, 512 and 1024, write an `index.html` holding only
  `<img src="file:///.../AppIcon.svg" width=N height=N>` (`body { margin: 0 }`), then run
  `"/Applications/Google Chrome.app/Contents/MacOS/Google Chrome" --headless --hide-scrollbars
  --force-device-scale-factor=1 --default-background-color=00000000
  --allow-file-access-from-files --screenshot=$PWD/N.png --window-size=N,N file://$PWD/index.html`.
  Copy each into `AppIcon.iconset/` as `icon_NxN.png` (16 to 512) and as the `@2x` of the size
  half as large (32 to 1024), then `iconutil -c icns AppIcon.iconset`. Check a corner pixel is
  transparent. The PNGs are not committed.
