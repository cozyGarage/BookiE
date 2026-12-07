pub mod size {
    pub const HAIRLINE: f32 = 1.0;
    pub const OPTICAL: f32 = 2.0;
    pub const XS: f32 = 4.0;
    pub const SM: f32 = 8.0;
    pub const MD: f32 = 12.0;
    pub const LG: f32 = 16.0;
    pub const XL: f32 = 24.0;
    pub const COMPACT_CONTROL: f32 = 24.0;
    pub const SMALL_CONTROL: f32 = 28.0;
    pub const SEGMENT: f32 = 20.0;
    pub const BADGE: f32 = 20.0;
    pub const BUTTON_MIN_WIDTH: f32 = 80.0;
    pub const BUTTON_MAX_WIDTH: f32 = 240.0;
    pub const GRID_HEADER: f32 = 28.0;
    pub const GRID_ROW: f32 = 24.0;
    pub const GRID_TEXT: f32 = 13.0;
    pub const FORM_CONTROL: f32 = 32.0;
    pub const CONTROL_RADIUS: f32 = 4.0;
    pub const SURFACE_RADIUS: f32 = 6.0;
    pub const TEXT_SMALL: f32 = 12.0;
    pub const SAVE_PREVIEW_MAX_HEIGHT: f32 = 160.0;
    pub const SAVE_PREVIEW_LINE_HEIGHT: f32 = 16.0;
    pub const STRUCTURE_PANEL_MAX_HEIGHT: f32 = 280.0;
    pub const DETAIL_SIDEBAR_WIDTH: f32 = 380.0;
    pub const STATUS_COMPACT_WIDTH: f32 = 1000.0;
    pub const COMPACT_QUERY_WIDTH: f32 = 1_050.0;
    pub const QUERY_RUN_AREA_WIDTH: f32 = 240.0;
    pub const QUERY_RUN_AREA_COMPACT_WIDTH: f32 = 166.0;
    pub const WRAP_LINES: usize = 3;
    pub const WRAPPED_ROW_HEIGHT: f32 = 62.0;
    pub const STATUS_CONNECTION_WIDTH: f32 = 360.0;
    pub const STATUS_SQL_PREVIEW_WIDTH: f32 = 320.0;
    pub const DETAIL_SIDEBAR_MIN_WIDTH: f32 = 240.0;
    pub const CONNECTION_SIDEBAR_MIN_WIDTH: f32 = 260.0;
    pub const CONNECTION_SIDEBAR_MAX_WIDTH: f32 = 480.0;
    pub const GRID_PREFERRED_MIN_WIDTH: f32 = 320.0;
    pub const CHART_COLUMN_WIDTH: f32 = 180.0;
    pub const GUTTER_MARKER_WIDTH: f32 = 3.0;
    pub const SQL_STATEMENT_MARKER_WIDTH: f32 = LG;
    pub const SQL_STATEMENT_MARKER_GLYPH: f32 = TEXT_SMALL;
    pub const SQL_STATEMENT_MARKER_TOP_INSET: f32 = 9.0; // editor top padding (8) + border (1)
    pub const FULL_VALUE_EDITOR_WIDTH: f32 = 760.0;
    pub const APPROVAL_DIALOG_WIDTH: f32 = 560.0;
    pub const SHORTCUT_HINT_WIDTH: f32 = 360.0;
    pub const TOOLBAR_LABELS_MIN_WIDTH: f32 = 900.0;
    pub const SHORTCUT_CHORD_WIDTH: f32 = 120.0;
    pub const FIND_MIN_WIDTH: f32 = 72.0;
    pub const SHORTCUT_KEYCAP_WIDTH: f32 = 128.0;
    pub const TREE_INDENT: f32 = 14.0;
    pub const FULL_VALUE_EDITOR_HEIGHT: f32 = 560.0;
    pub const TEXT: f32 = 13.0;
    pub const TREE_ROW: f32 = 26.0;
    pub const LIST_ROW: f32 = 36.0;
    pub const EDITOR_LINE: f32 = 20.0;
    pub const ICON: f32 = 14.0;
    pub const CHEVRON: f32 = ICON;
    pub const SPLITTER: f32 = 5.0;
    pub const MENU_WIDTH: f32 = 220.0;
    pub const SIDE_PANEL_WIDTH: f32 = 300.0;
    pub const FIND_WIDTH: f32 = 160.0;
    pub const IMAGE_PREVIEW_MAX_HEIGHT: f32 = 240.0;
    pub const FILTER_WIDTH: f32 = 420.0;
    pub const PALETTE_WIDTH: f32 = 520.0;
    pub const PALETTE_TOP: f32 = 90.0;
    pub const HOME_WIDTH: f32 = 980.0;
    pub const SETTINGS_SIDEBAR_WIDTH: f32 = 160.0;
    pub const HOME_TOP: f32 = 96.0;
    pub const NOTIFICATIONS_WIDTH: f32 = 380.0;
    pub const NOTIFICATIONS_MAX_HEIGHT: f32 = 420.0;
    pub const CONNECTION_DIALOG_WIDTH: f32 = 1_470.0;
    pub const CONNECTION_COLUMN_WIDTH: f32 = 490.0;
    pub const FORM_LABEL_WIDTH: f32 = 150.0;
    pub const CONFIRM_INPUT_WIDTH: f32 = 160.0;
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Theme {
    pub dark: bool,
    pub radius: f32,
    pub background: u32,
    pub foreground: u32,
    pub muted: u32,
    pub muted_foreground: u32,
    pub chrome: u32,
    pub sidebar: u32,
    pub popover: u32,
    pub border: u32,
    pub focus_ring: u32,
    pub accent: u32,
    pub stripe: u32,
    pub active_row: u32,
    pub info: u32,
    pub success: u32,
    pub warning: u32,
    pub destructive: u32,
    pub edited: u32,
}

impl Default for Theme {
    fn default() -> Self {
        Self::light()
    }
}

impl Theme {
    pub fn light() -> Self {
        Theme {
            dark: false,
            radius: size::CONTROL_RADIUS,
            background: 0xffffff,
            foreground: 0x1a1d23,
            muted: 0xf1f3f6,
            muted_foreground: 0x5f6673,
            chrome: 0xf6f7f9,
            sidebar: 0xf8f9fb,
            popover: 0xffffff,
            border: 0xe2e5ea,
            focus_ring: 0x2563eb,
            accent: 0xeceff3,
            stripe: 0xf8f9fb,
            active_row: 0xdbe7fd,
            info: 0x2563eb,
            success: 0x15803d,
            warning: 0xb45309,
            destructive: 0xb91c1c,
            edited: 0xfef3c7,
        }
    }

    pub fn dark() -> Self {
        Theme {
            dark: true,
            radius: size::CONTROL_RADIUS,
            background: 0x15171c,
            foreground: 0xe1e5eb,
            muted: 0x232730,
            muted_foreground: 0x969eab,
            chrome: 0x1b1e24,
            sidebar: 0x13151a,
            popover: 0x1f232a,
            border: 0x2c313b,
            focus_ring: 0x4c8dff,
            accent: 0x262b34,
            stripe: 0x191c21,
            active_row: 0x203352,
            info: 0x60a5fa,
            success: 0x4ade80,
            warning: 0xfbbf24,
            destructive: 0xf3625f,
            edited: 0x4a3b12,
        }
    }

    pub fn named(name: Option<&str>) -> Self {
        match name {
            Some("dark" | "dbx-dark") => Self::dark(),
            _ => Self::light(),
        }
    }

    pub fn toggled(self) -> Self {
        if self.dark { Self::light() } else { Self::dark() }
    }

    pub fn label(self) -> &'static str {
        if self.dark { "Dark" } else { "Light" }
    }
}

