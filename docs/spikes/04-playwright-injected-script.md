# Spike 04 - Playwright's injected script, without Playwright

Date: 2026-12-22 - Code: none kept (a fixture page in a scratch folder) - Result: **passed**:
the script runs in the pinned Chromium with no Node and no Playwright server, and gives the
aria snapshot with references, the locators and the actionability checks. Three pieces stay on
the server side and are ours to write: frame stitching, the locator string parser, the
`frameVisible` flag.

## Question

Step 2 chose approach b of the [embedded browser design](../superpowers/specs/2026-12-18-embedded-browser-design.md)
(a script injected in the page). Can sh1ft embed Playwright's own compiled injected script,
evaluated through CDP, instead of writing one? Which of its functions give the aria snapshot with
`[ref=eN]`, the `getByRole` and `getByText` locators and the actionability checks, and what does
it need from the Playwright server? Under which license?

## Setup

- `playwright-core` 1.66.1, the latest on npm on 2026-12-22, from
  `https://registry.npmjs.org/playwright-core/-/playwright-core-1.66.1.tgz`. Its sha512 matched
  the registry's `dist.integrity`
  (`sha512-lP5efAl+gYWinAxY57w9Nmrx84KG5xTxwNkMp+wygEFVXHLLjSIoVqRqW0DgJlLcTdr4qOKjyiyMb3tLHxJBAg==`).
- The script is no longer a file of its own (older releases had
  `lib/generated/injectedScriptSource.js`): it is the string literal `source5` of the module
  `packages/playwright-core/src/generated/injectedScriptSource.ts` inside `lib/coreBundle.js`
  (3.6 MB). Evaluated, the literal gives 333,862 characters of plain JavaScript.
- A fixture page (invented content, "Hôtel Brumelonde": heading, links, labelled input, enabled
  and disabled buttons, a `display: none` button, an open shadow root, an `iframe`, a fixed
  full-page `div.cookie-banner`) loaded the script with a `<script>` tag, then ran the calls
  below. Chromium: the pinned ungoogled-chromium `159.0.8154.107-1.1`, `--headless --dump-dom`,
  no debugging port, no Node in the page.

## Results

- **No Node.** The script has no `require`: it is a CommonJS-shaped bundle that only needs a
  `module` object. The Playwright server runs it with `Runtime.evaluate` in the frame's utility
  world, wrapped as
  `(() => { const module = {}; <source>; return new (module.exports.InjectedScript())(globalThis, <options>); })()`
  (`InjectedScript()` in `packages/playwright-core/src/server/javascript.ts`). Options:
  `isUnderTest`, `sdkLanguage`, `frameSeq`, `testIdAttributeName`, `stableRafCount`,
  `browserName`, `shouldPrependErrorPrefix`, `isUtilityWorld`, `customEngines`.
- **Only Playwright's own code.** The bundle holds 25 modules, all from
  `packages/injected/src/` and `packages/isomorphic/` (`yaml.ts` included, Playwright's own), no
  npm package. License Apache-2.0; the package's `NOTICE` credits Microsoft and Puppeteer.
- **Aria snapshot**: `injected.ariaSnapshot(document.body, { mode: 'ai' })` printed Playwright's
  format, `[ref=eN]` on every element, `/url:` under links, `[disabled]`, `[cursor=pointer]`.
  The hidden button was left out, the button in the open shadow root was in, the `iframe` was a
  leaf (`- iframe [ref=e12]`). `depth` is an option. `ariaSnapshotJSON` gives the same tree as
  JSON with `iframeRefs`.
- **References**: a reference lives on the element (`element._ariaRef`, `computeAriaRef` in
  `packages/injected/src/ariaSnapshot.ts`) and is kept across snapshots while the element's role
  and name stay the same; a new role or name gives a new reference. `aria-ref=e5` resolves only
  against the frame's last snapshot (`_createAriaRefEngine`) and only to a connected element. A
  frame other than the main one prefixes its references with `f<frameSeq>` (`f2e4`).
- **Locators**: `querySelector(parseSelector(s), document, strict)` resolved
  `internal:role=button[name="Enregistrer"i]`, `internal:label="Nom du client"i`,
  `internal:text="Spa"i`, `aria-ref=e5`, and a role inside the shadow root.
  `utils.asLocator('javascript', selector)` gives back `getByRole('button', { name: 'Enregistrer' })`.
- **Actionability**: `elementState(el, 'enabled')` gave `disabled` for the disabled button;
  `expectHitTarget(point, el)` answered
  `{"hitTargetDescription":"<div id=\"banner\" class=\"cookie-banner\">Cookies</div>"}`, the
  message the design wants. `elementState(el, 'visible', frameVisible)` needs its third argument:
  without it every element is `hidden` (`utils.isElementVisible` alone gave `true`).

## What the Playwright server does that sh1ft would write

- **Frame stitching.** The script snapshots one frame. `ariaSnapshotWithBaseURIForFrame`
  (`packages/playwright-core/src/server/page.ts`) snapshots each rendered `iframe` reference
  through `aria-ref=<ref> >> internal:control=enter-frame >> body,frameset,:root:not(html)`,
  with the remaining depth, then grafts the child's JSON under the `iframe` node. sh1ft does
  the same with one script instance per frame, in each frame's isolated world, and a `frameSeq`
  per frame.
- **Locator strings.** `getByRole('button', { name: 'Save' })` becomes
  `internal:role=button[name="Save"i]` in `packages/isomorphic/locatorParser.ts`
  (`unsafeLocatorOrSelectorAsSelector`), about 630 lines in the server bundle, not in the
  injected script. sh1ft ports the subset it accepts (`getByRole`, `getByText`, `getByLabel`,
  `getByPlaceholder`, `getByTestId`, with `exact` and `name`) or evaluates that module in the
  page too.
- **Frame visibility and retries.** `injected.checkElementStates(node, states, frameVisible)`
  already waits for "the same box on `stableRafCount` animation frames" itself; the server
  passes `frameVisible`, picks `stableRafCount` per browser, scrolls into view and retries
  until the timeout (`_waitAndScrollIntoViewIfNeeded` and `_performPointerAction` in
  `packages/playwright-core/src/server/dom.ts`).

## Lessons

- Embedding the compiled script is feasible and gives parity with Playwright's snapshot,
  selector engines and hit-target check at once.
- The script is internal API: method names and options move between releases (the generated
  file itself moved into `coreBundle.js`). Pinning a release, checking its sha512, and keeping
  the calls sh1ft makes in one place, covered by the parity suite, is what moving the pin needs.
- Extraction is by module comment and string literal inside a bundle, not a published file:
  the extraction must fail loudly when the marker or the literal is not found.
