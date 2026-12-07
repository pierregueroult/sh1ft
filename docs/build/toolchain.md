# Build toolchain (macOS)

Build machine only: none of this reaches the end user
([decision 0003](../architecture/decisions/0003-single-dmg-distribution.md)).

| Tool | Version | Why | Install |
| --- | --- | --- | --- |
| Rust | 1.100.1 used; herdr-core CI pins 1.95.0, libghostty-rs needs >= 1.90 | everything | rustup |
| Zig | 0.15.x (0.15.2 tested) | client: ghostty `a887df42` built by `libghostty-vt-sys` | `brew install zig@0.15` |
| Zig | 0.16.0 | herdr-core and its own ghostty | `brew install zig@0.16` |
| Xcode + Metal Toolchain | optional | `gpui` compiles its Metal shaders at build time; without them use the `runtime_shaders` feature | Xcode, then `xcodebuild -downloadComponent MetalToolchain` |
| pnpm + Node | any recent | commit hooks only | - |

Both Zig formulae are keg-only: neither replaces the other, pick one per command through `PATH`.

## Commands

```bash
# Client (workspace root): Zig 0.15 first in PATH
PATH="$(brew --prefix zig@0.15)/bin:$PATH" cargo build

# herdr-core binary at the vendored tag: Zig 0.16 first in PATH
PATH="$(brew --prefix zig@0.16)/bin:$PATH" \
  cargo install --git https://github.com/herdrdev/herdr-core --tag v0.1.23 --locked \
  --root <dir> herdr-core
```

## Notes

- `.cargo/config.toml` sets `GHOSTTY_SOURCE_DIR=repos/ghostty`, so the client compiles the
  vendored ghostty instead of fetching it.
- With the wrong Zig, the ghostty build stops with
  `Your Zig version v0.16.0 does not meet the required build version of v0.15.2`.
- The ghostty build writes its package cache to `repos/ghostty/zig-pkg/` (ignored by git).
- First client build: about 35 s on an Apple Silicon laptop, mostly ghostty.
- `xcode-select -p` pointing at Command Line Tools means no `metal` tool: `gpui` fails with
  `metal shader compilation failed ... unable to find utility "metal"`. With Xcode selected but
  the component missing: `cannot execute tool 'metal' due to missing Metal Toolchain`.
