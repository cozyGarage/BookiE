use std::path::{Path, PathBuf};

use bookie_app_services::preferences::{DateFormatPref, NullDisplayPref};
use bookie_app_services::value_display::DisplayPrefs;

pub const MIN_SIZE: f32 = 6.0;
pub const MAX_SIZE: f32 = 100.0;
const DEFAULT_SIZE: f32 = 14.0;
pub const DEFAULT_RETENTION_DAYS: u32 = 30;
pub const MAX_RETENTION_DAYS: u32 = 3650;

#[derive(Debug, Clone, PartialEq)]
pub struct FontSettings {
    pub ui_family: String,
    pub ui_size: f32,
    pub ui_weight: Option<u16>,
    pub editor_family: String,
    pub editor_size: f32,
    pub editor_weight: Option<u16>,
    pub messages_family: String,
    pub messages_size: Option<f32>,
    pub messages_weight: Option<u16>,
    pub grid_family: String,
    pub grid_size: Option<f32>,
    pub grid_weight: Option<u16>,
    pub theme: String,
    pub approval_attention: bool,
    pub foreign_key_labels: bool,
    pub display: DisplayPrefs,
    pub page_size: u64,
    pub history_retention_days: u32,
}

impl Default for FontSettings {
    fn default() -> Self {
        Self {
            ui_family: String::new(),
            ui_size: DEFAULT_SIZE,
            ui_weight: None,
            editor_family: String::new(),
            editor_size: DEFAULT_SIZE,
            editor_weight: None,
            messages_family: String::new(),
            messages_size: None,
            messages_weight: None,
            grid_family: String::new(),
            grid_size: None,
            grid_weight: None,
            theme: String::new(),
            approval_attention: true,
            foreign_key_labels: false,
            display: DisplayPrefs::default(),
            page_size: crate::model::PAGE_ROWS,
            history_retention_days: DEFAULT_RETENTION_DAYS,
        }
    }
}

fn size(value: Option<&serde_json::Value>) -> f32 {
    value
        .and_then(serde_json::Value::as_f64)
        .map_or(DEFAULT_SIZE, |size| (size as f32).clamp(MIN_SIZE, MAX_SIZE))
}

fn family(value: Option<&serde_json::Value>) -> String {
    value
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string()
}

fn page_size(value: Option<&serde_json::Value>) -> u64 {
    value
        .and_then(serde_json::Value::as_u64)
        .filter(|rows| crate::model::PAGE_SIZES.contains(rows))
        .unwrap_or(crate::model::PAGE_ROWS)
}

fn retention_days(value: Option<&serde_json::Value>) -> u32 {
    value
        .and_then(serde_json::Value::as_u64)
        .map_or(DEFAULT_RETENTION_DAYS, |days| {
            u32::try_from(days)
                .unwrap_or(MAX_RETENTION_DAYS)
                .min(MAX_RETENTION_DAYS)
        })
}

fn flag(value: Option<&serde_json::Value>, default: bool) -> bool {
    value.and_then(serde_json::Value::as_bool).unwrap_or(default)
}

fn optional_size(value: Option<&serde_json::Value>) -> Option<f32> {
    value
        .and_then(serde_json::Value::as_f64)
        .filter(|size| *size > 0.0)
        .map(clamp_size)
}

fn optional_weight(value: Option<&serde_json::Value>) -> Option<u16> {
    value
        .and_then(serde_json::Value::as_u64)
        .and_then(|weight| u16::try_from(weight).ok())
        .filter(|weight| matches!(weight, 400 | 500 | 600 | 700))
}

