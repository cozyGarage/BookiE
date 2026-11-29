/// The colour tags a connection may carry. The set is closed on
/// purpose: a free-form colour string would be untrusted text reaching
/// a CSS class name, and a palette keeps every connection list legible
/// against both the light and the dark stylesheet.
pub const CONNECTION_COLORS: &[&str] = &["blue", "teal", "green", "yellow", "orange", "red", "purple", "brown"];

/// Accept a colour tag from a file, a bundle or the picker. Returns
/// `None` for anything outside the palette, so an unknown value reads
/// as "no colour" rather than failing the whole load.
pub fn connection_color(name: &str) -> Option<&'static str> {
    let trimmed = name.trim().to_ascii_lowercase();
    CONNECTION_COLORS.iter().copied().find(|known| *known == trimmed)
}

const CONNECTION_COLOR_RGB: &[(&str, u32)] = &[
    ("blue", 0x3584e4),
    ("teal", 0x2190a4),
    ("green", 0x3a944a),
    ("yellow", 0xc88800),
    ("orange", 0xed5b00),
    ("red", 0xe62d42),
    ("purple", 0x9141ac),
    ("brown", 0x986a44),
];

pub fn connection_color_rgb(name: &str) -> Option<u32> {
    let known = connection_color(name)?;
    CONNECTION_COLOR_RGB
        .iter()
        .find(|(color, _)| *color == known)
        .map(|(_, rgb)| *rgb)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_palette_has_no_duplicates() {
        let mut sorted = CONNECTION_COLORS.to_vec();
        sorted.sort_unstable();
        let mut deduped = sorted.clone();
        deduped.dedup();
        assert_eq!(sorted, deduped);
    }

    #[test]
    fn palette_names_are_lowercase_ascii() {
        for name in CONNECTION_COLORS {
            assert!(
                name.chars().all(|c| c.is_ascii_lowercase()),
                "{name} is not lowercase ascii"
            );
        }
    }

    #[test]
    fn a_palette_name_survives_case_and_padding() {
        assert_eq!(connection_color("  Blue "), Some("blue"));
        assert_eq!(connection_color("RED"), Some("red"));
    }

    #[test]
    fn a_colour_outside_the_palette_is_rejected() {
        assert_eq!(connection_color("#ff0000"), None);
        assert_eq!(connection_color("rebeccapurple"), None);
        assert_eq!(connection_color(""), None);
        assert_eq!(connection_color("blue; background: url(x)"), None);
    }
}
