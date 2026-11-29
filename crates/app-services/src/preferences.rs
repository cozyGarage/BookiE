use serde::{Deserialize, Serialize};

pub const DEFAULT_PAGE_SIZE: u64 = 1_000;
pub const MIN_PAGE_SIZE: u64 = 1;
pub const MAX_PAGE_SIZE: u64 = bookie_core::MAX_QUERY_CURSOR_PAGE_ROWS as u64;

pub fn bounded_page_size(page_size: u64) -> u64 {
    if page_size == 0 {
        DEFAULT_PAGE_SIZE
    } else {
        page_size.min(MAX_PAGE_SIZE)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NullDisplayPref {
    #[default]
    Standard,
    Symbol,
    Parenthesized,
}

impl NullDisplayPref {
    pub const ALL: [Self; 3] = [Self::Standard, Self::Symbol, Self::Parenthesized];

    pub fn key(self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::Symbol => "symbol",
            Self::Parenthesized => "parenthesized",
        }
    }

    pub fn from_key(key: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|style| style.key() == key)
            .unwrap_or_default()
    }

    pub fn index(self) -> u32 {
        Self::ALL.iter().position(|style| *style == self).unwrap_or(0) as u32
    }

    pub fn from_index(index: u32) -> Self {
        Self::ALL.get(index as usize).copied().unwrap_or_default()
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DateFormatPref {
    #[default]
    Iso,
    IsoDate,
    UsLong,
    UsShort,
    EuLong,
    EuShort,
}

impl DateFormatPref {
    pub const ALL: [Self; 6] = [
        Self::Iso,
        Self::IsoDate,
        Self::UsLong,
        Self::UsShort,
        Self::EuLong,
        Self::EuShort,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Self::Iso => "iso",
            Self::IsoDate => "iso-date",
            Self::UsLong => "us-long",
            Self::UsShort => "us-short",
            Self::EuLong => "eu-long",
            Self::EuShort => "eu-short",
        }
    }

    pub fn from_key(key: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|format| format.key() == key)
            .unwrap_or_default()
    }

    pub fn index(self) -> u32 {
        Self::ALL.iter().position(|format| *format == self).unwrap_or(0) as u32
    }

    pub fn from_index(index: u32) -> Self {
        Self::ALL.get(index as usize).copied().unwrap_or_default()
    }
}

#[cfg(test)]
mod page_size_tests {
    use super::{DEFAULT_PAGE_SIZE, MAX_PAGE_SIZE, MIN_PAGE_SIZE, bounded_page_size};

    #[test]
    fn page_size_bounds_preserve_custom_values_and_repair_invalid_ones() {
        assert_eq!(bounded_page_size(MIN_PAGE_SIZE), MIN_PAGE_SIZE);
        assert_eq!(bounded_page_size(2_347), 2_347);
        assert_eq!(bounded_page_size(MAX_PAGE_SIZE), MAX_PAGE_SIZE);
        assert_eq!(bounded_page_size(0), DEFAULT_PAGE_SIZE);
        assert_eq!(bounded_page_size(MAX_PAGE_SIZE + 1), MAX_PAGE_SIZE);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn null_display_rows_and_keys_agree_and_unknown_keys_fall_back() {
        for (position, style) in NullDisplayPref::ALL.into_iter().enumerate() {
            assert_eq!(style.index() as usize, position);
            assert_eq!(NullDisplayPref::from_index(position as u32), style);
            assert_eq!(NullDisplayPref::from_key(style.key()), style);
        }
        assert_eq!(NullDisplayPref::from_key("nonsense"), NullDisplayPref::Standard);
    }

    #[test]
    fn date_format_rows_and_keys_agree_and_unknown_keys_fall_back() {
        for (position, format) in DateFormatPref::ALL.into_iter().enumerate() {
            assert_eq!(format.index() as usize, position);
            assert_eq!(DateFormatPref::from_index(position as u32), format);
            assert_eq!(DateFormatPref::from_key(format.key()), format);
        }
        assert_eq!(DateFormatPref::from_key("nonsense"), DateFormatPref::Iso);
    }
}
