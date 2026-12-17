//! What the command prints for the app's answer: plain text, or the raw result with `--json`.
//! No colors: agents read it as often as people do.

use serde::de::DeserializeOwned;
use sh1ft_api::{DiffGetResult, DiffShowResult, HelloResult, MrOpenResult, Response};

use crate::args::Command;

/// What goes to stdout on success, or the refusal line for stderr.
pub fn render(command: &Command, response: Response) -> Result<String, String> {
    if let Some(error) = response.error {
        let code = serde_json::to_value(error.code)
            .ok()
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_else(|| format!("{:?}", error.code));
        return Err(format!("sh1ft: {} ({code})", printable(&error.message)));
    }
    let Some(result) = response.result else {
        return Err("sh1ft: the app answered without a result".to_owned());
    };
    match command {
        Command::Hello { json: true }
        | Command::Diff { json: true, .. }
        | Command::MrOpen { json: true, .. } => Ok(format!("{result}\n")),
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
        Command::Help | Command::Context { .. } => Ok(String::new()),
    }
}

/// `text` without control characters but newlines and tabs: a refusal can quote git, whose
/// hooks print what they like, and it lands in a terminal.
fn printable(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect()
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
        let out = render(&command, ok(result.clone())).unwrap();
        assert_eq!(out.trim_end().parse::<serde_json::Value>().unwrap(), result);
        assert!(out.ends_with('\n'));
    }

    #[test]
    fn plain_forms() {
        let hello = render(
            &Command::Hello { json: false },
            ok(json!({"version": 1, "terminal": "t1"})),
        );
        assert_eq!(hello.unwrap(), "sh1ft API version 1, terminal t1\n");
        let print = Command::Diff {
            print: true,
            json: false,
        };
        let unified = "diff --git a/x b/x\n+Chambre 12\n";
        let out = render(&print, ok(json!({"unified": unified, "files": []})));
        assert_eq!(out.unwrap(), unified);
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
            out.unwrap(),
            format!("{url}\nmerge request created on {project}\n")
        );
        let out = render(
            &mr,
            ok(json!({"url": url, "created": false, "project": project})),
        );
        assert_eq!(
            out.unwrap(),
            format!("{url}\nmerge request already open on {project}\n")
        );
        let show = Command::Diff {
            print: false,
            json: false,
        };
        let out = render(&show, ok(json!({"opened": true})));
        assert_eq!(out.unwrap(), "diff opened beside this pane\n");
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
