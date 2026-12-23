//! What the command prints for the app's answer: plain text, or the raw result with `--json`.
//! No colors: agents read it as often as people do.

use serde::de::DeserializeOwned;
use sh1ft_api::{
    BrowserCommand, BrowserResult, BugCounts, ChildInfo, DiffGetResult, DiffShowResult,
    HelloResult, LsResult, MrOpenResult, ReadResult, Response, RunResult, WaitReply, text,
};

use crate::args::Command;

/// What goes to stdout on success, and the exit code after it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Printed {
    pub text: String,
    /// 0, or the code of a child a wait saw exit (see [`waited`]).
    pub code: u8,
}

impl From<String> for Printed {
    fn from(text: String) -> Self {
        Self { text, code: 0 }
    }
}

/// What goes to stdout on success with the exit code, or the refusal line for stderr.
pub fn render(command: &Command, response: Response) -> Result<Printed, String> {
    if let Some(error) = response.error {
        let code = serde_json::to_value(error.code)
            .ok()
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_else(|| format!("{:?}", error.code));
        let reason = format!("sh1ft: {} ({code})", printable(&error.message));
        return Err(match error.detail {
            Some(detail) => format!("{reason}\n{}", text::clean(detail.trim_end())),
            None => reason,
        });
    }
    let Some(result) = response.result else {
        return Err("sh1ft: the app answered without a result".to_owned());
    };
    match command {
        Command::Run {
            wait: true,
            json: false,
            ..
        } => {
            let run: RunResult = read(result)?;
            let address = one_line(&run.child.address);
            match run.wait {
                Some(reply) => waited(&address, reply),
                None => Err(format!(
                    "sh1ft: {address} started but the wait did not finish: try 'sh1ft wait {address}'"
                )),
            }
        }
        Command::Wait { child, json: false } => waited(&one_line(child), read(result)?),
        _ => text(command, result).map(Printed::from),
    }
}

/// What a command but a plain wait prints: always exits 0.
fn text(command: &Command, result: serde_json::Value) -> Result<String, String> {
    match command {
        Command::Hello { json: true }
        | Command::Diff { json: true, .. }
        | Command::MrOpen { json: true, .. }
        | Command::Run { json: true, .. }
        | Command::Ls { json: true }
        | Command::Read { json: true, .. }
        | Command::Wait { json: true, .. }
        | Command::Send { json: true, .. }
        | Command::Interrupt { json: true, .. }
        | Command::Stop { json: true, .. } => Ok(format!("{result}\n")),
        // Page text, with its invisible characters written as JSON escapes.
        Command::Browser { json: true, .. } => {
            Ok(format!("{}\n", text::escape_json(&result.to_string())))
        }
        Command::Hello { json: false } => {
            let hello: HelloResult = read(result)?;
            Ok(format!(
                "sh1ft API version {}, terminal {}\n",
                hello.version, hello.terminal
            ))
        }
        Command::Diff { print: false, .. } => {
            let shown: DiffShowResult = read(result)?;
            Ok(if shown.opened {
                "diff opened beside this pane\n".to_owned()
            } else {
                "diff already open beside this pane\n".to_owned()
            })
        }
        // As git prints it: nothing for no change, so the output can be piped on.
        Command::Diff { print: true, .. } => Ok(read::<DiffGetResult>(result)?.unified),
        // The URL alone on the first line, for a pipe; then where it lives, since the agent
        // chose `origin`.
        Command::MrOpen { .. } => {
            let mr: MrOpenResult = read(result)?;
            let state = if mr.created {
                "created"
            } else {
                "already open"
            };
            Ok(format!(
                "{}\nmerge request {state} on {}\n",
                printable(&mr.url),
                printable(&mr.project)
            ))
        }
        // A wait without `--json` is [`render`]'s.
        Command::Run { .. } => {
            let run: RunResult = read(result)?;
            Ok(format!("{}\n", named(&run.child)))
        }
        Command::Ls { .. } => {
            let ls: LsResult = read(result)?;
            Ok(ls.children.iter().map(child_line).collect())
        }
        Command::Read { .. } => Ok(screen(&read::<ReadResult>(result)?.text)),
        Command::Send { child, .. } => Ok(format!("sent to {}\n", one_line(child))),
        Command::Interrupt { child, .. } => Ok(format!("interrupted {}\n", one_line(child))),
        Command::Stop { child, .. } => Ok(format!("stopped {}\n", one_line(child))),
        Command::Browser {
            command: BrowserCommand::Close,
            ..
        } => {
            // What the page did wrong since the previous command, said once, even on a close.
            let new: BugCounts = match result.get("new") {
                Some(new) => read(new.clone())?,
                None => BugCounts::default(),
            };
            let line = new.line().map(|l| l + "\n").unwrap_or_default();
            Ok(format!("Browser closed\n{line}"))
        }
        Command::Browser { .. } => Ok(page(&read(result)?)),
        // A plain wait is [`render`]'s; `Help` and `Context` never reach the app.
        Command::Wait { .. } | Command::Help | Command::Context { .. } => Ok(String::new()),
    }
}

