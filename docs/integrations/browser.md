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
5. Run the browser tests until green, the parity suite included (from the step 2 snapshot work
   onward): the script is internal API, and every call sh1ft makes into it lives in
   `crates/sh1ft-browser/src/inject.rs` and its `wrapper.js`, whose test
   (`tests/inject.rs`, `every_script_call_works_on_the_pinned_script`) calls each of them on
   the committed script.

## Profiles and files

Under the window's run folder, one folder per task, named by the task's key (16 lowercase hex
characters, nothing else is accepted as a path):

```
<run>/browser/<key>/profile        Chromium's user data
<run>/browser/<key>/files          screenshots, outside the repository
<run>/browser/<key>/counters.json  the task's frame and reference counters
```

Both folders are mode 0700; a folder that is a symlink, a file or another user's is refused, and
one open to others is narrowed. At the next start, folders of tasks that no longer exist are
deleted.

`counters.json` (`fleet::counters_path`) holds the last frame sequence given and the highest
reference number given in any frame: `{"frame_seq": 2, "highest": 40}`. It outlives the task's
browsers and sh1ft itself, so a restarted browser never hands out a number an agent may still
hold. While a record lives, each frame sequence has its own floor; a new record starts every
frame above `highest`. Two numbers keep the file a few bytes however many frames a task meets,
so it always rereads whole (a file over 4 KB is not ours). It is written whole, mode 0600, to a temp name of its own
(`fleet::write_private_no_follow`) then renamed over the file, under the counters' own mutex,
each time one of its two numbers rises; a symlink at its path is left as it is and never read through. A file
missing, unreadable or not JSON reads as zeros. A browser's end keeps it, so a task folder that
holds one stays until the next app start, like one holding files.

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

- **Page sessions only.** An iframe session refuses the `Security` domain (`Command can only be
  executed on top-level targets`), and Chromium raises the certificate errors of every frame of
  a page, out-of-process iframes included, on the page's session (spike 05).
- **A dropped error is not replayed.** The answer is sent at once, nothing awaited before it,
  its reply ignored. Still, while an error waits, any commit elsewhere in the page (another
  frame's document, even a `pushState`) makes Chromium forget it: the request ends
  `net::ERR_ABORTED`, a later answer gets `Unknown event id`, and no new error comes (spike 05,
  pinned by `a_commit_in_the_page_drops_a_waiting_certificate_error`). sh1ft does not navigate
  the frame again: such a load is browser-initiated (`Sec-Fetch-Site: none`, `SameSite=Strict`
  cookies sent) on behalf of whichever page caused the navigation, a confused deputy that no
  check of the page's URL closes (a remote opener drives a local popup, a remote iframe in a
  local page navigates itself to a local URL). The frame stays on its error; a reload fixes it.
  Owner decision, 2026-12-23.

## Sessions and events

- **Attach.** Every page and iframe session calls `Target.setAutoAttach {autoAttach, flatten,
  waitForDebuggerOnStart: true}`, so its iframes and workers wait for sh1ft. When a target
  attaches, the pump installs it if it is a page or an iframe, then sends
  `Runtime.runIfWaitingForDebugger` to **every** attached session, workers and service workers
  included, also when the install failed: a session left waiting hangs its target. Workers get
  no domain. Cross-origin iframes (`localhost` inside `127.0.0.1` is another site) attach on
  their page's session; same-origin ones stay in the page's target.
- **Install** (`browser.rs`, in order, before the page is handed out): `Security.enable` and
  `Security.setOverrideCertificateErrors` (pages only), `Page.enable`,
  `Page.setLifecycleEventsEnabled`, the password watcher
  (`Page.addScriptToEvaluateOnNewDocument {source, worldName: "sh1ft"}`), `Runtime.enable`,
  `Log.enable`, `Network.enable` (50 MB of response bodies per page, 10 MB per response),
  `Target.setAutoAttach`.
