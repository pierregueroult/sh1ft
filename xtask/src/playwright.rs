//! `cargo xtask playwright [--check]`: Playwright's injected script in
//! `crates/sh1ft-browser/vendor/playwright/`, beside the package's `LICENSE` and `NOTICE`.
//!
//! Downloads the `playwright-core` tarball named in `vendor/playwright/pin.toml` into a fresh
//! folder under `target/playwright/`, refuses it unless its sha512 is the pinned one, untars only
//! `lib/coreBundle.js`, `LICENSE` and `NOTICE`, takes the injected script's string literal out of
//! the bundle and refuses it unless its sha256 is the pinned one. Only then are the three files
//! written, each staged beside its target and renamed into place. With `--check` they are rebuilt
//! into `target/playwright-check/` and compared with the committed ones.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::str::Chars;

use crate::bundle::{remove_under_target, run_tool};
use crate::chromium::{fetch, key_value, verify_shasum};

/// Where the script, its notices and the pin are committed.
const VENDOR: &str = "crates/sh1ft-browser/vendor/playwright";
/// The comment esbuild writes before the module holding the script.
const MARKER: &str = "// packages/playwright-core/src/generated/injectedScriptSource.ts";
/// The files written, in the order they are staged and renamed.
const FILES: [&str; 3] = ["injected.js", "LICENSE", "NOTICE"];

#[derive(Debug, PartialEq, Eq)]
pub struct Pin {
    pub version: String,
    pub url: String,
    /// Of the tarball, as `shasum -a 512` prints it.
    pub sha512: String,
    /// Of `injected.js`.
    pub script_sha256: String,
}

/// The pin in `crates/sh1ft-browser/vendor/playwright/pin.toml`.
pub fn pin(root: &Path) -> Result<Pin, String> {
    let file = root.join(VENDOR).join("pin.toml");
    let text = fs::read_to_string(&file).map_err(|e| format!("read {}: {e}", file.display()))?;
    parse(&text).map_err(|e| format!("{}: {e}", file.display()))
}

/// Writes the vendored files, or with `check` rebuilds them under `target/` and fails unless they
/// equal the committed ones. Returns the script written.
pub fn run(root: &Path, check: bool) -> Result<PathBuf, String> {
    let pin = pin(root)?;
    let vendor = root.join(VENDOR);
    if !check {
        build(root, &pin, &vendor)?;
        return Ok(vendor.join("injected.js"));
    }
    let out = root.join("target/playwright-check");
    remove_under_target(root, &out)?;
    fs::create_dir_all(&out).map_err(|e| format!("create {}: {e}", out.display()))?;
    build(root, &pin, &out)?;
    for name in FILES {
        let (built, committed) = (out.join(name), vendor.join(name));
        if read(&built)? != read(&committed)? {
            return Err(format!(
                "{} differs from {}: run `cargo xtask playwright`",
                committed.display(),
                built.display()
            ));
        }
    }
    Ok(out.join("injected.js"))
}

/// Fetches and checks everything in a fresh work folder, then writes the files into `out`. The
/// work folder is removed afterwards, on error too.
fn build(root: &Path, pin: &Pin, out: &Path) -> Result<(), String> {
    let work = root.join("target/playwright").join(&pin.version);
    remove_under_target(root, &work)?;
    fs::create_dir_all(&work).map_err(|e| format!("create {}: {e}", work.display()))?;
    let built = build_in(pin, &work, out);
    let cleaned = remove_under_target(root, &work);
    built.and(cleaned)
}

fn build_in(pin: &Pin, work: &Path, out: &Path) -> Result<(), String> {
    let tarball = work.join("playwright-core.tgz");
    fetch(&pin.url, &tarball).map_err(|e| format!("download the package: {e}"))?;
    verify(&tarball, &pin.sha512).map_err(|e| format!("check the package: {e}"))?;
    let unpack = work.join("unpack");
    fs::create_dir(&unpack).map_err(|e| format!("create {}: {e}", unpack.display()))?;
    run_tool(
        Command::new("tar")
            .arg("-xzf")
            .arg(&tarball)
            .arg("-C")
            .arg(&unpack)
            .args([
                "package/lib/coreBundle.js",
                "package/LICENSE",
                "package/NOTICE",
            ]),
    )
    .map_err(|e| format!("untar the package: {e}"))?;
    let package = unpack.join("package");
    let bundle = fs::read_to_string(regular(&package.join("lib/coreBundle.js"))?)
        .map_err(|e| format!("read the bundle: {e}"))?;
    let script = extract_literal(&bundle)?;
    let injected = work.join("injected.js");
    fs::write(&injected, script).map_err(|e| format!("write {}: {e}", injected.display()))?;
    verify_shasum(&injected, 256, &pin.script_sha256)
        .map_err(|e| format!("check the script: {e}"))?;
    let sources = [
        injected,
        regular(&package.join("LICENSE"))?.to_path_buf(),
        regular(&package.join("NOTICE"))?.to_path_buf(),
    ];
    install(&sources, out)
}

