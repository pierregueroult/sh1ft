# Sidebar top, collapse, width, focus ring and app icon

Approved by the owner on 2026-12-17. Mockups: the design board's "Sidebar" page (boards
"Icône d'app, la touche Shift", "Quatre logos, pleins" and "Haut de la sidebar, repli, largeur,
ring").

## Intent

The owner finds the top of the sidebar weak. The mark is tiny and does not stand out. The name
floats off its line, so nobody reads it as the app's name. The sidebar cannot be hidden or
widened. The focus ring is drawn inside the pane and eats into its padding, which makes the
margins look wrong. The owner wants the UI to step up. This lot makes the brand read as an app's
brand and gives the sidebar the two controls every sidebar app has. It also stops the focus ring
from moving the content.

## Goals

- A real app icon built on the Shift key, legible from 1024 px down to 16 px, on a light and on
  a dark Dock.
- The same key as the sidebar's mark, large enough to be seen, with the name set as a name.
- A sidebar that collapses and comes back, by a button, by a shortcut and by dragging.
- A sidebar whose width the owner drags, remembered across launches.
- A focus ring that takes nothing from the pane.

## Non-goals

- No search field or identity block in the sidebar: the palette already does that job (option 2
  on the board, rejected).
- No icon variants for macOS 26's tinted or clear looks through Icon Composer in this lot: a
  single `.icns`, as today.
- No translucent sidebar (see the memory note on glass: a later spike).
- No change to the sections, the rows or the footer.

## Anti-goals

- The rows must not shift or reflow while the owner drags the width, apart from text truncation.
- A collapsed sidebar must not hide that an agent is waiting.
- The terminals must not get a wrong size from the core while dragging (no resize storm that
  makes the agent TUIs redraw garbage).
- The traffic lights must never be covered or moved.

## Approaches

Top of the sidebar:

1. **One band (picked).** The traffic lights, the key tile and the name share one row on the
   lights' axis, with the collapse button at its end. Cheapest in height: the sections start
   right under it.
2. Identity block and search. The lights alone on top, then a 30 px tile with the name and a
   one-line status, then a field that opens the palette. More branded, but about 90 px more
   before the first task, for a field that duplicates the palette's shortcut.

App icon (four tracks on the board): **1, the key (picked)**: a cream keycap with depth on an
ink ground, the hollow Mac Shift glyph engraved in the accent. Rejected: 2 (frosted glass, blends
in with other apps), 3 (the glyph alone with echoes, loses the keyboard), 4 (backlit, weak at
16 px). The filled arrow over a bar used today is dropped everywhere: it is the "upload" pictogram.

Focus ring: **outside the pane (picked)** against inside (today).

## Design

### App icon

- `crates/sh1ft/resources/AppIcon.svg` is redrawn as track 1 of the board, on Apple's grid: a
  square of 824 at (100, 100) with a 185 radius, the ground a vertical gradient `#34323f` to
  `#15141b`; the cap's side a rounded rect at (268, 296) 488 × 476, radius 112, gradient
  `#d6d0ca` to `#aaa39c`; the cap's top a rounded rect at (300, 262) 424 × 416, radius 92,
  gradient `#ffffff` to `#e9e5e1`, with a 4 px white inner edge at 0.9; a drop shadow under the
  cap (dy 22, blur 22, black at 0.45); the glyph a hollow Shift arrow 270 tall centered at
  (512, 470), stroke 38, round joins, in `#286983`. The board's `icon1` symbol is the reference.
- `AppIcon.icns` is regenerated from it with the recipe already in `docs/build/toolchain.md`.
  That recipe's renderer must draw gradients and the shadow as a browser does; ImageMagick's own
  renderer (MSVG) does not, so the builder picks a renderer that does and updates the doc.

### Sidebar mark and name

- `brand/sh1ft-mark.svg` becomes the whole icon at small size: the ink tile, the cap and the
  glyph, flattened for 20 px (no shadow filter, the side drawn as a plain darker shape). It is
  drawn in its own colors, not tinted by the accent. It works on both light and dark themes
  because it carries its own ground.
- The tile is 20 px. Then an 8 px gap. Then "sh1ft" at 15 px, bold, with a letter spacing of
  -0.02 em (or the closest GPUI allows), in the theme's text color.
- The tile and the name are centered vertically on the lights' middle
  (`theme::TRAFFIC_LIGHTS_MIDDLE`), on whole pixels at 1x. The tile starts 14 px right of the
  lights' right edge (`TRAFFIC_LIGHTS_RIGHT`).
- The name truncates before the collapse button at the narrowest width; the tile never shrinks.

### Collapse

- A 28 × 28 button at the band's right end, inset by `SIDEBAR_INSET`, with a 16 px sidebar icon
  from the icon set already used, Phosphor (`sidebar-simple.svg`, regular weight, added next to
  the others under `assets/icons/`, same licence), the muted color, a hover fill, a tooltip
  "Hide sidebar" with its shortcut as a kbd.
