//! Terminal model and GPUI terminal view on libghostty-vt. Bytes in, bytes out: no herdr-core.

mod element;
mod keys;
mod model;
mod rows;
mod view;

pub use element::{TerminalElement, grid_for};
pub use keys::KeyInput;
pub use model::TerminalModel;
pub use rows::{CellRun, CursorInfo, CursorShape, Rgb, RowCache, RowLine, RowUpdate};
pub use view::{BATCH_BUDGET, TermInput, TermIo, TerminalEvent, TerminalView};

#[cfg(test)]
mod tests;
#[cfg(test)]
mod view_tests;
