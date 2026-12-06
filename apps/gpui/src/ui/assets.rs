use std::borrow::Cow;

use gpui::{AssetSource, Result, SharedString, prelude::*};

macro_rules! icons {
    ($($name:literal),* $(,)?) => {
        const ICONS: &[(&str, &[u8])] = &[
            $((concat!("icons/", $name, ".svg"), include_bytes!(concat!("../../assets/icons/", $name, ".svg")))),*
        ];
    };
}

icons!(
    "check",
    "copy",
    "key-round",
    "info",
    "chevron-left",
    "chevron-up",
    "ellipsis",
    "arrow-left-right",
    "chevron-down",
    "chevron-right",
    "chevrons-right",
    "circle",
    "crosshair",
    "sliders-horizontal",
    "chevrons-down-up",
    "settings",
    "arrow-down-up",
    "folder-plus",
    "refresh-cw",
    "chevrons-left",
    "clock",
    "command",
    "database",
    "file-plus",
    "download",
    "folder",
    "house",
    "moon",
    "package",
    "palette",
    "panel-left",
    "pin",
    "play",
    "plus",
    "puzzle",
    "search",
    "sun",
    "table",
    "type",
    "x",
    "trash-2",
    "minus",
    "square",
    "square-check",
    "shield",
    "bell",
    "funnel",
    "columns-3",
    "eye",
    "git-compare",
    "layout-grid",
    "pencil",
    "plug",
    "wrench",
    "regex",
    "terminal",
    "list-filter",
    "activity",
    "bookmark",
    "archive-restore",
);

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        match ICONS.iter().find(|(name, _)| *name == path) {
            Some((_, bytes)) => Ok(Some(Cow::Borrowed(*bytes))),
            None => gpui_kit::assets::Assets.load(path),
        }
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut names: Vec<SharedString> = ICONS
            .iter()
            .filter(|(name, _)| name.starts_with(path))
            .map(|(name, _)| SharedString::from(*name))
            .collect();
        for name in gpui_kit::assets::Assets.list(path)? {
            if !names.contains(&name) {
                names.push(name);
            }
        }
        Ok(names)
    }
}

pub fn icon_path(name: &str) -> SharedString {
    let path = SharedString::from(format!("icons/{name}.svg"));
    debug_assert!(
        matches!(Assets.load(&path), Ok(Some(_))),
        "icon {name:?} is not bundled"
    );
    path
}

pub fn icon(name: &'static str, color: u32) -> gpui::Svg {
    gpui::svg()
        .path(icon_path(name))
        .size(gpui::px(bookie_gpui::theme::size::ICON))
        .flex_none()
        .text_color(gpui::rgb(color))
}

#[cfg(test)]
mod tests {
    use gpui::AssetSource;

    use super::{Assets, ICONS};

    #[test]
    fn our_icons_win_and_component_icons_fall_back_to_the_kit_bundle() {
        for (path, bytes) in ICONS {
            assert_eq!(Assets.load(path).unwrap().as_deref(), Some(*bytes), "{path}");
        }
        for name in [
            "close",
            "loader",
            "loader-circle",
            "eye-off",
            "circle-x",
            "chevrons-up-down",
            "sort-ascending",
            "sort-descending",
            "window-close",
        ] {
            let path = format!("icons/{name}.svg");
            assert!(matches!(Assets.load(&path), Ok(Some(_))), "{path} draws blank");
        }
    }
}