/// Copies each source next to its target first, then renames them all into place, so a failed
/// copy leaves the committed files as they were. Staged copies left by a failure are removed.
fn install(sources: &[PathBuf; 3], out: &Path) -> Result<(), String> {
    let staged: Vec<(PathBuf, PathBuf)> = FILES
        .iter()
        .map(|name| (out.join(format!(".{name}.part")), out.join(name)))
        .collect();
    let copied = sources
        .iter()
        .zip(&staged)
        .try_for_each(|(source, (part, _))| {
            fs::copy(source, part)
                .map(drop)
                .map_err(|e| format!("copy {} to {}: {e}", source.display(), part.display()))
        });
    let moved = copied.and_then(|()| {
        staged.iter().try_for_each(|(part, target)| {
            fs::rename(part, target)
                .map_err(|e| format!("move {} to {}: {e}", part.display(), target.display()))
        })
    });
    if moved.is_err() {
        for (part, _) in &staged {
            let _ = fs::remove_file(part);
        }
    }
    moved
}

/// `path`, refused unless it is a regular file (an archive entry could be a link).
fn regular(path: &Path) -> Result<&Path, String> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => Ok(path),
        Ok(_) => Err(format!("{} is not a regular file", path.display())),
        Err(e) => Err(format!("read {}: {e}", path.display())),
    }
}

fn read(path: &Path) -> Result<Vec<u8>, String> {
    fs::read(path).map_err(|e| format!("read {}: {e}", path.display()))
}

/// The script: the first single-quoted literal after the module comment, its escapes decoded.
/// Every failure names its step.
pub fn extract_literal(bundle: &str) -> Result<String, String> {
    let at = bundle
        .find(MARKER)
        .ok_or_else(|| format!("find the module comment: {MARKER:?} is not in the bundle"))?;
    let after = &bundle[at + MARKER.len()..];
    let open = after.find('\'').ok_or_else(|| {
        "find the literal: no single-quoted literal after the module comment".to_owned()
    })?;
    decode(literal_body(&after[open + 1..])?)
}

/// The text before the closing quote. A backslash always takes the next character with it.
fn literal_body(rest: &str) -> Result<&str, String> {
    let mut chars = rest.char_indices();
    while let Some((index, c)) = chars.next() {
        match c {
            '\'' => return Ok(&rest[..index]),
            '\\' => {
                chars.next();
            }
            '\n' | '\r' => {
                return Err(format!(
                    "find the literal: line break at byte {index} before the closing quote"
                ));
            }
            _ => {}
        }
    }
    Err("find the literal: the literal is never closed".to_owned())
}

/// Decodes `\n \t \r \' \" \\ \xHH \uHHHH \u{...}`, joining UTF-16 surrogate pairs written as two
/// `\uHHHH`. Any other escape, or a lone surrogate, is refused.
fn decode(body: &str) -> Result<String, String> {
    let mut out = String::with_capacity(body.len());
    let mut chars = body.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        let at = body.len() - chars.as_str().len() - 1;
        let fail = |what: &str| format!("decode the literal: {what} at byte {at}");
        let decoded = match chars.next() {
            Some('n') => '\n',
            Some('t') => '\t',
            Some('r') => '\r',
            Some(quote @ ('\'' | '"' | '\\')) => quote,
            Some('x') => hex(&mut chars, 2)
                .and_then(char::from_u32)
                .ok_or_else(|| fail("bad \\x escape"))?,
            Some('u') => unicode(&mut chars).ok_or_else(|| fail("bad \\u escape"))?,
            Some(other) => return Err(fail(&format!("unknown escape \\{}", other.escape_debug()))),
            None => return Err(fail("backslash at the end")),
        };
        out.push(decoded);
    }
    Ok(out)
}

