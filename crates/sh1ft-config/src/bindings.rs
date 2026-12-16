//! `keymap.json`: blocks of bindings by context, as in Zed, inside an object so the file can
//! name its schema.
//!
//! ```json
//! {
//!   "$schema": "./schemas/keymap.json",
//!   "bindings": [
//!     { "context": "Workspace", "bindings": { "cmd-k": "zoom", "cmd-d": null } },
//!     { "context": "Prefix", "bindings": { "y": ["send_text", "yes\n"] } }
//!   ]
//! }
//! ```

use serde_json_lenient::Value;

use crate::{ACTIONS, BindAction, Config, NUMBERED, Trigger};

/// Puts the bindings of `value` in `config`; each one sh1ft cannot use is a message.
pub(crate) fn apply(value: &Value, config: &mut Config, problems: &mut Vec<String>) {
    let Value::Object(file) = value else {
        problems.push(
            "expected { \"bindings\": [...] }: wrap the blocks in an object under \"bindings\""
                .into(),
        );
        return;
    };
    for key in file
        .keys()
        .filter(|k| !["$schema", "bindings"].contains(&k.as_str()))
    {
        problems.push(format!("{key}: unknown key, expected $schema or bindings"));
    }
    let blocks = match file.get("bindings") {
        Some(Value::Array(blocks)) => blocks.as_slice(),
        None => &[],
        Some(_) => {
            problems
                .push("bindings: expected an array of { \"context\", \"bindings\" } blocks".into());
            return;
        }
    };
    for (index, block) in blocks.iter().enumerate() {
        let at = format!("[{index}]");
        let Value::Object(block) = block else {
            problems.push(format!("{at}: expected {{ \"context\", \"bindings\" }}"));
            continue;
        };
        for key in block
            .keys()
            .filter(|k| !["context", "bindings"].contains(&k.as_str()))
        {
            problems.push(format!(
                "{at}.{key}: unknown key, expected context or bindings"
            ));
        }
        let into = match block.get("context").and_then(Value::as_str) {
            Some("Workspace") => &mut config.keybinds,
            Some("Prefix") => &mut config.prefix_binds,
            other => {
                problems.push(format!(
                    "{at}.context: \"Workspace\" or \"Prefix\", not {}",
                    other.map_or_else(|| "missing".into(), |c| format!("{c:?}"))
                ));
                continue;
            }
        };
        let Some(Value::Object(bindings)) = block.get("bindings") else {
            problems.push(format!("{at}.bindings: expected an object of key: action"));
            continue;
        };
        for (key, action) in bindings {
            let at = format!("{at}.bindings.{key}");
            match (Trigger::parse(key), action_of(action)) {
                (Ok(trigger), Ok(action)) => into.push((trigger, action)),
                (Err(error), _) | (_, Err(error)) => problems.push(format!("{at}: {error}")),
            }
        }
    }
}

fn action_of(value: &Value) -> Result<BindAction, String> {
    match value {
        Value::Null => Ok(BindAction::Unbind),
        Value::String(name) if NUMBERED.contains(&name.as_str()) || name == "send_text" => {
            Err(format!("{name} takes an argument: [{name:?}, ...]"))
        }
        Value::String(name) if ACTIONS.contains(&name.as_str()) => {
            Ok(BindAction::Action(name.clone(), None))
        }
        Value::String(name) => Err(format!("unknown action {name:?}")),
        Value::Array(pair) => match pair.as_slice() {
            [Value::String(name), Value::Number(n)] if NUMBERED.contains(&name.as_str()) => n
                .as_u64()
                .filter(|n| (1..=9).contains(n))
                .map(|n| BindAction::Action(name.clone(), Some(n as u32)))
                .ok_or_else(|| format!("{name} takes a number from 1 to 9, not {n}")),
            [Value::String(name), Value::String(text)] if name == "send_text" => {
                Ok(BindAction::Text(text.clone()))
            }
            _ => Err(
                "expected [\"goto_tab\", 1 to 9], [\"restore_pane\", 1 to 9] or [\"send_text\", \"text\"]"
                    .into(),
            ),
        },
        other => Err(format!("expected an action, not {other}")),
    }
}
