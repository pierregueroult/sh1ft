//! `cargo xtask chromium`: the pinned ungoogled-chromium in `target/chromium/<tag>/Chromium.app`.
//!
//! Downloads the release asset named in `xtask/chromium.toml`, refuses it unless its sha256 is the
//! pinned one, copies `Chromium.app` out of the mounted dmg into a scratch folder, strips its
//! extended attributes, checks the upstream signature is intact and made by the pinned team's
//! Developer ID, then moves it into place. A stamp holding
//! the sha256 is written last: without it the app is never taken as present.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::bundle::{remove_under_target, run_tool, run_tool_output};

#[derive(Debug, PartialEq, Eq)]
pub struct Pin {
    pub tag: String,
    pub url: String,
    pub sha256: String,
    /// Team ID of the Developer ID that signed the upstream app.
    pub team_id: String,
}

/// The pin in `xtask/chromium.toml`.
pub fn pin(root: &Path) -> Result<Pin, String> {
    let file = root.join("xtask/chromium.toml");
    let text = fs::read_to_string(&file).map_err(|e| format!("read {}: {e}", file.display()))?;
    parse(&text).map_err(|e| format!("{}: {e}", file.display()))
}

/// `Chromium.app` of the pinned release, fetched and unpacked when missing or stale.
pub fn run(root: &Path) -> Result<PathBuf, String> {
    let pin = pin(root)?;
    let dir = root.join("target/chromium").join(&pin.tag);
    let app = dir.join("Chromium.app");
    let stamp = dir.join("Chromium.app.sha256");
    if is_present(&app, &stamp, &pin.sha256) {
        return Ok(app);
    }
    fs::create_dir_all(&dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
    if stamp.exists() {
        fs::remove_file(&stamp).map_err(|e| format!("remove {}: {e}", stamp.display()))?;
    }
    let dmg = download(root, &pin, &dir)?;
    let unpack = dir.join("unpack");
    remove_under_target(root, &unpack)?;
    fs::create_dir(&unpack).map_err(|e| format!("create {}: {e}", unpack.display()))?;
    let fresh = unpack.join("Chromium.app");
    {
        let mounted = Mounted::attach(&dmg, &dir.join("mount"))?;
        run_tool(
            Command::new("ditto")
                .arg(mounted.point.join("Chromium.app"))
                .arg(&fresh),
        )?;
    }
    run_tool(Command::new("xattr").arg("-cr").arg(&fresh))?;
    check_signer(&fresh, &pin.team_id)?;
    remove_under_target(root, &app)?;
    fs::rename(&fresh, &app)
        .map_err(|e| format!("move {} to {}: {e}", fresh.display(), app.display()))?;
    remove_under_target(root, &unpack)?;
    fs::write(&stamp, &pin.sha256).map_err(|e| format!("write {}: {e}", stamp.display()))?;
    Ok(app)
}

/// The app counts as present only beside a stamp holding the pinned sha256.
fn is_present(app: &Path, stamp: &Path, sha256: &str) -> bool {
    app.is_dir() && fs::read_to_string(stamp).ok().as_deref() == Some(sha256)
}

/// The signature is intact and was made by a Developer ID Application certificate of `team_id`.
fn check_signer(app: &Path, team_id: &str) -> Result<(), String> {
    run_tool(
        Command::new("codesign")
            .args(["--verify", "--deep", "--strict"])
            .arg(format!("-R={}", signer_requirement(team_id)))
            .arg(app),
    )
}

/// Apple-anchored, a Developer ID Application leaf (`1.2.840.113635.100.6.1.13`) under the
/// Developer ID intermediate (`1.2.840.113635.100.6.2.6`), issued to `team_id`.
fn signer_requirement(team_id: &str) -> String {
    format!(
        "anchor apple generic and certificate 1[field.1.2.840.113635.100.6.2.6] \
         and certificate leaf[field.1.2.840.113635.100.6.1.13] \
         and certificate leaf[subject.OU] = \"{team_id}\""
    )
}

/// The verified asset at `<dir>/chromium.dmg`, downloaded unless a matching copy is there.
fn download(root: &Path, pin: &Pin, dir: &Path) -> Result<PathBuf, String> {
    let dmg = dir.join("chromium.dmg");
    if dmg.is_file() {
        if verify(&dmg, &pin.sha256).is_ok() {
            return Ok(dmg);
        }
        remove_under_target(root, &dmg)?;
    }
    let part = dir.join("chromium.dmg.part");
    remove_under_target(root, &part)?;
    fetch(&pin.url, &part)?;
    if let Err(message) = verify(&part, &pin.sha256) {
        remove_under_target(root, &part)?;
        return Err(message);
    }
    fs::rename(&part, &dmg)
        .map_err(|e| format!("move {} to {}: {e}", part.display(), dmg.display()))?;
    Ok(dmg)
}

/// Downloads `url` to `to` with `curl`, over https only, redirects included.
pub(crate) fn fetch(url: &str, to: &Path) -> Result<(), String> {
    run_tool(
        Command::new("curl")
            .args([
                "-fL",
                "--proto",
                "=https",
                "--proto-redir",
                "=https",
                "--tlsv1.2",
                "-o",
            ])
            .arg(to)
            .arg(url),
    )
}

/// A dmg mounted read-only, detached when dropped, on success and on error alike.
struct Mounted {
    point: PathBuf,
}

impl Mounted {
    fn attach(dmg: &Path, point: &Path) -> Result<Self, String> {
        if point.exists() {
            // Left by an interrupted run: it may still be mounted. `remove_dir` only takes an
            // empty folder, so a mounted image is never deleted through it.
            detach(point);
            fs::remove_dir(point).map_err(|e| format!("remove {}: {e}", point.display()))?;
        }
        fs::create_dir(point).map_err(|e| format!("create {}: {e}", point.display()))?;
        let mounted = Self {
            point: point.to_path_buf(),
        };
        run_tool(
            Command::new("hdiutil")
                .args(["attach", "-nobrowse", "-readonly", "-noautoopen", "-quiet"])
                .arg("-mountpoint")
                .arg(point)
                .arg(dmg),
        )?;
        Ok(mounted)
    }
}

impl Drop for Mounted {
    fn drop(&mut self) {
        detach(&self.point);
        let _ = fs::remove_dir(&self.point);
    }
}

/// Detaches whatever is mounted at `point`, forcing it if a plain detach fails.
fn detach(point: &Path) {
    let quiet = |force: bool| {
        let mut command = Command::new("hdiutil");
        command.args(["detach", "-quiet"]);
        if force {
            command.arg("-force");
        }
        command.arg(point).status().is_ok_and(|s| s.success())
    };
    if !quiet(false) {
        quiet(true);
    }
}

fn parse(text: &str) -> Result<Pin, String> {
    let (mut tag, mut url, mut sha256, mut upstream, mut team_id) = (None, None, None, None, None);
    for (index, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, value) = key_value(line)
            .ok_or_else(|| format!("line {}: expected key = \"value\"", index + 1))?;
        let slot = match key {
            "tag" => &mut tag,
            "url" => &mut url,
            "sha256" => &mut sha256,
            "upstream_checksum" => &mut upstream,
            "team_id" => &mut team_id,
            other => return Err(format!("line {}: unknown key {other:?}", index + 1)),
        };
        if slot.replace(value.to_owned()).is_some() {
            return Err(format!("line {}: {key} given twice", index + 1));
        }
    }
    let missing = |key: &str| format!("missing {key}");
    let pin = Pin {
        tag: tag.ok_or_else(|| missing("tag"))?,
        url: url.ok_or_else(|| missing("url"))?,
        sha256: sha256.ok_or_else(|| missing("sha256"))?,
        team_id: team_id.ok_or_else(|| missing("team_id"))?,
    };
    let upstream = upstream.ok_or_else(|| missing("upstream_checksum"))?;
    check(&pin, &upstream)?;
    Ok(pin)
}

