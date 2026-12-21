# Embedded browser, step 1 (foundation) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A task's own Chromium, started and driven through `sh1ft browser open|goto|reload|go-back|go-forward|close|screenshot|resize`, shown live as a pane of the task that the owner can watch, click and type in, and that ends with its task or with sh1ft.

**Architecture:** A spike (Phase A) proves the pinned ungoogled-chromium on a CDP pipe, its screencast in GPUI, its memory, its size and its re-signing before any product code; its results fix the open values of this plan, written into a step 1 design section of the spec and approved by the owner. Then a new crate `sh1ft-browser` (no GPUI, no API) launches Chromium, speaks CDP over fd 3/4 on `smol`, and exposes pages, screencast, input and lifecycle policy (Phase B). The app (Phase C) owns one engine per task in the window, answers `browser.*` calls from the local API after resolving the caller's task, draws the browser pane with its overlay, and the `sh1ft` command grows `sh1ft browser`.

**Tech Stack:** Rust 2024, `smol` 2, GPUI 0.2.2 (`RenderImage`, `cx.drop_image`), Chrome DevTools Protocol over `--remote-debugging-pipe`, ungoogled-chromium-macos arm64, `cargo xtask`.

**Spec:** `docs/superpowers/specs/2026-12-18-embedded-browser-design.md` (read in full first; "Decided", "Look", "Security", "Which Chromium" and "Steps", item 1, are the requirements of this plan).

## Global Constraints

