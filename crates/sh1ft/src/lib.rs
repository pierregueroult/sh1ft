//! The sh1ft app.

pub mod api;
pub mod app;
pub mod appearance;
pub mod assets;
pub mod awake;
pub mod browser;
pub mod core;
pub mod diff;
mod face;
pub mod fuzzy;
pub mod hints;
pub mod keymap;
pub mod layout;
#[cfg(target_os = "macos")]
mod macos;
pub mod motion;
pub mod palette;
mod panebar;
mod panes;
pub mod recipe;
mod sections;
pub mod settings;
mod sidebar;
pub mod tab;
pub mod theme;
mod topbar;
pub mod window;
pub mod workspace;
