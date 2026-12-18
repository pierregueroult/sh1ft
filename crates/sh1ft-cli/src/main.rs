//! `sh1ft`: the command agents and people run inside sh1ft panes to reach the app's local API.
//!
//! Exit codes: 0 success, 1 refused or failed (`sh1ft: <message> (<code>)` on stderr), 2 usage,
//! 3 not inside a sh1ft pane. `context` never exits 3: outside a pane it prints nothing.

mod args;
mod output;

use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use sh1ft_api::{Call, ENV_SOCKET, ENV_TOKEN, PROTOCOL_VERSION, Request};

use args::Command;

const REFUSED: u8 = 1;
const USAGE: u8 = 2;
const OUTSIDE_SH1FT: u8 = 3;

fn main() -> ExitCode {
    ExitCode::from(run())
}

fn run() -> u8 {
    let args: Result<Vec<String>, _> = std::env::args_os()
        .skip(1)
        .map(|a| a.into_string())
        .collect();
    let Ok(args) = args else {
        return usage("arguments must be UTF-8");
    };
    let command = match args::parse(&args) {
        Ok(Command::Help) => return print(args::USAGE),
        Ok(Command::Context { .. }) => return context(),
        Ok(command) => command,
        Err(message) => return usage(&message),
    };
    let (Some(socket), Some(token)) = (env(ENV_SOCKET), env(ENV_TOKEN)) else {
        eprintln!("sh1ft: run this inside a sh1ft pane");
        return OUTSIDE_SH1FT;
    };
    let cwd = match std::env::current_dir() {
        Ok(cwd) => cwd,
        Err(error) => return refused(&format!("sh1ft: cannot read the current folder: {error}")),
    };
    let request = Request {
        version: PROTOCOL_VERSION,
        token: token.to_string_lossy().into_owned(),
        call: call_of(&command, cwd),
    };
    match sh1ft_api::call(&PathBuf::from(socket), &request, timeout(&request.call)) {
        Ok(response) => match output::render(&command, response) {
            Ok(out) => print(&out),
            Err(message) => refused(&message),
        },
        Err(error) => refused(&format!("sh1ft: {error}")),
    }
}

/// A variable set and not empty.
fn env(name: &str) -> Option<std::ffi::OsString> {
    std::env::var_os(name).filter(|v| !v.is_empty())
}

/// The text agents' hooks add to their context, in a pane that can reach sh1ft; elsewhere
/// nothing, so a hook left behind stays silent. Never calls the API: a hook must not wait.
fn context() -> u8 {
    if env(ENV_SOCKET).is_some() && env(ENV_TOKEN).is_some() {
        print(include_str!("context.md"))
    } else {
        0
    }
}

fn call_of(command: &Command, cwd: PathBuf) -> Call {
    match command {
        // Never sent: `Help` and `Context` return before.
        Command::Hello { .. } | Command::Help | Command::Context { .. } => Call::Hello,
        Command::Diff { print: false, .. } => Call::DiffShow { cwd },
        Command::Diff { print: true, .. } => Call::DiffGet { cwd },
        Command::MrOpen {
            title,
            description,
            draft,
            ..
        } => Call::MrOpen {
            cwd,
            title: title.clone(),
            description: description.clone(),
            draft: *draft,
        },
    }
}

/// How long the app may take: git runs for up to 30 s behind a diff, a push longer.
fn timeout(call: &Call) -> Duration {
    Duration::from_secs(match call {
        Call::Hello => 10,
        Call::DiffShow { .. } | Call::DiffGet { .. } => 45,
        Call::MrOpen { .. } => 180,
        // Past the app's own deadline on a wait, so the app answers first.
        Call::Wait { .. } | Call::Run { wait: true, .. } => 190,
        Call::Run { .. }
        | Call::Ls
        | Call::Read { .. }
        | Call::Send { .. }
        | Call::Interrupt { .. }
        | Call::Stop { .. } => 15,
    })
}

fn print(out: &str) -> u8 {
    let mut stdout = std::io::stdout().lock();
    match stdout
        .write_all(out.as_bytes())
        .and_then(|()| stdout.flush())
    {
        Ok(()) => 0,
        // A closed pipe (`| head`): nothing more to say.
        Err(_) => REFUSED,
    }
}

fn refused(message: &str) -> u8 {
    eprintln!("{message}");
    REFUSED
}

fn usage(message: &str) -> u8 {
    eprintln!("sh1ft: {message}\n\n{}", args::USAGE);
    USAGE
}