pub fn parse(text: &str) -> FontSettings {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(text) else {
        return FontSettings::default();
    };
    FontSettings {
        ui_family: family(value.get("ui_font_family")),
        ui_size: size(value.get("ui_font_size")),
        ui_weight: optional_weight(value.get("ui_font_weight")),
        editor_family: family(value.get("buffer_font_family")),
        editor_size: size(value.get("buffer_font_size")),
        editor_weight: optional_weight(value.get("buffer_font_weight")),
        messages_family: family(value.get("messages_font_family")),
        messages_size: optional_size(value.get("messages_font_size")),
        messages_weight: optional_weight(value.get("messages_font_weight")),
        grid_family: family(value.get("grid_font_family")),
        grid_size: optional_size(value.get("grid_font_size")),
        grid_weight: optional_weight(value.get("grid_font_weight")),
        theme: family(value.get("theme")),
        approval_attention: flag(value.get("approval_attention"), true),
        foreign_key_labels: flag(value.get("foreign_key_labels"), false),
        display: DisplayPrefs {
            null: NullDisplayPref::from_key(family(value.get("null_display")).as_str()),
            date: DateFormatPref::from_key(family(value.get("date_format")).as_str()),
        },
        page_size: page_size(value.get("page_size")),
        history_retention_days: retention_days(value.get("history_retention_days")),
    }
}

pub fn to_json(settings: &FontSettings) -> String {
    serde_json::json!({
        "ui_font_family": settings.ui_family,
        "ui_font_size": settings.ui_size,
        "ui_font_weight": settings.ui_weight,
        "buffer_font_family": settings.editor_family,
        "buffer_font_size": settings.editor_size,
        "buffer_font_weight": settings.editor_weight,
        "messages_font_family": settings.messages_family,
        "messages_font_size": settings.messages_size,
        "messages_font_weight": settings.messages_weight,
        "grid_font_family": settings.grid_family,
        "grid_font_size": settings.grid_size,
        "grid_font_weight": settings.grid_weight,
        "theme": settings.theme,
        "approval_attention": settings.approval_attention,
        "foreign_key_labels": settings.foreign_key_labels,
        "null_display": settings.display.null.key(),
        "date_format": settings.display.date.key(),
        "page_size": settings.page_size,
        "history_retention_days": settings.history_retention_days,
    })
    .to_string()
}

pub fn path() -> Option<PathBuf> {
    bookie_app_services::gpui_config_path("settings.json").ok()
}

pub fn load() -> FontSettings {
    let Some(path) = path() else {
        return FontSettings::default();
    };
    let legacy = bookie_app_services::config_io::xdg_config_path("preferences.json");
    load_from(&path, legacy.as_deref())
}

