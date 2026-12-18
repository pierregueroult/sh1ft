# Spike 03 - Chromium on a pipe, painted in GPUI

Date: 2026-12-18 - Code: `spikes/chromium-pipe` (throwaway) - Result: **passed**, with three
findings for the design (signing, Retina frames, certificate mechanism); the Gatekeeper launch on
a clean Mac stays untested (no second Mac, no Developer ID)

## Question

Can sh1ft drive the pinned ungoogled-chromium headless over `--remote-debugging-pipe` (no port),
paint its screencast in a GPUI window smoothly and without leaking, send the owner's input back,
and ship it re-signed inside sh1ft's bundle? What does it cost in disk, memory and latency?

## Setup

- Apple M3 Pro, 18 GB, macOS 27.2. Release build of the spike. The spike window opened on the
  main display, a 1920x1080 screen refreshing at **100 Hz** (`system_profiler
  SPDisplaysDataType`), so GPUI ticks every 10 ms.
- `fetch.sh` downloads the pinned release from the project's GitHub release, checks the published
  sha256 with `shasum -a 256 -c` and unpacks `Chromium.app` into `target/chromium-spike/` (ignored,
  never committed).
- `chromium-pipe <mode>` (about 1,300 lines of Rust, depends on `gpui` 0.2.2, `image` 0.25 with `jpeg`,
  `libc`, `serde_json`, `smol`; no crate added to `Cargo.lock` but the spike itself):
  - `cdp.rs`: Chromium started with exactly `--headless --remote-debugging-pipe
    --user-data-dir=<fresh 0700 folder> --use-mock-keychain --no-first-run
    --no-default-browser-check about:blank`, fd 3 and 4 set in `pre_exec` with `libc::dup2`, its
    own process group (`setpgid`) so the whole tree is measured and killed at once. A reader thread
    splits fd 4 on NUL bytes, routes replies by id, sends events to a channel. Flat sessions
    (`Target.setAutoAttach {flatten:true}`).
  - `view.rs`: steps 3 to 6. A decode thread turns each `Page.screencastFrame` into one
    `RenderImage` (base64, `image::load_from_memory_with_format(.., Jpeg)`, RGBA to BGRA as
    `repos/gpui/src/elements/img.rs` does) and hands it to the UI over a `smol` channel. The view
    paints it with `img()` followed by an empty `canvas()`; the canvas paint callback runs once the
    image is in the scene GPUI presents at the end of that tick, and only there is the frame
    counted as drawn and `Page.screencastFrameAck` sent. A frame replaced before it was drawn is
    counted as skipped (and acked then). The previous image is dropped with `cx.drop_image` in
    `Window::on_next_frame` registered from that paint, which runs at the start of the next tick,
    after the present (`repos/gpui/src/window.rs`, `on_request_frame`). Memory is sampled on a
    background thread, and not at all during the fps and latency runs.
  - `probes.rs`: version, emulation and screenshots, certificates, events, memory.
- `fixtures/`: invented pages (Hôtel Brumelonde, Auberge de Marnegrise) served on 127.0.0.1 by
  `fixtures/serve.py` (HTTP, plus HTTPS with a throwaway self-signed certificate for
  `localhost` and `127.0.0.1`). `moving.html` moves four spinning balls and repaints a counter on
  every animation frame; `?heavy` adds a full-page noisy background, the worst case for JPEG.
- `sign.sh`: copies the app into `<host>.app/Contents/Helpers/Chromium.app`, `xattr -cr`, signs
  inside-out with the options and entitlements of Chromium's signing scripts.
- **No OS-level input.** The owner was working on the machine: the spike window opens without
  focus and is never activated. Input was measured from inside the spike: a test script calls the
  same `owner_mouse_down`, `owner_wheel`, `owner_key` and `owner_insert_text` methods that the GPUI
  mouse, wheel and key listeners call, with window coordinates computed from page coordinates. So
  the path from the handler to the page and back to the screen is real; GPUI's own event dispatch
  (a real click reaching the listener) was not exercised. Screenshots only of the spike window
  (`screencapture -x -o -l<id>`).

