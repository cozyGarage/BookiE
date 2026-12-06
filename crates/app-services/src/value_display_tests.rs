use chrono::{NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Timelike, Utc};

use super::*;

fn moment() -> NaiveDateTime {
    NaiveDate::from_ymd_opt(2026, 12, 1)
        .unwrap()
        .and_time(NaiveTime::from_hms_opt(16, 5, 9).unwrap())
}

fn time(text: &str) -> Value {
    Value::Time(text.parse().unwrap())
}

#[test]
fn null_has_three_spellings_and_standard_is_left_alone() {
    for (pref, expected) in [
        (NullDisplayPref::Standard, "NULL"),
        (NullDisplayPref::Symbol, "\u{2205}"),
        (NullDisplayPref::Parenthesized, "(NULL)"),
    ] {
        assert_eq!(null_text(pref), expected);
    }
    let standard = DisplayPrefs::default();
    assert_eq!(
        display_text(&Value::Null, standard),
        None,
        "the default changes nothing"
    );
    let symbol = DisplayPrefs {
        null: NullDisplayPref::Symbol,
        ..standard
    };
    assert_eq!(display_text(&Value::Null, symbol).as_deref(), Some("\u{2205}"));
    assert_eq!(display_text(&Value::Int(7), symbol), None, "only NULL is respelled");
    assert_eq!(copy_text(&Value::Null).as_str(), "");
}

#[test]
fn each_temporal_is_written_in_each_chosen_format() {
    let naive = Value::DateTime(moment());
    let zoned = Value::TimestampTz(Utc.from_utc_datetime(&moment()));
    let date = Value::Date(moment().date());
    for (pref, expected_naive, expected_zoned, expected_date) in [
        (DateFormatPref::Iso, None, None, None),
        (
            DateFormatPref::IsoDate,
            Some("2026-12-01"),
            Some("2026-12-01"),
            Some("2026-12-01"),
        ),
        (
            DateFormatPref::UsLong,
            Some("12/01/2026 04:05:09 PM"),
            Some("12/01/2026 04:05:09 PM UTC"),
            Some("12/01/2026"),
        ),
        (
            DateFormatPref::UsShort,
            Some("12/01/2026"),
            Some("12/01/2026"),
            Some("12/01/2026"),
        ),
        (
            DateFormatPref::EuLong,
            Some("01/12/2026 16:05:09"),
            Some("01/12/2026 16:05:09 UTC"),
            Some("01/12/2026"),
        ),
        (
            DateFormatPref::EuShort,
            Some("01/12/2026"),
            Some("01/12/2026"),
            Some("01/12/2026"),
        ),
    ] {
        assert_eq!(date_text(&naive, pref).as_deref(), expected_naive, "{pref:?}");
        assert_eq!(date_text(&zoned, pref).as_deref(), expected_zoned, "{pref:?}");
        assert_eq!(date_text(&date, pref).as_deref(), expected_date, "{pref:?}");
    }
}

#[test]
fn long_formats_distinguish_fractional_seconds_for_naive_and_zoned_values() {
    let with_nanos = moment().with_nanosecond(1).unwrap();
    let naive = Value::DateTime(with_nanos);
    let zoned = Value::TimestampTz(Utc.from_utc_datetime(&with_nanos));
    for (value, pref, expected) in [
        (&naive, DateFormatPref::UsLong, "12/01/2026 04:05:09.000000001 PM"),
        (&naive, DateFormatPref::EuLong, "01/12/2026 16:05:09.000000001"),
        (&zoned, DateFormatPref::UsLong, "12/01/2026 04:05:09.000000001 PM UTC"),
        (&zoned, DateFormatPref::EuLong, "01/12/2026 16:05:09.000000001 UTC"),
    ] {
        assert_eq!(date_text(value, pref).as_deref(), Some(expected), "{pref:?}");
    }
}

#[test]
fn non_temporal_values_are_left_to_the_caller() {
    for value in [Value::Text("2024-12-31".into()), time("14:30:00"), Value::Null] {
        assert_eq!(date_text(&value, DateFormatPref::UsLong), None, "{value:?}");
        assert_eq!(format_temporal_for_edit(&value), None, "{value:?}");
    }
}