/// `key = "value"`, optionally followed by a `#` comment.
pub(crate) fn key_value(line: &str) -> Option<(&str, &str)> {
    let (key, rest) = line.split_once('=')?;
    let rest = rest.trim().strip_prefix('"')?;
    let (value, after) = rest.split_once('"')?;
    let after = after.trim();
    (after.is_empty() || after.starts_with('#')).then_some((key.trim(), value))
}

/// The tag names a folder under `target/` and the url is fetched: both are held to a strict shape.
fn check(pin: &Pin, upstream: &str) -> Result<(), String> {
    let tag_ok = !pin.tag.is_empty()
        && !pin.tag.starts_with('.')
        && pin
            .tag
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'));
    if !tag_ok {
        return Err(format!(
            "tag {:?} must be letters, digits, '.', '-', '_'",
            pin.tag
        ));
    }
    if !pin.url.starts_with("https://") || !pin.url.ends_with(".dmg") {
        return Err(format!("url {:?} must be an https link to a .dmg", pin.url));
    }
    if pin.sha256.len() != 64
        || !pin
            .sha256
            .chars()
            .all(|c| matches!(c, '0'..='9' | 'a'..='f'))
    {
        return Err(format!(
            "sha256 {:?} must be 64 lower-case hex digits",
            pin.sha256
        ));
    }
    // Goes into a code requirement: ten upper-case letters or digits, as Apple issues them.
    if pin.team_id.len() != 10
        || !pin
            .team_id
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
    {
        return Err(format!(
            "team_id {:?} must be 10 upper-case letters or digits",
            pin.team_id
        ));
    }
    if upstream != pin.sha256 {
        return Err(format!(
            "upstream_checksum {upstream} differs from sha256 {}",
            pin.sha256
        ));
    }
    Ok(())
}

/// Refuses `file` unless its sha256 (`shasum -a 256`) is `expected`.
fn verify(file: &Path, expected: &str) -> Result<(), String> {
    verify_shasum(file, 256, expected)
}