- **The `sh1ft` world.** The watcher's registration creates an isolated world named `sh1ft` in
  every new document of an installed session (not in a target's first `about:blank`). The page
  shares its DOM, not its JavaScript: `__sh1ftSensitive` is `undefined` to the page. The
  watcher (`watcher.js`) keeps there a `WeakSet` of every input that was sensitive at any moment
  since the document loaded (`type=password`, or an `autocomplete` naming `current-password`,
  `new-password` or `one-time-code`): the scan at `DOMContentLoaded`, `focusin`, `input` and
  `change` in capture (`composedPath()[0]`), and a `MutationObserver` on the document and on
  every open shadow root it meets, which also records an input whose old `type` was
  `password`. A shadow root attached to a host already in the page, and never focused nor typed
  into, is not seen.
- **Frames** (`frames.rs`): the pump keeps, per frame id, the session its document runs in, its
  default context and its `sh1ft` world, from `Runtime.executionContextCreated`,
  `executionContextDestroyed`, `executionContextsCleared` (per session) and
  `Target.detachedFromTarget`. Each change gives the frame a new generation, never reused.
  `Page::frame` and `Page::main_frame` read a copy of it, never holding the pump's lock; the
  main frame's id is its target's (`Page::main_frame_id`).
- **Routes in the CDP reader**, which never waits:
  - **lifecycle**, unbounded, read by the pump: page load and lifecycle, navigations
    (`frameNavigated`, `navigatedWithinDocument`),
    dialogs, contexts, certificate errors, `Target.*`, `Inspector.*`;
  - **record**: `Runtime.consoleAPICalled`, `Runtime.exceptionThrown`, `Log.entryAdded` and
    `Network.requestWillBeSent`, `requestWillBeSentExtraInfo`, `responseReceived`,
    `responseReceivedExtraInfo`, `loadingFinished`, `loadingFailed` go to the `Recorder` given to
    `Cdp::launch`, called by the reader itself, in order and without loss; it must return at
    once. `Page.frameNavigated` is recorded too (the navigation mark) and then sent on the
    lifecycle route. `Browser::start` takes the task's `TaskRecord` as the recorder and the page
    keeps it (`Page::record`);
  - **frame**: the newest screencast frame, a slot of one;
  - **noise**: everything else, at most 1,024 waiting, then dropped and counted.

## The script in each frame

`inject.rs` runs Playwright's injected script (`inject::SOURCE`) in the `sh1ft` world of a frame
and holds every call sh1ft makes into it. Nothing is injected at page load: `inject::instance`
makes the instance on the first command that needs the frame.

- **Instance.** One `Runtime.evaluate` in the frame's `sh1ft` world (the watcher's, never
  `Page.createIsolatedWorld`), named by its `uniqueContextId` (the `uniqueId` of its
  `Runtime.executionContextCreated`, kept in the frame registry), never by its numeric id, which
  after a cross-process navigation can name another context, the page's own included;
  `returnByValue: false`, of the wrapper
  `(() => { const module = {};\n<source>\n;\n<wrapper.js>\n})()`. `wrapper.js` gets the
  options (Playwright's for Chromium: `stableRafCount: 1`, `isUtilityWorld: true`,
  `frameSeq`, `customEngines: []`...) and the floor by substitution; the source is never
  edited. It returns the instance, sh1ft's reference table and the hooks
  (`renderAriaSnapshotAsYaml`, `lastRef`). The page keeps the instance per frame while the
  frame's generation holds; a new document, or a context destroyed or cleared, makes the next
  call inject again. A frame whose world is not there yet is waited for until the command's
  timeout; a document replaced during the evaluation, even one that answered, is retried on its
  successor. Every later call goes to the instance's object, so it stays in that world.
- **Frame numbers.** 0 for the main frame; any other takes `TaskRecord::next_frame_seq` on its
  first use and keeps it, by frame id, for the browser's life. Its references read `f<n>e<m>`.
- **References.** `lastRef` starts at `TaskRecord::ref_floor(seq)`, so a new document, a new
  browser or a relaunched sh1ft never hands out a number the task gave before. Every snapshot
  of the frame, full or partial, puts its references in the table and drops the entries whose
  element left the document; `ref_of` answers an element still connected and still carrying
  that reference (a new role or name gives a new one). Elements carry their reference in the
  world, so every instance of one world shares a count (`__sh1ftWorld.highest`): each snapshot
  starts above it and raises it, and two instances made at once never give the same number.
