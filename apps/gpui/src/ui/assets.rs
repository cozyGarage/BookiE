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

gpui_kit::assets::icon_assets!(
    KitAssets,
    [
        ALargeSmall,
        ArrowDown,
        ArrowLeft,
        ArrowRight,
        ArrowUp,
        Asterisk,
        Ban,
        Battery,
        BatteryCharging,
        BatteryFull,
        BatteryLow,
        BatteryMedium,
        BatteryWarning,
        Bell,
        BookOpen,
        Bot,
        Building2,
        Calendar,
        CaseSensitive,
        ChartPie,
        Check,
        ChevronDown,
        ChevronLeft,
        ChevronRight,
        ChevronUp,
        ChevronsUpDown,
        CircleAlert,
        CircleCheck,
        CircleUser,
        CircleX,
        Close,
        Copy,
        Cpu,
        Dash,
        Delete,
        Ellipsis,
        EllipsisVertical,
        ExternalLink,
        Eye,
        EyeOff,
        File,
        FileText,
        Folder,
        FolderClosed,
        FolderOpen,
        Frame,
        GalleryVerticalEnd,
        Github,
        Globe,
        HardDrive,
        Heart,
        HeartOff,
        Inbox,
        Info,
        Inspector,
        LayoutDashboard,
        Loader,
        LoaderCircle,
        Map,
        Maximize,
        MemoryStick,
        Menu,
        Mic,
        Minimize,
        Minus,
        Moon,
        Network,
        Palette,
        PanelBottom,
        PanelBottomOpen,
        PanelLeft,
        PanelLeftClose,
        PanelLeftOpen,
        PanelRight,
        PanelRightClose,
        PanelRightOpen,
        Pause,
        Play,
        Plus,
        Redo,
        Redo2,
        RefreshCw,
        Replace,
        ResizeCorner,
        RotateCw,
        Search,
        Settings,
        Settings2,
        SortAscending,
        SortDescending,
        Square,
        SquareTerminal,
        Star,
        StarFill,
        StarOff,
        Sun,
        ThumbsDown,
        ThumbsUp,
        TriangleAlert,
        Undo,
        Undo2,
        User,
        WindowClose,
        WindowMaximize,
        WindowMinimize,
        WindowRestore,
    ]
);

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        match ICONS.iter().find(|(name, _)| *name == path) {
            Some((_, bytes)) => Ok(Some(Cow::Borrowed(*bytes))),
            None => KitAssets.load(path),
        }
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut names: Vec<SharedString> = ICONS
            .iter()
            .filter(|(name, _)| name.starts_with(path))
            .map(|(name, _)| SharedString::from(*name))
            .collect();
        for name in KitAssets.list(path)? {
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
            let loaded = Assets
                .load(&path)
                .unwrap()
                .unwrap_or_else(|| panic!("{path} draws blank"));
            assert!(
                matches!(loaded, std::borrow::Cow::Borrowed(_)),
                "{path} must be statically embedded so prebuilt test bundles need no registry checkout"
            );
        }
        assert!(Assets.load("icons/nonexistent.svg").unwrap().is_none());
        let listed = Assets.list("icons/").unwrap();
        assert!(listed.iter().any(|name| name.as_ref() == "icons/archive-restore.svg"));
        assert!(listed.iter().any(|name| name.as_ref() == "icons/close.svg"));
    }
}
