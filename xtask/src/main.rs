//! Build tasks for sh1ft. Usage: `cargo xtask <core|chromium|bundle|dmg>`.

mod bundle;
mod chromium;
mod core;
mod dmg;
mod zig;

use std::path::PathBuf;
use std::process::ExitCode;

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask lives inside the workspace")
        .to_path_buf()
}

fn main() -> ExitCode {
    let root = workspace_root();
    let task = std::env::args().nth(1);
    let result = match task.as_deref() {
        Some("core") => core::run(&root).map(|bin| println!("{}", bin.display())),
        Some("chromium") => chromium::run(&root).map(|app| println!("{}", app.display())),
        Some("bundle") => bundle::run(&root).map(|app| println!("{}", app.display())),
        Some("dmg") => dmg::run(&root).map(|dmg| println!("{}", dmg.display())),
        _ => Err("usage: cargo xtask core|chromium|bundle|dmg".to_owned()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("xtask: {message}");
            ExitCode::FAILURE
        }
    }
}