```bash
spikes/chromium-pipe/fetch.sh
(cd spikes/chromium-pipe/fixtures && python3 -I serve.py 8731 8732) &
PATH="$(brew --prefix zig@0.15)/bin:$PATH" cargo build --release -p chromium-pipe
target/release/chromium-pipe version
target/release/chromium-pipe view --url http://127.0.0.1:8731/moving.html --quality 75 --size 900x560 --seconds 10
```

## Results

| Row | Value | How |
| --- | --- | --- |
| `release` | tag `159.0.8154.107-1.1` (2026-12-18), asset `ungoogled-chromium_159.0.8154.107-1.1_arm64-macos.dmg`; upstream sha256 `a8317876f4aa44ea96097ad82989ac209b059c3055c84799a45126946d6539bb` (release notes and GitHub asset digest); ours identical | `gh api repos/ungoogled-software/ungoogled-chromium-macos/releases`, `shasum -a 256 -c` in `fetch.sh`. Chromium 159 is the current stable major (Chrome for Testing stable: 159.0.8154.112) |
| upstream signature | `Developer ID Application: Qian Qian (B9A88FL5XJ)`, notarization ticket stapled, hardened runtime; `spctl -a -vv`: accepted, `source=Notarized Developer ID`. `codesign --verify --deep --strict` on the unpacked copy fails ("resource fork, Finder information, or similar detritus not allowed": `com.apple.FinderInfo` on 948 files, carried from the dmg by `ditto`); non-strict verify passes | `codesign -dv --verbose=4`, `spctl -a -vv`, `xattr -lr`, before stripping anything |
| `zip_mb` | no zip is published: the arm64 asset is a 156.8 MB dmg (149.6 MiB) | release asset size |
| `app_mb` | 380 MiB re-signed (`du -sk`: 388,632 KiB); 393 MiB as unpacked with its attributes | `du -sk` |
| `dmg_delta_mb` | **191 MB** (182 MiB): `cargo xtask dmg` 11,134,584 bytes, same app with `Contents/Helpers/Chromium.app` 201,995,182 bytes. Under the 250 MB line | `cargo xtask dmg` as is, then `hdiutil create -format UDZO` on a copy under `target/chromium-spike/dmg-test/` |
| `rss_1`, `rss_4`, `rss_8` | RSS of the process trees: 798, 2,668, 5,255 MiB. Physical footprint: **177, 703, 1,408 MiB** (176 MiB per browser). Each browser: one tab on `static.html`, 9 processes, after 30 s | `chromium-pipe memory --count N`: `ps -axo pid,ppid,rss` over the tree (and `ps -o rss= -g`, same totals), footprint from `proc_pid_rusage` |
| screencast footprint | one browser screencasting `moving.html?heavy` at 1280x800 q75: Chromium tree footprint **403 to 436 MiB** (about 408 MiB once settled), the same at 60 and 30 fps; tree RSS 697 to 802 MiB | the two 300 s `leak_5min_mb` runs below, a sample every 10 s from t=10 s: `proc_pid_rusage` `ri_phys_footprint` summed over Chromium's process tree |
| `frame_format` | JPEG, quality **75** (builder's choice, not judged by eye): at 1280x800 the heavy page costs 116 / 190 / 302 KiB per frame at q60 / 75 / 85 for 2.8 / 3.6 / 4.3 ms of decode; q75 is the middle | `view --quality Q`, table below |
| `fps_moving` | **59.3 to 60.0 drawn fps** in every case at `everyNthFrame` 1, 1280x800 and 900x560, q60 to q85, light and heavy page, and 1800x1120; frame interval p95 20.4 to 21.1 ms, max 23 to 130 ms (one to a few hitches per 10 s run), 2 to 7 frames skipped of about 625. 2560x1600 heavy: 49.3 fps, p95 30 ms. `everyNthFrame: 2`: 30.0 fps, p95 40 ms. **The intervals are not even**: 60 fps on a 100 Hz display alternates 10 and 20 ms (median 20 ms) | `view`, 10 s runs, no memory sampling; a frame counts once it is drawn (canvas paint after the image), after a 2 s warm-up; table below |
| `click_to_pixel_ms` | median / p95 / max of 20 clicks, to the tick after the present (upper bound): static page **35 / 45 / 56**, moving page **45 / 56 / 56**, heavy moving page **51 / 61 / 95**. To the draw of the flipped frame (lower bound): 27 / 36 / 48, 37 / 47 / 47, 42 / 51 / 86 | `view --clicks 20 --input-test`, no memory sampling: handler entry to the canvas paint of the first frame whose pixel at the toggle block flipped red/green, and to the `on_next_frame` registered there (next 10 ms tick, after `present`) |
| `leak_5min_mb` | Spike (client) process footprint, from t=10 s to t=295 s, heavy 1280x800 q75: at **60 fps** (`everyNthFrame` 1, 17,998 frames drawn) 153.8 to 158.6 MiB, **+4.8 MiB**, range 150.5 to 162.9 with no trend; at **30 fps** (`everyNthFrame` 2, 9,025 frames) 149.2 to 154.7 MiB, **+5.5 MiB**, range 141.1 to 154.7. Chromium tree footprint over the same runs: **-10.3 MiB** (417.5 to 407.2) and **-6.7 MiB** (422.4 to 415.7). Without `drop_image`: **+149 MiB/s** in the spike, as the spec predicts | `view --every-nth N --seconds 300 --rss-every 10`; `proc_pid_rusage` on the spike and on Chromium's tree, sampled on a background thread. RSS is useless here: the spike's fell by 4 to 8 MiB in the good runs and swung between 230 and 640 MiB while the footprint grew without `drop_image` |
| `decode` | `image` 0.25.10 (`load_from_memory_with_format`, JPEG through `zune-jpeg`) on a decode thread, then the BGRA swap; GPUI's asset path is not used. In the run, median: 1280x800 light 1.5 ms, heavy 2.8 to 4.3 ms (p95 under 4.8); 1800x1120 2.4 ms light, 5.6 to 7.9 ms heavy; 2560x1600 heavy 14.0 ms. Offline, the same decode 50 times on one saved frame: light 1280x800 **1.10 ms** (1.5 in its run), heavy 1280x800 **3.1 to 3.3 ms** (3.2), heavy 1800x1120 **5.95 ms** (6.7). Offline is 0 to 30 % faster: one frame decoded in a loop stays in cache, and the core is not shared with Chromium and GPUI | timed in the decode thread (table below); `view --save-frame` keeps frame 120 of a run, then `chromium-pipe decode --file`, twice per frame. An earlier version of this row said the offline check "agrees" while comparing heavy frames only (3.4 to 5.4 ms) with a range that included light ones: it did not |
| `cert_mechanism` | **`Security.setOverrideCertificateErrors` + `Security.certificateError` + `Security.handleCertificateError` works on 159 and is deprecated.** Each error names `requestURL`; answering `continue` for host `localhost` and `cancel` otherwise loaded `https://localhost:8732/`, refused `https://127.0.0.1:8732/`, and refused a redirect from `localhost` to `127.0.0.1`. Enabled per page session after `Security.enable`; on the browser session without `Security.enable` it answers "Security domain not enabled". `Fetch.enable {handleAuthRequests}`: no event for TLS, `net::ERR_CERT_AUTHORITY_INVALID`. `Security.setIgnoreCertificateErrors` sent on a page session of browser context A: every host in A ignored, context B still refused; it cannot name a host | `chromium-pipe certs --port 8732` |
| `entitlements` | as Chromium's `parts.py` and `chrome/app/*.plist`: app `app-entitlements.plist` (audio-input, bluetooth, camera, print, usb, location, photos-library); Renderer and GPU helpers (and their Aperitif twins) `com.apple.security.cs.allow-jit`; other helpers and tools none. **Ad-hoc forced two changes**, see "What it taught": `disable-library-validation` on every component and no `restrict` flag | `codesign -d --entitlements -` on the upstream app matches the plists exactly |
| `second_mac` | **not run: no second Mac.** Local checks instead: `codesign --verify --deep --strict` passes on the test bundle and on its `Contents/Helpers/Chromium.app`; that `Chromium.app`, launched directly on the pipe, answers `Browser.getVersion` (`Chrome/159.0.8154.107`, no socket) and screencasts `moving.html` at 60 fps (900x560 q75). On a copy of the dmg with `com.apple.quarantine` added: `spctl -a -vv -t open --context context:primary-signature` rejects the dmg ("no usable signature"); on the app and on its `Chromium.app` inside the mounted copy, `spctl -a -vv -t exec` and `-t open --context context:primary-signature` both answer **rejected** (exit 3), as expected while the signature is ad-hoc ([0003](../architecture/decisions/0003-single-dmg-distribution.md): Developer ID and notarization not done). The mounted files carry no quarantine attribute (`hdiutil attach` from the shell does not propagate it); `spctl` judges the signature either way. Nothing was opened through Finder or `open` | `codesign`, `chromium-pipe version` and `view` with `CHROMIUM=<bundle>/Contents/Helpers/Chromium.app/Contents/MacOS/Chromium`, `xattr -w com.apple.quarantine`, `hdiutil attach -readonly -nobrowse`, `spctl` |
| `devtools_events` | see the table below: all five bug events and the screencast pair present, none deprecated; `Page.startScreencast`, `Page.screencastFrame`, `Page.screencastFrameAck` experimental | protocol data of https://chromedevtools.github.io/devtools-protocol/ (`data/tot.json`, which the site renders), each observed live |

Test dmg: `target/chromium-spike/sh1ft-with-chromium.dmg`, sha256
`a26803b0ef3d7cd9a7f97ce1bfb6573d2204dd5e00de78d9930bdb58bfeae6c1`. Mounted read-only on this Mac,
`codesign --verify --deep --strict` passes and its `Chromium.app` answers `Browser.getVersion` on
the pipe.

### Frames

`view` at quality Q, size W x H (CSS pixels, `Emulation.setDeviceMetricsOverride` and the
screencast `maxWidth`/`maxHeight`), 10 s each, no memory sampling. fps counts drawn frames after a
2 s warm-up; interval is between drawn frames (p95 / max); skipped are frames decoded then replaced
before a draw; decode is the median (p95). 2x frames need `CHROMIUM_EXTRA=--force-device-scale-factor=2`.

| Page | Frame | Q | fps | interval p95 / max ms | skipped | JPEG KiB | decode ms |
| --- | --- | --- | --- | --- | --- | --- | --- |
| moving | 1280x800 | 60 / 75 / 85 | 59.5 / 59.6 / 59.3 | 21.1 / 70, 21.0 / 40, 20.9 / 105 | 6 / 7 / 6 | 12 / 13 / 15 | 1.5 / 1.5 / 1.5 (p95 2.2) |
| moving | 900x560 | 60 / 75 / 85 | 59.7 / 59.3 / 60.0 | 21.0 / 59, 21.0 / 130, 20.4 / 23 | 5 / 5 / 4 | 9 / 10 / 12 | 0.9 / 0.9 / 1.1 (p95 1.5) |
| heavy | 1280x800 | 60 / 75 / 85 | 59.9 / 59.6 / 59.7 | 20.7 / 60, 20.8 / 39, 20.5 / 50 | 4 / 7 / 4 | 116 / 190 / 302 | 2.8 / 3.6 / 4.3 (p95 4.8) |
| heavy | 900x560 | 75 | 59.7 | 20.8 / 47 | 7 | 92 | 2.0 (2.4) |
| heavy | 1800x1120 (900x560 at 2x) | 60 / 75 / 85 | 59.3 / 59.8 / 59.8 | 20.8 / 70, 21.0 / 60, 21.0 / 71 | 4 / 2 / 2 | 212 / 348 / 554 | 5.6 / 6.9 / 7.9 (p95 8.3) |
| moving | 1800x1120 | 75 | 59.9 | 20.8 / 40 | 4 | 25 | 2.4 (2.5) |
| heavy | 2560x1600 (1280x800 at 2x) | 75 | 49.3 | 30.2 / 71 | 2 | 741 | 14.0 (15.6) |

On the 100 Hz display, a 1280x800 heavy run spreads its intervals as 9 to 11 ms (169 times), 19 to
21 ms (327 times) and 8 others between 12 and 39 ms: Chromium's 60 frames a second land on 100 ticks.

From the pipe read (reader thread, end of the message on fd 4) to the draw: median 6.4 to 11.5 ms,
p95 under 14.2 ms up to 1280x800; 13 to 16 ms median at 1800x1120; 23 ms at 2560x1600. To the
tick after the present: median 16 to 21 ms up to 1280x800, 22 to 25 ms at 1800x1120, 31 ms at
2560x1600. Outliers reach 153 ms (once in 18,000 frames).

### Input

Through the owner handlers, on `moving.html`: `Input.insertText("Hôtel Brumelonde")`, then keys
space, `x`, backspace, `!` through `Input.dispatchKeyEvent` gave the value `Hôtel Brumelonde !` in
the focused `<input>`; a wheel of 300 px through `Input.dispatchMouseEvent {type:"mouseWheel"}`
moved `scrollY` from 0 to 300. Same result on the static and heavy pages.

### Emulation and rendering

- `Emulation.setDeviceMetricsOverride {1280, 800, deviceScaleFactor 2}`: `devicePixelRatio` 2,
  `innerWidth` 1280; `Page.captureScreenshot` gives 2560x1600. With `captureBeyondViewport: true`
  and no clip, a 2,880 px tall page comes back whole (2560x5760); without it, the viewport only.
- The fixture app (grid, `:has()`, `oklch()`, `color-mix()`, custom properties, an `@font-face`
  font, an ES module importing another) rendered as written, the font `loaded`.
- Real app: an owner's Vite 6.4.2 + React app from a sibling folder (`node_modules` present),
  served read-only from a config in a temp folder with Vite's `cacheDir` there. It loaded (129
  responses, the Vite HMR client connected, React mounted), then threw its own
  `TypeError: Cannot read properties of null (reading 'slug')`: it needs a client parameter and its
  backend, so the page stayed blank. That is the app, not Chromium, but it means no real app was
  seen painted; the fixture is the rendering evidence. Vite bundles its config through
  `node_modules/.vite-temp` of the app it serves: a temporary file was created and deleted in that
  existing, git-ignored folder; nothing stayed and `git status` of that repository is unchanged.
