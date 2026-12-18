# 0007 - sh1ft drives its own Chromium

Date: 2026-12-18 - Status: accepted

## Context

An agent in sh1ft should test its work in a real browser, and the owner should watch it in the
task's window. The bar is Playwright's reliability. The `.dmg` is shared with colleagues and
installs nothing else ([0003](0003-single-dmg-distribution.md)), so the browser ships inside the
app and every binary in it must be redistributable. Design:
[embedded browser](../../superpowers/specs/2026-12-18-embedded-browser-design.md); measurements:
[spike 03](../../spikes/03-chromium-pipe.md).

## Decision

- **sh1ft's own engine, in Rust, reached through the `sh1ft` command, not MCP.** The crate
  `sh1ft-browser` speaks the Chrome DevTools Protocol itself, on `smol`, and lives in the client
  process. Agents use `sh1ft browser <command>` with their pane's token.
- **A pipe, never a port.** Chromium reads CDP on fd 3 and writes on fd 4;
  `--remote-debugging-port` is never passed. When sh1ft ends, the pipe closes and Chromium exits.
- **One Chromium process per task**, with its own profile folder. Every pane of the task drives
  it; no other task can.
- **ungoogled-chromium-macos, pinned, first**: tag `159.0.8154.107-1.1`, arm64 only, re-signed
  inside sh1ft's bundle at `Contents/Helpers/Chromium.app`. **Our own Chromium build is the
  written fallback.** Switch to it if ungoogled-chromium falls more than one Chromium stable
  release behind, if one of its patches breaks a parity case that cannot be worked around, or if
  its license or distribution changes.

## Consequences

- **Signing.** Ad hoc, Chromium cannot keep the options of its own signing scripts: it needs
  `disable-library-validation` and no `restrict` flag (spike 03). Developer ID signing and a
  Gatekeeper launch on a clean Mac are untested until sh1ft has an identity and notarization.
  `disable-library-validation` removes dyld's barrier against dylibs from another team or signed
  ad hoc: a local process that can write into the installed `Chromium.app` can run its code
  inside a process that carries the bundle's identity. Until sh1ft has a Developer ID, the
  bundle's integrity rests only on file system permissions.
- **Supply chain.** Upstream's notarization is lost by re-signing. The published sha256 comes
  from the same GitHub release page as the asset: it catches corruption, not a compromised
  release. Authenticity rests on `codesign -dv` and `spctl -a -vv` of the upstream app
  (Developer ID, notarization), checked before stripping.
- **Certificates.** Accepting a self-signed certificate for `localhost`, `127.0.0.1` and `::1` only
  goes through `Security.certificateError`, answered with `Security.handleCertificateError` after
  `Security.setOverrideCertificateErrors`, a deprecated CDP domain. A Chromium that drops it fails
  the parity suite when the pin moves; the fallbacks are a per-context proxy or
  `--ignore-certificate-errors-spki-list`, both untested.
- **Size.** The `.dmg` grows by 191 MB (380 MiB installed), under the 250 MB line.
- **Memory.** About 176 MiB of physical footprint per idle browser (177, 703 and 1,408 MiB for 1,
  4 and 8) and about 408 MiB while screencasting. Hence at most 4 browsers and an idle stop.
- No H.264 or AAC; the user agent says `HeadlessChrome` and `navigator.webdriver` is true.
- We own the catch-up with Playwright (actionability, snapshots): a parity suite measures it.
- The pinned release moves like a vendored dependency, in its own change, and following Chromium's
  security releases becomes part of sh1ft's releases.
- Page content is untrusted text an agent reads; recorded in the risks page.

## Alternatives considered

- **Playwright MCP with a Node runtime shipped in the app.** The real Playwright at once, but about
  100 MB of Node more, an MCP entry in agents' configs, and the browser's CDP exposed to a Node
  process.
- **Agents bring their own Playwright MCP.** Lighter, but the owner installs and configures it,
  against 0003, and a misconfigured MCP starts its own invisible browser.
- **Chrome for Testing or Playwright's browsers.** Not redistributable: Chrome for Testing is "a
  flavor of Google Chrome" under Google's terms, and Playwright's browsers are the same builds.
- **One shared Chromium with a browser context per task.** Lighter, but a renderer crash or a
  runaway page reaches every task, a kill is not clean, and cookie isolation rests on context
  isolation.
- **A debugging port, or `chromiumoxide` over WebSocket.** A port is open to any local process,
  against the trust rules of the local API; `chromiumoxide` has no pipe transport and is built
  around a runtime sh1ft does not use.
