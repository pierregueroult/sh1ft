//! `find <text>`: the lines of a snapshot whose name, text or `/url` holds the text, each with
//! its ancestors' lines so its place in the page reads at once.

/// What `matches` kept: the lines to print, the matches among them, and the matches past the
/// limit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub text: String,
    pub shown: usize,
    pub more: usize,
}

/// The lines of `yaml` whose name, text or `/url` contains `text` (case ignored, accents as
/// written, whitespace normalized), at most `max` of them, each after its ancestors' lines, in
/// the snapshot's order; a line is printed once however many matches share it.
pub fn matches(yaml: &str, text: &str, max: usize) -> Found {
    let needle = normalize(text);
    let lines: Vec<&str> = yaml.lines().collect();
    let mut printed = vec![false; lines.len()];
    let (mut shown, mut more) = (0, 0);
    // The open ancestors of the current line: (indent, line number).
    let mut ancestors: Vec<(usize, usize)> = Vec::new();
    for (at, line) in lines.iter().enumerate() {
        let indent = line.len() - line.trim_start_matches(' ').len();
        while ancestors.last().is_some_and(|&(open, _)| open >= indent) {
            ancestors.pop();
        }
        let hit = !needle.is_empty()
            && searched(&line[indent..]).is_some_and(|hay| normalize(&hay).contains(&needle));
        if hit && shown < max {
            shown += 1;
            for &(_, ancestor) in &ancestors {
                printed[ancestor] = true;
            }
            printed[at] = true;
        } else if hit {
            more += 1;
        }
        ancestors.push((indent, at));
    }
    let text = lines
        .iter()
        .zip(&printed)
        .filter_map(|(line, &kept)| kept.then_some(*line))
        .collect::<Vec<_>>()
        .join("\n");
    Found { text, shown, more }
}

/// What a line offers to the search: a node's name and text, a text node's text, a `/url`.
/// Roles, attributes, references and the other properties are not searched.
fn searched(entry: &str) -> Option<String> {
    let entry = entry.strip_prefix("- ")?;
    if let Some(url) = entry.strip_prefix("/url: ") {
        return Some(unquote(url));
    }
    if entry.starts_with('/') {
        return None;
    }
    if let Some(text) = entry.strip_prefix("text: ") {
        return Some(unquote(text));
    }
    let (key, value) = split_key(entry);
    let name = name_of(&key).unwrap_or_default();
    let value = value.map(unquote).unwrap_or_default();
    Some(format!("{name} {value}"))
}

/// A node's key and its value: a key that needed quotes is single-quoted (`''` for `'`), and
/// one without quotes holds no `: `, nor a `:` at its end.
fn split_key(entry: &str) -> (String, Option<&str>) {
    if let Some(quoted) = entry.strip_prefix('\'') {
        let mut key = String::new();
        let mut chars = quoted.char_indices().peekable();
        while let Some((at, c)) = chars.next() {
            if c != '\'' {
                key.push(c);
            } else if chars.next_if(|&(_, next)| next == '\'').is_some() {
                key.push('\'');
            } else {
                let rest = &quoted[at + 1..];
                return (key, rest.strip_prefix(": "));
            }
        }
        return (key, None);
    }
    match entry.split_once(": ") {
        Some((key, value)) => (key.to_owned(), Some(value)),
        None => (entry.trim_end_matches(':').to_owned(), None),
    }
}

/// The name of a key `role "name" [attr]...`: a JSON string.
fn name_of(key: &str) -> Option<String> {
    let quoted = &key[key.find(" \"")? + 1..];
    let mut escaped = false;
    let end = quoted.char_indices().skip(1).find_map(|(at, c)| {
        let closing = c == '"' && !escaped;
        escaped = c == '\\' && !escaped;
        closing.then_some(at)
    })?;
    serde_json::from_str(&quoted[..=end]).ok()
}

