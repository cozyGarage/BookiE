use bookie_storage::{CONNECTION_COLORS, connection_color};

pub fn connection_color_css_class(name: &str) -> Option<&'static str> {
    let known = connection_color(name)?;
    CONNECTION_COLOR_CLASSES
        .iter()
        .find(|(color, _)| *color == known)
        .map(|(_, class)| *class)
}

pub const CONNECTION_STRIP_CLASSES: &[&str] = &[
    "tp-strip-blue",
    "tp-strip-teal",
    "tp-strip-green",
    "tp-strip-yellow",
    "tp-strip-orange",
    "tp-strip-red",
    "tp-strip-purple",
    "tp-strip-brown",
];

pub fn connection_strip_class(name: &str) -> Option<&'static str> {
    let known = connection_color(name)?;
    let index = CONNECTION_COLORS.iter().position(|color| *color == known)?;
    CONNECTION_STRIP_CLASSES.get(index).copied()
}

const CONNECTION_COLOR_CLASSES: &[(&str, &str)] = &[
    ("blue", "tp-color-blue"),
    ("teal", "tp-color-teal"),
    ("green", "tp-color-green"),
    ("yellow", "tp-color-yellow"),
    ("orange", "tp-color-orange"),
    ("red", "tp-color-red"),
    ("purple", "tp-color-purple"),
    ("brown", "tp-color-brown"),
];

#[cfg(test)]
mod tests {
    use super::*;
    use bookie_storage::connection_color_rgb;

    #[test]
    fn every_palette_colour_has_the_rgb_the_gtk_stylesheet_paints() {
        let css = include_str!("../../../data/resources/style.css");
        for name in CONNECTION_COLORS {
            let rgb = connection_color_rgb(name).expect("an rgb for every palette colour");
            let rule = format!(".tp-color-{name} {{ background-color: #{rgb:06x}; }}");
            assert!(css.contains(&rule), "{rule}");
        }
        assert_eq!(connection_color_rgb("Teal "), Some(0x2190a4));
        assert_eq!(connection_color_rgb("#ff0000"), None);
    }

    #[test]
    fn every_palette_colour_has_a_strip_class() {
        assert_eq!(CONNECTION_COLORS.len(), CONNECTION_STRIP_CLASSES.len());
        for (color, class) in CONNECTION_COLORS.iter().zip(CONNECTION_STRIP_CLASSES) {
            assert_eq!(connection_strip_class(color), Some(*class));
            assert_eq!(*class, format!("tp-strip-{color}"));
        }
        assert_eq!(connection_strip_class("red; background: url(x)"), None);
    }

    #[test]
    fn a_css_class_is_only_built_for_a_palette_entry() {
        assert_eq!(connection_color_css_class("green"), Some("tp-color-green"));
        assert_eq!(connection_color_css_class("chartreuse"), None);
        assert_eq!(connection_color_css_class("blue; background: url(x)"), None);
    }

    #[test]
    fn every_palette_entry_has_a_css_class() {
        for name in CONNECTION_COLORS {
            assert_eq!(
                connection_color_css_class(name),
                Some(format!("tp-color-{name}").as_str())
            );
        }
        assert_eq!(CONNECTION_COLOR_CLASSES.len(), CONNECTION_COLORS.len());
    }
}
