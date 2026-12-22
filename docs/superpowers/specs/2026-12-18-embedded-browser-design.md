# Embedded browser: a Chromium agents drive from the `sh1ft` command

Date: 2026-12-18 - Status: approved by the owner (2026-12-18), look included

Workstream 3 of [the agent harness vision](2026-12-16-agent-harness-vision-design.md). This page
is the design for the whole workstream: intent, the decisions that hold for every step, and the
order of the steps. It is meant to last as long as the workstream does. Each step still gets its
own short design (a section appended here, or a page of its own linked from "Steps") before it is
built, and this page is updated when a fact or a decision changes.

## Intent

An agent in sh1ft should test its own work in a real browser, the way a developer does, and the
owner should watch it happen in the task's own window. The reference day (owner, 2026-12-18):

> The agent starts the dev server, goes to the front end, logs in, tests, finds the bugs, works
> on the visual design.

The bar is set by the owner: **it must work as well as Playwright, whatever the size of the
work.** An agent that cannot click a button Playwright would have clicked, or that clicks it
before the page is ready, has failed, even if the command exists.

The owner chose how to get there (2026-12-18):

- **sh1ft's own browser engine, written in Rust**, driving a bundled Chromium over the Chrome
  DevTools Protocol (CDP). No Node in the app.
- **Reached through the `sh1ft` command, not MCP**, like `sh1ft diff` and `sh1ft run`.
- **Built step by step**, each step useful on its own.

## Goals

1. **`sh1ft browser <command>`** drives a browser that belongs to the calling pane's task: open a
   page, read it, act on it, capture it, inspect what went wrong.
2. **Playwright-grade reliability.** Every action waits for its target to be actionable, with
   Playwright's own checks (see "Actionability"); a page is read as an accessibility snapshot whose
   element references (`e21`) the next command acts on.
3. **The owner sees it live.** The task's browser shows as a pane of the task, repainted as the
   page changes; the owner can click, scroll and type in it, and the agent's next command sees
   the result.
4. **Bugs surface by themselves.** Console errors, uncaught exceptions and failed requests are
   collected from the moment a page opens, and every command's answer says when new ones appeared
   since the last command, so an agent notices a 500 without asking for it.
5. **Visual work is possible.** Screenshots of the page, of the full page or of one element,
   at any viewport size, light or dark color scheme, reduced motion; computed styles through
   `eval`. The agent reads the image files itself.
