use bookie_core::Value;
use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};

use crate::preferences::{DateFormatPref, NullDisplayPref};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DisplayPrefs {
    pub null: NullDisplayPref,
    pub date: DateFormatPref,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyText(String);

impl CopyText {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn into_string(self) -> String {
        self.0
    }
}

pub fn null_text(pref: NullDisplayPref) -> &'static str {
    match pref {
        NullDisplayPref::Standard => "NULL",
        NullDisplayPref::Symbol => "\u{2205}",
        NullDisplayPref::Parenthesized => "(NULL)",
    }
}

pub fn display_text(value: &Value, prefs: DisplayPrefs) -> Option<String> {
    match value {
        Value::Null if prefs.null != NullDisplayPref::Standard => Some(null_text(prefs.null).to_owned()),
        _ => date_text(value, prefs.date),
    }
}

pub fn date_text(value: &Value, pref: DateFormatPref) -> Option<String> {
    if pref == DateFormatPref::Iso {
        return None;
    }
    match value {
        Value::Date(date) => Some(date_part(*date, pref)),
        Value::DateTime(at) => Some(naive_text(*at, pref)),
        Value::TimestampTz(at) => Some(zoned_text(*at, pref)),
        _ => None,
    }
}

fn date_part(date: NaiveDate, pref: DateFormatPref) -> String {
    match pref {
        DateFormatPref::Iso | DateFormatPref::IsoDate => date.format("%Y-%m-%d").to_string(),
        DateFormatPref::UsLong | DateFormatPref::UsShort => date.format("%m/%d/%Y").to_string(),
        DateFormatPref::EuLong | DateFormatPref::EuShort => date.format("%d/%m/%Y").to_string(),
    }
}

fn naive_text(at: NaiveDateTime, pref: DateFormatPref) -> String {
    let date = date_part(at.date(), pref);
    match pref {
        DateFormatPref::IsoDate | DateFormatPref::UsShort | DateFormatPref::EuShort => date,
        DateFormatPref::Iso => at.to_string(),
        DateFormatPref::UsLong => format!("{date} {}", at.format("%I:%M:%S%.f %p")),
        DateFormatPref::EuLong => format!("{date} {}", at.format("%H:%M:%S%.f")),
    }
}

fn zoned_text(at: DateTime<Utc>, pref: DateFormatPref) -> String {
    let text = naive_text(at.naive_utc(), pref);
    match pref {
        DateFormatPref::IsoDate | DateFormatPref::UsShort | DateFormatPref::EuShort => text,
        _ => format!("{text} UTC"),
    }
}

pub fn grid_text(value: &Value) -> String {
    match value {
        Value::Null => "NULL".into(),
        Value::Bool(flag) => flag.to_string(),
        Value::Int(number) => number.to_string(),
        Value::Float(number) => number.to_string(),
        Value::Bytes(bytes) | Value::TextBytes(bytes) => hex_text(bytes),
        Value::Undecodable(type_name) => format!("<undecodable {type_name}>"),
        Value::Date(date) => date.to_string(),
        Value::Time(time) => time.to_string(),
        Value::DateTime(at) => at.to_string(),
        Value::TimestampTz(at) => at.to_rfc3339(),
        Value::Decimal(number) => number.to_string(),
        Value::Uuid(id) => id.to_string(),
        Value::Json(json) => json.to_string(),
        Value::JsonText(text) | Value::Text(text) => text.clone(),
    }
}

pub fn copy_text(value: &Value) -> CopyText {
    CopyText(match value {
        Value::Null => String::new(),
        Value::Bool(flag) => flag.to_string(),
        Value::Int(number) => number.to_string(),
        Value::Float(number) => number.to_string(),
        Value::Text(text) => text.clone(),
        Value::Bytes(bytes) | Value::TextBytes(bytes) => bytes_copy_text(bytes),
        Value::Date(_) | Value::DateTime(_) | Value::TimestampTz(_) => {
            format_temporal_for_edit(value).unwrap_or_default()
        }
        Value::Time(time) => bookie_core::sql_literal::time_text(*time),
        Value::Decimal(number) => number.to_string(),
        Value::Uuid(id) => id.to_string(),
        Value::Json(json) => json.to_string(),
        Value::JsonText(text) => text.clone(),
        Value::Undecodable(_) if value.is_missing_field() => "(missing)".to_owned(),
        Value::Undecodable(type_name) => format!("<undecodable {type_name}>"),
    })
}

fn bytes_copy_text(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(text) if !text.contains('\0') => text.to_owned(),
        _ => hex_text(bytes),
    }
}

fn hex_text(bytes: &[u8]) -> String {
    let mut result = String::with_capacity(bytes.len().saturating_mul(2).saturating_add(2));
    result.push_str("\\x");
    for &byte in bytes {
        result.push(char::from(b"0123456789abcdef"[usize::from(byte >> 4)]));
        result.push(char::from(b"0123456789abcdef"[usize::from(byte & 15)]));
    }
    result
}

pub fn format_temporal_for_edit(value: &Value) -> Option<String> {
    if let Some(text) = bookie_core::sql_literal::postgres_extended_temporal_text(value) {
        return Some(text);
    }
    match value {
        Value::Date(day) => Some(day.format("%Y-%m-%d").to_string()),
        Value::DateTime(at) => Some(at.format("%Y-%m-%d %H:%M:%S%.f").to_string()),
        Value::TimestampTz(at) => Some(at.format("%Y-%m-%d %H:%M:%S%.f%:z").to_string()),
        _ => None,
    }
}

pub fn edit_text(value: &Value) -> String {
    format_temporal_for_edit(value).unwrap_or_else(|| copy_text(value).into_string())
}

#[cfg(test)]
#[path = "value_display_tests.rs"]
mod tests;
