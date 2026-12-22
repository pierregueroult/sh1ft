# The task browser

A headless ungoogled-chromium that agents drive with `sh1ft browser <command>` and the owner
watches in a pane. Why: [0007](../architecture/decisions/0007-sh1ft-drives-its-own-chromium.md).
Design: [embedded browser](../superpowers/specs/2026-12-18-embedded-browser-design.md).
Measurements: [spike 03](../spikes/03-chromium-pipe.md). Crate: `crates/sh1ft-browser`; the pane
and the fleet of browsers: `crates/sh1ft/src/browser/` and `window/browsers.rs`.

## Engine and pipe

- sh1ft speaks the Chrome DevTools Protocol itself, on `smol`, in the client process.
- **A pipe, never a port.** Chromium reads commands on fd 3 and writes on fd 4. Each message is
  one JSON text ended by a NUL byte. When sh1ft ends, the pipe closes and Chromium exits.
- Launch flags (`launch.rs`): `--headless`, `--remote-debugging-pipe`, `--use-mock-keychain`,
  `--no-first-run`, `--no-default-browser-check`, `--force-device-scale-factor=2`,
  `--user-data-dir=<profile>`, then `about:blank`. Never passed: `--remote-debugging-port`,
  `--no-sandbox`, `--ignore-certificate-errors`.
- Chromium inherits only `HOME`, `PATH`, `TMPDIR` and `LANG`: the app's `SH1FT_*` and `HC_*`
  variables never reach it. It runs in its own process group, so its helpers end with it.
- The executable is `Contents/Helpers/Chromium.app` in the bundle. Debug builds take
  `SH1FT_CHROMIUM` instead; release builds never do.
- Signing is ad hoc, with the hardened runtime and `disable-library-validation` on every
  component ([toolchain](../build/toolchain.md)). The risk it carries is in
  [risks](../risks.md).

## The pinned release and how to move it

The pin is `xtask/chromium.toml`: tag, url, our sha256, the upstream checksum and the signer's
team id. `cargo xtask chromium` downloads and verifies it
([toolchain](../build/toolchain.md)). Moving it is its own change:

1. Take the release from the project's GitHub release page and check the asset against the
   published checksum (it catches corruption, not a compromised release).
2. Run `codesign -dv --verbose=4` and `spctl -a -vv` on the upstream app before stripping
   anything: that is what authenticates it.
3. Write the new tag, url, both sums and `team_id` in `xtask/chromium.toml`.
4. Refresh `crates/sh1ft/resources/chromium/LICENSE` for the new tags.
5. Run the browser tests until green, the certificate tests included: they are what fails if a
   Chromium drops `Security.setOverrideCertificateErrors`.

A pin more than one Chromium stable release behind is a condition to switch to our own build
(decision 0007).

## The injected script and how to move it

sh1ft reads pages with Playwright's own compiled injected script (spike 04), committed in
`crates/sh1ft-browser/vendor/playwright/`: `injected.js`, the package's `LICENSE` (Apache-2.0)
and `NOTICE`, and `pin.toml` (version, tarball url, the tarball's sha512, the script's sha256).
`cargo xtask bundle` copies `LICENSE` and `NOTICE` to `Contents/Resources/playwright/`.

`cargo xtask playwright` downloads the `playwright-core` tarball into a fresh folder under
`target/playwright/` (https only), refuses it unless `shasum -a 512` gives the pin, untars only
`package/lib/coreBundle.js`, `LICENSE` and `NOTICE`, finds the module comment
`// packages/playwright-core/src/generated/injectedScriptSource.ts`, takes the first
single-quoted literal after it and decodes its escapes (any escape it does not know is an
error), then refuses the script unless its sha256 is the pin. Only then are the three files
written, each staged beside its target and renamed into place; a failing step names itself and
leaves the committed files as they were. `cargo xtask playwright --check` rebuilds them into
`target/playwright-check/` and fails if one differs from the committed copy.

Moving it is its own change:

1. Take the version from npm and check the tarball's `dist.integrity` (sha512, base64) against
   the registry; write the version, url and the sha512 in hex in `pin.toml`.
