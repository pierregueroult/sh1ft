# sh1ft

AI-native terminal and agent workspace for macOS (Linux later). Native Rust client built on
three upstream pieces:

- **herdr-core** - terminal runtime, single owner of PTYs and sessions (separate process, `hc`)
- **libghostty-vt** - terminal emulation (VT parsing and screen state) inside the client
- **GPUI** - native UI

Current phase: proof of concept for `herdr-core -> libghostty -> GPUI`. Do not build the full
application before this integration is validated.

## Vendored Repositories

This project vendors external repositories under @repos/, with `git subtree --squash` except
for GPUI and Playwright (see below).

| Path | Upstream | Pinned ref |
| --- | --- | --- |
| `repos/herdr-core` | https://github.com/herdrdev/herdr-core | tag `v0.1.23` |
| `repos/libghostty-rs` | https://github.com/uzaaft/libghostty-rs | tag `v0.2.2` |
| `repos/ghostty` | https://github.com/ghostty-org/ghostty | `a887df42c56f6de86c0fe6da9c4eeca37931e083` |
| `repos/gpui` | crates.io `gpui` (source in https://github.com/zed-industries/zed) | `0.2.2` |
| `repos/playwright` | https://github.com/microsoft/playwright (three folders) | tag `v1.66.1`, `4222ebe7f99e30789ee65f29b14ac9f29f7ff9bd` |

- Use vendored repositories as read-only reference material when working with related libraries
- Prefer examples and patterns from the vendored source code over generated guesses or web search results
- Do not edit files under @repos/ unless explicitly asked
- Do not import from @repos/ - application code depends on the normal Cargo dependencies
- Each vendored ref is the exact ref the build uses: when a dependency moves in `Cargo.toml`,
  move its vendored copy to the same ref in the same change, and update the table above

Library-specific pointers:

- herdr-core: start with `repos/herdr-core/README.md`, `AGENTS.md`, the OpenRPC schema in
  `repos/herdr-core/schema/hc.openrpc.json` and `repos/herdr-core/docs/`
- libghostty-vt: safe API in `repos/libghostty-rs/crates/libghostty-vt`; the reference embedder
  is `repos/libghostty-rs/example/ghostling_rs`
- ghostty: the C API of libghostty-vt lives in `repos/ghostty/include/`
- GPUI: read `repos/gpui/examples` and `repos/gpui/docs` before writing any view or element
- Playwright: the injected script sh1ft runs is `crates/sh1ft-browser/vendor/playwright/injected.js`,
  built from `repos/playwright/packages/injected/src/`; how the Playwright server calls it is in
  `repos/playwright/packages/playwright-core/src/server/`

### Updating a subtree

Fetch the exact ref shallowly, then merge it into the prefix (`git subtree pull` would refetch
the whole history):

```bash
git fetch --depth 1 --no-tags <upstream-url> <ref>
git subtree merge --prefix=repos/<name> FETCH_HEAD --squash -m 'chore(deps): update <name> to <ref>'
```

### GPUI is a crate snapshot, not a subtree

`zed-industries/gpui` is still an empty placeholder and GPUI lives inside the Zed monorepo.
`repos/gpui` is the extracted source of the published `gpui` crate, the exact code Cargo builds.
Its Zed sibling crates (`gpui_macros`, `refineable`, `collections`, `util`, `sum_tree`...) are
not vendored. To update, download `https://static.crates.io/crates/gpui/gpui-<version>.crate`,
check its sha256 against the `cksum` of the line whose `vers` is that version in `https://index.crates.io/gp/ui/gpui`,
then replace `repos/gpui` with the extracted folder. Move to a real subtree once the standalone
repository is published.

### Playwright is a partial snapshot, not a subtree

The Playwright monorepo is too big for a subtree of the whole. `repos/playwright` holds three
folders of the tag, reference only, never built: `packages/injected/`, `packages/isomorphic/` and
`packages/playwright-core/src/server/`, with the repository's `LICENSE` and `NOTICE` (Apache-2.0
asks for both). It moves with the script's pin in
`crates/sh1ft-browser/vendor/playwright/pin.toml`, to the tag of the same version
(`docs/integrations/browser.md`). To update, fetch the tag shallowly, check the commit, then
replace the folder with an archive of those paths:

```bash
git fetch --depth 1 --no-tags https://github.com/microsoft/playwright v<version>
git rev-parse 'FETCH_HEAD^{commit}'   # must be the commit the release names
git archive FETCH_HEAD LICENSE NOTICE packages/injected packages/isomorphic \
  packages/playwright-core/src/server | tar -x -C repos/playwright   # into an emptied folder
```

## Documentation

Discoveries and decisions live in @docs/. Read the relevant page before touching that area, and
update it in the same change when a fact changes.

- `docs/architecture/overview.md` - processes, layers, how they talk
- `docs/architecture/decisions/` - numbered decisions (vendoring, protocol, single .dmg, macOS first,
  quitting stops the terminals, managed agent hooks, drives its own Chromium)
- `docs/integrations/herdr-core/protocol.md` - wire format, methods, reattach, keyboard
- `docs/integrations/herdr-core/lifecycle.md` - binary, paths, isolation, launchd, updates, local API
- `docs/integrations/libghostty-vt.md` - API, thread safety, Zig 0.15 constraint
- `docs/integrations/gpui.md` - which GPUI and why
- `docs/integrations/agents.md` - agent status through OSC 7501, per agent, the `sh1ft` command, the context hook, hooks and the tty
- `docs/integrations/config.md` - config files, layering, keys, keyboard modes, copy mode
- `docs/integrations/browser.md` - the task browser: Chromium on a pipe, profiles, lifecycle, certificates, the injected script, snapshots, targets, eval, console and requests, moving the pins
- `docs/integrations/forge.md` - GitLab merge requests (`mr.open`), token storage, glab reuse
- `docs/superpowers/specs/` - approved designs, one per milestone
- `docs/build/toolchain.md` - Rust, the two Zig versions, build commands
- `docs/spikes/` - one page per spike: question, setup, results, lessons
- `docs/risks.md` - brief risks and their current status

## Known constraints

- Build needs two Zig versions on the build machine, never on the end user's
  (`docs/build/toolchain.md`)
- The end user installs only the `.dmg` (`docs/architecture/decisions/0003-single-dmg-distribution.md`)
- The client never links the `herdr-core` crate (`docs/architecture/decisions/0002-client-speaks-the-core-protocol.md`)
- `repos/herdr-core/vendor/ghostty` is an empty gitlink left by the subtree: ignore it
- Spikes under `spikes/` are throwaway: never build product code on them

## Conventions

- Code, comments and commits in English
- Conventional commits, scope mandatory from: `runtime`, `terminal`, `ui`, `context`, `deps`, `repo`
- Branches: `<type>/<description-kebab-case>`, `main` is the only permanent branch
