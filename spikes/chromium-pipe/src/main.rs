//! Throwaway spike 03: ungoogled-chromium driven over `--remote-debugging-pipe`,
//! its screencast painted in a GPUI window. Never product code.
//!
//! Usage: `chromium-pipe <mode> [options]`, modes in `main` below. Fixture pages are
//! served by `fixtures/serve.py`; `--base` names its origin.

mod cdp;
mod probes;
mod view;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mode = args.first().map(String::as_str).unwrap_or("");
    let rest = &args[args.len().min(1)..];
    match mode {
        "version" => probes::version(),
        "view" => view::run(view::Options::parse(rest)),
        "emulate" => probes::emulate(rest),
        "certs" => probes::certs(rest),
        "events" => probes::events(rest),
        "memory" => probes::memory(rest),
        "decode" => probes::decode(rest),
        _ => {
            eprintln!("usage: chromium-pipe version|view|emulate|certs|events|memory|decode [options]");
            std::process::exit(2);
        }
    }
}

/// `--name value` from a flat argument list.
pub fn opt<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).map(String::as_str)
}

pub fn flag(args: &[String], name: &str) -> bool {
    args.iter().any(|a| a == name)
}
