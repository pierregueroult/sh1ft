//! The app's own icons, built into the binary.

use std::borrow::Cow;

use gpui::{AssetSource, Result, SharedString};

/// The icons the app draws: Phosphor regular, `phosphor-icons/core` v2.0.8 (MIT,
/// `assets/icons/LICENSE`), and the agent logos from Simple Icons 16.41.0 (CC0 1.0,
/// `assets/icons/agents/NOTICE`).
macro_rules! icons {
    ($($name:literal),* $(,)?) => {
        [$((
            concat!("icons/", $name, ".svg"),
            include_str!(concat!("../assets/icons/", $name, ".svg")),
        )),*]
    };
}

const ICONS: [(&str, &str); 29] = icons![
    "caret-down",
    "caret-right",
    "coffee",
    "corners-in",
    "corners-out",
    "dots-six-vertical",
    "minus",
    "x",
    "plus",
    "robot",
    "terminal-window",
    "magnifying-glass",
    "git-branch",
    "git-pull-request",
    "git-diff",
    "archive",
    "brackets-curly",
    "sidebar-simple",
    "check",
    "sun",
    "moon",
    "circle-half",
    "code",
    "globe",
    "arrow-left",
    "arrow-right",
    "arrow-clockwise",
    "agents/claude",
    "agents/mistralai",
];

/// The app's own mark: the app icon flattened for 20 px, a key cap holding the Shift arrow on
/// an ink tile, in its own colors.
pub(crate) const MARK: &str = "brand/sh1ft-mark.svg";
const MARK_SVG: &str = include_str!("../assets/brand/sh1ft-mark.svg");

/// Every asset: the icons, then the mark.
fn all() -> impl Iterator<Item = (&'static str, &'static str)> {
    ICONS.into_iter().chain([(MARK, MARK_SVG)])
}

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        Ok(all()
            .find(|(name, _)| *name == path)
            .map(|(_, svg)| Cow::Borrowed(svg.as_bytes())))
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        Ok(all()
            .filter(|(name, _)| name.starts_with(path))
            .map(|(name, _)| name.into())
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_loads_as_svg() {
        for (name, _) in ICONS {
            let bytes = Assets.load(name).unwrap().unwrap();
            assert!(bytes.starts_with(b"<svg"), "{name}");
            assert!(Assets.list("icons/").unwrap().contains(&name.into()));
        }
        for path in ["icons/agents/claude.svg", "icons/corners-out.svg"] {
            let bytes = Assets.load(path).unwrap().unwrap();
            assert!(bytes.starts_with(b"<svg"), "{path}");
        }
        let mark = Assets.load("brand/sh1ft-mark.svg").unwrap().unwrap();
        assert!(mark.starts_with(b"<svg"));
        assert_eq!(Assets.list("brand/").unwrap(), [SharedString::from(MARK)]);
        assert!(!Assets.list("icons/").unwrap().contains(&MARK.into()));
        assert!(Assets.load("icons/missing.svg").unwrap().is_none());
    }
}
