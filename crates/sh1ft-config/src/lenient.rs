//! Reads a JSON tree into a typed struct one value at a time: a value the struct cannot take is
//! dropped with a message naming its path, and the rest still applies.
//!
//! The struct is the only description of the file: each value is tried on its own, inside an
//! otherwise empty tree, against the struct itself. So every field must have a default and every
//! struct must deny unknown fields.

use serde::de::DeserializeOwned;
use serde_json_lenient::{Map, Value};

/// JSON with comments and trailing commas, as Zed reads it.
pub(crate) fn parse(text: &str) -> Result<Value, String> {
    serde_json_lenient::from_str_lenient(text).map_err(|e| e.to_string())
}

/// `value` as a `T`, and a message per value dropped on the way.
pub(crate) fn read<T: DeserializeOwned + Default>(mut value: Value) -> (T, Vec<String>) {
    let mut problems = Vec::new();
    if !value.is_object() {
        problems.push("expected an object at the top".into());
        return (T::default(), problems);
    }
    prune::<T>(&mut value, &mut Vec::new(), &mut problems);
    match serde_json_lenient::from_value(value) {
        Ok(read) => (read, problems),
        Err(error) => {
            problems.push(error.to_string());
            (T::default(), problems)
        }
    }
}

/// A tree holding only `leaf` at `path`.
fn probe(path: &[String], leaf: Value) -> Value {
    path.iter().rev().fold(leaf, |inner, key| {
        let mut map = Map::new();
        map.insert(key.clone(), inner);
        Value::Object(map)
    })
}

fn accepts<T: DeserializeOwned>(tree: Value) -> Result<(), String> {
    serde_json_lenient::from_value::<T>(tree)
        .map(drop)
        .map_err(|e| e.to_string())
}

/// Drops from `node` every value `T` refuses at its place. An object `T` takes empty is gone
/// into; any other value is tried whole.
fn prune<T: DeserializeOwned>(
    node: &mut Value,
    path: &mut Vec<String>,
    problems: &mut Vec<String>,
) {
    let Value::Object(map) = node else {
        return;
    };
    let keys: Vec<String> = map.keys().cloned().collect();
    for key in keys {
        path.push(key.clone());
        let Some(child) = map.get_mut(&key) else {
            path.pop();
            continue;
        };
        let opens =
            child.is_object() && accepts::<T>(probe(path, Value::Object(Map::new()))).is_ok();
        if opens {
            prune::<T>(child, path, problems);
        } else if let Err(error) = accepts::<T>(probe(path, child.clone())) {
            problems.push(format!("{}: {error}", path.join(".")));
            map.remove(&key);
        }
        path.pop();
    }
}

#[cfg(test)]
mod tests {
    use serde::Deserialize;

    use super::*;

    #[derive(Debug, Default, Deserialize, PartialEq)]
    #[serde(default, deny_unknown_fields)]
    struct Outer {
        a: Option<u8>,
        inner: Inner,
    }

    #[derive(Debug, Default, Deserialize, PartialEq)]
    #[serde(default, deny_unknown_fields)]
    struct Inner {
        b: Option<bool>,
        c: Option<String>,
    }

    fn read_text(text: &str) -> (Outer, Vec<String>) {
        read(parse(text).unwrap())
    }

    #[test]
    fn good_values_read_whole() {
        let (outer, problems) = read_text(r#"{"a": 1, "inner": {"b": true, "c": "x"}}"#);
        assert!(problems.is_empty());
        assert_eq!(outer.a, Some(1));
        assert_eq!(outer.inner.c.as_deref(), Some("x"));
    }

    #[test]
    fn each_bad_value_drops_alone() {
        let (outer, problems) =
            read_text(r#"{"a": 300, "inner": {"b": "yes", "c": "x", "d": 1}, "e": 2}"#);
        assert_eq!(outer.a, None);
        assert_eq!(outer.inner.b, None);
        assert_eq!(outer.inner.c.as_deref(), Some("x"));
        assert_eq!(problems.len(), 4, "{problems:?}");
        assert!(problems[0].starts_with("a: "), "{problems:?}");
    }

    #[test]
    fn a_group_of_the_wrong_type_drops_whole() {
        let (outer, problems) = read_text(r#"{"inner": 3}"#);
        assert_eq!(outer.inner, Inner::default());
        assert_eq!(problems.len(), 1);
    }
}