/// Where the page is, what the command read, the file written, a restart, the dialogs
/// dismissed, then the bug line. Page text has its control and format characters written as
/// escapes ([`text::clean`]); the URL, the title and the dialogs stay on their line.
fn page(answer: &BrowserResult) -> String {
    let mut out = String::new();
    // A log reader of a browser that no longer runs has no page to name.
    if !answer.url.is_empty() || !answer.title.is_empty() {
        out.push_str(&format!(
            "Page: {} - {}\n",
            text::one_line(&answer.url),
            text::one_line(&answer.title)
        ));
    }
    if let Some(text) = answer.text.as_deref().filter(|t| !t.is_empty()) {
        out.push_str(text::clean(text.trim_end_matches('\n')).as_ref());
        out.push('\n');
    }
    if let Some(file) = &answer.file {
        out.push_str(&format!("File: {}\n", one_line(&file.to_string_lossy())));
    }
    if answer.restarted {
        out.push_str("Browser restarted (cookies kept, tabs lost)\n");
    }
    for message in &answer.dismissed_dialogs {
        out.push_str(&format!("Dialog dismissed: {}\n", text::one_line(message)));
    }
    if answer.more_dialogs > 0 {
        out.push_str(&format!("{} more dialogs dismissed\n", answer.more_dialogs));
    }
    if let Some(line) = answer.new.line() {
        out.push_str(&line);
        out.push('\n');
    }
    out
}

/// A child's address, then its name when it has one.
fn named(child: &ChildInfo) -> String {
    match &child.name {
        Some(name) => format!("{}  {}", one_line(&child.address), one_line(name)),
        None => one_line(&child.address),
    }
}

/// `address  name  agent|command  state  exit`, `-` for a missing name or exit code.
fn child_line(child: &ChildInfo) -> String {
    let name = child.name.as_deref().map_or("-".to_owned(), one_line);
    let kind = if child.agent { "agent" } else { "command" };
    let exit = child
        .exit_code
        .map_or("-".to_owned(), |code| code.to_string());
    format!(
        "{}  {name}  {kind}  {}  {exit}\n",
        one_line(&child.address),
        one_line(&child.state)
    )
}

/// The text a wait ended on, or a refusal while `child` still works: it exits 1 so a script
/// can wait again. A child whose program ended exits with its code ([`exit_status`]); one that
/// stopped working without ending (an agent's turn done or blocked) exits 0.
fn waited(child: &str, reply: WaitReply) -> Result<Printed, String> {
    if reply.working {
        return Err(format!("sh1ft: {child} is still working"));
    }
    let code = if reply.state == "exit" {
        exit_status(reply.exit_code)
    } else {
        0
    };
    Ok(Printed {
        text: screen(&reply.output),
        code,
    })
}

/// The exit code a wait passes on for a child that ended: its own, clamped to 1..=255 when not
/// 0, so `run --wait -- cargo test && ...` stops on a failure. Without one (a signal ended it)
/// it is 1.
fn exit_status(code: Option<i32>) -> u8 {
    match code {
        Some(0) => 0,
        Some(code) => u8::try_from(code.clamp(1, 255)).unwrap_or(1),
        None => 1,
    }
}