/// What follows `\u`: `HHHH`, a surrogate pair `HHHH\uHHHH`, or `{H..}`.
fn unicode(chars: &mut Chars) -> Option<char> {
    if chars.as_str().starts_with('{') {
        chars.next();
        let digits = chars.as_str().split_once('}')?.0;
        if digits.is_empty() || digits.len() > 6 {
            return None;
        }
        let value = hex(chars, digits.len())?;
        chars.next();
        return char::from_u32(value);
    }
    let unit = hex(chars, 4)?;
    if !(0xD800..0xDC00).contains(&unit) {
        return char::from_u32(unit);
    }
    let rest = chars.as_str().strip_prefix("\\u")?;
    let mut low_chars = rest.chars();
    let low = hex(&mut low_chars, 4).filter(|low| (0xDC00..0xE000).contains(low))?;
    *chars = low_chars;
    char::from_u32(0x10000 + ((unit - 0xD800) << 10) + (low - 0xDC00))
}

/// The next `count` characters as hex digits, consumed only when they all are.
fn hex(chars: &mut Chars, count: usize) -> Option<u32> {
    let text = chars.as_str();
    let digits = text.get(..count)?;
    if !digits.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let value = u32::from_str_radix(digits, 16).ok()?;
    *chars = text[count..].chars();
    Some(value)
}

fn parse(text: &str) -> Result<Pin, String> {
    let (mut version, mut url, mut sha512, mut script_sha256) = (None, None, None, None);
    for (index, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, value) = key_value(line)
            .ok_or_else(|| format!("line {}: expected key = \"value\"", index + 1))?;
        let slot = match key {
            "version" => &mut version,
            "url" => &mut url,
            "sha512" => &mut sha512,
            "script_sha256" => &mut script_sha256,
            other => return Err(format!("line {}: unknown key {other:?}", index + 1)),
        };
        if slot.replace(value.to_owned()).is_some() {
            return Err(format!("line {}: {key} given twice", index + 1));
        }
    }
    let missing = |key: &str| format!("missing {key}");
    let pin = Pin {
        version: version.ok_or_else(|| missing("version"))?,
        url: url.ok_or_else(|| missing("url"))?,
        sha512: sha512.ok_or_else(|| missing("sha512"))?,
        script_sha256: script_sha256.ok_or_else(|| missing("script_sha256"))?,
    };
    check(&pin)?;
    Ok(pin)
}

/// The version names a folder under `target/` and the url is fetched: both are held to a strict
/// shape.
fn check(pin: &Pin) -> Result<(), String> {
    let version_ok = !pin.version.is_empty()
        && !pin.version.starts_with('.')
        && pin
            .version
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'));
    if !version_ok {
        return Err(format!(
            "version {:?} must be letters, digits, '.', '-'",
            pin.version
        ));
    }
    if !pin.url.starts_with("https://") || !pin.url.ends_with(".tgz") {
        return Err(format!("url {:?} must be an https link to a .tgz", pin.url));
    }
    for (key, value, len) in [
        ("sha512", &pin.sha512, 128),
        ("script_sha256", &pin.script_sha256, 64),
    ] {
        if value.len() != len || !value.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')) {
            return Err(format!(
                "{key} {value:?} must be {len} lower-case hex digits"
            ));
        }
    }
    Ok(())
}

