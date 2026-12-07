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
- On macOS it renders with Metal.
- Start from `repos/gpui/examples` and `repos/gpui/docs`.

## Not checked yet

Everything about drawing a terminal grid: custom element, text shaping per cell, input events,
IME. This is the second spike.
