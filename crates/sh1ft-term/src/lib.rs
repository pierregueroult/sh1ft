//! Terminal model and GPUI terminal view on libghostty-vt. Bytes in, bytes out: no herdr-core.

mod keys;
mod model;
mod rows;

pub use keys::KeyInput;
pub use model::TerminalModel;
pub use rows::{CellRun, CursorInfo, CursorShape, Rgb, RowCache, RowLine, RowUpdate};

#[cfg(test)]
mod tests;
