//! JSON schemas of the three files, for editors. Written next to the files, only when changed.

use std::path::Path;

use serde_json::json;

use crate::settings::Settings;
use crate::theme::ThemeFile;
use crate::{ACTIONS, KEY_NAMES, NUMBERED};

/// Each schema's file name and text.
pub fn all() -> Vec<(&'static str, String)> {
    let pretty = |value: &serde_json::Value| {
        serde_json::to_string_pretty(value).expect("a schema serializes")
    };
    let settings = serde_json::to_value(schemars::schema_for!(Settings)).expect("schema");
    let theme = serde_json::to_value(schemars::schema_for!(ThemeFile)).expect("schema");
    vec![
        ("settings.json", pretty(&settings)),
        ("keymap.json", pretty(&keymap())),
        ("theme.json", pretty(&theme)),
    ]
}

fn keymap() -> serde_json::Value {
    let plain: Vec<&str> = ACTIONS
        .iter()
        .copied()
        .filter(|a| !NUMBERED.contains(a))
        .collect();
    let block = json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["context", "bindings"],
        "properties": {
            "context": {
                "description": "\"Workspace\": direct keys. \"Prefix\": keys after the prefix (keymap.mode \"prefix\").",
                "enum": ["Workspace", "Prefix"]
            },
            "bindings": {
                "type": "object",
                "propertyNames": {
                    "pattern": format!(
                        "^((cmd|ctrl|alt|shift)-)*(.|{})$",
                        KEY_NAMES.join("|")
                    )
                },
                "additionalProperties": {
                    "anyOf": [
                        { "description": "An action.", "enum": plain },
                        {
                            "description": "Go to the task with that number, or bring back that shelved pane: 1 to 9.",
                            "type": "array",
                            "prefixItems": [
                                { "enum": NUMBERED },
                                { "type": "integer", "minimum": 1, "maximum": 9 }
                            ],
                            "minItems": 2,
                            "maxItems": 2
                        },
                        {
                            "description": "Send text to the program.",
                            "type": "array",
                            "prefixItems": [{ "const": "send_text" }, { "type": "string" }],
                            "minItems": 2,
                            "maxItems": 2
                        },
                        { "description": "Remove the default binding of the key.", "type": "null" }
                    ]
                }
            }
        }
    });
    json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "title": "sh1ft keymap",
        "type": "object",
        "additionalProperties": false,
        "properties": {
            "$schema": { "description": "The schema this file follows, for editors.", "type": "string" },
            "bindings": {
                "description": "Blocks of key bindings. A key is modifiers and a key joined by \"-\": cmd-shift-p, ctrl-a, alt-enter.",
                "type": "array",
                "items": block
            }
        }
    })
}

/// Writes each schema in `dir` whose text differs from the one there.
pub fn write(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    for (name, text) in all() {
        let path = dir.join(name);
        if std::fs::read_to_string(&path).ok().as_deref() != Some(text.as_str()) {
            std::fs::write(&path, text)?;
        }
    }
    Ok(())
}
