use std::path::{Path, PathBuf};

use serde_norway::Value;

/// Config files glab may use, in lookup order. Empty when `HOME` is unset.
pub fn default_glab_files() -> Vec<PathBuf> {
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
        return Vec::new();
    };
    vec![
        home.join("Library/Application Support/glab-cli/config.yml"),
        home.join(".config/glab-cli/config.yml"),
    ]
}

/// Reads `hosts.<host>.token` from the first file that holds a non-empty one.
///
/// Returns `None` when the field is absent or empty (glab keeps it in the
/// keyring then). Never runs `glab`.
pub fn glab_token(host: &str, files: &[PathBuf]) -> Option<String> {
    files.iter().find_map(|file| token_in(file, host))
}

fn token_in(file: &Path, host: &str) -> Option<String> {
    let text = std::fs::read_to_string(file).ok()?;
    let doc: Value = serde_norway::from_str(&strip_null_tags(&text)).ok()?;
    let entry = doc.get("hosts")?.get(host)?;
    if is_oauth(entry) {
        return None;
    }
    let token = scalar_string(entry.get("token")?)?;
    (!token.trim().is_empty()).then_some(token)
}

/// glab marks a web-login host with `is_oauth2: "true"`: that token expires
/// within hours and only glab can refresh it, so a copy would go stale.
fn is_oauth(entry: &Value) -> bool {
    match entry.get("is_oauth2") {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => s.trim().eq_ignore_ascii_case("true"),
        _ => false,
    }
}

/// glab writes tokens it manages as `token: !!null glpat-...`: the explicit
/// null tag on a non-null scalar makes a strict YAML reader refuse the whole
/// file, so the tag is dropped before parsing.
fn strip_null_tags(text: &str) -> String {
    text.replace("!!null ", "")
}

fn scalar_string(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => Some(s.clone()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(dir: &tempfile::TempDir, name: &str, body: &str) -> PathBuf {
        let path = dir.path().join(name);
        std::fs::write(&path, body).unwrap();
        path
    }

    #[test]
    fn reads_the_token_of_a_host() {
        let dir = tempfile::tempdir().unwrap();
        let file = config(
            &dir,
            "config.yml",
            "hosts:\n  gitlab.example.invalid:\n    token: glpat-demo\n    api_host: gitlab.example.invalid\n",
        );
        assert_eq!(
            glab_token("gitlab.example.invalid", &[file]).as_deref(),
            Some("glpat-demo")
        );
    }

    #[test]
    fn skips_an_oauth_host() {
        let dir = tempfile::tempdir().unwrap();
        for flag in ["\"true\"", "true"] {
            let file = config(
                &dir,
                "config.yml",
                &format!(
                    "hosts:\n  gitlab.example.invalid:\n    token: demo-oauth\n    is_oauth2: {flag}\n"
                ),
            );
            assert_eq!(
                glab_token("gitlab.example.invalid", &[file]),
                None,
                "{flag}"
            );
        }
        let file = config(
            &dir,
            "config.yml",
            "hosts:\n  gitlab.example.invalid:\n    token: glpat-demo\n    is_oauth2: \"false\"\n",
        );
        assert_eq!(
            glab_token("gitlab.example.invalid", &[file]).as_deref(),
            Some("glpat-demo")
        );
    }

    #[test]
    fn reads_a_tagged_token() {
        let dir = tempfile::tempdir().unwrap();
        let file = config(
            &dir,
            "config.yml",
            "hosts:\n  gitlab.example.invalid:\n    token: !!null glpat-demo\n",
        );
        assert_eq!(
            glab_token("gitlab.example.invalid", &[file]).as_deref(),
            Some("glpat-demo")
        );
    }

    #[test]
    fn empty_token_means_keyring() {
        let dir = tempfile::tempdir().unwrap();
        let file = config(
            &dir,
            "config.yml",
            "hosts:\n  gitlab.example.invalid:\n    token: \"\"\n",
        );
        assert_eq!(glab_token("gitlab.example.invalid", &[file]), None);
        let file = config(
            &dir,
            "b.yml",
            "hosts:\n  gitlab.example.invalid:\n    api_host: x\n",
        );
        assert_eq!(glab_token("gitlab.example.invalid", &[file]), None);
    }

    #[test]
    fn missing_host_or_file_gives_none() {
        let dir = tempfile::tempdir().unwrap();
        let file = config(
            &dir,
            "config.yml",
            "hosts:\n  other.example.invalid:\n    token: t\n",
        );
        let absent = dir.path().join("absent.yml");
        assert_eq!(glab_token("gitlab.example.invalid", &[absent, file]), None);
    }

    #[test]
    fn falls_through_to_the_next_file() {
        let dir = tempfile::tempdir().unwrap();
        let first = config(
            &dir,
            "a.yml",
            "hosts:\n  h.example.invalid:\n    token: \"\"\n",
        );
        let second = config(
            &dir,
            "b.yml",
            "hosts:\n  h.example.invalid:\n    token: second\n",
        );
        assert_eq!(
            glab_token("h.example.invalid", &[first, second]).as_deref(),
            Some("second")
        );
    }
}