2. Extract the script once by hand (spike 04's method), check it reads as the expected
   module, and write its sha256 in `pin.toml` as `script_sha256`.
3. Run `cargo xtask playwright`, then `cargo xtask playwright --check`.
4. Move `repos/playwright` to the tag of the same version (`AGENTS.md`, "Playwright is a
   partial snapshot, not a subtree").
5. Run the browser tests until green, the parity suite included: the script is internal API,
   and every call sh1ft makes into it lives in one file, `crates/sh1ft-browser/src/inject.rs`
   (from the step 2 engine work onward).

## Profiles and files

Under the window's run folder, one folder per task, named by the task's key (16 lowercase hex
characters, nothing else is accepted as a path):

```
<run>/browser/<key>/profile    Chromium's user data
<run>/browser/<key>/files      screenshots, outside the repository
```

Both are mode 0700; a folder that is a symlink, a file or another user's is refused, and one
open to others is narrowed. At the next start, folders of tasks that no longer exist are
deleted.

## Lifecycle

- **One browser per task**, shared by its panes, started by the first command.
- **At most 4 browsers.** Starting a fifth stops the one idle the longest.
- **Idle stop**: a browser off screen with no command and no owner input for 15 minutes is
  stopped, checked every minute. Its profile stays.
- **Restart**: after a crash or a stop, the next command starts Chromium again on the kept
  profile. The answer says so once (`Browser restarted (cookies kept, tabs lost)`).
- **Closing the task ends its browser and deletes its profile.** A task closes with its last
  terminal, even with its browser pane open. A `files` folder holding files stays until the next
  app start, which deletes the folders of tasks that no longer exist; with no files, the task's
  folder goes at once. Closing the browser pane (`cmd-w`) asks first, then ends the browser the
  same way.
- **Quitting sh1ft ends every browser** (a quit waits up to 12 s).
- **Cookies reach the disk about every 30 s** (measured once, 2026-12-21). A browser that crashes sooner can lose the newest
  ones. A stop or a close writes them out first.

## Certificates

A certificate error is accepted only when the page's host is exactly `localhost`, `127.0.0.1`
or `::1`, on any port. `a.localhost` and `localhost.example` are refused. The rule is installed
per page session with `Security.setOverrideCertificateErrors`, answered through
`Security.handleCertificateError`; it is a deprecated CDP domain. A refused certificate ends a
`goto` with a reason that names the host rule.

## Viewport and screencast

- The viewport is 1280x800 CSS pixels at scale 2 until `sh1ft browser resize`. The page never
  follows the pane's size: the pane scales the frames to fit.
- Screencast: JPEG, quality 75, every repaint, sized to the pane in device pixels. The pane
  keeps one frame slot: a frame replaced before it was read is acknowledged at once.
- A frame is acknowledged only after it was painted. Chromium 159 keeps 3 frames in flight
  without an ack, then waits (measured once, 2026-12-21).
- The `sessionId` of a screencast frame is the same constant for every frame of a screencast,
  so an ack counts frames, it does not name one.
- A hidden or minimized window stops painting (GPUI stops its display link), so no ack goes out
  and the stream stalls by itself. Chromium still renders the page: about 50% of one core on an
  animated page with sh1ft hidden (measured once, 2026-12-21).
- Measured once (2026-12-21), over 5 minutes with one visible pane at 60 fps: sh1ft 260.5 to 261.2 MB, no leak;
  CPU about 27% (sh1ft) and 45% (Chromium tree) of one core.

## Owner and agents

- The owner's input goes ahead of every waiting agent command. A mouse move queued behind
  another one replaces it (`browser/view.rs`, `send`), so a fast pointer never builds a backlog.
- An owner click on a link during an agent `goto` ends that `goto` as `net::ERR_ABORTED` (seen once in review, 2026-12-21).
- `cmd-alt-enter` (`toggle_control`) takes the page from the agents or gives it back
  (`cmd-shift-enter` is zoom). While the owner has control, agent commands that act on the page
  fail with `owner_has_control`; screenshots still work.
- Page dialogs are dismissed at once and reported in the answer.
- Page content is untrusted: see [risks](../risks.md).

## Commands

`sh1ft browser help` is the list, printed without the app (`crates/sh1ft-cli/src/args.rs`):
`open [url]`, `goto <url>`, `reload`, `go-back`, `go-forward`, `screenshot [--full-page]
[--filename F]`, `resize <width> <height>`, `close`. Every one takes `--intent`, `--timeout` and
`--json`. The intent is shown to the owner over the page. A `goto` retries a refused connection
for 30 s, so a dev server still starting is waited for.