6. **Familiar to agents.** Command names, arguments and the shape of answers follow Microsoft's
   `playwright-cli` (https://github.com/microsoft/playwright-cli), the CLI Playwright publishes for
   coding agents, so what an agent already knows carries over. sh1ft departs from it only where
   sh1ft's model differs (one browser per task, no session flag).

## Non-goals

- An MCP server for the browser. If the coordinator (workstream 4) needs MCP, it wraps the same
  API later.
- Driving the owner's own Chrome, its profile or its logins.
- Firefox or WebKit. Chromium only.
- A general-purpose browser for the owner. The pane is the task's test browser: the owner can
  type a URL in its bar, go back and forward, click and type in the page, nothing more (no
  bookmarks, history, extensions, downloads manager).
- Running Playwright test suites (`playwright test`) inside sh1ft's browser. The engine speaks
  CDP to Chromium over a private pipe and never exposes it.
- A DevTools UI in the pane.
- Videos and traces in the first four steps (step 5 may add them).

## Anti-goals

- **A browser the owner cannot see.** Whatever an agent does in a browser happens in a browser
  the owner can open as a pane of that task, at any time.
- **CDP handed to agents.** Agents reach the browser only through the API with their pane's
  token. No debugging port is ever opened: the trust rules of workstream 4 must hold here too.
- **A task reaching another task's browser**, its cookies or its storage.
- **A browser left running** after its task closes or after sh1ft quits.
- **The browser stealing focus**: opening it, navigating or a page's `alert` never take the
  window's focus or the owner's keyboard away from the pane they are in.
- **Files dropped in the repository** without the agent asking for them by path: captures and
  downloads land outside the working tree by default.
- **An action that "succeeds" without having happened**: a click that did not reach its element
  is an error, never a silent success.

## Constraints

- One `.dmg`, nothing else to install
  ([0003](../../architecture/decisions/0003-single-dmg-distribution.md)): Chromium ships inside
  the app. The vision accepted about 150 MB more; spike 03 measured the real cost (see "Which
  Chromium").
- macOS first ([0004](../../architecture/decisions/0004-macos-first.md)), Apple Silicon only
  for the browser (owner, 2026-12-18): no x64 Chromium is shipped.
- The `.dmg` is shared with the owner's colleagues: every binary in it must be redistributable.
- Quitting stops everything ([0005](../../architecture/decisions/0005-quitting-stops-the-terminals.md)):
  browsers end with the app, and after a crash they do not come back (a terminal is reattached, a
  browser is reopened by the agent's next command).
- The local API, its tokens and its families are the only door
  ([lifecycle](../../integrations/herdr-core/lifecycle.md), `crates/sh1ft/src/api/`). A pane's
  token is bound to its terminal; a pane and its descendants share one family and one repository
  (`Handler::caller_family`). The browser does not use families: its access is per task (see
  "One browser per task").
- `context.md` (`crates/sh1ft-cli/src/context.md`), the text every agent reads at session start,
  must stay under 2000 characters in total (Codex limit). The browser gets one short paragraph
  there and its details in `sh1ft browser help`.
- GPUI cannot render a web page: sh1ft paints the frames Chromium sends.
- Adding a crate dependency is asked of the owner first (global rule). The ones this design
  expects are listed in "Dependencies to ask for".

## Facts this design rests on (checked 2026-12-18)

- **Chrome for Testing** (https://googlechromelabs.github.io/chrome-for-testing/) publishes
  `chrome` and `chrome-headless-shell` per version, pinned through JSON endpoints
  (`known-good-versions-with-downloads.json`). Stable was 159.0.8154.112 (revision 1739869).
  macOS arm64 zips: `chrome` 201.5 MB, `chrome-headless-shell` 105.9 MB. Development
  reference only: not redistributable (see "Which Chromium").
- **Two headless modes** (https://developer.chrome.com/docs/chromium/headless,
  https://developer.chrome.com/blog/chrome-headless-shell): `chrome --headless` runs the real
  Chrome code path; `chrome-headless-shell` is the older, lighter wrapper around `//content`,
  and the only way to get the old mode since Chrome 132. Playwright uses the shell for headless
  runs. No official page compares their rendering or their CDP coverage.
- **`--remote-debugging-pipe`** (Chromium `content/browser/devtools/devtools_pipe_handler.cc`):
  Chrome reads CDP on fd 3 and writes on fd 4, one JSON message per NUL byte (or CBOR with
  `=cbor`); no TCP port. Chrome 136 and later ignore remote debugging on the default profile, so
  `--user-data-dir` is always passed
  (https://developer.chrome.com/blog/remote-debugging-port).
- **Signing**: whatever build ships is re-signed inside sh1ft's bundle with sh1ft's identity and
  the entitlements Chromium's own signing scripts use
  (https://chromium.googlesource.com/chromium/src/+/HEAD/chrome/installer/mac/signing); `codesign`
  refuses a bundle that still carries extended attributes. `--use-mock-keychain` keeps Chromium
  away from the Keychain.
- **Redistribution**: Chrome for Testing and Playwright's browsers are not redistributable;
  ungoogled-chromium and our own Chromium builds are (BSD-3 and third-party notices). See
  "Which Chromium".
- **Rust crates**: `chromiumoxide` 0.9.1 (2026-02-25) talks to Chrome over WebSocket only; its
  generated CDP types live apart in `chromiumoxide_cdp` 0.9.1. `headless_chrome` 1.0.22
  (2026-06-11) covers less of the protocol. Neither documents pipe support. The `ferridriver`
  crate has a pipe transport worth reading
  (https://docs.rs/crate/ferridriver/0.3.0/source/src/backend/cdp/pipe.rs).
- **Playwright's actionability checks** (https://playwright.dev/docs/actionability) and
  **aria snapshot format** (https://playwright.dev/docs/aria-snapshots): see "Actionability" and
  "Snapshots" below.
- **CDP events for bugs**: `Runtime.consoleAPICalled`, `Log.entryAdded`,
  `Runtime.exceptionThrown` (promise rejections included), `Network.responseReceived`,
  `Network.loadingFailed`. **Frames**: `Page.startScreencast` sends a frame when the page repaints,
  each acknowledged with `Page.screencastFrameAck`. Both checked in spike 03 against
  https://chromedevtools.github.io/devtools-protocol/ and observed live: none of the five events is
  deprecated; the screencast methods are experimental; `Security.certificateError` and its two
  commands, used for certificates, are deprecated (see "Step 1 design").

## Approaches considered

How agents drive the browser (owner's choice: 3, then "CLI, not MCP").

1. **sh1ft ships Playwright MCP with a Node runtime** and wires it into agents' configs, connected
   to the task's Chromium. The real Playwright, at once; about 100 MB of Node more, an MCP entry
   in agents' configs, and the browser's CDP exposed to a Node process.
2. **Agents bring their own Playwright MCP**, sh1ft provides Chromium and its address. Lighter,
   but the owner installs and configures it, against
   [0003](../../architecture/decisions/0003-single-dmg-distribution.md), and a misconfigured MCP
   starts its own invisible browser.
3. **sh1ft's own engine in Rust, reached through the `sh1ft` command (chosen by the owner).** No
   Node, CDP never leaves sh1ft, one tool usable from a shell, from the UI and by the coordinator.
   The cost: catching up with Playwright's reliability ourselves, hence the step plan and a
   parity suite that measures it (see "How we know it works as well as Playwright").

Within 3, how a snapshot is built:

- **a. Chromium's accessibility tree** (`Accessibility.getFullAXTree`, each node carrying a
  `backendDOMNodeId`). Little code, Chromium's own roles and names; experimental domain, slow on
  huge pages, and blind to what Playwright adds (visibility rules, iframes merged in one tree).
- **b. A script injected in the page**, as Playwright does: walk the DOM, compute roles and names
  per the ARIA specs, keep a map from reference to element in the page. Full control, same
  semantics as the actionability checks that also run in the page; much more code.

The choice is step 2's design. This page only fixes what both must give (see "Snapshots").

## Decided

### Where things run

```
sh1ft.app
├── sh1ft (GPUI client)
│   ├── api.sock ─── sh1ft browser ... (from a pane, with its token)
│   └── browser engine (crate sh1ft-browser, in the client process)
│        └── one CDP pipe (fd 3 / fd 4) per task's browser
│              ▼
└── Contents/Helpers/Chromium ...   one process tree per task's browser
```

- **A new crate, `sh1ft-browser`**: launching Chromium, the pipe transport, CDP sessions and
  targets, the event log (console, errors, requests), snapshots, actionability, actions, captures.
  It knows nothing of GPUI and nothing of the API: the app wires it to both. Its logic is tested
  against a real Chromium on local fixture pages.
- **The engine lives in the client process**, like the API server (the vision's "inside the
  app"). Chromium is a child process of sh1ft: when sh1ft ends, the pipe closes and Chromium
  exits, crash included.
- **The API grows `browser.*` calls** in `sh1ft-api` (`wire.rs`), handled in
  `crates/sh1ft/src/api/`, one task check per call: the caller's task, resolved by the window from its token's terminal
  through a `UiRequest`, must be the browser's. `caller_family` does not apply to `browser.*`.
- **The `sh1ft` command grows `sh1ft browser <command>`** in `sh1ft-cli`.
- **Long calls already fit the API**: one request line (64 KiB at most) and one answer line per
  connection, and the command picks a timeout per call (`sh1ft-cli/src/main.rs`, 190 s for
  `child.wait`). A `browser.*` call's timeout is its own `--timeout` plus a margin. Large results
  (screenshots, bodies, whole snapshots) never travel on the socket: the engine writes them to
  files and the answer carries their paths.
- **No tokio** (builder's call): sh1ft runs on `smol`. The engine writes its own small CDP client
  over the pipe (the transport is a few hundred lines: NUL-framed JSON, ids, sessions, events) and
  hand-writes the CDP types of the methods step 1 uses (see "Dependencies to ask for").
  `chromiumoxide` itself is not used: it is built around a WebSocket connection and has no pipe.

### One browser per task

- **A task's browser is one Chromium process** with its own profile folder
  (`<run folder>/browser/<task>/profile`), started on the first `sh1ft browser` call from any
  pane of that task, or when the owner opens a browser pane from `+ Add`. Builder's call, against one
  shared Chromium with a browser context per task: a separate process contains a renderer crash
  or a runaway page to one task, kills cleanly, and keeps cookies apart without relying on
  context isolation. The cost is memory, spike 03 measured about 176 MiB of physical footprint per idle browser and about 408 MiB
  while it screencasts.
- **The task owns it, not a family.** A task holds several root panes (an agent, a shell, an
  editor), each its own token family, and a browser the owner opened from `+ Add` has no opening
  pane at all. So every pane of the task, root or child, drives the task's browser (a child agent
  reviewing in the same task uses the same browser, same tabs, same login). The server resolves
  the caller's task from its token's terminal through the window (a `UiRequest`, as `child.*`
  calls do: the terminal's tab, or the tab of its root ancestor for a child on no layout), never
  from a `cwd` or anything the command sends, and compares it with the browser's
  task. A pane of another task is refused with `not_your_browser`, which has no case in step 1 (no
  call names a task) and comes with the first step whose calls can name one. A pane moved to
  another task drives that task's browser from then on.
- **It ends when its task closes**, when sh1ft quits, or with `sh1ft browser close`. Its profile
  folder is deleted when it ends, unless the agent saved a state (step 4).
- **Idle browsers are stopped** (builder's call, from the performance audit): a browser with no
  command and no owner input for 15 minutes, whose pane is not on screen, is stopped the way a
  crash stops it (profile kept, reopened on the next call, the answer says so). At most 4
  browsers live at once: opening a fifth stops the one idle the longest first. Spike 03 measured
  1, 4 and 8 browsers (177, 703 and 1,408 MiB) and moved neither number.
- **A crash keeps the profile** (builder's call): when Chromium dies on its own, or sh1ft
  crashes, the profile folder stays, and the next `sh1ft browser` call of that task reopens the
  browser on it, so cookies and the login survive; open tabs and page state do not. The answer
  says the browser was restarted. Folders of tasks that no longer exist are deleted at launch.
- **Cross-origin iframes are in scope** (builder's call, from the owner's bar): logins and
  payments often live in one, and Playwright handles them. The engine uses CDP's flat sessions
  (`Target.setAutoAttach` with `flatten`) from step 1, one session per out-of-process frame, even
  though step 1 only needs the main frame.
- **The viewport belongs to the agent, not to the pane.** Default 1280x800 at device scale 2;
  `sh1ft browser resize <w> <h>` and device presets change it. Resizing the pane never resizes the
  page: the pane scales the frame to fit and letterboxes it, so a pane dragged smaller cannot
  break an agent's mobile test. The owner's clicks are mapped back through that scale.

### The pane

- **A leaf of the task's layout, as the diff pane is** (`diff::diff_leaf`): a prefixed leaf
  (`browser:<task>`), its own view entity, minimizable to the shelf, closable. Closing the pane
  does not close the browser: the shelf keeps a chip for it while it lives, as for a child
  terminal; `cmd-w` on the chip or the pane asks, then closes the browser.
- **`sh1ft browser open` shows it** beside the calling pane the first time, without taking the
  focus (as `sh1ft run --pane` does). Later commands never reopen a pane the owner minimized.
- **Frames from `Page.startScreencast`** (JPEG, quality chosen in step 1), decoded off the main
  thread, painted as one image; only while the pane is visible (stop the screencast when it is
  on the shelf or the task is not shown). Each frame is acknowledged once painted, so a slow
  window throttles Chromium instead of queuing frames. The screencast asks for the pane's own
  pixel size (`maxWidth`, `maxHeight`), not the page's: the agent's screenshots keep the full
  device scale, the pane gets only what it can show.
- **One frame lives at a time.** GPUI keeps every `RenderImage` it painted in its sprite atlas
  until `App::drop_image` (`repos/gpui/src/app.rs`, `Window::paint_image` in
  `repos/gpui/src/window.rs`), and a 1280x800 frame is about 4 MB of texture: at 30 frames per
  second, a pane that forgets its old frames grows by about 120 MB a second. The pane drops the
  previous image with `cx.drop_image` as soon as the next one is painted, or updates one texture
  in place if the spike shows it is cheaper. The spike runs a moving page for 5 minutes at
  30 fps and fails if the process grows by more than 50 MB.
- **Target**: smooth to watch, about 30 frames per second while the page moves, and an owner's
  click visible in the pane within 100 ms on this machine. Spike 03 measured GPUI's image
  path against it (see "Step 1 design"); if it falls short, the fallbacks are, in order, a lower screencast size, a
  texture updated in place instead of a new image per frame, a lower rate.
- **The bar**: the page's title and URL, back, forward, reload, the tab count when more than one,
  and the usual minimize, fill, close. Clicking the URL lets the owner type a new one.
- **The owner's input** (mouse, wheel, keys, text) goes to the page through `Input.*` as the
  owner's gesture, through the same engine, so agents and owner never fight over two clients.
  A pane with the focus takes keys the way a terminal pane does; sh1ft's own shortcuts keep
  priority.
- **Owner and agent at once** (builder's call): one queue of commands per browser. An agent's
  action holds the queue only while it sends input, never while it waits for actionability:
  the wait polls, and the owner's input goes through between polls. The owner always wins: an
  agent's action that finds its target moved, covered or gone after the owner acted fails like
  any other (`stale_ref`, or the element that intercepts), and the agent reads the page again.

### Look (decided by the owner, 2026-12-18)

The owner asked for a browser use that "sends", and that is clear about what is happening. From
four rounds of mockups (a bottom strip, a side rail, a minimal one, then a "presence" direction
with six ingredients) the owner kept the ones below and dropped the rest. Everything here is
painted by sh1ft over the frame: none of it is in the page, its DOM or the agent's screenshots.

- **The agent's cursor.** An arrow in the agent's face color, with a pill carrying its face and
  name (`Claude Code`, or the terminal's name). It glides from its last point to the target
  (the app's motion curve, about 400 ms) and leaves a ripple where it clicks. Two agents in one
  browser (a child reviewer) have two cursors, two colors.
- **The target.** A ring around the element, and a label above it that states the gesture in
  the command's own words (`click e31 · button "Se connecter"`). One color and one sentence per
  state:
  - acting: accent, solid ring;
  - waiting for actionability: attention color, dashed ring that breathes, and the exact reason
    (`not visible`, `animating`, `disabled`, `covered by div.cookie-banner`);
  - failed: error color, kept 3 s, the same sentence the agent receives;
  - the owner acting: the text color, "you have control".
- **Spotlight.** While a gesture runs, the rest of the frame dims slightly around the target,
  so the eye goes to it without looking for the ring.
- **Intent.** A pill at the top center of the frame says what the agent is trying to do, in its
  own words ("Valide avec le compte démo"), with the gesture beside it in monospace
  (`click e31`). It comes from an optional `--intent "<sentence>"` on every `sh1ft browser`
  command (`context.md` tells agents to pass one); without it, the pill shows only the gesture.
  The sentence is the agent's text: drawn as plain text, cut to one line.
- **History.** A strip at the bottom of the pane (about 36 px): the gestures as chips, oldest on
  the left (`✓ open /login › ✓ fill ×2 › ● click e31 valider avec le compte démo`), repeated
  gestures folded, the current one in the agent's color with a live dot. A red count sits on the
  gesture after which new bugs arrived; the bugs themselves (`● 1 erreur`, `● 500 /api/session`)
  sit at the right, and a click opens the console or the request. `⌄` unfolds the full history
  as a list (gesture, intent, time, result). **No images are kept per step** (owner): the history
  is text only.
- **Take control.** While an agent drives, a "Prendre la main" pill sits at the bottom right of
  the frame, with its key. Taking control is explicit and holds (builder's call): the cursor and
  spotlight leave, the pill becomes "Rendre la main", and an agent's command that would act on
  the page is refused with `owner_has_control` (reading, snapshots and screenshots still work)
  until the owner gives it back. Clicking or typing in the page without taking control goes
  through as described above and locks nothing. The key is fixed in "Step 1 design": not a bare Escape,
  which pages use.
- **Viewport chips.** At the bottom left of the frame: the viewport size and the color scheme
  (`1280×800`, `clair`), so the owner knows what the agent is testing at a glance.
- **No aura.** The pane stays a normal card while an agent drives (owner): the cursor, the
  intent and the spotlight say enough.
- **Sidebar.** No new line in the task's row: when the task's browser is driven, a 34 px
  thumbnail and the bug count (`● 2`) sit at the end of the crew line (or of the row's second
  line when the task has no children), and the intent shows on hover. Nothing shows when the
  browser is idle. The thumbnail is not a screencast: it is a small capture
  (`Page.captureScreenshot`, about 100 px wide) taken after each agent gesture, so a task the
  owner is not looking at costs one tiny image per command, and the screencast rule ("only while
  the pane is visible") holds. Chosen against a line of its own and a hover-only globe, because
  a task with children already holds two lines.

When each part lands: the cursor, the ring, the labels and the spotlight with step 3's first
gesture that has a target (step 1's gestures have no element or point to show); step 1 draws the
intent, the history, take control, the viewport chips and the sidebar thumbnail; the bug counts in
step 2, with the event log.

### The command

`sh1ft browser <command> [args]`, names from `playwright-cli`. Every command answers on stdout,
exits 0 on success and 1 on failure with a one-line reason on stderr; `--json` prints the raw
result and exits 0, like the `child` commands. A target is a reference from the last snapshot
(`e21`), a CSS selector, or a Playwright-style locator string (`getByRole('button', { name:
'Save' })`, `getByText('Sign in')`, `getByLabel`, `getByPlaceholder`, `getByTestId`): the
locator strings are what agents write when a reference went stale. Every command takes
`--intent "<sentence>"`, shown to the owner over the page and kept in the history (see "Look").

**The answer to an action** (every command that can change the page):

```
Page: http://localhost:3000/settings - Settings · Brumelonde
Snapshot r4 (changes since r3):
+ - alert "Saved"
- - button "Save" [ref=e31]
New since last command: 1 console error, 1 failed request (run `sh1ft browser console`, `requests`)
```

- The page's URL and title.
- The snapshot as a diff against the previous revision when the change is small, the whole
  snapshot otherwise (threshold set in step 3). Every whole snapshot is also written to a file,
  its path printed, so an agent can read it again without a new call.
- **The bug line**, only when something new arrived since the last command of the task: counts
  of console errors and warnings, uncaught exceptions, failed requests (network failure or status
  >= 400), dialogs opened. sh1ft's addition to `playwright-cli`, for goal 4.

**Files** (screenshots, PDFs, snapshots, response bodies, downloads) go to
`<run folder>/browser/<task>/files/` with a readable name (`screenshot-r4-mobile.png`), and the
answer prints the absolute path. `--filename <path>` puts a file where the agent wants it, the
repository included. Builder's call: outside the working tree by default so a capture never ends
up in a commit by accident.

**Waiting**: every action waits for its target to be actionable (below) up to 10 s by default,
`--timeout <ms>` per command. `sh1ft browser open <url>` and `goto` retry a refused connection
for up to 30 s, because the dev server an agent just started with `sh1ft run` is rarely
listening yet; then they wait for the `load` event.

### Snapshots

What step 2 must give, whichever way it is built:

- **Playwright's aria snapshot format**: YAML lines `- role "name" [attribute]`, nested by
  indentation, `- /url:` under links, plus `[ref=eN]` on every element an agent can act on.
- **References stay valid until the element leaves the page**, across revisions; a reference to
  an element that is gone fails with `stale_ref` and the current snapshot.
- **Iframes and open shadow roots are part of the tree**, as in Playwright.
- **Hidden elements are left out** (Playwright's visibility rule), and `--depth`, a partial
  snapshot of one target, and `find <text>` keep big pages readable.

### Actionability

Playwright's checks, per action (https://playwright.dev/docs/actionability):

| Action | Visible | Stable | Receives events | Enabled | Editable |
| --- | --- | --- | --- | --- | --- |
| click, dblclick, check, uncheck | yes | yes | yes | yes | - |
| hover, drag | yes | yes | yes | - | - |
| screenshot of an element | yes | yes | - | - | - |
| fill | yes | - | - | yes | yes |
| select | yes | - | - | yes | - |
| press, type, upload | - | - | - | - | - |

- Visible: a non-empty box and no `visibility: hidden` (`opacity: 0` counts as visible).
- Stable: the same box on two consecutive animation frames.
- Receives events: the element (or a descendant) is the hit target at the action point; when
  something covers it, the error names what does (`<div class="cookie-banner"> intercepts the
  click`), which is the information an agent needs to fix its test or the page.
- Enabled: not disabled, not in a disabled fieldset, not under `aria-disabled=true`.
- Editable: enabled and not read-only.
- Before acting, the element is scrolled into view; the click goes to the center of its box,
  through `Input.dispatchMouseEvent`, as real input, never a synthetic `element.click()`.

### Commands, by step

The full set the workstream aims for. Names and flags follow `playwright-cli`; a command not in
this table is out of scope until a step's design adds it.

| Step | Commands |
| --- | --- |
| 1 | `open [url]`, `goto <url>`, `reload`, `go-back`, `go-forward`, `close`, `screenshot [--full-page] [--filename]`, `resize <w> <h>` |
| 2 | `snapshot [target] [--depth N] [--filename]`, `find <text>`, `console [level] [--clear]`, `requests [--filter] [--clear]`, `request <n>` (headers and bodies), `eval <js> [target]`, `screenshot <target>` |
| 3 | `click <target> [button] [--modifiers]`, `dblclick`, `fill <target> <text> [--submit]`, `type <text>`, `press <key>`, `hover`, `select <target> <value>`, `check`, `uncheck`, `drag <from> <to>`, `upload <files...>`, `dialog-accept [text]`, `dialog-dismiss`, `mousewheel <dx> <dy>` |
| 4 | `tab-list`, `tab-new [url]`, `tab-select <n>`, `tab-close [n]`, `state-save [file]`, `state-load <file>`, `cookie-*`, `localstorage-*`, `sessionstorage-*`, `set-color-scheme`, `set-reduced-motion`, `set-media`, device presets for `resize` (`--device "iPhone 15"`), `pdf`, `route <pattern> ...`, `unroute`, `network-state-set offline\|online`, downloads |
| 5 (later, if the owner wants it) | `tracing-start\|stop`, `video-start\|stop`, `generate-locator <ref>`, `highlight <ref>` |

## Steps

Each step ships on its own branch and merge request, with its design written first and
approved, its parity cases green (below), and `docs/` updated.

1. **Foundation: a browser the owner sees.**
   - A spike first (`docs/spikes/03-...`): the pinned ungoogled-chromium release, headless on
     the pipe, for screencast, input, `Emulation.*`, rendering of a real app, memory per browser,
     size added to the `.dmg`, GPUI's frame rate; re-signing inside a test bundle and a launch on
     a second Mac (see "Which Chromium").
   - Bundling: `cargo xtask` fetches the pinned release (version and sha256 in the repo), checks
     it, lays it under `Contents/Helpers/` with its license and credits; `cargo xtask dmg` signs
     it inside-out.
   - The engine's launch, pipe transport, targets and pages; the step 1 commands; the pane with
     its screencast, bar and the owner's input; the shelf chip; lifecycle (task close, quit,
     crash).
   - A new decision record, `0007 - sh1ft drives its own Chromium`, recording approach 3, the
     pipe, one process per task, ungoogled-chromium with our own build as the fallback.
   - One paragraph in `context.md`, the full reference in `sh1ft browser help`. `context.md` is
     at 1569 characters of its 2000 (Codex limit, `crates/sh1ft-cli/tests/command.rs`): the
     browser paragraph, `--intent` included, has about 400 characters, or another paragraph is
     cut to make room.
2. **Seeing: what an agent reads.** Snapshots with references (approach a or b decided here),
   the event log behind `console` and `requests` and the bug line, `eval`, `find`, element
   screenshots.
3. **Acting: Playwright-grade actions.** Actionability, every step 3 command, dialogs, the
   snapshot diff after an action.
4. **Real apps.** Tabs and popups, login kept across agent sessions (`state-save` and
   `state-load`), cookies and storage, emulation and device presets, file upload and downloads,
   request routing, offline.
5. **Later, if the owner wants it**: traces, videos, locator generation.

The reference day becomes possible at the end of step 3 (log in with a form, click through,
read errors, screenshot) and comfortable at the end of step 4 (stay logged in, mobile and dark
mode presets).

## Step 1 design

Status: approved by the owner (2026-12-18), every builder's proposal included. Every number
comes from [spike 03](../../spikes/03-chromium-pipe.md) (Apple M3 Pro, a 100 Hz display). A value
marked "builder's proposal" was the builder's call, approved as written; the others follow from
the spike or from the decisions above.

### The pinned release and how to move it

- **Pin**: ungoogled-chromium-macos tag `159.0.8154.107-1.1`, asset
  `ungoogled-chromium_159.0.8154.107-1.1_arm64-macos.dmg`, sha256
  `a8317876f4aa44ea96097ad82989ac209b059c3055c84799a45126946d6539bb` (the release notes and the
  GitHub asset digest agree; the download matched). Chromium 159 is the current stable major.
  The asset is a dmg: no zip is published, so `cargo xtask chromium` mounts it, it does not unzip.
- **Moving it** is its own change, in this order: take the release from the project's GitHub release
  page; check the downloaded asset against the published checksum (it comes from the same release
  page as the asset: it catches corruption, not a compromised release); run `codesign -dv
  --verbose=4` and `spctl -a -vv` on the upstream app before stripping anything, which is what
  authenticates it (the pinned one is `Developer ID Application: Qian Qian (B9A88FL5XJ)`, notarized,
  `source=Notarized Developer ID`), and compare with what is written here; record the new tag, url,
  upstream checksum, our own sha256 and the signer's `team_id` in `xtask/chromium.toml` (the build
  refuses an unpacked app whose signature does not chain to that team's Developer ID Application
  certificate); run the parity suite until green,
  including the certificate tests (see "Certificates"). A pin that falls more than one stable
  release behind is a switch condition (see "Which Chromium").

### Bundle layout and size

- `Contents/Helpers/Chromium.app`, signed inside-out before the outer app;
  `Contents/Resources/chromium/LICENSE`, committed in the repo (Chromium's and
  ungoogled-chromium's BSD-3 licenses at the pinned tags); credits at `chrome://credits` inside
  the binary.
- **Size**: the re-signed app is 380 MiB installed. The `.dmg` grows by **191 MB** (182 MiB):
  11,134,584 bytes without Chromium against 201,995,182 bytes with it. That is under the 250 MB
  line.

### Signing

- What the spike proved: signed as Chromium's `parts.py` does (hardened runtime with library
  validation), an ad-hoc copy dies in dyld ("different Team IDs": ad-hoc code has no Team ID).
  Adding `com.apple.security.cs.disable-library-validation` then fails on the `restrict` flag.
  What launches ad hoc: hardened runtime, `disable-library-validation`, no `restrict`.
- What the spike did not prove: Developer ID signing (this Mac has no identity) and a Gatekeeper
  launch on a clean Mac (no second Mac; `spctl` rejects the ad-hoc test dmg, as expected).
- **Builder's proposal**: while sh1ft is ad hoc
  ([0003](../../architecture/decisions/0003-single-dmg-distribution.md)), `cargo xtask dmg` signs
  Chromium ad hoc, with hardened runtime, Chromium's entitlements (`app-entitlements.plist` on the
  app; `allow-jit` on the Renderer and GPU helpers, their Aperitif twins included; none on the
  others), plus `disable-library-validation` on every component, and no `restrict`. The day sh1ft
  has a Developer ID, sign with `parts.py`'s options, drop `disable-library-validation` unless a
  launch fails, and run the clean-Mac check then. `disable-library-validation` removes dyld's
  barrier against dylibs from another team or signed ad hoc: until then, a local process that can
  write into the installed `Chromium.app` can run its code inside a process that carries the
  bundle's identity, and the bundle's integrity rests only on file system permissions.

### Frames

- **Format**: JPEG, quality **75** (builder's proposal, chosen as the middle of 60, 75 and 85, not
  judged by eye). On the heavy page at 1280x800 a frame is 190 KiB and decodes in 3.6 ms.
- **Size** (builder's proposal, it follows from the Retina proposal below): `maxWidth` and
  `maxHeight` of the screencast are the pane's size, in device pixels.
- **Retina** (builder's proposal): the screencast ignores the emulated `deviceScaleFactor` (frames
  stay 900x560 with a factor of 2). Chromium is launched with `--force-device-scale-factor=2`, and
  the screencast asks for the pane's device-pixel size: 1800x1120 frames run at 59.8 drawn fps,
  decode 6.9 ms median at q75 on the heavy page (spike table; 5.6 to 7.9 across qualities). This
  adds a flag to the list in "Security". Screenshots honor the emulated factor either way. The
  alternative is 1x frames scaled up, which is cheaper and blurs text.
- **Rate** (builder's proposal): Chromium's default, one frame per repaint. Measured **59.3 to 60.0
  drawn fps** at 1280x800, 900x560 and 1800x1120, light and heavy; 49.3 fps at 2560x1600 heavy (741
  KiB, 14.0 ms decode). `everyNthFrame: 2` gives 30.0 fps and is the knob if CPU cost shows. The
  target of "about 30 fps" above is met with room. On a display that is not a multiple of 60 Hz,
  frames land unevenly (10 and 20 ms on the 100 Hz screen); the ProMotion 120 Hz screen was not
  measured.
- **Latency**: owner's click to a changed pixel, upper bound (the tick after the present), median /
  p95 / max over 20 clicks: static page 35 / 45 / 56 ms, moving page 45 / 56 / 56 ms, heavy moving
  page 51 / 61 / 95 ms. Under the 100 ms target. The handlers were called from the test, not by
  real OS input.
- **One image alive**: one `cx.drop_image` per replaced image is enough, no texture updated in
  place. A frame counts as drawn and is acknowledged once its image is in the scene GPUI presents
  (a paint-time marker after the image; `on_next_frame` alone runs before `draw` and reads 7 to 14
  ms early). The previous image is dropped from there. Over 300 s at 60 fps the client's footprint
  moved +4.8 MiB (30 fps: +5.5 MiB); without `drop_image` it grows 149 MiB a second.
- **Decoder**: `image` 0.25 with `default-features = false, features = ["jpeg"]` (`zune-jpeg`), on
  a background thread, then the BGRA swap as `repos/gpui/src/elements/img.rs` does. GPUI's asset
  path is not used.

### Certificates

- **Mechanism**: `Security.certificateError`, answered with `Security.handleCertificateError` after
  `Security.setOverrideCertificateErrors`, enabled per page session after `Security.enable`. The
  engine compares the exact host of `requestURL` with `localhost`, `127.0.0.1` and `::1` (any port
  on those three hosts): `continue` for those, `cancel` otherwise. The spike verified
  `https://localhost:8732/` loads, `https://127.0.0.1:8732/` is refused when only `localhost` is
  allowed, and a redirect from `localhost` to `127.0.0.1` is refused. Subresources raise the event
  too.
- **It is deprecated** (builder's proposal: use it anyway). Task 5's tests guard it, so a Chromium
  that drops it fails the parity suite when the pin moves. The documented fallbacks, both untested:
  a per-context proxy (`Target.createBrowserContext` with `proxyServer`) in front of the dev
  server, or `--ignore-certificate-errors-spki-list` (pins a certificate, not a host).
  `Security.setIgnoreCertificateErrors` cannot name a host and is not used.

### Take control

The key is `cmd-alt-enter` (`⌥⌘↩`), never a bare Escape. The first proposal, `cmd-shift-return`,
is sh1ft's `zoom` (`cmd-shift-enter`, "Fill pane"). The keymap action is `toggle_control`: it takes
the selected task's page, or gives it back, and leaves the key to other bindings when that task
has no live browser. The pill takes a click too.

### Limits and memory

- **At most 4 browsers, 15 minutes idle off screen**: unchanged. Measured as physical footprint:
  177, 703 and 1,408 MiB for 1, 4 and 8 browsers (about 176 MiB per idle browser, 9 processes each);
  one browser screencasting the heavy page holds about 408 MiB once settled (403 to 436 MiB), the
  same at 60 and 30 fps. Four screencasting browsers would cost about 1.6 GiB (4 x 408, not
  measured); the idle stop and the rule "screencast only while visible" keep that to the browsers on
  screen.
- **Memory is measured as physical footprint** (`proc_pid_rusage`, `ri_phys_footprint`), never RSS,
  for every later check, the leak check of Task 11 included: RSS of one browser's tree reads 798
  MiB against a 177 MiB footprint, and it hid growth in the client.

### Known differences from Chrome

The user agent says `HeadlessChrome/159.0.0.0` and `navigator.webdriver` is `true`: some sites
treat either as a bot. No H.264 or AAC. No side-by-side comparison with Chrome was made; the
fixture app (grid, `:has()`, `oklch()`, `color-mix()`, a web font, ES modules) rendered as written.

### Page dialogs

Builder's proposal: until step 3 brings `dialog-accept` and `dialog-dismiss`, a page dialog is
dismissed at once so `load` can fire, and the answer reports it (`dismissed_dialogs`, with the
messages).

## How we know it works as well as Playwright

- **A parity suite**: local fixture pages under `crates/sh1ft-browser/tests/fixtures/`, each a
  case where a naive driver fails and Playwright succeeds: a button that animates in, a button
  enabled after a request, an overlay that disappears, a cookie banner covering a link, an input
  inside an iframe and one inside a shadow root, a form that re-renders on each keystroke, a
  `select` filled from a request, a page that navigates on submit, a slow dev server. Each case
  states what Playwright does with it (checked once by hand with Playwright in a scratch folder,
  never a dependency of the repo) and the engine's test asserts the same outcome.
- **The reference day, end to end, on an invented app** (a tiny local web app in the fixtures,
  "Hôtel Brumelonde" bookings, with a login, a planted console error, a planted 500, a layout
  that breaks under 400 px): an agent in sh1ft is asked to log in, find the bugs and check the
  mobile layout in dark mode. Run at the end of steps 3 and 4; the owner watches the pane.
- A step is not done while one of its parity cases fails.

## Which Chromium

**Apple Silicon only, and the `.dmg` is shared with the owner's colleagues** (owner,
2026-12-18). Sharing makes redistribution a requirement from step 1, not a later question.

What rules out the obvious candidates (checked 2026-12-18):

- **Chrome for Testing is not redistributable.** Its repository's Apache-2.0 license covers the
  repository only; its maintainer answers that "Chrome for Testing is a flavor of Google Chrome",
  so Google's Chrome terms apply, and no grant to ship it inside another app exists
  (https://github.com/GoogleChromeLabs/chrome-for-testing/issues/21, /issues/226). The full
  `chrome` zip also carries the Widevine CDM, whose license forbids redistribution without
  Google's agreement, and H.264/AAC under Google's patent notice (https://www.google.com/chrome/terms).
- **Playwright's browsers are the same thing**: since Playwright 1.57 they are Chrome for Testing
  builds served from Microsoft's CDN (https://playwright.dev/docs/release-notes), with no license
  of their own.
- **Chromium's continuous snapshots** (`chromium-browser-snapshots/Mac_Arm`) are unsigned
  development builds at arbitrary revisions, not releases.

Decided by the owner (2026-12-18):

- **A. ungoogled-chromium-macos, first**
  (https://github.com/ungoogled-software/ungoogled-chromium-macos): Chromium without Google's
  services, BSD-3 with Chromium's third-party notices, arm64 releases that follow Chromium's.
  sh1ft develops and ships on the same binary, so what the parity suite checks is what colleagues
  run. `cargo xtask` pins one release (version and sha256 in the repository), unpacks it, strips
  quarantine attributes and re-signs it inside-out with sh1ft's identity; its own notarization is
  not relied on. Its license and credits ship in the bundle.
- **Supply chain**: the binary is a third party's, re-signed with sh1ft's identity and handed to
  colleagues. Moving the pin is a written procedure (step 1): download from the project's GitHub
  release, check its published checksum and the upstream signature or notarization before
  stripping it, record the new sha256. The entitlements are the minimal set Chromium's signing
  scripts give its helpers; `disable-library-validation` only if the spike proves it necessary.
- **B. Our own Chromium build, the written fallback**: Chromium (or its `headless_shell` target)
  from a stable tag, built with `is_official_build`, without proprietary codecs or Widevine.
  Legally the cleanest and fully under control; costs about 100 GB of disk and hours of build per
  update (https://chromium.googlesource.com/chromium/src/+/main/docs/mac_build_instructions.md),
  so at some point a macOS build machine. **Switch to B** if ungoogled-chromium falls more than one
  Chromium stable release behind, if one of its patches breaks a parity case that cannot be worked
  around, or if its license or distribution changes.

Consequences:

- **No H.264 or AAC.** Neither A nor B carries proprietary codecs; pages that only play those
  formats will not play. Accepted: front-end testing rarely needs them.
- **Mode**: full Chromium in `--headless` (the real Chrome code path); A ships no
  `headless_shell`. B may build it later if memory or size calls for it.
- **Size**: measured in spike 03: the `.dmg` grows by **191 MB**, above the vision's 150 MB and
  under the 250 MB line.
- **Updates**: the pinned release moves like a vendored dependency, in its own change, with the
  parity suite green. Following Chromium's security releases is part of sh1ft's own releases.
- **The spike checks first**, before any engine code: the pinned release starts headless on the
  pipe, screencasts, takes input, re-signs inside a test bundle and runs on a second Mac with
  Gatekeeper on.

## Security

- **No port.** CDP runs on a pipe only the client holds; `--remote-debugging-port` is never
  passed. Agents act only through `browser.*` calls with their pane's token.
- **Task isolation** for every call: the caller's task, resolved by the window from its token's
  terminal, must equal the browser's (never a family, never a `cwd`); a separate profile folder per
  task, 0700, deleted when the browser ends.
- **`eval` runs any JavaScript in the page**: accepted, the agent is a shell of the owner
  ([risks](../../risks.md), "Agents acting through the local API"); it cannot reach other tasks'
  browsers or sh1ft itself.
- **Page content is untrusted**: a page can print text that looks like instructions to the agent
  reading its snapshot. Same standing as terminal output; recorded in `docs/risks.md` in step 1, since `open` reaches
  any URL from then on.
- **Chromium flags**: `--user-data-dir` per task, `--use-mock-keychain`, `--no-first-run`,
  `--no-default-browser-check`, `--force-device-scale-factor=2` (Retina, see "Step 1 design"),
  no `--no-sandbox`, never `--ignore-certificate-errors`.
- **Certificate errors are accepted only for `localhost`, `127.0.0.1` and `::1`** (dev servers
  with self-signed certificates), never elsewhere (builder's call). Global switches
  (`--ignore-certificate-errors`, `Security.setIgnoreCertificateErrors`) cannot say that, so the
  engine answers each certificate error itself, per request, comparing the exact host (no
  `*.localhost`, no suffix match), redirections included. The CDP mechanism is fixed in step 1's
  design.
- **Saved states hold session cookies**: `state-save` writes them where the agent asks, and the
  answer says the file holds secrets; the default folder is the task's, outside the repository.

## Dependencies to ask for

Each asked of the owner when its step needs it. Step 1 (builder's proposal, from spike 03):

- `image` 0.25 with `default-features = false, features = ["jpeg"]` in `sh1ft`, already compiled
  through GPUI.
- `libc` in `sh1ft-browser`, for `dup2` and `setpgid` in `pre_exec` (`std` cannot place fds 3 and
  4), already in `Cargo.lock`.
- CDP types written by hand for the roughly 25 methods step 1 uses, no `chromiumoxide_cdp`.

Nothing else. Later steps list theirs in their own design.

## Builder's calls (made while writing, open to the owner's correction)

- One Chromium process per task rather than one shared process with a context per task.
- The viewport is the agent's; the pane scales the frame.
- Files land outside the working tree by default.
- The bug line in every action's answer.
- 10 s action timeout, 30 s connection retry on `open` and `goto`.
- Certificate errors accepted for `localhost`, `127.0.0.1` and `::1` only.
- The browser pane's leaf is per task (`browser:<task>`), not per terminal.
- A crash keeps the profile; a normal end deletes it.
- Cross-origin iframes in scope, flat CDP sessions from step 1.
- One command queue per browser; the owner's input always goes through and wins.
- Screencast at the pane's size; 30 fps and 100 ms as the target.
- Our own CDP client on `smol`, no tokio.
- Taking control is explicit and holds until given back; agents' actions are refused meanwhile.

## Left to each step's design

- Step 1: which ungoogled-chromium release to pin, frame format and rate, the bundle layout,
  the decision record's wording.
- Step 2: approach a or b for snapshots, the reference format details, how large a snapshot may
  be before it is cut.
- Step 3: the diff threshold, how keys are named (`press Enter`, `press Control+A`), text entry
  through `Input.insertText` or per-key events.
- Step 4: device presets list, where saved states live by default, popups opened by the page.