- **Passwords.** Once per world, the wrapper redefines `HTMLInputElement.prototype.value`,
  `Attr.prototype.value` (for a `value` attribute) and `Element.prototype.getAttribute('value')`
  to answer `<hidden, N characters>` (code points) for a sensitive input: one in the watcher's
  set, or sensitive now (its `type` is `password` or its `autocomplete` names
  `current-password`, `new-password` or `one-time-code`, read with the native getters). An empty
  value stays empty. The page and its own scripts read the real values.
- **Named access.** An element's `id`, or the `name` of a form, image or embed, names a window
  property in every world, the `sh1ft` world included (checked in Chromium 159: `<a
  id="__sh1ftMasked">` made `typeof __sh1ftMasked` `"object"` there). sh1ft's own globals
  (`__sh1ftWorld`, `__sh1ftSensitive`) are therefore read only as own data properties of the
  world's global, which only `defineProperty` makes; a global is never trusted by its value.
- **The page cannot reach it**: the world shares the DOM, not the globals or prototypes, so a
  page that defines `module`, patches builtins or sets a strict `Content-Security-Policy` is
  read as any other (`tests/inject.rs`).
- **Calls**, each a `Runtime.callFunctionOn` on the wrapper's object, without a timeout of
  their own (the command's applies): `aria_snapshot_json` (`ai` mode, from
  `body,frameset,:root:not(html)` or an element, with an optional depth; `None` while the
  document has no root; its `json` as text), `merge_frames`, `render_yaml`, `resolve` (one
  element, none, or several: their count and Playwright's strict mode message), `as_locator`, `parse_and_check`, `element_states` (`checkElementStates`),
  `ref_of`, `highest_ref`. An exception in the script is a `Protocol` error naming it. Each is
  sent in the queue's agent slot, held only while it is sent (`Page::queued`), so the owner's
  input keeps its place; the owner's control is not checked, reading is always allowed. A
  snapshot settles the world's count (`sync`) in a `finally`, so numbers given before a throw
  are never given again.

## Snapshots

`Page::snapshot(target, depth, timeout)` (`snapshot.rs`) answers Playwright's `ai` YAML,
checked line for line against what `page.ariaSnapshot({ mode: 'ai' })` of Playwright 1.66.1
prints for `tests/fixtures/app.html` (`app.snapshot.yml`, `tests/snapshot.rs`), passwords
aside. Everything sits under the command's deadline, the instances' waits included.

- **Frames merged** as `ariaSnapshotWithBaseURIForFrame` does in Playwright's server: the
  frame's `aria_snapshot_json`, then for each `iframe` node it rendered (`iframeRefs` that are in
  `iframeDepths`), the element (`ref_of`), its `DOM.describeNode` `frameId` (in-process or in
  its own target), that frame's instance and snapshot, grafted under the node by
  `inject::merge_frames` in the parent's world: the node takes the frame's `baseURI` (printed
  `- /baseURI:`) and, unless the frame is empty, its nodes in place of its text. A frame that
  cannot be read (detached, crashed, its world not there yet: never waited for) leaves the
  iframe a leaf. The merged tree is rendered by the first frame's instance. After each frame's
  snapshot, `TaskRecord::raise(seq, highest_ref)`.