- **Not compared with Chrome**: no Chrome for Testing was downloaded and the owner's Chrome was not
  touched. Differences that will show: the user agent says `HeadlessChrome/159.0.0.0`, and
  `navigator.webdriver` is `true`; some sites treat either as a bot.

### Events

| Name | Protocol page | Seen on `events.html` |
| --- | --- | --- |
| `Runtime.consoleAPICalled` | present | `log`, `warning` |
| `Log.entryAdded` | present | `network` / `error` for the three 404s and the refused fetch |
| `Runtime.exceptionThrown` | present | `Uncaught` (timeout) and `Uncaught (in promise)` (rejection) |
| `Network.responseReceived` | present | 200 page, 404 image, favicon, `fetch` |
| `Network.loadingFailed` | present | `Fetch`, `net::ERR_CONNECTION_REFUSED` |
| `Page.screencastFrame` / `Page.screencastFrameAck` | present, experimental | every frame of `view` |
| `Security.certificateError` and its two commands | **deprecated** | see `cert_mechanism` |

## What it taught

- **The pipe just works.** `Browser.getVersion` answered `Chrome/159.0.8154.107`, protocol 1.3, in
  0.3 s warm (3.7 s on the very first launch). `lsof -a -i` on the 8 processes of the group lists
  no socket (the same command lists rapportd's listeners, so it does see sockets).
- **Ad-hoc signing cannot keep Chromium's options.** Signed exactly as `parts.py` (hardened runtime
  with library validation), the ad-hoc copy dies in dyld: "mapping process and mapped file
  (non-platform) have different Team IDs" (ad-hoc code has no Team ID). Hardened runtime alone
  enforces library validation, so dropping the `library` flag is not enough. Adding
  `com.apple.security.cs.disable-library-validation` then fails on `restrict`: "security policy
  does not allow @ path expansion". What launches: hardened runtime without `restrict`, plus
  `disable-library-validation` (`sign.sh ... dlv`), or no hardened runtime at all
  (`no-runtime`). The test dmg uses `dlv`. With a real Developer ID every component shares one
  Team ID and `parts.py` as is should load; **not verified: this Mac has no signing identity**
  (`security find-identity -v -p codesigning`: 0). The product must test this with sh1ft's
  identity before relying on it, and keep `disable-library-validation` out unless that test fails.
