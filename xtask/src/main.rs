//! Build tasks for sh1ft. Usage: `cargo xtask <core|chromium|playwright [--check]|bundle|dmg>`.

mod bundle;
mod chromium;
mod core;
mod dmg;
mod playwright;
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
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match args.as_slice() {
        ["core"] => core::run(&root).map(|bin| println!("{}", bin.display())),
        ["chromium"] => chromium::run(&root).map(|app| println!("{}", app.display())),
        ["playwright"] => playwright::run(&root, false).map(|js| println!("{}", js.display())),
        ["playwright", "--check"] => {
            playwright::run(&root, true).map(|js| println!("{}", js.display()))
        }
        ["bundle"] => bundle::run(&root).map(|app| println!("{}", app.display())),
        ["dmg"] => dmg::run(&root).map(|dmg| println!("{}", dmg.display())),
        _ => Err("usage: cargo xtask core|chromium|playwright [--check]|bundle|dmg".to_owned()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("xtask: {message}");
            ExitCode::FAILURE
        }
    }
}
