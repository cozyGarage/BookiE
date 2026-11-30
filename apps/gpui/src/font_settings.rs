use std::path::{Path, PathBuf};

pub const MIN_SIZE: f32 = 6.0;
pub const MAX_SIZE: f32 = 100.0;
const DEFAULT_SIZE: f32 = 14.0;

#[derive(Debug, Clone, PartialEq)]
pub struct FontSettings {
    pub ui_family: String,
    pub ui_size: f32,
    pub editor_family: String,
    pub editor_size: f32,
    pub theme: String,
    pub approval_attention: bool,
    pub foreign_key_labels: bool,
}

impl Default for FontSettings {
    fn default() -> Self {
        Self {
            ui_family: String::new(),
            ui_size: DEFAULT_SIZE,
            editor_family: String::new(),
            editor_size: DEFAULT_SIZE,
            theme: String::new(),
            approval_attention: true,
            foreign_key_labels: false,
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

fn flag(value: Option<&serde_json::Value>, default: bool) -> bool {
    value.and_then(serde_json::Value::as_bool).unwrap_or(default)
}

pub fn parse(text: &str) -> FontSettings {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(text) else {
        return FontSettings::default();
    };
    FontSettings {
        ui_family: family(value.get("ui_font_family")),
        ui_size: size(value.get("ui_font_size")),
        editor_family: family(value.get("buffer_font_family")),
        editor_size: size(value.get("buffer_font_size")),
        theme: family(value.get("theme")),
        approval_attention: flag(value.get("approval_attention"), true),
        foreign_key_labels: flag(value.get("foreign_key_labels"), false),
    }
}

pub fn to_json(settings: &FontSettings) -> String {
    serde_json::json!({
        "ui_font_family": settings.ui_family,
        "ui_font_size": settings.ui_size,
        "buffer_font_family": settings.editor_family,
        "buffer_font_size": settings.editor_size,
        "theme": settings.theme,
        "approval_attention": settings.approval_attention,
        "foreign_key_labels": settings.foreign_key_labels,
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
    let Some(path) = path() else {
        return Ok(());
    };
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
    fn settings_survive_a_round_trip() {
        let settings = FontSettings {
            ui_family: "Fira Sans".into(),
            ui_size: 15.0,
            editor_family: "Fira Code".into(),
            editor_size: 13.5,
            theme: "Nord".into(),
            approval_attention: false,
            foreign_key_labels: true,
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
}