- **Trees travel as text.** A tree sent by value fails past Chromium's 300 levels (`CBOR: stack
  limit exceeded`) and serde_json reads 128, so each frame's
  `json` leaves its world as `JSON.stringify` text, is merged and rendered in a world with
  `JSON.parse`, and is never parsed by sh1ft (`a_very_deep_page_is_read`: 200 nested lists and
  150 more in a frame). Playwright 1.66.1 times out on that page. A reply serde_json still
  cannot read ends its call with a `Protocol` error, its `id` read without the rest
  (`cdp::reply_id`), instead of leaving the call to its timeout.
- **Depth.** A frame's nodes sit one level below their iframe: an iframe at the limit stays a
  leaf, one just above it shows its frame's roots without their children. Playwright passes
  `depth - at - 1`, which its script reads as "no limit" at 0 and below, so it prints the whole
  frame there; sh1ft keeps to the limit.
- **Target.** None: the main frame from `body,frameset,:root:not(html)`, looked for again every
  100 ms while the document has none. A reference (`e5`, `f2e4`): its frame (by number, while the
  page knows it) and its table; anything else is `StaleRef`. Anything else is a selector of the
  main frame (locator strings and the hint for iframes come with the target forms): none is
  `NoMatch`, several are `StrictMode { target, count, detail }`, whose reason is one line
  (`.controle matches 2 elements`) and whose `detail` is Playwright's message listing them,
  values masked.
- **A navigation during the command.** A call that meets a document that is gone is
  `Navigated` when the frame's generation moved. When Chromium answers that the context, the
  world (`uniqueContextId not found`, Chromium 159's words for a destroyed world) or the object
  is not found but the generation of the frame the command reads (a reference's own frame, else
  the main frame) has not moved, it is given 500 ms to move (Chromium
  can say a context is gone before its events arrive); if it does not, Chromium's error is the
  answer at once (`an_object_gone_without_a_navigation_is_said_at_once`). After a navigation, a
  whole snapshot runs once more, on the new document, under the same deadline; a partial one
  answers `Navigated` (`the page navigated during the command: run it again`). Never a mix of
  two documents (`a_navigation_during_a_snapshot_is_said`).

`find::matches(yaml, text, 50)` keeps the lines whose name, text or `/url` holds the text (case
ignored, accents as written, whitespace normalized), each after its ancestors' lines, and counts
the matches past the limit. `files::cut_lines` keeps the first whole lines within 40,000
characters; `files::write_numbered` writes `snapshot-r<n>.yml` and the other numbered files with
`create_new`, mode 0600, `O_NOFOLLOW`, at the first free number. The app prints and writes them
(step 2's wiring).

## The task record

One `TaskRecord` per task (`record.rs`), handed to each `Browser::start` of the task. Until the
window keeps one per task, each start opens a new one on `counters.json`, so
the logs begin again with each browser.

- **Logs** (`logs.rs`), appended by the CDP reader under the logs' mutex, held for one append,
  never across I/O:
  - **console**: `Runtime.consoleAPICalled`, `Runtime.exceptionThrown` and `Log.entryAdded` of
    every page and iframe session, the last 1,000 (older ones dropped and counted). Levels:
    `error` and `assert` are errors, `warning` a warning, `debug` debug, any other console type
    info; `Log` levels by name, `verbose` debug; an uncaught exception is an error
    (`Uncaught TypeError: ...`). Arguments as Chromium describes them. Text cut at 2,000
    characters; an error keeps its first 5 stack frames under it, one a line
    (`    at name (url:line:column)`, the name cut at 200 characters); the source is `url:line:column`, 1-based, URLs cut at
    500 characters.
  - **requests**: from `Network.requestWillBeSent`, `requestWillBeSentExtraInfo`,
    `responseReceived`, `responseReceivedExtraInfo`, `loadingFinished`, `loadingFailed`, the last
    500, numbered per task from 1 (numbers go on past a browser's end), keyed by `requestId`,
    each redirect an entry of its own (the previous one gets the redirect's status and headers).
    `data:`, `blob:` and WebSockets are left out. Each entry remembers the last session that
    reported it. The `ExtraInfo` headers (with `Cookie` and `Set-Cookie`) win over the others; an
    `ExtraInfo` event that comes before its request waits for it (500 at most); a redirect hop
    keeps the headers of its own `responseReceivedExtraInfo` (`Set-Cookie` of a login's 302).
    URL cut at 4,096 characters, the headers of one request each way at 16 KB (the rest
    dropped), the method at 64 characters, the MIME type at 200.
  - **navigation marks**: the main frame's `Page.frameNavigated` on the page's session (no
    `parentId`) is a mark, kept in a ring of 500 of its own. "Since the last navigation" is the
    console entries after the mark, and the requests of the mark's `loaderId` (its document
    request, which comes before the mark) or started after it.
- **Bug counts**, since the task's previous `take_new`: console errors, warnings, uncaught
  exceptions, failed requests (a `loadingFailed` that is not a cancel, or a status of 400 or
  more, counted once) and dialogs (`record_dialogs`). A `Log.entryAdded` whose source is
  `network` is listed, not counted: its request already is. `page_bugs` counts the errors and
  failed requests since the last navigation, `bug_requests` lists those requests.
- **Counters**: `next_frame_seq` (1, 2, ...; 0 is the main frame), `ref_floor`, `raise`, kept in
  `counters.json` (see "Profiles and files").
- **`end_logs`** empties the logs and marks at the browser's end; the counters stay.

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