/// A value as the renderer wrote it: plain, or double-quoted with `\\`, `\"`, `\b`, `\f`,
/// `\n`, `\r`, `\t` and `\xHH` escapes.
fn unquote(value: &str) -> String {
    let Some(inner) = value.strip_prefix('"').and_then(|v| v.strip_suffix('"')) else {
        return value.to_owned();
    };
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n' | 'r' | 't' | 'b' | 'f') => out.push(' '),
            Some('x') => {
                let hex: String = chars.by_ref().take(2).collect();
                let code = u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32);
                out.push(code.unwrap_or(' '));
            }
            Some(other) => out.push(other),
            None => {}
        }
    }
    out
}

/// Lower case, every run of whitespace one space, no space at either end.
fn normalize(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    const YAML: &str = "\
- generic [ref=e1]:
  - banner [ref=e2]:
    - heading \"Hôtel Brumelonde & Spa\" [level=1] [ref=e3]
    - navigation \"Principale\" [ref=e4]:
      - link \"Chambres\" [ref=e5] [cursor=pointer]:
        - /url: /chambres-brumelonde.html
      - link \"Soins du spa\" [ref=e6] [cursor=pointer]:
        - /url: /spa/massages.html
  - main [ref=e8]:
    - paragraph [ref=e9]: Réservez   votre séjour à Brumelonde.
    - 'button \"Tarif : 90 €\" [ref=e10]'
    - text: \"Offre : -20 %\"
    - button \"Profiter\" [ref=e11]";

    #[test]
    fn a_match_keeps_its_ancestors() {
        let found = matches(YAML, "Soins", 50);
        assert_eq!(
            found.text,
            "\
- generic [ref=e1]:
  - banner [ref=e2]:
    - navigation \"Principale\" [ref=e4]:
      - link \"Soins du spa\" [ref=e6] [cursor=pointer]:"
        );
        assert_eq!((found.shown, found.more), (1, 0));

        // A `/url` matches, under its link; roles, attributes and references never do.
        let found = matches(YAML, "chambres-brumelonde", 50);
        assert!(
            found
                .text
                .ends_with("        - /url: /chambres-brumelonde.html")
        );
        assert_eq!(found.shown, 1);
        for nothing in ["paragraph", "ref=e", "cursor", "level", "/url"] {
            assert_eq!(matches(YAML, nothing, 50).shown, 0, "{nothing}");
        }

        // A quoted key, and a quoted text.
        let found = matches(YAML, "tarif : 90", 50);
        assert_eq!(found.shown, 1, "{}", found.text);
        assert!(
            found
                .text
                .ends_with("    - 'button \"Tarif : 90 €\" [ref=e10]'")
        );
        assert_eq!(matches(YAML, "offre : -20", 50).shown, 1);
    }

    #[test]
    fn case_and_spaces_are_ignored_accents_are_not() {
        assert_eq!(matches(YAML, "brumelonde", 50).shown, 3);
        assert_eq!(matches(YAML, "HÔTEL", 50).shown, 1);
        assert_eq!(matches(YAML, "hotel", 50).shown, 0, "accents as written");
        let found = matches(YAML, "  réservez votre\tSÉJOUR ", 50);
        assert_eq!(found.shown, 1, "whitespace normalized on both sides");
        assert!(
            found
                .text
                .ends_with("Réservez   votre séjour à Brumelonde.")
        );
    }

    #[test]
    fn matches_past_the_limit_are_counted() {
        let found = matches(YAML, "brumelonde", 2);
        assert_eq!((found.shown, found.more), (2, 1));
        assert!(found.text.contains("Hôtel Brumelonde"));
        assert!(found.text.contains("chambres-brumelonde"));
        assert!(!found.text.contains("Réservez"));
        assert_eq!(
            matches(YAML, "", 50).shown,
            0,
            "an empty text matches nothing"
        );
        assert_eq!(
            matches(YAML, "absent", 50),
            Found {
                text: String::new(),
                shown: 0,
                more: 0
            }
        );
    }
}
