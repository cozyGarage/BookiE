use bookie_app_services::preferences::{DateFormatPref, NullDisplayPref};
use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};

use crate::model::Cell;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DisplayPrefs {
    pub null: NullDisplayPref,
    pub date: DateFormatPref,
}

pub fn null_text(pref: NullDisplayPref) -> &'static str {
    match pref {
        NullDisplayPref::Standard => "NULL",
        NullDisplayPref::Symbol => "\u{2205}",
        NullDisplayPref::Parenthesized => "(NULL)",
    }
}

fn date_part(date: NaiveDate, pref: DateFormatPref) -> String {
    match pref {
        DateFormatPref::Iso | DateFormatPref::IsoDate => date.format("%Y-%m-%d").to_string(),
        DateFormatPref::UsLong | DateFormatPref::UsShort => date.format("%m/%d/%Y").to_string(),
        DateFormatPref::EuLong | DateFormatPref::EuShort => date.format("%d/%m/%Y").to_string(),
    }
}

fn naive_text(value: NaiveDateTime, pref: DateFormatPref) -> String {
    let date = date_part(value.date(), pref);
    match pref {
        DateFormatPref::IsoDate | DateFormatPref::UsShort | DateFormatPref::EuShort => date,
        DateFormatPref::Iso => value.to_string(),
        DateFormatPref::UsLong => format!("{date} {}", value.format("%I:%M:%S%.f %p")),
        DateFormatPref::EuLong => format!("{date} {}", value.format("%H:%M:%S%.f")),
    }
}

pub fn date_text(cell: &Cell, pref: DateFormatPref) -> Option<String> {
    if pref == DateFormatPref::Iso {
        return None;
    }
    match cell {
        Cell::Date(date) => Some(date_part(*date, pref)),
        Cell::DateTime(value) => Some(naive_text(*value, pref)),
        Cell::TimestampTz(value) => Some(zoned_text(*value, pref)),
        _ => None,
    }
}

fn zoned_text(value: DateTime<Utc>, pref: DateFormatPref) -> String {
    let text = naive_text(value.naive_utc(), pref);
    match pref {
        DateFormatPref::IsoDate | DateFormatPref::UsShort | DateFormatPref::EuShort => text,
        _ => format!("{text} UTC"),
    }
}

pub fn display_text(cell: &Cell, prefs: DisplayPrefs) -> Option<String> {
    match cell {
        Cell::Null if prefs.null != NullDisplayPref::Standard => Some(null_text(prefs.null).to_string()),
        _ => date_text(cell, prefs.date),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{NaiveTime, TimeZone, Timelike};

    fn moment() -> NaiveDateTime {
        NaiveDate::from_ymd_opt(2026, 12, 1)
            .unwrap()
            .and_time(NaiveTime::from_hms_opt(16, 5, 9).unwrap())
    }

    #[test]
    fn null_has_three_spellings_and_standard_is_left_alone() {
        assert_eq!(null_text(NullDisplayPref::Standard), "NULL");
        assert_eq!(null_text(NullDisplayPref::Symbol), "\u{2205}");
        assert_eq!(null_text(NullDisplayPref::Parenthesized), "(NULL)");
        let standard = DisplayPrefs::default();
        assert_eq!(display_text(&Cell::Null, standard), None, "the default changes nothing");
        let symbol = DisplayPrefs {
            null: NullDisplayPref::Symbol,
            ..standard
        };
        assert_eq!(display_text(&Cell::Null, symbol).as_deref(), Some("\u{2205}"));
        assert_eq!(display_text(&Cell::Int(7), symbol), None, "only NULL is respelled");
    }

    #[test]
    fn a_date_time_is_written_in_each_chosen_format() {
        let cell = Cell::DateTime(moment());
        let text = |pref| date_text(&cell, pref);
        assert_eq!(text(DateFormatPref::Iso), None, "ISO is the unchanged default");
        assert_eq!(text(DateFormatPref::IsoDate).as_deref(), Some("2026-12-01"));
        assert_eq!(text(DateFormatPref::UsLong).as_deref(), Some("12/01/2026 04:05:09 PM"));
        assert_eq!(text(DateFormatPref::UsShort).as_deref(), Some("12/01/2026"));
        assert_eq!(text(DateFormatPref::EuLong).as_deref(), Some("01/12/2026 16:05:09"));
        assert_eq!(text(DateFormatPref::EuShort).as_deref(), Some("01/12/2026"));
    }

    #[test]
    fn long_formats_distinguish_fractional_seconds_for_naive_and_zoned_values() {
        let with_nanos = moment().with_nanosecond(1).unwrap();
        let naive = Cell::DateTime(with_nanos);
        let zoned = Cell::TimestampTz(Utc.from_utc_datetime(&with_nanos));
        assert_eq!(
            date_text(&naive, DateFormatPref::UsLong).as_deref(),
            Some("12/01/2026 04:05:09.000000001 PM")
        );
        assert_eq!(
            date_text(&naive, DateFormatPref::EuLong).as_deref(),
            Some("01/12/2026 16:05:09.000000001")
        );
        assert_eq!(
            date_text(&zoned, DateFormatPref::UsLong).as_deref(),
            Some("12/01/2026 04:05:09.000000001 PM UTC")
        );
        assert_eq!(
            date_text(&zoned, DateFormatPref::EuLong).as_deref(),
            Some("01/12/2026 16:05:09.000000001 UTC")
        );
        assert_ne!(
            date_text(&naive, DateFormatPref::EuLong),
            date_text(&Cell::DateTime(moment()), DateFormatPref::EuLong)
        );
    }

    #[test]
    fn a_plain_date_has_no_time_and_a_zoned_time_says_utc_in_the_long_formats() {
        let date = Cell::Date(NaiveDate::from_ymd_opt(2026, 12, 1).unwrap());
        assert_eq!(date_text(&date, DateFormatPref::UsLong).as_deref(), Some("12/01/2026"));
        assert_eq!(date_text(&date, DateFormatPref::EuShort).as_deref(), Some("01/12/2026"));

        let zoned = Cell::TimestampTz(Utc.from_utc_datetime(&moment()));
        assert_eq!(
            date_text(&zoned, DateFormatPref::EuLong).as_deref(),
            Some("01/12/2026 16:05:09 UTC")
        );
        assert_eq!(
            date_text(&zoned, DateFormatPref::IsoDate).as_deref(),
            Some("2026-12-01")
        );
        assert_eq!(date_text(&Cell::Text("x".into()), DateFormatPref::UsLong), None);
    }
}
