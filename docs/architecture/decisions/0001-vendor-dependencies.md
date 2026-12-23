# 0001 - Vendor dependencies as read-only reference

Date: 2026-12-07 - Status: accepted

## Context

The core dependencies (herdr-core, libghostty-vt, GPUI) are young, pre-1.0 and fast-moving.
Agents and humans need their real source, at the exact version the build uses, rather than
memory or web search.

## Decision

Follow the Effect "git subtree" method
(https://effect.website/blog/the-one-weird-git-trick-that-makes-coding-agents-more-effect-ive):
copy each upstream under `repos/<name>` with `git subtree add --squash`, read-only, never imported.

Two changes from the article:

- **Pinned, not `main`.** Each copy sits on the exact ref Cargo builds, and moves with it.
- **Shallow fetch, then `git subtree merge`.** `git subtree pull` refetches the whole history.

GPUI is the exception: `zed-industries/gpui` is still an empty placeholder (its README says
"See you in a few weeks"), so `repos/gpui` is the extracted `gpui` 0.2.2 crate from crates.io,
checked against the sha256 `cksum` of the sparse index.

Playwright is a second exception (2026-12-22): its monorepo is too big for a subtree of the
whole, so `repos/playwright` is a partial snapshot of the pinned tag (the folders behind the
injected script, with the license and notice), taken with `git archive` from a shallow fetch;
the procedure is in AGENTS.md.

## Consequences

- About 110 MB of vendored source, mostly ghostty; `.git` stays near 35 MB thanks to `--squash`.
- `repos/herdr-core/vendor/ghostty` is an empty gitlink left by the subtree.
- The ghostty build writes a 19 MB Zig package cache in `repos/ghostty/zig-pkg/` (ignored).
- Procedures live in [AGENTS.md](../../../AGENTS.md#vendored-repositories).