- A new action `toggle_sidebar`, bound to `cmd-b` by default, listed in `keys.rs`'s `ACTIONS`,
  reachable from the palette as "Toggle Sidebar".
- Collapsed: the sidebar is not drawn. The top bar starts right of the lights, at
  `TRAFFIC_LIGHTS_RIGHT + 10`, with a 28 × 28 "Show sidebar" button first (same icon, tooltip
  "Show sidebar"). That button carries a 6 px amber dot (the theme's attention color, ringed by
  the button's fill) while any pane of the workspace, in any task, is in Needs you (the same set the sidebar's Needs
  you section counts). The main area gets its left padding
  (`MAIN_PAD`) since no sidebar borders it, and the top bar stays clear of the lights. The top bar keeps its height and vertical position
  (`MAIN_PAD` from the top, `TOP_BAR` tall): only its left edge moves, so `CENTER_ORIGIN.1` does
  not change.
- The lights stay where they are: they are the system's, the band keeps their height.
- No animation in this lot: the sidebar appears and goes at once.
- Collapsing does not change the stored width: showing it again restores the last width.

### Width

- Default 272 px, minimum 220, maximum 420. The maximum also never leaves the terminals' area
  narrower than the current tab's layout can go (its columns times `min_pane`'s width, or one
  pane if the layout has no such measure): the drag stops there. When a narrow window pushes that
  cap under 220, the minimum wins.
- A drag handle 6 px wide sits inside the sidebar's 12 px right inset, clear of the 2 px focus
  ring a left pane draws over the edge (it covers width-8 to width-2), over the whole height
  under the band. It never overlaps a card, the focus ring, a divider or sidebar content. Hover shows the column resize cursor and a 2 px line in the accent along the edge; dragging
  shows a small chip with the width in px next to the pointer.
- During a drag the sidebar never draws narrower than 220. When the pointer goes below 160 px,
  the width chip reads "Hide" and the release collapses the sidebar (its stored width stays the
  last one at or above 220). Dragging back out of a collapsed state is not offered (the button
  and `cmd-b` do it).
- Double-click on the handle resets to 272.
- While dragging, the panes are laid out at the live width on every move, exactly as the pane
  divider drag does today (`WorkspaceWindow::drag_to`: it updates the layout and notifies, and
  the terminals' sizes follow from the next render). No new throttling in this lot; if the
  real pass shows TUIs redrawing garbage, that is a finding for the divider drag too.
- Everything that today reads `sidebar::WIDTH` as a constant (`CENTER_ORIGIN`, `center_of`, the
  hit tests in `window.rs`) reads the live width instead, 0 when collapsed.

### Saved state

- `ui.json` gains, in `SidebarPrefs`, `width: Option<f32>` (absent means 272) and
  `collapsed: bool` (default false), both `#[serde(default)]`. The version stays 3: older files
  read as before, and an older build ignores the new keys.
- A width read from the file is clamped to 220..420; a value that is not finite reads as 272.
  `collapsed: true` with no width shows 272 when shown again.
- The width is written once a drag ends, not on every move.

### Focus ring

- The ring is drawn outside the pane's card, as a sibling of the card in the pane's layout rect
  (the card is already inset by half a gap inside it, `panes::card`), not as a child of the card,
  whose bar and body clip (`overflow_hidden`): 2 px (`FOCUS_RING`), its radius
  `PANE_RADIUS + FOCUS_RING`, offset by `FOCUS_RING` on every side, so the pane's content and
  bar keep exactly the same position and padding with or without focus.
- The 8 px gap between panes leaves 4 px between a ring and its neighbor. At the main area's
  edges the ring must still be fully visible (the area's padding is 10 px).
- It stays a whole number of pixels on every side at 1x, measured as before.

## Testing

- Unit tests for the width clamp, the collapse threshold, the double-click reset and the
  `ui.json` round trip with and without the new keys.
- The keymap test asserts `cmd-b` fires `ToggleSidebar`.
- Window tests: the brand's tile and name are centered on the lights' middle; a collapsed window
  has no sidebar and its top bar starts right of the lights; the show button has its dot when a
  pane is in Needs you; the focused pane's content origin is the same as an unfocused one's.
- A real pass on the owner's app with invented repos: collapse and show by button and `cmd-b`,
  drag the width both ways, double-click, relaunch and find the width and state back, check the
  ring at 1x with a split, look at the Dock and Finder icon.

## Calls made after the builder check

- Icon set: Phosphor, as the rest of the app, not Lucide.
- Width drag: live layout like the divider drag, no deferred resize.
- Collapse by drag: clamped at 220 while dragging, "Hide" under 160, collapse on release.
- Needs you dot: any pane of the workspace.
- `cmd-b`: free in the defaults; macOS terminals do not get `cmd` chords, so nothing is taken
  from the programs inside.

## Left to the builder

- How the drag handle is wired in GPUI (the pane divider drag is the pattern to follow).
- The exact flattened paths of the 20 px mark, as long as it matches the icon.
- The renderer for the `.icns` (see above).
- Where the live width lives in `WorkspaceWindow`, as long as it is saved through `SidebarPrefs`.
