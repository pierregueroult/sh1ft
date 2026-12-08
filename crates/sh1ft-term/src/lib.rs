//! Terminal model and GPUI terminal view on libghostty-vt. Bytes in, bytes out: no herdr-core.

mod appearance;
mod copy_mode;
mod copy_view;
mod element;
mod keys;
mod model;
mod mouse;
mod rows;
mod search;
mod select;
mod view;

pub use appearance::{Appearance, xterm_palette};
pub use copy_mode::{CopyMode, CopyOutcome, SearchState};
pub use element::{TerminalElement, cell_size, grid_for, grid_in};
pub use keys::KeyInput;
pub use model::TerminalModel;
pub use mouse::{Mods, MouseAction, MouseBtn, MouseInput};
pub use rows::{CellRun, CursorInfo, CursorShape, Rgb, RowCache, RowLine, RowUpdate};
pub use search::{Match, TextRows, all_in, find};
pub use select::{Granularity, Selection, TextPoint, UrlAction, UrlMatch, url_at};
pub use view::{
    BATCH_BUDGET, Copy, Paste, PasteOutcome, TermInput, TermIo, TerminalEvent, TerminalView,
    ViewOptions,
};

#[cfg(test)]
mod tests;
#[cfg(test)]
mod view_tests;