#[test]
fn grid_text_renders_each_kind_by_its_own_rules() {
    for (value, expected) in [
        (Value::Null, "NULL"),
        (Value::Bool(true), "true"),
        (Value::Float(1.0), "1"),
        (Value::Bytes(vec![]), "\\x"),
        (Value::Bytes(vec![0x00, 0xff]), "\\x00ff"),
        (Value::Bytes(b"plain".to_vec()), "\\x706c61696e"),
        (Value::TextBytes(vec![0xff]), "\\xff"),
        (Value::Undecodable("geometry".into()), "<undecodable geometry>"),
        (time("23:59:59.123456"), "23:59:59.123456"),
        (
            Value::TimestampTz("2026-11-04T23:59:59.123456Z".parse().unwrap()),
            "2026-11-04T23:59:59.123456+00:00",
        ),
    ] {
        assert_eq!(grid_text(&value), expected, "{value:?}");
    }
}

#[test]
fn postgres_extended_temporals_keep_the_database_era_spelling_for_edit_and_copy() {
    let date = NaiveDate::from_ymd_opt(-43, 3, 15).unwrap();
    let at = NaiveDate::from_ymd_opt(-4712, 1, 1)
        .unwrap()
        .and_hms_opt(0, 0, 0)
        .unwrap();
    for (value, expected) in [
        (Value::Date(date), "0044-03-15 BC"),
        (Value::DateTime(at), "4713-01-01 00:00:00 BC"),
        (
            Value::TimestampTz(Utc.from_utc_datetime(&at)),
            "4713-01-01 00:00:00+00:00 BC",
        ),
    ] {
        assert_eq!(format_temporal_for_edit(&value).as_deref(), Some(expected));
        assert_eq!(copy_text(&value).as_str(), expected);
    }
}

#[test]
fn edit_and_copy_keep_the_database_spelling_when_display_differs() {
    let day = NaiveDate::from_ymd_opt(2024, 12, 31).unwrap();
    let at = day.and_hms_opt(23, 59, 58).unwrap();
    let zoned = Utc.from_utc_datetime(&at);
    for (value, pref, shown, stored) in [
        (Value::Date(day), DateFormatPref::EuShort, "31/12/2024", "2024-12-31"),
        (
            Value::DateTime(at),
            DateFormatPref::UsLong,
            "12/31/2024 11:59:58 PM",
            "2024-12-31 23:59:58",
        ),
        (
            Value::DateTime(at),
            DateFormatPref::UsShort,
            "12/31/2024",
            "2024-12-31 23:59:58",
        ),
        (
            Value::TimestampTz(zoned),
            DateFormatPref::EuLong,
            "31/12/2024 23:59:58 UTC",
            "2024-12-31 23:59:58+00:00",
        ),
    ] {
        let before = value.clone();
        let prefs = DisplayPrefs {
            date: pref,
            ..DisplayPrefs::default()
        };
        assert_eq!(display_text(&value, prefs).as_deref(), Some(shown), "{pref:?}");
        assert_eq!(format_temporal_for_edit(&value).as_deref(), Some(stored), "{pref:?}");
        assert_eq!(copy_text(&value).as_str(), stored, "{pref:?}");
        assert_eq!(edit_text(&value), stored, "{pref:?}");
        assert_eq!(value, before);
    }
}

#[test]
fn edit_and_copy_text_keep_every_fractional_digit_of_a_time_and_an_instant() {
    for text in ["13:45:30.5", "23:59:59.999999", "00:00:00.000000001", "00:00:00"] {
        assert_eq!(copy_text(&time(text)).as_str(), text);
    }
    let instant = Value::TimestampTz("2024-02-29T08:15:30.123456Z".parse().unwrap());
    assert_eq!(
        format_temporal_for_edit(&instant).as_deref(),
        Some("2024-02-29 08:15:30.123456+00:00")
    );
    assert_eq!(copy_text(&instant).as_str(), "2024-02-29 08:15:30.123456+00:00");
    let before_epoch = Value::TimestampTz("1969-12-31T23:59:59.5Z".parse().unwrap());
    assert_eq!(copy_text(&before_epoch).as_str(), "1969-12-31 23:59:59.500+00:00");
}

#[test]
fn binary_copy_keeps_invalid_utf8_and_nul_bytes_as_full_hex_and_text_as_text() {
    for (bytes, expected) in [
        (vec![0xFF, 0xFE, 0x00, 0x01], "\\xfffe0001"),
        (b"ab\0cd".to_vec(), "\\x6162006364"),
        (b"plain text".to_vec(), "plain text"),
    ] {
        assert_eq!(copy_text(&Value::Bytes(bytes)).as_str(), expected);
    }
}

#[test]
fn binary_copy_and_grid_text_keep_every_byte_beyond_a_view_hex_cap() {
    let bytes = vec![0xABu8; 20_000];
    let value = Value::Bytes(bytes.clone());
    let expected = format!("\\x{}", "ab".repeat(bytes.len()));
    assert_eq!(copy_text(&value).as_str(), expected);
    assert_eq!(grid_text(&value), expected);
}