- **A Gatekeeper launch on a clean Mac stays untested until sh1ft has a Developer ID and notarization.** The
  test dmg is ad-hoc signed and not notarized, and `spctl` rejects it, quarantined or not; no
  second Mac was available. Only a Developer ID signature plus notarization can show that
  Gatekeeper accepts the bundle with Chromium inside; the risk carries over to the
  [risks](../risks.md) row "Embedded Chromium".
- **The upstream notarization is lost by design.** Stripping attributes and re-signing replaces the
  `Qian Qian` signature; what is left to trust is the checksum and the signature check done before
  stripping, as the spec's supply-chain procedure says.
- **Retina frames need a launch switch.** The screencast ignores the emulated
  `deviceScaleFactor`: with `deviceScaleFactor: 2` and `maxWidth` 1800 the frames stay 900x560.
  `--force-device-scale-factor=2` at launch gives 1800x1120 frames (60 fps, 6.4 ms decode at q75
  on the heavy page). Screenshots honor the emulated factor either way. The pane either accepts
  1x frames scaled up on Retina or launches Chromium with the display's factor.
- **60 fps is the default, not 30.** Chromium sends a frame per repaint up to 60 a second and
  acking after the draw does not slow it; `everyNthFrame: 2` is the knob for 30. On a display that
  is not a multiple of 60 Hz (100 Hz here; 120 Hz ProMotion is one) the frames land unevenly (10 and
  20 ms); the product should judge that by eye before choosing a rate.