/// Refuses `file` unless its sha512 (`shasum -a 512`) is `expected`.
fn verify(file: &Path, expected: &str) -> Result<(), String> {
    verify_shasum(file, 512, expected)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const SHA512: &str = "94fe5e7c097e8185a29c0c58e7bc3d366af1f38286e714f1c0d90ca7ec328041555c72cb8d222856a46a5b40e02652dc4ddaf8a8e2a3ca2c8c6f7b4b1f124102";
    const SHA256: &str = "c4a5431a065449d30ad2c2cfa4e886cdeb9911671f945463c77a917f2588adbe";
    const URL: &str = "https://registry.npmjs.org/playwright-core/-/playwright-core-1.66.1.tgz";

    fn sample(version: &str, url: &str) -> String {
        format!(
            "# a comment\nversion = \"{version}\"\n\nurl = \"{url}\"\nsha512 = \"{SHA512}\"\n\
             script_sha256 = \"{SHA256}\"  # of injected.js\n"
        )
    }

    fn bundle(literal: &str) -> String {
        format!(
            "var a = 'before';\n\
             // packages/playwright-core/src/generated/injectedScriptSource.ts\n\
             var source5;\n  source5 = {literal};\nvar b = 'after';\n"
        )
    }

    #[test]
    fn the_pin_is_read_from_the_toml() {
        let pin = parse(&sample("1.66.1", URL)).expect("valid sample");
        assert_eq!(
            pin,
            Pin {
                version: "1.66.1".to_owned(),
                url: URL.to_owned(),
                sha512: SHA512.to_owned(),
                script_sha256: SHA256.to_owned(),
            }
        );
    }

    #[test]
    fn the_committed_pin_is_valid() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("workspace");
        let pin = pin(root).expect("vendor/playwright/pin.toml parses");
        assert!(pin.url.contains(&pin.version), "{pin:?}");
        let script = root.join(VENDOR).join("injected.js");
        verify_shasum(&script, 256, &pin.script_sha256)
            .expect("injected.js is the one the pin names: run `cargo xtask playwright`");
    }

    #[test]
    fn a_bad_pin_is_refused() {
        let good = sample("1.66.1", URL);
        assert!(parse(&good).is_ok());
        assert!(parse(&sample("../escape", URL)).is_err());
        assert!(parse(&sample("1.66.1", &URL.replace("https", "http"))).is_err());
        assert!(parse(&sample("1.66.1", &URL.replace(".tgz", ".zip"))).is_err());
        assert!(parse(&good.replace(SHA512, &SHA512[..64])).is_err());
        assert!(parse(&good.replace(SHA256, &SHA256.to_uppercase())).is_err());
        assert!(parse(&format!("{good}version = \"2\"\n")).is_err());
        assert!(parse(&format!("{good}extra = \"x\"\n")).is_err());
        assert!(parse(&good.replace("script_sha256", "# script_sha256")).is_err());
    }

    #[test]
    fn escapes_decode() {
        let text = bundle(r"'a\nb\x41\u00e9\u{1F600}\'\\'");
        assert_eq!(extract_literal(&text).as_deref(), Ok("a\nbAé😀'\\"));
        let more = bundle(r#"'\t\r\"\ud83d\ude00'"#);
        assert_eq!(extract_literal(&more).as_deref(), Ok("\t\r\"😀"));
    }

    #[test]
    fn an_unknown_escape_is_refused() {
        for literal in [r"'\q'", r"'\x4'", r"'\u00e'", r"'\u{110000}'", r"'\ud83d'"] {
            let message = extract_literal(&bundle(literal)).expect_err(literal);
            assert!(message.starts_with("decode the literal"), "{message}");
        }
    }

    #[test]
    fn a_missing_marker_is_refused() {
        let message = extract_literal("var source5 = 'x';").expect_err("no marker");
        assert!(message.starts_with("find the module comment"), "{message}");
    }

    #[test]
    fn a_missing_literal_is_refused() {
        let marker = "// packages/playwright-core/src/generated/injectedScriptSource.ts\nvar x;";
        let message = extract_literal(marker).expect_err("no literal");
        assert!(message.starts_with("find the literal"), "{message}");
        for open in ["'never closed", "'line\nbreak'"] {
            let message = extract_literal(&bundle(open)).expect_err(open);
            assert!(message.starts_with("find the literal"), "{message}");
        }
    }

    #[test]
    fn a_wrong_checksum_is_refused() {
        let file = std::env::temp_dir().join(format!("xtask-sha512-{}", std::process::id()));
        fs::write(&file, "Hôtel Brumelonde").expect("write sample");
        let zeros = "0".repeat(128);
        let result = verify(&file, &zeros);
        let _ = fs::remove_file(&file);
        let message = result.expect_err("a wrong sum is refused");
        assert!(message.contains(&zeros), "{message}");
        let actual = message
            .split(|c: char| !c.is_ascii_hexdigit())
            .find(|word| word.len() == 128 && *word != zeros)
            .expect("the actual sum is named");
        assert_ne!(actual, zeros);
    }
}