/// A child's screen for this terminal: no escape sequence of its own, and a final newline so
/// the prompt starts on a line of its own.
fn screen(text: &str) -> String {
    let mut out = printable(text);
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

/// `text` without control characters but newlines and tabs: a refusal can quote git, whose
/// hooks print what they like, and it lands in a terminal.
fn printable(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect()
}

/// A field printed on one line among others (an address, a name, a state): its newlines and
/// tabs become spaces, so it never shifts or splits a line.
fn one_line(text: &str) -> String {
    printable(text).replace(['\n', '\t'], " ")
}

fn read<T: DeserializeOwned>(result: serde_json::Value) -> Result<T, String> {
    serde_json::from_value(result)
        .map_err(|e| format!("sh1ft: unexpected answer from the app: {e}"))
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use sh1ft_api::ErrorCode;

    use super::*;

    fn ok(result: serde_json::Value) -> Response {
        Response {
            result: Some(result),
            error: None,
        }
    }

    #[test]
    fn refusal_names_its_rule() {
        let response = Response::failure(ErrorCode::OutsideTask, "/r is outside this pane");
        assert_eq!(
            render(&Command::Hello { json: false }, response),
            Err("sh1ft: /r is outside this pane (outside_task)".to_owned())
        );
    }

    #[test]
    fn json_is_the_raw_result() {
        let result = json!({"unified": "diff --git a/x b/x\n", "files": []});
        let command = Command::Diff {
            print: true,
            json: true,
        };
        let out = render(&command, ok(result.clone())).unwrap().text;
        assert_eq!(out.trim_end().parse::<serde_json::Value>().unwrap(), result);
        assert!(out.ends_with('\n'));
    }

    #[test]
    fn plain_forms() {
        let hello = render(
            &Command::Hello { json: false },
            ok(json!({"version": 1, "terminal": "t1"})),
        );
        assert_eq!(hello.unwrap().text, "sh1ft API version 1, terminal t1\n");
        let print = Command::Diff {
            print: true,
            json: false,
        };
        let unified = "diff --git a/x b/x\n+Chambre 12\n";
        let out = render(&print, ok(json!({"unified": unified, "files": []})));
        assert_eq!(out.unwrap().text, unified);
        let mr = Command::MrOpen {
            title: None,
            description: None,
            draft: false,
            json: false,
        };
        let url = "https://gitlab.example.invalid/vaulnaire/demo/-/merge_requests/3";
        let project = "gitlab.example.invalid/vaulnaire/demo";
        let out = render(
            &mr,
            ok(json!({"url": url, "created": true, "project": project})),
        );
        assert_eq!(
            out.unwrap().text,
            format!("{url}\nmerge request created on {project}\n")
        );
        let out = render(
            &mr,
            ok(json!({"url": url, "created": false, "project": project})),
        );
        assert_eq!(
            out.unwrap().text,
            format!("{url}\nmerge request already open on {project}\n")
        );
        let show = Command::Diff {
            print: false,
            json: false,
        };
        let out = render(&show, ok(json!({"opened": true})));
        assert_eq!(out.unwrap().text, "diff opened beside this pane\n");
    }

    #[test]
    fn a_wait_still_working_says_so() {
        let reply = json!({"working": true, "state": "working", "exit_code": null, "output": ""});
        let command = Command::Wait {
            child: "t4".into(),
            json: false,
        };
        assert_eq!(
            render(&command, ok(reply)),
            Err("sh1ft: t4 is still working".to_owned())
        );
    }

    #[test]
    fn a_wait_exits_with_the_child_code() {
        let wait = |json: bool| Command::Wait {
            child: "t4".into(),
            json,
        };
        let ended = |state: &str, code: Option<i32>| {
            ok(json!({"working": false, "state": state, "exit_code": code, "output": "red"}))
        };
        let cases = [
            ("exit", Some(0), 0),
            ("exit", Some(2), 2),
            ("exit", Some(101), 101),
            ("exit", Some(300), 255),
            ("exit", Some(-1), 1),
            ("exit", None, 1),
            ("done", None, 0),
            ("blocked", None, 0),
            ("idle", Some(3), 0),
        ];
        for (state, code, expected) in cases {
            let out = render(&wait(false), ended(state, code)).unwrap();
            assert_eq!(out.text, "red\n", "{state} {code:?}");
            assert_eq!(out.code, expected, "{state} {code:?}");
        }
        let out = render(&wait(true), ended("exit", Some(2))).unwrap();
        assert_eq!(out.code, 0, "--json prints the result and exits 0");
        let run = Command::Run {
            argv: vec!["cargo".into(), "test".into()],
            name: None,
            pane: false,
            rm: false,
            outlive: false,
            cwd: None,
            wait: true,
            json: false,
        };
        let child = json!({"address": "t4", "name": null, "agent": false, "state": "finished",
            "exit_code": 101, "parent": "t1"});
        let failed = json!({"working": false, "state": "exit", "exit_code": 101, "output": "x"});
        let out = render(&run, ok(json!({"child": child, "wait": failed}))).unwrap();
        assert_eq!((out.text.as_str(), out.code), ("x\n", 101));
    }

    #[test]
    fn child_forms() {
        let child = json!({"address": "t4", "name": "web", "agent": false, "state": "running",
            "exit_code": null, "parent": "t1"});
        let run = |wait: bool| Command::Run {
            argv: vec!["pnpm".into(), "dev".into()],
            name: Some("web".into()),
            pane: false,
            rm: false,
            outlive: false,
            cwd: None,
            wait,
            json: false,
        };
        let started = ok(json!({"child": child, "wait": null}));
        assert_eq!(
            render(&run(false), started.clone()).unwrap().text,
            "t4  web\n"
        );
        assert!(
            render(&run(true), started)
                .unwrap_err()
                .contains("sh1ft wait t4")
        );
        let done = json!({"working": false, "state": "exit", "exit_code": 0, "output": "ok"});
        let out = render(&run(true), ok(json!({"child": child, "wait": done})));
        assert_eq!(out.unwrap().text, "ok\n");
        let still = json!({"working": true, "state": "working", "exit_code": null, "output": ""});
        let out = render(&run(true), ok(json!({"child": child, "wait": still})));
        assert_eq!(out, Err("sh1ft: t4 is still working".to_owned()));
        let review = json!({"address": "t5", "name": null, "agent": true, "state": "finished",
            "exit_code": 2, "parent": "t1"});
        let out = render(
            &Command::Ls { json: false },
            ok(json!({"children": [child, review]})),
        );
        assert_eq!(
            out.unwrap().text,
            "t4  web  command  running  -\nt5  -  agent  finished  2\n"
        );
        let read = Command::Read {
            child: "web".into(),
            lines: 200,
            json: false,
        };
        let out = render(&read, ok(json!({"text": "up\u{1b}]0;x\u{7}"})));
        assert_eq!(out.unwrap().text, "up]0;x\n");
        let stop = Command::Stop {
            child: "web".into(),
            json: false,
        };
        assert_eq!(render(&stop, ok(json!({}))).unwrap().text, "stopped web\n");
    }

    #[test]
    fn line_fields_stay_on_one_line() {
        let child = json!({"address": "t4", "name": "web\nt9  evil", "agent": false,
            "state": "run\tning", "exit_code": null, "parent": "t1"});
        let out = render(
            &Command::Ls { json: false },
            ok(json!({"children": [child]})),
        );
        assert_eq!(
            out.unwrap().text,
            "t4  web t9  evil  command  run ning  -\n"
        );
        let still = json!({"working": true, "state": "working", "exit_code": null, "output": ""});
        let wait = Command::Wait {
            child: "a\nb".into(),
            json: false,
        };
        assert_eq!(
            render(&wait, ok(still)),
            Err("sh1ft: a b is still working".to_owned())
        );
    }

    #[test]
    fn refusals_lose_control_characters() {
        let response = Response::failure(
            ErrorCode::Git,
            "git failed: \u{1b}[31mhook\u{1b}[0m\nsaid no",
        );
        assert_eq!(
            render(&Command::Hello { json: false }, response),
            Err("sh1ft: git failed: [31mhook[0m\nsaid no (git)".to_owned())
        );
    }

    fn browser(command: sh1ft_api::BrowserCommand, json: bool) -> Command {
        Command::Browser {
            command,
            intent: None,
            timeout_ms: None,
            json,
        }
    }

    fn page(file: Option<&str>, restarted: bool) -> serde_json::Value {
        json!({"url": "http://localhost:3000/chambres", "title": "Brumelonde - Chambres",
            "file": file, "restarted": restarted, "dismissed_dialogs": [], "more_dialogs": 0})
    }

    #[test]
    fn a_browser_answer_prints_page_then_file() {
        let shot = browser(
            sh1ft_api::BrowserCommand::Screenshot {
                full_page: false,
                filename: None,
                target: None,
            },
            false,
        );
        let out = render(&shot, ok(page(Some("/run/files/screenshot-1.png"), false)));
        assert_eq!(
            out.unwrap().text,
            "Page: http://localhost:3000/chambres - Brumelonde - Chambres\n\
             File: /run/files/screenshot-1.png\n"
        );
        let goto = browser(sh1ft_api::BrowserCommand::Reload, false);
        let out = render(&goto, ok(page(None, false)));
        assert_eq!(
            out.unwrap().text,
            "Page: http://localhost:3000/chambres - Brumelonde - Chambres\n"
        );
        let raw = render(
            &browser(sh1ft_api::BrowserCommand::Reload, true),
            ok(page(None, false)),
        );
        let raw: serde_json::Value = raw.unwrap().text.trim_end().parse().unwrap();
        assert_eq!(raw, page(None, false));
        let close = browser(sh1ft_api::BrowserCommand::Close, false);
        assert_eq!(
            render(&close, ok(json!({}))).unwrap().text,
            "Browser closed\n"
        );
        let said = json!({"url": "", "title": "", "file": null, "restarted": false,
            "new": {"console_errors": 1, "console_warnings": 0, "exceptions": 0,
                "failed_requests": 0, "dialogs": 0}});
        assert_eq!(
            render(&close, ok(said)).unwrap().text,
            "Browser closed\nNew since last command: 1 console error (run sh1ft browser console)\n"
        );
    }

    #[test]
    fn a_restart_is_said() {
        let goto = browser(sh1ft_api::BrowserCommand::Goto { url: "x".into() }, false);
        let out = render(&goto, ok(page(Some("/f.png"), true)));
        assert_eq!(
            out.unwrap().text,
            "Page: http://localhost:3000/chambres - Brumelonde - Chambres\n\
             File: /f.png\n\
             Browser restarted (cookies kept, tabs lost)\n"
        );
    }

    #[test]
    fn dismissed_dialogs_are_said_on_one_line_each() {
        let reload = browser(sh1ft_api::BrowserCommand::Reload, false);
        let answer = json!({"url": "http://x/", "title": "T\u{1b}[2J\nevil", "file": null,
            "restarted": false, "dismissed_dialogs": ["Bienvenue\nà l'hôtel"],
            "more_dialogs": 2});
        assert_eq!(
            render(&reload, ok(answer)).unwrap().text,
            "Page: http://x/ - T\\u{1b}[2J evil\n\
             Dialog dismissed: Bienvenue à l'hôtel\n\
             2 more dialogs dismissed\n"
        );
    }

    #[test]
    fn the_bug_line_follows_the_answer() {
        let snapshot = browser(
            sh1ft_api::BrowserCommand::Snapshot {
                target: None,
                depth: None,
                filename: None,
            },
            false,
        );
        let answer = json!({"url": "http://localhost:3000/", "title": "Brumelonde",
            "file": "/run/files/snapshot-r1.yml", "restarted": true,
            "text": "- heading \"Brumelonde\" [level=1] [ref=e1]\n- button \"Réserver\" [ref=e2]",
            "new": {"console_errors": 1, "console_warnings": 0, "exceptions": 0,
                "failed_requests": 1, "dialogs": 0}});
        assert_eq!(
            render(&snapshot, ok(answer)).unwrap().text,
            "Page: http://localhost:3000/ - Brumelonde\n\
             - heading \"Brumelonde\" [level=1] [ref=e1]\n\
             - button \"Réserver\" [ref=e2]\n\
             File: /run/files/snapshot-r1.yml\n\
             Browser restarted (cookies kept, tabs lost)\n\
             New since last command: 1 console error, 1 failed request \
             (run sh1ft browser console, requests)\n"
        );
        // A log reader with no live page has no page line.
        let console = browser(
            sh1ft_api::BrowserCommand::Console {
                level: None,
                all: false,
                clear: false,
            },
            false,
        );
        let answer = json!({"url": "", "title": "", "file": null, "restarted": false,
            "text": "[error] 14:03:12.408 Brumelonde"});
        assert_eq!(
            render(&console, ok(answer)).unwrap().text,
            "[error] 14:03:12.408 Brumelonde\n"
        );
    }

    #[test]
    fn a_failure_prints_reason_then_detail() {
        let mut response = Response::failure(ErrorCode::StaleRef, "e5 is not in the page any more");
        if let Some(error) = response.error.as_mut() {
            error.detail = Some(
                "- button \"Réserver\" [ref=e9]\nNew since last command: 1 console error \
                 (run sh1ft browser console)"
                    .into(),
            );
        }
        let reload = browser(sh1ft_api::BrowserCommand::Reload, false);
        assert_eq!(
            render(&reload, response),
            Err("sh1ft: e5 is not in the page any more (stale_ref)\n\
                 - button \"Réserver\" [ref=e9]\n\
                 New since last command: 1 console error (run sh1ft browser console)"
                .to_owned())
        );
        let mut raw = Response::failure(ErrorCode::StrictMode, "#a matches 2 elements");
        if let Some(error) = raw.error.as_mut() {
            error.detail = Some("1) <a>\u{202e}x</a>\u{1b}[2J".into());
        }
        let printed = render(&reload, raw).unwrap_err();
        assert!(
            printed.ends_with("1) <a>\\u{202e}x</a>\\u{1b}[2J"),
            "{printed}"
        );
    }

    #[test]
    fn json_escapes_format_characters() {
        let eval = browser(
            sh1ft_api::BrowserCommand::Eval {
                js: "document.title".into(),
                target: None,
            },
            true,
        );
        let answer = json!({"url": "http://x/", "title": "a\u{202e}b\u{200b}", "file": null,
            "restarted": false, "text": "\"\u{7}\u{e0001}\""});
        let out = render(&eval, ok(answer.clone())).unwrap().text;
        for raw in ['\u{202e}', '\u{200b}', '\u{7}', '\u{e0001}'] {
            assert!(!out.contains(raw), "{raw:?} in {out}");
        }
        assert!(out.contains("\\u202e"), "{out}");
        assert!(out.contains("\\udb40\\udc01"), "{out}");
        assert!(out.ends_with('\n'));
        let back: serde_json::Value = out.trim_end().parse().unwrap();
        assert_eq!(back, answer, "the same value once read");
    }

    #[test]
    fn a_title_with_a_bidi_override_is_cleaned() {
        let reload = browser(sh1ft_api::BrowserCommand::Reload, false);
        let answer = json!({"url": "http://localhost:3000/\u{202e}gpj.exe", "title":
            "Hôtel\u{202e} Brumelonde\u{7}", "file": null, "restarted": false,
            "dismissed_dialogs": ["\u{2066}Bienvenue"], "text": "- text: a\u{202d}b\n- text: c"});
        let out = render(&reload, ok(answer)).unwrap().text;
        assert_eq!(
            out,
            "Page: http://localhost:3000/\\u{202e}gpj.exe - Hôtel\\u{202e} Brumelonde\\u{7}\n\
             - text: a\\u{202d}b\n\
             - text: c\n\
             Dialog dismissed: \\u{2066}Bienvenue\n"
        );
    }

    #[test]
    fn odd_answers_are_refusals() {
        let empty = Response {
            result: None,
            error: None,
        };
        assert!(render(&Command::Hello { json: false }, empty).is_err());
        let wrong = render(&Command::Hello { json: false }, ok(json!({"x": 1})));
        assert!(wrong.unwrap_err().starts_with("sh1ft: unexpected answer"));
    }
}