- **Count frames where they are drawn.** The first version timed frames in `on_next_frame`
  registered when the frame arrived, which runs before `draw` and `present`: it read 7 to 14 ms
  lower than the draw for clicks and counted frames that were never drawn. A paint callback after
  the image is the place, and the present follows within the same tick.
- **Measure memory as footprint, not RSS.** On macOS, RSS of a Chromium tree counts shared pages in
  every process (798 MiB against a 177 MiB footprint for one browser), and the spike's own RSS hides
  GPU atlas growth (memory compression). The leak verdict rests on `proc_pid_rusage`
  `ri_phys_footprint`, what Activity Monitor shows.
- **One `drop_image` per frame is enough**: no texture updated in place is needed at these rates.
- **Certificates per host are possible today only through a deprecated domain.** It also reports
  subresources (the previous page's favicon raised one), so the engine sees every request. If it
  disappears, the fallback is not a CDP command: `--ignore-certificate-errors-spki-list` (pins a
  certificate, not a host) or a per-context `proxyServer` (`Target.createBrowserContext`) in front
  of the dev server, both untested.
- The headless default window is 756x469; the engine sets the size itself.
- Chromium leaves a short-lived `Chromium Helper --type=code-sign-clone-cleanup` process after it
  quits; it exited by itself within seconds.

## Known gaps

- Real owner input through GPUI's event dispatch, IME composition, and key mapping beyond the few
  named keys.
- No side-by-side rendering comparison with Chrome; no real app seen painted.
- No launch on a second Mac; Developer ID signing and notarization not tried.
- Only a 100 Hz display was measured; the built-in 120 Hz ProMotion screen was not.
- The spike window was unfocused and may have been partly covered; frames kept coming at 60 fps,
  but a minimized or hidden pane was not measured (the spec stops the screencast then anyway).
