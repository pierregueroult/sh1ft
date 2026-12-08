//! Terminal model and GPUI terminal view on libghostty-vt. Bytes in, bytes out: no herdr-core.

mod appearance;
mod element;
mod keys;
mod model;
mod rows;
mod view;

pub use appearance::{Appearance, xterm_palette};
pub use element::{TerminalElement, cell_size, grid_for, grid_in};
pub use keys::KeyInput;
pub use model::TerminalModel;
pub use rows::{CellRun, CursorInfo, CursorShape, Rgb, RowCache, RowLine, RowUpdate};
pub use view::{BATCH_BUDGET, Copy, Paste, TermInput, TermIo, TerminalEvent, TerminalView};

#[cfg(test)]
mod tests;
#[cfg(test)]
mod view_tests;