pub fn luminance(colour: u32) -> f64 {
    let channel = |shift: u32| {
        let value = f64::from((colour >> shift) & 0xff) / 255.0;
        if value <= 0.039_28 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
}

pub fn contrast(a: u32, b: u32) -> f64 {
    let (x, y) = (luminance(a), luminance(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

pub fn readable(colour: u32, toward: u32, surfaces: &[u32], minimum: f64) -> u32 {
    (0..=20)
        .map(|step| mix(colour, toward, f64::from(step) / 20.0))
        .find(|candidate| surfaces.iter().all(|surface| contrast(*candidate, *surface) >= minimum))
        .unwrap_or(toward)
}

pub fn mix(base: u32, other: u32, amount: f64) -> u32 {
    let amount = amount.clamp(0.0, 1.0);
    let blend = |shift: u32| {
        let a = f64::from((base >> shift) & 0xff);
        let b = f64::from((other >> shift) & 0xff);
        ((a + (b - a) * amount).round() as u32) << shift
    };
    blend(16) | blend(8) | blend(0)
}

impl Theme {
    pub fn with_readable_text(mut self) -> Self {
        let surfaces = [self.background, self.chrome, self.sidebar, self.popover, self.muted];
        self.muted_foreground = readable(self.muted_foreground, self.foreground, &surfaces, 4.5);
        self.destructive = readable(self.destructive, self.foreground, &surfaces, 4.5);
        self.info = readable(self.info, self.foreground, &surfaces, 4.5);
        self.warning = readable(self.warning, self.foreground, &surfaces, 3.0);
        self.success = readable(self.success, self.foreground, &surfaces, 3.0);
        self.focus_ring = readable(self.focus_ring, self.foreground, &surfaces, 3.0);
        self.active_row = readable(self.active_row, self.background, &[self.foreground], 4.5);
        self.stripe = readable(self.stripe, self.background, &[self.foreground], 4.5);
        self.edited = readable(self.edited, self.background, &[self.foreground], 4.5);
        self
    }
}

pub fn contrast_failures(themes: &[Theme]) -> Vec<String> {
    let mut failures = Vec::new();
    for theme in themes.iter().copied() {
        let surfaces = [
            ("background", theme.background),
            ("chrome", theme.chrome),
            ("sidebar", theme.sidebar),
            ("popover", theme.popover),
            ("muted", theme.muted),
        ];
        let roles = [
            ("foreground", theme.foreground, 4.5),
            ("muted_foreground", theme.muted_foreground, 4.5),
            ("destructive", theme.destructive, 4.5),
            ("info", theme.info, 4.5),
            ("warning", theme.warning, 3.0),
            ("success", theme.success, 3.0),
            ("focus_ring", theme.focus_ring, 3.0),
        ];
        for (surface, background) in surfaces {
            for (role, colour, minimum) in roles {
                let ratio = contrast(colour, background);
                if ratio < minimum {
                    failures.push(format!("{} {role} on {surface}: {ratio:.2} < {minimum}", theme.label()));
                }
            }
        }
        for (fill, colour) in [
            ("active_row", theme.active_row),
            ("edited", theme.edited),
            ("stripe", theme.stripe),
        ] {
            let ratio = contrast(theme.foreground, colour);
            if ratio < 4.5 {
                failures.push(format!("{} foreground on {fill}: {ratio:.2} < 4.5", theme.label()));
            }
        }
    }
    failures
}

pub trait Tokens: gpui::Styled + Sized {
    fn caption(self) -> Self {
        self.text_size(gpui::px(size::TEXT_SMALL))
    }

    fn muted_text(self, theme: Theme) -> Self {
        self.text_color(gpui::rgb(theme.muted_foreground))
    }

    fn hairline(self, theme: Theme) -> Self {
        self.border_color(gpui::rgb(theme.border))
    }
}

impl<T: gpui::Styled> Tokens for T {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_and_indicators_reach_their_contrast_on_every_surface_in_both_themes() {
        let failures = contrast_failures(&[Theme::light(), Theme::dark()]);
        assert!(failures.is_empty(), "{failures:#?}");
    }

    #[test]
    fn light_is_the_default_and_uses_the_design_tokens() {
        let theme = Theme::named(None);
        assert_eq!(theme, Theme::light());
        assert_eq!(
            (theme.background, theme.foreground, theme.border),
            (0xffffff, 0x1a1d23, 0xe2e5ea)
        );
        assert_eq!(
            (theme.muted_foreground, theme.stripe, theme.active_row),
            (0x5f6673, 0xf8f9fb, 0xdbe7fd)
        );
        assert_eq!(theme.radius, size::CONTROL_RADIUS);
    }

    #[test]
    fn both_themes_define_the_semantic_colours_of_the_design() {
        for theme in [Theme::light(), Theme::dark()] {
            assert_ne!(theme.destructive, theme.success);
            assert_ne!(theme.focus_ring, theme.border);
            assert_ne!(theme.popover, 0);
        }
        assert_eq!(
            (Theme::light().destructive, Theme::dark().success),
            (0xb91c1c, 0x4ade80)
        );
    }

    #[test]
    fn a_name_picks_the_theme_and_an_unknown_name_falls_back_to_light() {
        assert_eq!(Theme::named(Some("dark")), Theme::dark());
        assert_eq!(Theme::named(Some("solarized")), Theme::light());
    }

    #[test]
    fn toggling_twice_returns_to_the_start() {
        assert_eq!(Theme::light().toggled(), Theme::dark());
        assert_eq!(Theme::light().toggled().toggled(), Theme::light());
        assert_eq!(Theme::dark().label(), "Dark");
    }
}
