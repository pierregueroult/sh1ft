# GPUI

## Which GPUI

| Source | State on 2026-12-07 |
| --- | --- |
| `zed-industries/gpui` | empty placeholder ("See you in a few weeks") |
| `gpui` on crates.io | 0.2.2, published by Zed on 2026-10-30, source in the Zed monorepo |
| Zed monorepo | the real source, large, with workspace patches that do not apply to dependents |
| `gpui-ce` | community fork 0.3.0, standalone |

sh1ft uses **`gpui` 0.2.2 from crates.io**: official, no fork, plain Cargo dependency. Its source
is vendored in `repos/gpui` ([decision 0001](../architecture/decisions/0001-vendor-dependencies.md)).
Move to the standalone repository once Zed publishes it.

## Notes

- The crate pulls Zed sibling crates (`gpui_macros`, `refineable`, `collections`, `util`,
  `sum_tree`, `media`, `http_client`) from crates.io; they are not vendored.
- On macOS it renders with Metal. Shaders compile at build time with `xcrun metal`, which needs
  Xcode and its "Metal Toolchain" component, now installed and used by default; the
  `runtime_shaders` feature compiles them at app launch instead ([toolchain](../build/toolchain.md)).
- Start from `repos/gpui/examples` and `repos/gpui/docs`.

## Terminal rendering (spike 02)

What worked in [spike 02](../spikes/02-gpui-terminal.md):

- One view entity owns the libghostty-vt `Terminal` (`!Send` is fine: GPUI entities live on the
  UI thread). A `cx.spawn` task drains the stream channel and calls `cx.notify()`.
- One `StyledText` per row with merged `TextRun`s carries colors and bold/italic; the cursor is an
  absolute `div`. No custom `Element` needed for a proof.
- Cell width from `window.text_system().advance(font_id, size, 'm')`; grid fitted to
  `window.viewport_size()` on each render.
- Keys from `div().track_focus(..).on_key_down(..)`; `Keystroke` gives `key`, `key_char` and
  `modifiers`. Option composes characters on macOS: use `key_char`.

Spike shortcuts, not to copy into the product:

- **Polling.** The drain task wakes every 8 ms, about 125 wakeups a second per terminal even when
  idle. The product must wake the view from the reader thread (async channel), without a timer.
- **Full redraw.** Every frame rebuilds every row. The product should redraw only the rows
  `RenderState` marks dirty.

Not covered yet: IME, selection, mouse, scrollback, a custom element for exact cell grid layout.