/// Refuses `file` unless `shasum -a <bits>` gives `expected`.
pub(crate) fn verify_shasum(file: &Path, bits: u16, expected: &str) -> Result<(), String> {
    let output = run_tool_output(
        Command::new("shasum")
            .args(["-a", &bits.to_string()])
            .arg(file),
    )?;
    let actual = output.split_whitespace().next().unwrap_or_default();
    if actual == expected {
        Ok(())
    } else {
        Err(format!(
            "{}: sha{bits} is {actual}, expected {expected}",
            file.display()
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SUM: &str = "a8317876f4aa44ea96097ad82989ac209b059c3055c84799a45126946d6539bb";

    fn sample(tag: &str, url: &str, upstream: &str) -> String {
        format!(
            "# a comment\ntag = \"{tag}\"\n\nurl = \"{url}\"\nsha256 = \"{SUM}\"\n\
             team_id = \"B9A88FL5XJ\"\n\
             upstream_checksum = \"{upstream}\"  # same\n"
        )
    }

    #[test]
    fn the_pin_is_read_from_the_toml() {
        let text = sample("159.0.8154.107-1.1", "https://example.test/c.dmg", SUM);
        let pin = parse(&text).expect("valid sample");
        assert_eq!(
            pin,
            Pin {
                tag: "159.0.8154.107-1.1".to_owned(),
                url: "https://example.test/c.dmg".to_owned(),
                sha256: SUM.to_owned(),
                team_id: "B9A88FL5XJ".to_owned(),
            }
        );
    }

    #[test]
    fn the_committed_pin_is_valid() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("workspace");
        let pin = pin(root).expect("xtask/chromium.toml parses");
        assert!(pin.url.contains(&pin.tag), "{pin:?}");
    }

    #[test]
    fn a_bad_pin_is_refused() {
        let url = "https://example.test/c.dmg";
        assert!(parse(&sample("../escape", url, SUM)).is_err());
        assert!(parse(&sample("1.0", "http://example.test/c.dmg", SUM)).is_err());
        assert!(parse(&sample("1.0", "https://example.test/c.zip", SUM)).is_err());
        assert!(parse(&sample("1.0", url, &"0".repeat(64))).is_err());
        assert!(parse(&format!("{}tag = \"2\"\n", sample("1.0", url, SUM))).is_err());
        assert!(parse(&format!("{}extra = \"x\"\n", sample("1.0", url, SUM))).is_err());
        assert!(parse("tag = \"1.0\"\n").is_err());
        let good = sample("1.0", url, SUM);
        for team in ["b9a88fl5xj", "B9A88FL5X", "B9A88FL5XJ\\\" or 1"] {
            let text = good.replace("B9A88FL5XJ", team);
            assert!(parse(&text).is_err(), "{team}");
        }
        assert!(parse(&good.replace("team_id = \"B9A88FL5XJ\"\n", "")).is_err());
    }

    #[test]
    fn the_app_is_present_only_beside_a_matching_stamp() {
        let dir = std::env::temp_dir().join(format!("xtask-present-{}", std::process::id()));
        let app = dir.join("Chromium.app");
        let stamp = dir.join("Chromium.app.sha256");
        fs::create_dir_all(&app).expect("create app folder");
        let missing = is_present(&app, &stamp, SUM);
        fs::write(&stamp, "0".repeat(64)).expect("write stamp");
        let wrong = is_present(&app, &stamp, SUM);
        fs::write(&stamp, SUM).expect("write stamp");
        let matching = is_present(&app, &stamp, SUM);
        fs::remove_dir_all(&app).expect("remove app folder");
        let no_app = is_present(&app, &stamp, SUM);
        let _ = fs::remove_dir_all(&dir);
        assert!(!missing, "no stamp");
        assert!(!wrong, "wrong stamp");
        assert!(matching, "app and matching stamp");
        assert!(!no_app, "stamp without app");
    }

    #[test]
    fn the_signer_requirement_names_the_team() {
        let requirement = signer_requirement("B9A88FL5XJ");
        assert!(
            requirement.starts_with("anchor apple generic and "),
            "{requirement}"
        );
        assert!(requirement.ends_with("certificate leaf[subject.OU] = \"B9A88FL5XJ\""));
    }

    #[test]
    fn a_wrong_checksum_is_refused() {
        let file = std::env::temp_dir().join(format!("xtask-sum-{}", std::process::id()));
        fs::write(&file, "Hôtel Brumelonde").expect("write sample");
        let zeros = "0".repeat(64);
        let result = verify(&file, &zeros);
        let _ = fs::remove_file(&file);
        let message = result.expect_err("a wrong sum is refused");
        assert!(message.contains(&zeros), "{message}");
        let actual = message
            .split(|c: char| !c.is_ascii_hexdigit())
            .find(|word| word.len() == 64 && *word != zeros)
            .expect("the actual sum is named");
        assert_ne!(actual, zeros);
    }
}