fn load_from(path: &Path, legacy: Option<&Path>) -> FontSettings {
    match std::fs::read_to_string(path) {
        Ok(text) => parse(&text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => legacy
            .and_then(|path| std::fs::read_to_string(path).ok())
            .map_or_else(FontSettings::default, |text| parse_legacy_fonts(&text)),
        Err(_) => FontSettings::default(),
    }
}

fn parse_legacy_fonts(text: &str) -> FontSettings {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(text) else {
        return FontSettings::default();
    };
    let points_to_pixels = |value: Option<&serde_json::Value>| {
        value
            .and_then(serde_json::Value::as_f64)
            .filter(|points| *points > 0.0)
            .map_or(DEFAULT_SIZE, |points| clamp_size(points * (96.0 / 72.0)))
    };
    let ui = value.get("ui_typography");
    FontSettings {
        ui_family: family(ui.and_then(|value| value.get("font_family"))),
        ui_size: points_to_pixels(ui.and_then(|value| value.get("font_size"))),
        editor_family: family(value.get("editor_font_family")),
        editor_size: points_to_pixels(value.get("editor_font_size")),
        ..FontSettings::default()
    }
}

pub fn save(settings: &FontSettings) -> std::io::Result<()> {
    let path = bookie_app_services::gpui_config_path("settings.json").map_err(std::io::Error::other)?;
    save_to(&path, settings)
}

fn save_to(path: &Path, settings: &FontSettings) -> std::io::Result<()> {
    bookie_app_services::config_io::atomic_write_bytes(path, to_json(settings).as_bytes())
}

pub fn zoom_step(size: f32, delta: i32) -> f32 {
    (size + delta as f32).clamp(MIN_SIZE, MAX_SIZE)
}

pub const DEFAULT_ZOOM_SIZE: f32 = DEFAULT_SIZE;

pub fn clamp_size(size: f64) -> f32 {
    (size as f32).clamp(MIN_SIZE, MAX_SIZE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saving_requires_a_configuration_directory() {
        const CHILD: &str = "BOOKIE_TEST_MISSING_FONT_CONFIG";
        if std::env::var_os(CHILD).is_some() {
            assert!(save(&FontSettings::default()).is_err());
            return;
        }
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "font_settings::tests::saving_requires_a_configuration_directory",
            ])
            .env(CHILD, "1")
            .env("BOOKIE_SECRET_DBUS_ACTIVE", "1")
            .env_remove("HOME")
            .env_remove("XDG_CONFIG_HOME")
            .output()
            .unwrap();
        let log = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success() && log.contains("1 passed"), "{log}");
    }

    #[cfg(unix)]
    #[test]
    fn saving_does_not_replace_a_symlink_target() {
        let directory = tempfile::tempdir().unwrap();
        let original = directory.path().join("original.json");
        let link = directory.path().join("settings.json");
        std::fs::write(&original, b"original").unwrap();
        std::os::unix::fs::symlink(&original, &link).unwrap();
        assert!(save_to(&link, &FontSettings::default()).is_err());
        assert_eq!(std::fs::read(&original).unwrap(), b"original");
    }

    #[test]
    fn test_runs_keep_gpui_settings_out_of_the_users_config() {
        let isolated = bookie_app_services::isolated_test_state_dir().expect("tests run with isolated state");
        for name in ["settings.json", "window.json"] {
            let path = bookie_app_services::gpui_config_path(name).expect("gpui config path");
            assert!(
                path.starts_with(isolated),
                "{} is outside {}",
                path.display(),
                isolated.display()
            );
        }
    }

    #[test]
    fn a_missing_or_broken_file_gives_the_defaults() {
        assert_eq!(parse(""), FontSettings::default());
        assert_eq!(parse("{not json"), FontSettings::default());
    }

    #[test]
    fn initial_settings_read_legacy_fonts_without_writing_to_either_frontend() {
        let dir = tempfile::tempdir().unwrap();
        let gpui = dir.path().join("gpui.json");
        let legacy = dir.path().join("legacy.json");
        let saved = r#"{"ui_typography":{"font_family":"Inter","font_size":12},"editor_font_family":"Iosevka","editor_font_size":0}"#;
        std::fs::write(&legacy, saved).unwrap();
        let inherited = load_from(&gpui, Some(&legacy));
        assert_eq!(inherited.ui_family, "Inter");
        assert_eq!(inherited.ui_size, 16.0);
        assert_eq!(inherited.editor_family, "Iosevka");
        assert_eq!(inherited.editor_size, DEFAULT_SIZE);
        assert!(!gpui.exists());
        assert_eq!(std::fs::read_to_string(&legacy).unwrap(), saved);

        std::fs::write(&gpui, r#"{"ui_font_family":"Noto Sans"}"#).unwrap();
        assert_eq!(load_from(&gpui, Some(&legacy)).ui_family, "Noto Sans");
        std::fs::write(&gpui, "broken settings").unwrap();
        assert_eq!(load_from(&gpui, Some(&legacy)), FontSettings::default());
    }

    #[test]
    fn sizes_are_clamped_to_the_zed_range() {
        let settings = parse(r#"{"ui_font_size": 2, "buffer_font_size": 400}"#);
        assert_eq!(settings.ui_size, MIN_SIZE);
        assert_eq!(settings.editor_size, MAX_SIZE);
    }

    #[test]
    fn zoom_moves_one_point_and_stops_at_the_limits() {
        assert_eq!(zoom_step(14.0, 1), 15.0);
        assert_eq!(zoom_step(14.0, -1), 13.0);
        assert_eq!(zoom_step(MIN_SIZE, -1), MIN_SIZE);
        assert_eq!(zoom_step(MAX_SIZE, 1), MAX_SIZE);
    }

    #[test]
    fn a_typed_size_is_clamped_before_it_is_stored() {
        assert_eq!(clamp_size(0.0), MIN_SIZE);
        assert_eq!(clamp_size(1000.0), MAX_SIZE);
        assert_eq!(clamp_size(15.0), 15.0);
    }

    #[test]
    fn messages_size_inherits_for_old_settings_and_clamps_overrides() {
        assert_eq!(parse(r#"{"ui_font_size":20}"#).messages_size, None);
        assert_eq!(parse(r#"{"messages_font_size":0}"#).messages_size, None);
        assert_eq!(parse(r#"{"messages_font_size":1}"#).messages_size, Some(MIN_SIZE));
        assert_eq!(parse(r#"{"messages_font_size":400}"#).messages_size, Some(MAX_SIZE));
    }

    #[test]
    fn settings_survive_a_round_trip() {
        let settings = FontSettings {
            ui_family: "Fira Sans".into(),
            ui_size: 15.0,
            editor_family: "Fira Code".into(),
            editor_size: 13.5,
            messages_family: "Noto Sans".into(),
            messages_size: Some(19.0),
            messages_weight: Some(600),
            grid_family: "Monospace".into(),
            grid_size: Some(21.0),
            grid_weight: Some(500),
            ui_weight: Some(500),
            editor_weight: Some(700),
            theme: "Nord".into(),
            approval_attention: false,
            foreign_key_labels: true,
            display: DisplayPrefs {
                null: NullDisplayPref::Parenthesized,
                date: DateFormatPref::EuLong,
            },
            page_size: 500,
            history_retention_days: 0,
        };
        assert_eq!(parse(&to_json(&settings)), settings);
    }

    #[test]
    fn approval_attention_defaults_on_and_survives_an_old_file() {
        assert!(FontSettings::default().approval_attention);
        assert!(parse(r#"{"ui_font_size":14}"#).approval_attention);
        assert!(!parse(r#"{"approval_attention":false}"#).approval_attention);
    }

    #[test]
    fn foreign_key_labels_default_off_for_existing_settings() {
        assert!(!FontSettings::default().foreign_key_labels);
        assert!(!parse(r#"{"ui_font_size":14}"#).foreign_key_labels);
        assert!(parse(r#"{"foreign_key_labels":true}"#).foreign_key_labels);
    }

    #[test]
    fn data_preferences_default_for_an_old_file_and_bad_values_fall_back() {
        let old = parse(r#"{"ui_font_size":14}"#);
        assert_eq!(old.display, DisplayPrefs::default());
        assert_eq!(old.page_size, crate::model::PAGE_ROWS);
        assert_eq!(old.history_retention_days, DEFAULT_RETENTION_DAYS);

        let bad =
            parse(r#"{"null_display":"nonsense","date_format":"x","page_size":123,"history_retention_days":99999}"#);
        assert_eq!(bad.display, DisplayPrefs::default());
        assert_eq!(
            bad.page_size,
            crate::model::PAGE_ROWS,
            "only the offered sizes are accepted"
        );
        assert_eq!(bad.history_retention_days, MAX_RETENTION_DAYS);

        let chosen =
            parse(r#"{"null_display":"symbol","date_format":"us-short","page_size":20000,"history_retention_days":0}"#);
        assert_eq!(chosen.display.null, NullDisplayPref::Symbol);
        assert_eq!(chosen.display.date, DateFormatPref::UsShort);
        assert_eq!((chosen.page_size, chosen.history_retention_days), (20_000, 0));
    }
}