- Branch `feat/browser-foundation` off `main` once `docs/embedded-browser-design` is merged (else off that branch). Commits `type(scope): subject`, scope from `runtime`, `terminal`, `ui`, `context`, `deps`, `repo`, header 72 characters at most, no `!`, no `BREAKING CHANGE`.
- Before each commit the lead runs the three audits (code, security, performance) on the frozen staged diff; implementers never commit or audit.
- **No engine code before Phase A's gate (Task 2) is approved by the owner.**
- Apple Silicon only for the browser; no x64 Chromium shipped. Chrome for Testing and Playwright's browsers are never downloaded by the build nor embedded, not even for development: we develop on the shipped binary.
- No tokio. CDP client in house on `smol`. `chromiumoxide` is not used.
- Each new crate dependency is asked of the owner first (Task 2 gate lists them); nothing else is added.
- No TCP debugging port, ever: `--remote-debugging-port` is never passed. `--user-data-dir` always passed. Flags: `--headless`, `--remote-debugging-pipe`, `--use-mock-keychain`, `--no-first-run`, `--no-default-browser-check`, `--force-device-scale-factor=2` (Retina, approved at the Task 2 gate); never `--no-sandbox`, never `--ignore-certificate-errors`.
- Certificate errors accepted only for the exact hosts `localhost`, `127.0.0.1`, `::1`, redirections included; no suffix match, no `*.localhost`.
- `browser.*` calls never use `Handler::caller_family`: the caller's task is resolved by the window from the token's terminal (its tab, or its root ancestor's tab for a child on no layout), never from a `cwd` or anything the command sends. A pane only ever reaches its own task's browser.
- Profile folder `<run folder>/browser/<task key>/profile`, mode 0700; files `<run folder>/browser/<task key>/files/`. A normal end deletes the profile, a crash keeps it.
- Viewport default 1280x800 at device scale 2; the pane never resizes the page.
- One `RenderImage` alive per browser pane (`cx.drop_image` the previous one once the next is painted).
- Screencast only while the pane is visible; each frame acknowledged once painted.
- At most 4 live browsers; 15 minutes without command or owner input while off screen stops a browser like a crash. (Task 2 may move both numbers from the spike.)
- Opening, navigating or a page dialog never take the window's focus or the keyboard.
- Action timeout 10 s by default, `--timeout <ms>`; `open` and `goto` retry a refused connection for 30 s, then wait for `load`.
- `crates/sh1ft-cli/src/context.md` stays under 2000 characters (test `context_prints_the_text_in_a_pane`).
- Do not edit `repos/`. No `unwrap` outside tests, no debug output, no unused code.
- Workspace check after every task: `PATH="$(brew --prefix zig@0.15)/bin:$PATH" cargo test --workspace` and `cargo clippy --workspace --all-targets -- -D warnings` green.
- Fixture pages and test data use invented names (Hôtel Brumelonde).

## Review Focus

1. **A page that never fires `load`** (a long-polling dev page, an endless image): `goto` fails at its timeout with the URL and "load did not fire", the browser stays usable for the next command. Test in Task 5.
2. **Chromium dies under a running command** (killed renderer, killed browser process): the command answers an error that says the browser stopped, the next command reopens it on the kept profile and says "restarted". Tests in Tasks 4 and 7.
3. **Two commands from two panes of the same task at once**, and an owner click during an agent's `goto`: both go through the browser's one queue, neither deadlocks nor answers for the other. Test in Task 6.
4. **The task closes or sh1ft quits while a `goto` waits on its 30 s retry**: the call answers at once with "browser closed", Chromium is gone (`pgrep -f <profile path>` empty) and the profile deleted. Tests in Tasks 7 and 9.
5. **A self-signed certificate on a non-local host, reached by a redirect from `localhost`**: refused, even though the chain started on `localhost`. Test in Task 5.

---

## Phase A: the spike and its gate

### Task 1: Spike 03, ungoogled-chromium on a pipe in GPUI

Throwaway crate, never product code (AGENTS.md "Spikes under `spikes/` are throwaway").

**Files:**
- Create: `spikes/chromium-pipe/Cargo.toml`, `spikes/chromium-pipe/src/main.rs`, `spikes/chromium-pipe/fetch.sh` (download, checksum, unpack into `target/chromium-spike/`, never committed)
- Create: `docs/spikes/03-chromium-pipe.md` (question, setup, results, lessons, as `docs/spikes/02-gpui-terminal.md`)

**Interfaces:**
- Produces: the results table of `docs/spikes/03-chromium-pipe.md`, whose rows Task 2 copies into the spec: `release` (tag, upstream checksum, our sha256), `zip_mb`, `app_mb`, `dmg_delta_mb`, `rss_1`, `rss_4`, `rss_8` (MB, whole process tree), `frame_format` (jpeg quality), `fps_moving`, `click_to_pixel_ms`, `leak_5min_mb`, `decode` (`image` crate, GPUI asset path, or other), `cert_mechanism`, `entitlements`, `second_mac` (pass/fail), `devtools_events` (each event name of the spec's "Facts" checked against the protocol page).

- [x] **Step 1: Pick the pin.** Latest arm64 release of https://github.com/ungoogled-software/ungoogled-chromium-macos/releases whose Chromium major is the current stable or one behind. Record tag, asset name, the release's published checksum, and verify the downloaded `.dmg` or `.zip` against it, then `codesign -dv --verbose=4` and `spctl -a -vv` on the unpacked app before stripping anything. Expected: checksum matches; signature state written down.
- [x] **Step 2: Pipe.** `main.rs` starts `Chromium.app/Contents/MacOS/Chromium --headless --remote-debugging-pipe --user-data-dir=<tmp> --use-mock-keychain --no-first-run --no-default-browser-check about:blank` with fd 3 (Chromium reads) and fd 4 (Chromium writes) set through `std::os::unix::process::CommandExt::pre_exec` + `libc::dup2` (spike only), sends `Browser.getVersion`, prints the reply. Expected: a reply with `product`; `lsof -p <pid> -i` shows no TCP listener.
- [x] **Step 3: Target and screencast.** `Target.setAutoAttach {autoAttach:true, waitForDebuggerOnStart:false, flatten:true}`, `Target.createTarget`, `Page.navigate` to a local page with a CSS animation, `Page.startScreencast {format:"jpeg", quality:Q, maxWidth, maxHeight}`, ack each frame with `Page.screencastFrameAck`. Paint each frame in a GPUI window as one `RenderImage`, `cx.drop_image` the previous. Measure `fps_moving` for Q in 60, 75, 85 at 1280x800 and at the pane size 900x560.
- [x] **Step 4: Decode.** Decode JPEG with `image::load_from_memory_with_format(.., ImageFormat::Jpeg)` (already compiled through GPUI) off the UI thread, swap to BGRA as `repos/gpui/src/elements/img.rs:681-692` does. Record decode time per frame. Expected: under 8 ms at 1280x800 on this machine, else note it.
- [x] **Step 5: Leak.** Run the moving page 5 minutes at 30 fps; sample the spike's physical footprint (`proc_pid_rusage`) every 10 s. Expected: growth under 50 MB (spec). Then once without `drop_image` to confirm the ~120 MB/s growth the spec predicts.
- [x] **Step 6: Input and latency.** Click from the GPUI window through `Input.dispatchMouseEvent` (mapped from window to page coordinates), wheel, `Input.dispatchKeyEvent` and `Input.insertText` into an `<input>`; time from mouse down to the first screencast frame showing the change. Expected: `click_to_pixel_ms` under 100.
- [x] **Step 7: Emulation and rendering.** `Emulation.setDeviceMetricsOverride {width:1280,height:800,deviceScaleFactor:2,mobile:false}`, `Page.captureScreenshot` (with and without `captureBeyondViewport`), then a real app (any local Vite or Next dev server from the owner's projects, read only) loads and paints. Note anything that renders differently from Chrome.
- [x] **Step 8: Certificates.** Find a CDP mechanism that accepts a certificate error per request by exact host. Try in order: `Security.setOverrideCertificateErrors` + `Security.certificateError` (deprecated, may be gone), `Fetch.enable` with `handleAuthRequests` (does not cover TLS), `Security.setIgnoreCertificateErrors` scoped to a browser context created per host. Record what works on the pinned release; if none can say "this host only", write that down: Task 2 escalates it to the owner.
- [x] **Step 9: Events.** Check each event of the spec's "Facts this design rests on", CDP events line, against https://chromedevtools.github.io/devtools-protocol/ and observe `Runtime.consoleAPICalled`, `Runtime.exceptionThrown`, `Network.loadingFailed` once each on a fixture page.
- [x] **Step 10: Memory.** Physical footprint (`proc_pid_rusage`) of the whole process tree with 1, 4 and 8 browsers, each with one tab on the same local page, after 30 s.
- [x] **Step 11: Bundle and second Mac.** (No second Mac: checked on this Mac only, see the spike 03 page.) Copy the app under a test bundle `Contents/Helpers/Chromium.app`, `xattr -cr`, sign inside-out (frameworks and helpers first, then the app) with an ad-hoc identity and with the entitlements of Chromium's `chrome/installer/mac/signing` scripts (helpers: renderer, GPU, plugin, alerts), without `disable-library-validation` unless a launch fails without it. Build a dmg, copy it to a second Mac, open with Gatekeeper on. Record `app_mb`, `dmg_delta_mb` (compare `cargo xtask dmg` with and without), `entitlements`, `second_mac`. If `dmg_delta_mb` > 250, say so in the results in bold.
- [x] **Step 12: Write `docs/spikes/03-chromium-pipe.md`** with the results table and lessons; update `docs/risks.md` with a row "Embedded Chromium" (size, memory, signing, page content untrusted).
- [x] **Step 13: Commit** `docs(runtime): record the chromium pipe spike` (the spike crate stays in `spikes/` like the others).

### Task 2: Gate - step 1 design, decision 0007, dependencies

**Files:**
- Modify: `docs/superpowers/specs/2026-12-18-embedded-browser-design.md` (new section "Step 1 design", and every number the spike moved)
- Create: `docs/architecture/decisions/0007-sh1ft-drives-its-own-chromium.md`
- Modify: `AGENTS.md` (docs list: decision 0007; `docs/integrations/browser.md` once Task 13 creates it)

- [x] **Step 1: Write "Step 1 design"** in the spec: the pinned release and how to move it (download from the GitHub release, check the published checksum and upstream signature before stripping, record our sha256 in `xtask/chromium.toml`); bundle layout `Contents/Helpers/Chromium.app` plus `Contents/Resources/chromium/LICENSE` and `credits.html`; frame format and quality, screencast size rule; the certificate mechanism (or the owner's call if the spike found none); the take-control key (proposal: `cmd-shift-return`, never a bare Escape); max browsers and idle delay if the spike moved them; the decoder.
- [x] **Step 2: Write 0007** (Context / Decision / Consequences / Alternatives, as 0006): approach 3, the pipe, one process per task, ungoogled-chromium with our own build as the fallback and the three switch conditions from the spec.
- [x] **Step 3: Ask the owner**, in one message: approval of the step 1 design and 0007, and of each dependency the spike showed is needed. Expected list: `image` 0.25 with `default-features = false, features = ["jpeg"]` in `sh1ft` (already in the build through GPUI) unless the GPUI asset path decodes fast enough; `libc` in `sh1ft-browser` for `dup2`/`pre_exec` if `std` alone cannot place fds 3 and 4; CDP types written by hand for the ~25 methods step 1 uses instead of `chromiumoxide_cdp` (proposal: hand-written, no generated crate). Stop here until the owner answers.
- [x] **Step 4: Commit** `docs(runtime): design the browser foundation and record decision 0007`

---

## Phase B: the engine (`crates/sh1ft-browser`)

### Task 3: Ship the pinned Chromium in the bundle

**Files:**
- Create: `xtask/chromium.toml` (`tag`, `url`, `sha256`, `upstream_checksum`), `xtask/src/chromium.rs`
- Modify: `xtask/src/main.rs` (subcommand `chromium`), `xtask/src/bundle.rs` (`layout`), `xtask/src/dmg.rs` (signing), `docs/build/toolchain.md`, `docs/architecture/decisions/0003-single-dmg-distribution.md` (bundle layout block)

**Interfaces:**
- Produces: `cargo xtask chromium` -> `target/chromium/<tag>/Chromium.app` (returns at once when present and its stamp matches the sha256); `chromium::Pin { tag: String, url: String, sha256: String }`, `chromium::pin(root: &Path) -> Result<Pin, String>`; bundle path `Contents/Helpers/Chromium.app`; `SH1FT_CHROMIUM` overrides the executable in development (as `SH1FT_HC_BIN`).

- [x] **Step 1: Write the failing tests** in `xtask/src/chromium.rs` and `bundle.rs`
  - `the_pin_is_read_from_the_toml`: parse a sample, fields equal.
  - `a_wrong_checksum_is_refused`: `verify(bytes, "00..")` is `Err` naming both sums.
  - `chromium_and_its_license_ship_in_the_bundle`: beside `the_command_and_the_icon_ship_in_the_bundle`, `layout` contains `Helpers/Chromium.app` and `Resources/chromium/LICENSE`.
- [x] **Step 2: Run** `cargo test -p xtask` - Expected: FAIL.
- [x] **Step 3: Implement** download with `curl -fL` through `run_tool` (no new dependency), sha256 with `shasum -a 256`, unpack with `ditto -x -k` or `hdiutil attach` per the asset type, `xattr -cr`, stamp file. `cargo xtask dmg` signs `Chromium.app` inside-out with the identity and entitlements of Task 2 before the outer app.
- [x] **Step 4: Verify** `cargo xtask dmg`, then `codesign --verify --deep --strict target/sh1ft.app` and `du -sh target/sh1ft.dmg`. Expected: verify passes; size matches the spike's `dmg_delta_mb` within 5 %.
- [x] **Step 5: Commit** `build(repo): ship the pinned chromium inside the bundle`

### Task 4: CDP over the pipe

**Files:**
- Create: `crates/sh1ft-browser/Cargo.toml` (deps: `smol`, `serde`, `serde_json`, plus `libc` if approved), `src/lib.rs`, `src/launch.rs`, `src/cdp.rs`
- Test: unit tests in `cdp.rs`; `crates/sh1ft-browser/tests/pipe.rs` against the real Chromium (`SH1FT_CHROMIUM`, else `target/chromium/<tag>`; the test fails, never skips, when neither exists, with "run cargo xtask chromium")

**Interfaces:**
- Produces:
  - `launch::locate() -> Result<PathBuf, BrowserError>`: `SH1FT_CHROMIUM` in debug builds only (`cfg!(debug_assertions)`), else `../Helpers/Chromium.app/Contents/MacOS/Chromium` from the current executable.
  - `launch::args(profile: &Path) -> Vec<String>`: exactly the flags of Global Constraints plus `--user-data-dir=<profile>` and `about:blank`.
  - `Cdp::launch(exe: &Path, profile: &Path) -> Result<(Cdp, smol::process::Child), BrowserError>`; the child is killed on drop (`kill_on_drop(true)`).
  - `Cdp::call(&self, session: Option<&str>, method: &str, params: serde_json::Value) -> impl Future<Output = Result<serde_json::Value, BrowserError>>`
  - `Cdp::events(&self) -> smol::channel::Receiver<Event>`; `Event { session: Option<String>, method: String, params: serde_json::Value }`
  - `BrowserError { Protocol { code: i64, message: String }, Closed, Timeout(String), Launch(String), Refused(String), OwnerHasControl }` (the last one used from Task 6) with `Display` giving the one-line reason the CLI prints.
- Rules: Chromium starts with a cleared environment (`env_clear`, then only `HOME`, `PATH`, `TMPDIR`, `LANG`), so the app's variables (`SH1FT_TOKEN` of no one, `HC_*`) never reach it. One writer task, one reader task; the reader never blocks on a consumer, and never loses an event the engine depends on. Three routes: lifecycle events (`Target.*`, `Page.loadEventFired`, `Page.frameNavigated`, `Page.javascriptDialog*`, `Inspector.*`) go to an unbounded channel (low volume, bounded by the page); page noise (`Runtime.*`, `Log.*`, `Network.*`) goes to a bounded channel (1024) through `try_send`, a full one dropping the event and counting it (`Cdp::dropped() -> u64`, for step 2's event log to report); `Page.screencastFrame` goes to the frame slot of Task 6, which keeps only the newest frame and acknowledges the one it replaces itself, so the stream never stalls (that ack is a message pushed to the writer's queue without awaiting its reply: the reader delivers replies and must never wait on one); frames are JSON then one NUL byte; a reply wakes its caller by `id`; when fd 4 closes every pending call ends with `Closed` and `events()` closes.

- [x] **Step 1: Write the failing tests**
  - `frames_split_on_nul`: a reader fed `{"id":1}\0{"method":"X"}\0{"id` yields two messages and keeps the tail.
  - `a_reply_wakes_its_caller_only`: two calls in flight, replies out of order, each gets its own.
  - `a_closed_pipe_fails_every_pending_call`.
  - `chromium_gets_a_cleared_environment`: the child's environment holds only `HOME`, `PATH`, `TMPDIR`, `LANG` (check with `ps eww` on the child pid, filtered on `SH1FT_` and `HC_` names, never printing the whole environment).
  - `args_never_open_a_port`: `args(p)` contains `--remote-debugging-pipe`, `--user-data-dir=<p>`, and no item starts with `--remote-debugging-port`, `--no-sandbox`, `--ignore-certificate-errors`.
  - `tests/pipe.rs`: `chromium_answers_on_the_pipe` (`Browser.getVersion` has `product`); `no_tcp_listener` (`lsof -a -p <pid> -iTCP -sTCP:LISTEN` prints nothing for the whole process group); `dropping_cdp_ends_chromium` (after drop, `pgrep -f <profile>` empty within 5 s); `a_killed_chromium_fails_the_call_in_flight` (kill -9 during a `Runtime.evaluate` of a 10 s promise: `Closed`).
- [x] **Step 2: Run** `cargo test -p sh1ft-browser` - Expected: FAIL.
- [x] **Step 3: Implement** fd 3/4 placement as the spike did, the two tasks on `smol`, the pending map.
- [x] **Step 4: Run** `cargo test -p sh1ft-browser` - Expected: PASS.
- [x] **Step 5: Commit** `feat(runtime): speak CDP to chromium over a pipe`

### Task 5: Pages: navigation, viewport, screenshots, certificates

**Files:**
- Create: `crates/sh1ft-browser/src/page.rs`, `src/browser.rs`, `src/cert.rs`, `tests/fixtures/` (static pages: `index.html`, `slow-load.html`, `title.html`), `tests/support/mod.rs` (a `std::net::TcpListener` server on 127.0.0.1 serving the fixtures, with a "start after N ms" mode and an HTTPS mode on a self-signed certificate made at test time with `openssl` if the gate's mechanism needs it)
- Test: `tests/page.rs`, unit tests in `cert.rs`

**Interfaces:**
- Consumes: `Cdp` (Task 4).
- Produces:
  - `Viewport { width: u32, height: u32, scale: f64 }`, `Viewport::DEFAULT` = 1280, 800, 2.0
  - `Browser::start(exe: &Path, profile: &Path, viewport: Viewport) -> Result<Browser, BrowserError>`: launches, `Target.setAutoAttach` with `flatten: true`, opens one page, applies the viewport, installs the certificate rule per page session, on each attach (`Security.enable`, then `Security.setOverrideCertificateErrors`; spike 03 saw the browser session refuse it).
  - `Browser::page(&self) -> &Page`, `Browser::cdp(&self) -> &Cdp`, `Browser::close(&self)` (marks the browser closed so every call in flight or to come answers `Closed` at once, sends `Browser.close`, waits for the child, 5 s then kill). It takes `&self` because the window shares the browser as `Arc<Browser>` (Task 9) while calls wait on it.
  - `PageInfo { url: String, title: String }`
  - `Page::goto(&self, url: &str, timeout: Duration) -> Result<PageInfo, BrowserError>`: retries `net::ERR_CONNECTION_REFUSED` (the `errorText` of `Page.navigate`) every 250 ms for up to 30 s or `timeout` if longer, then waits for `Page.loadEventFired` within `timeout`.
  - `Page::reload`, `Page::go_back`, `Page::go_forward` (same signature without url; back/forward at the history's end fail with `Refused("no previous page")` / `"no next page"`).
  - `Page::resize(&self, w: u32, h: u32) -> Result<(), BrowserError>` (keeps `scale`)
  - `Page::screenshot(&self, full_page: bool) -> Result<Vec<u8>, BrowserError>` (PNG)
  - `Page::info(&self) -> Result<PageInfo, BrowserError>`
  - `cert::accepted_host(url: &str) -> bool`: true only for the hosts `localhost`, `127.0.0.1`, `::1` (bracketed in URLs), any port, any scheme.
- Rule: until step 3 brings `dialog-accept` and `dialog-dismiss`, a page dialog (`Page.javascriptDialogOpening`) is dismissed at once (`Page.handleJavaScriptDialog {accept:false}`) so `load` can fire, and `PageInfo` carries `dismissed_dialogs: Vec<String>` (their messages) for the answer to print. Decided here, to confirm in Task 2.

- [x] **Step 1: Write the failing tests**
  - `page.rs`: `an_alert_during_load_is_dismissed_and_reported` (fixture calls `alert("Brumelonde")` inline: `goto` succeeds, `dismissed_dialogs == ["Brumelonde"]`).
  - `cert.rs`: `only_the_three_local_hosts_pass` (`https://localhost:5173/x`, `https://127.0.0.1/`, `https://[::1]:8443/` true; `https://localhost.evil.com/`, `https://a.localhost/`, `https://127.0.0.2/`, `https://example.com/` false).
  - `page.rs`: `goto_waits_for_a_late_server` (server starts 2 s after the call: `goto` succeeds, `title == "Brumelonde"`); `goto_gives_up_after_its_timeout` (no server, timeout 1 s: `Err(Timeout)` naming the URL); `a_page_without_load_times_out_and_the_browser_still_works` (Review Focus 1: `slow-load.html` holds an image that never ends, `goto` 2 s fails with "load did not fire", then `goto index.html` succeeds); `back_and_forward_move_in_history`; `back_at_the_start_is_refused`; `the_viewport_is_1280_by_800_at_scale_2` (`window.innerWidth == 1280`, `devicePixelRatio == 2` through `Runtime.evaluate`); `resize_changes_the_viewport_not_the_scale`; `a_screenshot_is_a_png_at_device_scale` (PNG header, width 2560); `full_page_is_taller_than_the_viewport` on a 3000 px tall fixture.
  - Certificates, per the gate's mechanism: `a_self_signed_localhost_loads`; `a_redirect_from_localhost_to_another_host_is_refused` (Review Focus 5: a local HTTP server on `localhost` redirects to `https://127.0.0.2:<port>` (self-signed; `127.0.0.2` answers on macOS only with an alias, else use the machine's LAN address): the navigation fails with the certificate error).
- [x] **Step 2: Run** `cargo test -p sh1ft-browser` - Expected: FAIL.
- [x] **Step 3: Implement.**
- [x] **Step 4: Run** - Expected: PASS.
- [x] **Step 5: Commit** `feat(runtime): open, navigate and capture pages in the task browser`

### Task 6: Screencast, owner input and the command queue

**Files:**
- Create: `crates/sh1ft-browser/src/screencast.rs`, `src/input.rs`, `src/queue.rs`
- Test: unit tests; `tests/screencast.rs`, `tests/input.rs`

**Interfaces:**
- Consumes: `Page`, `Cdp` (Tasks 4-5).
- Produces:
  - `Frame { id: i64, jpeg: Vec<u8>, page_width: f64, page_height: f64, offset_top: f64 }` (from `Page.screencastFrame` metadata: `deviceWidth`, `deviceHeight`, `offsetTop`)
  - `Page::start_screencast(&self, max_width: u32, max_height: u32) -> Result<smol::channel::Receiver<Frame>, BrowserError>` (format and quality from the gate); `Page::ack(&self, frame: i64)`; `Page::stop_screencast(&self)`. A slot of one frame: Chromium waits for the ack, a frame replaced before it is read is acked by the reader (Task 4), so nothing queues and nothing stalls.
  - `OwnerInput { MouseMove { x: f64, y: f64 }, MouseDown { x: f64, y: f64, button: MouseButton, clicks: u32 }, MouseUp { x: f64, y: f64, button: MouseButton, clicks: u32 }, Wheel { x: f64, y: f64, dx: f64, dy: f64 }, Key { down: bool, key: String, code: String, text: Option<String>, modifiers: u8 }, Text(String) }` in page CSS pixels; `Page::input(&self, input: OwnerInput) -> Result<(), BrowserError>`.
  - `Queue`: `Queue::agent(&self) -> impl Future<Output = QueueGuard>`, `Queue::owner(&self) -> impl Future<Output = QueueGuard>`; an agent holds the guard only while sending CDP input or a navigation call, never while it waits for `load` or a retry; the owner's input takes the next slot ahead of waiting agents.
  - `Control { Shared, Owner }` on the browser: `Browser::control()`, `Browser::set_control(Control)`; while `Owner`, agent commands that act on the page (`goto`, `reload`, `go-back`, `go-forward`, `resize`) fail with `BrowserError::OwnerHasControl`; `screenshot` and reads still work.

- [x] **Step 1: Write the failing tests**
  - `queue.rs`: `the_owner_goes_before_waiting_agents`; `an_agent_waiting_for_load_holds_no_slot` (agent A's `goto` on a 2 s late server, owner input completes within 50 ms meanwhile); `two_agents_from_one_task_both_finish` (Review Focus 3, two concurrent `goto`s of different URLs: both return, the page ends on the second one's URL).
  - `cdp.rs`: `a_stalled_consumer_never_blocks_replies` (the noise receiver never read: 5000 `Runtime.consoleAPICalled`, then a call still gets its reply and `dropped() > 0`); `lifecycle_events_survive_a_flood` (same flood, then `Page.loadEventFired` still arrives on the lifecycle channel).
  - `screencast.rs`: `a_replaced_frame_is_acknowledged` (two frames before the consumer reads: it gets the second, and the first was acked, so a third arrives).
  - `tests/screencast.rs`: `frames_come_while_the_page_moves` (animated fixture, at least 20 frames in 1 s with acks); `no_frame_without_an_ack` (stop acking: at most 2 frames arrive in 1 s); `frames_respect_the_max_size` (decoded JPEG width <= `max_width`; `max_width`, `max_height` are the pane's size in device pixels, never the page's 2560x1600).
  - `tests/input.rs`: `an_owner_click_reaches_the_button` (button fixture sets `document.title = "clicked"`); `typed_text_lands_in_the_input`; `the_owner_in_control_blocks_agent_navigation` (`set_control(Owner)`, agent `goto` is `Err(OwnerHasControl)`, `screenshot` is `Ok`).
- [x] **Step 2: Run** - Expected: FAIL.
- [x] **Step 3: Implement.**
- [x] **Step 4: Run** - Expected: PASS.
- [x] **Step 5: Commit** `feat(runtime): stream the task browser and take the owner's input`

### Task 7: Lifecycle policy: profiles, crashes, idle and the cap

**Files:**
- Create: `crates/sh1ft-browser/src/fleet.rs`
- Test: unit tests; `tests/fleet.rs`

**Interfaces:**
- Consumes: `Browser` (Task 5).
- Produces:
  - `profile_dir(run: &Path, task: &str) -> PathBuf`, `files_dir(run: &Path, task: &str) -> PathBuf` (`<run>/browser/<task>/profile|files`)
  - `prepare(dir: &Path) -> Result<(), BrowserError>`: creates with 0700, refuses a symlink or a folder owned by someone else (as the socket folder rule in `lifecycle.md`).
  - `sweep(run: &Path, live_tasks: &HashSet<String>) -> Vec<PathBuf>`: deletes `<run>/browser/<key>` for keys not live, returns what it deleted.
  - `Use { task: String, last_used: Instant, on_screen: bool }`
  - `idle_to_stop(uses: &[Use], now: Instant, idle: Duration) -> Vec<String>`; `evict_for(uses: &[Use], cap: usize) -> Option<String>` (the one idle longest among those off screen, else the one idle longest).
  - `Ending { Normal, Crash }`; `end(browser: &Browser, ending: Ending, profile: &Path)`: `Normal` closes then deletes the profile, `Crash` (the process died, or the idle stop) keeps it.
  - `Browser::exited(&self) -> bool` (the child has ended), for the caller to tell "restarted".

- [x] **Step 1: Write the failing tests**
  - `idle_needs_both_time_and_off_screen`: a browser idle 20 min but on screen is not stopped; one idle 16 min off screen is.
  - `the_fifth_evicts_the_longest_idle_off_screen`.
  - `sweep_keeps_live_tasks_only`.
  - `prepare_refuses_a_symlink`.
  - `tests/fleet.rs`: `a_normal_end_deletes_the_profile`; `a_crash_keeps_the_cookie` (set a cookie on the fixture, kill -9 Chromium, `Browser::start` on the same profile, the cookie is there).
- [x] **Step 2: Run** - Expected: FAIL.
- [x] **Step 3: Implement.**
- [x] **Step 4: Run** - Expected: PASS.
- [x] **Step 5: Commit** `feat(runtime): end, restart and cap the task browsers`

---

## Phase C: the app

### Task 8: A task key that survives a relaunch

The spec names profiles and leaves by task, and "a crash keeps the profile" needs that name to survive a relaunch. `Tab.id` is a counter not saved in `ui.json` (`workspace.rs:1078`, `SavedTab`), so it cannot name a folder.

**Files:**
- Modify: `crates/sh1ft/src/tab.rs` (`Tab.key`), `crates/sh1ft/src/workspace.rs` (`SavedTab.key`, new tabs, load)
- Test: `workspace.rs` tests

**Interfaces:**
- Produces: `Tab.key: String`, 16 lowercase hex characters from `getrandom`, given at creation, saved as `SavedTab.key` (`#[serde(default)]`: a file without it gets a fresh key at load); `Workspace::tab_by_key(&self, key: &str) -> Option<&Tab>`. `ui.json` stays version 3.

- [x] **Step 1: Write the failing tests**: `a_task_keeps_its_key_across_save_and_load`; `an_old_file_gets_keys` (a version 3 file without `key`: every tab has a 16-hex key, all distinct); `keys_never_repeat_in_one_workspace` (100 new tasks).
- [x] **Step 2: Run** `cargo test -p sh1ft workspace::` - Expected: FAIL.
- [x] **Step 3: Implement.**
- [x] **Step 4: Run** `cargo test -p sh1ft` - Expected: PASS.
- [x] **Step 5: Commit** `feat(ui): give each task a key that survives a relaunch`

### Task 9: The window owns the browsers

**Files:**
- Create: `crates/sh1ft/src/window/browsers.rs` (as `window/children.rs`)
- Modify: `crates/sh1ft/Cargo.toml` (`sh1ft-browser`), `crates/sh1ft/src/window.rs` (field, task close, quit, launch sweep), `crates/sh1ft/src/api/handlers.rs` (`UiRequest::Browser`)
- Test: `crates/sh1ft/tests/window.rs` (needs the real Chromium as Task 4's tests do)

**Interfaces:**
- Consumes: `Browser`, `fleet::*` (Tasks 5-7), `Tab.key` (Task 8), `Workspace::task_of_child`, `tab_of`.
- Produces:
  - `WorkspaceWindow.browsers: HashMap<String /* task key */, BrowserSlot>`; `BrowserSlot { browser: Arc<Browser>, queue: Queue, last_used: Instant, history: Vec<Gesture>, restarted: bool }`
  - `Gesture { agent: Option<String> /* terminal */, words: String /* "goto /login" */, intent: Option<String>, at: Instant, result: GestureResult }`, `GestureResult { Running, Done, Failed(String) }`, appended by every agent or owner command; Task 12 draws them.
  - `WorkspaceWindow::caller_task(&self, terminal: &str) -> Option<String>`: the key of the terminal's tab, or of its root ancestor's tab (`task_of_child`).
  - `WorkspaceWindow::browser_for(&mut self, task: &str, cx) -> Task<Result<Arc<Browser>, BrowserError>>`: starts one when absent or `exited()` (setting `restarted`), evicting per `evict_for` with cap 4; a 60 s timer runs `idle_to_stop` while at least one browser lives.
  - `UiRequest::Browser { caller: String, call: Call, reply: oneshot::Sender<Result<serde_json::Value, ApiError>> }` (the `Call` variants come in Task 10; this task routes `browser.close` only, to prove the path).
- Rules: closing a task ends its browser `Normal`; a quit (`core::stop_everything` path in `window.rs`) ends every browser `Normal` before `clean-quit` is written; at launch, after `ui.json` loads, `fleet::sweep` with the live keys.

- [x] **Step 1: Write the failing tests** (window tests, isolated core and `HOME` as the existing ones)
  - `closing_a_task_ends_its_browser`: start a browser for task A, close A: `pgrep -f <profile>` empty, profile folder gone.
  - `quit_ends_every_browser` (beside `quit_stops_every_terminal`).
  - `a_close_during_a_waiting_goto_answers_at_once` (Review Focus 4: a `goto` on a never-listening port, close the task after 1 s: the call answers `Closed` within 2 s).
  - `launch_sweeps_profiles_of_gone_tasks`.
  - `caller_task_of_a_child_is_its_parents` (pure, in `browsers.rs` tests through `Workspace`).
- [x] **Step 2: Run** `cargo test -p sh1ft --test window browser` - Expected: FAIL.
- [x] **Step 3: Implement.** Chromium calls run on `cx.background_spawn`, never on the UI thread.
- [x] **Step 4: Run** `cargo test -p sh1ft` - Expected: PASS.
- [x] **Step 5: Commit** `feat(runtime): keep one browser per task in the window`

### Task 10: `browser.*` calls and `sh1ft browser`

**Files:**
- Modify: `crates/sh1ft-api/src/wire.rs`, `crates/sh1ft/src/api/handlers.rs`, `crates/sh1ft/src/window/browsers.rs`, `crates/sh1ft-cli/src/args.rs`, `main.rs`, `output.rs`
- Test: their test modules; `crates/sh1ft-cli/tests/command.rs`; `crates/sh1ft/tests/api.rs`

**Interfaces:**
- Consumes: Task 9's routing.
- Produces (wire):
  - `Call::Browser { command: BrowserCommand, intent: Option<String>, timeout_ms: Option<u64> }` as `"browser"`, with `BrowserCommand` tagged `"command"`: `Open { url: Option<String> }`, `Goto { url: String }`, `Reload`, `GoBack`, `GoForward`, `Close`, `Screenshot { full_page: bool, filename: Option<PathBuf> }`, `Resize { width: u32, height: u32 }`, `Help`.
  - `BrowserResult { url: String, title: String, file: Option<PathBuf>, restarted: bool }`
  - `ErrorCode::OwnerHasControl`, `ErrorCode::BrowserClosed` (`"owner_has_control"`, `"browser_closed"`).
  - `Command::Browser { command: BrowserCommand, intent, timeout_ms, json }` in `sh1ft-cli`.
- Rules:
  - `intent` cut to 200 characters and stripped of control characters at the handler; `filename` must be absolute after the CLI resolves it against its own folder; screenshots otherwise go to `files_dir` as `screenshot-<n>[-full].png`.
  - Owner callers get `BadRequest`. The window resolves `caller_task` at each call and acts only on that task's browser, so no call can name another task's; a terminal whose task cannot be resolved gets `Internal` "this pane's task could not be resolved: try again". The spec's `not_your_browser` has no case in step 1 (no call names a task): Task 2 records it, and the code is added by the first step whose calls can name one.
  - Pane display comes with Task 11, which makes `open` show it.
  - CLI timeout per call: `timeout_ms` (default 10 000) + 30 000 for `open`/`goto`, + 5 000 margin. Output: `Page: <url> - <title>`, then `File: <path>` when a file was written, then `Browser restarted (cookies kept, tabs lost)` when `restarted`. `sh1ft browser help` prints the step 1 reference without calling the app.
- [x] **Step 1: Write the failing tests**
  - `wire.rs`: one round trip per `BrowserCommand` against fixed JSON; the two new codes serialize as above.
  - `args.rs`: `browser_goto_takes_a_url`; `browser_screenshot_flags` (`--full-page --filename shot.png` -> absolute path under the current folder); `intent_and_timeout_parse_on_every_command`; `browser_without_command_is_a_usage_error`.
  - `output.rs`: `a_browser_answer_prints_page_then_file`; `a_restart_is_said`.
  - `handlers.rs`: `browser_calls_from_the_owner_are_refused`; `a_browser_call_goes_to_the_window_with_the_caller`.
  - `a_screenshot_goes_to_the_task_files_folder_by_default` (path under `<run>/browser/<key>/files/`, not the cwd).
  - `tests/api.rs`: `a_pane_drives_its_tasks_browser` (open a local fixture, `Page:` line with its title); `two_tasks_get_two_browsers` (two tasks' panes open, each sees only its own URL in `--json`); `an_owner_in_control_refuses_goto` (`set_control(Owner)` through the window, `goto` exits 1 with `owner_has_control`, `screenshot` exits 0).
  - `command.rs`: `browser_help_needs_no_app` (no socket: exits 0 and lists the eight commands).
- [x] **Step 2: Run** `cargo test -p sh1ft-api -p sh1ft-cli -p sh1ft` - Expected: FAIL.
- [x] **Step 3: Implement.**
- [x] **Step 4: Run** - Expected: PASS.
- [x] **Step 5: Commit** `feat(runtime): drive the task browser with sh1ft browser`

### Task 11: The browser pane

**Files:**
- Create: `crates/sh1ft/src/browser/mod.rs` (leaf naming, pure geometry), `crates/sh1ft/src/browser/view.rs` (the view entity)
- Modify: `crates/sh1ft/src/panes.rs` (render dispatch beside `diff_target`), `panebar.rs` (the bar), `workspace.rs` (leaf skipped by pane lookups and not saved, as the diff leaf), `topbar.rs` (shelf chip), `palette/` (`+ Add` entry "Browser"), `window.rs` (`cmd-w` on the pane or chip asks, then ends the browser `Normal`)
- Test: unit tests in `browser/mod.rs`, `workspace.rs`; `crates/sh1ft/tests/window.rs`

**Interfaces:**
- Consumes: `Page::start_screencast`, `ack`, `stop_screencast`, `input` (Task 6); `browsers` (Task 9).
- Produces:
  - `browser_leaf(task: &str) -> String` (`"browser:<key>"`), `browser_target(leaf: &str) -> Option<&str>`
  - `Fit { scale: f32, origin: Point<Pixels>, size: Size<Pixels> }`, `fit(frame: Size<f64>, pane: Bounds<Pixels>) -> Fit` (letterbox, centered); `Fit::to_page(&self, p: Point<Pixels>) -> Option<(f64, f64)>` (`None` outside the frame)
  - `BrowserView` with `set_visible(bool)` driving start/stop of the screencast; decode on `cx.background_spawn`; paint one `RenderImage`, `cx.drop_image` the previous after the next is painted, then `Page::ack`.
  - `WorkspaceWindow::show_browser_pane(&mut self, task: &str, beside: &str, select: bool, cx)`
- Bar: title, URL (click turns it into a one-line input; enter runs `goto` as the owner), back, forward, reload, then minimize, fill, close (bar rules of `docs/integrations/gpui.md`, "Panes").
- Keys: with the pane focused, keys not bound by sh1ft's keymap go to `Page::input`; text through `Text`.

- Rule: `open` calls `show_browser_pane(task, caller, false)` the first time a task's browser starts; later calls never reopen a minimized pane.

- [x] **Step 1: Write the failing tests**
  - `browser/mod.rs`: `a_wide_frame_letterboxes_top_and_bottom`; `a_click_maps_back_through_the_scale` (frame 1280x800 in a 640x600 pane: pane point at the frame's center maps to (640, 400)); `a_click_in_the_bars_is_outside`.
  - `workspace.rs`: `browser_leaf_not_saved`; `browser_leaf_skipped_by_pane_lookup` (as the two diff tests).
  - `tests/window.rs`: `open_shows_the_pane_beside_without_focus`; `a_minimized_pane_stops_the_screencast` (no frame in 1 s after minimize); `a_task_not_shown_stops_the_screencast` (select another task: no frame in 1 s; the window not active counts as shown, hidden or minimized window as not); `closing_the_pane_keeps_the_browser_on_the_shelf`; `only_one_frame_image_lives` (paint 50 frames: the view's live image count is 1); `resizing_the_pane_never_resizes_the_page` (`window.innerWidth` stays 1280 after the pane shrinks); `the_shelf_keeps_a_chip_for_a_live_browser`.
- [x] **Step 2: Run** - Expected: FAIL.
- [x] **Step 3: Implement.**
- [x] **Step 4: Run** - Expected: PASS.
- [x] **Step 5: Leak check in the bundle**: `cargo xtask bundle`, relaunch sh1ft, open the spike's animated fixture from a pane, sample sh1ft's physical footprint (`proc_pid_rusage`) every 10 s for 5 minutes. Expected: growth under 50 MB.
- [x] **Step 6: Commit** `feat(ui): show the task browser as a pane`

### Task 12: The look: cursor, target, spotlight, intent, history, control, chips, thumbnail

The spec's "Look" section is the reference for every value; step 1 has three gestures (`open`, `goto`, `reload`, plus `go-back`, `go-forward`, `resize`, `screenshot`), which have no target element and no pointer: the cursor, the ring and the spotlight need a point or an element, so their code lands with step 3's first gesture that has one (no unused code now). Said to the owner at the Task 2 gate. This task draws what step 1's gestures can show.

**Files:**
- Create: `crates/sh1ft/src/browser/overlay.rs` (pure model), `crates/sh1ft/src/browser/paint.rs` (drawing)
- Modify: `browser/view.rs`, `sidebar/tasks.rs` (thumbnail and intent on hover at the end of the crew line, or of the second line without children), `window/browsers.rs` (`Gesture` record, thumbnail capture after each agent gesture with `Page.captureScreenshot` at about 100 px wide)
- Test: unit tests in `overlay.rs`, `sidebar/tasks.rs`

**Interfaces:**
- Consumes: `Gesture`, `GestureResult` (Task 9), `Control` (Task 6), `face::face_of`.
- Produces:
  - `Overlay::from(history: &[Gesture], control: Control, viewport: Viewport, scheme: &str) -> Overlay` with: `intent_pill: Option<(Option<String>, String)>`, `history_chips: Vec<Chip>` (repeated gestures folded as `×N`), `control_pill: ControlPill { Take, Give }`, `viewport_chip: String` (`"1280×800 · clair"`), `agent_face: Option<Face>` (the running gesture's agent, `face::face_of`, beside the intent pill).
  - `TakeControl` and `GiveControl` actions on the key fixed in Task 2.
- [x] **Step 1: Write the failing tests**
  - `the_intent_pill_shows_the_running_gesture`; `without_intent_only_the_gesture_shows`; `repeated_gestures_fold` (three `reload` in a row -> one chip `reload ×3`); `a_failed_gesture_keeps_its_reason`; `taking_control_swaps_the_pill`; `the_viewport_chip_reads_size_and_scheme`; `the_intent_is_drawn_as_one_plain_line` (newlines and control characters gone, cut with `…`).
  - `sidebar/tasks.rs`: `a_driven_browser_adds_a_thumbnail_to_the_row`; `an_idle_browser_adds_nothing`.
- [x] **Step 2: Run** - Expected: FAIL.
- [x] **Step 3: Implement** the model and its drawing over the frame (never into the page). The pill "Prendre la main" with its key caps (`theme::kbd`).
- [x] **Step 4: Run** - Expected: PASS.
- [x] **Step 5: Commit** `feat(ui): show what the agent does in the task browser`

### Task 13: Tell the agents, and the docs

**Files:**
- Modify: `crates/sh1ft-cli/src/context.md`, `docs/integrations/agents.md`, `docs/integrations/herdr-core/lifecycle.md` (the `sh1ft` command list), `docs/integrations/gpui.md` (the browser pane, the one-image rule), `docs/risks.md`, `AGENTS.md` (docs list)
- Create: `docs/integrations/browser.md` (engine, pipe, flags, profiles, lifecycle, certificates, how to move the Chromium pin)

- [x] **Step 1:** Add the paragraph (about 400 characters, `--intent` included), e.g. `Test web pages in your task's browser, which the owner watches: sh1ft browser open <url>, goto, reload, screenshot, resize. Pass --intent "<what you are checking>" on each. sh1ft browser help lists everything.` If the total passes 2000, shorten another paragraph.
- [x] **Step 2: Run** `cargo test -p sh1ft-cli context_prints_the_text_in_a_pane` - Expected: PASS.
- [x] **Step 3:** Write the docs; `risks.md` row "Page content reaches agents" (untrusted, like terminal output).
- [x] **Step 4: Commit** `docs(context): tell agents about the task browser`

### Task 14: End to end in the app

- [x] **Step 1:** `cargo xtask dmg`, relaunch sh1ft from the bundle (allowed without asking, `relaunch-sh1ft-freely`), frontmost-PID check before any keystroke, screenshots by window id (`no-blind-gui-keystrokes`).
- [x] **Step 2:** From a pane: `sh1ft run --name web -- python3 -m http.server 8765 --directory crates/sh1ft-browser/tests/fixtures`, then at once `sh1ft browser open http://localhost:8765/ --intent "Ouvre la page d'accueil Brumelonde"`. Expected: the call waits for the server, the pane opens beside without taking the focus, the intent pill and the history chip show, the viewport chip reads `1280×800`.
- [x] **Step 3:** Click and type in the page as the owner; take control with the key, run `sh1ft browser reload`: exits 1 `owner_has_control`; give it back; `reload` works.
- [x] **Step 4:** `sh1ft browser screenshot --full-page`: the file is under the run folder, not in the repository; `git status` clean.
- [x] **Step 5:** From another task's pane, `sh1ft browser open about:blank` opens that task's own browser; the first task's pane is untouched.
- [x] **Step 6:** `kill -9` the first browser's Chromium; next `sh1ft browser reload` says it restarted. Close the task: no Chromium left for its profile, profile gone. Quit sh1ft: `pgrep -fl Chromium` shows none of sh1ft's.
- [x] **Step 7:** Report what was clicked and what was scripted, with screenshots; then the step's merge request through `/pr`.
