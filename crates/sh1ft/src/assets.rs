//! The app's own icons, built into the binary.

use std::borrow::Cow;

use gpui::{AssetSource, Result, SharedString};

/// The icons the app draws: Lucide 1.89.0 (ISC, `assets/icons/LICENSE`).
macro_rules! icons {
    ($($name:literal),* $(,)?) => {
        [$((
            concat!("icons/", $name, ".svg"),
            include_str!(concat!("../assets/icons/", $name, ".svg")),
        )),*]
    };
}

const ICONS: [(&str, &str); 8] = icons![
    "chevron-down",
    "chevron-right",
    "coffee",
    "copy",
    "grip-vertical",
    "minus",
    "square",
    "x",
];

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        Ok(ICONS
            .iter()
            .find(|(name, _)| *name == path)
            .map(|(_, svg)| Cow::Borrowed(svg.as_bytes())))
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        Ok(ICONS
            .iter()
            .filter(|(name, _)| name.starts_with(path))
            .map(|(name, _)| (*name).into())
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
        assert!(Assets.load("icons/missing.svg").unwrap().is_none());
    }
}
