use crate::model::Cell;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TypeKind {
    Integer,
    Numeric,
    String,
    Boolean,
    Temporal,
    Structured,
    Identifier,
    Binary,
}

pub fn type_kind(cell: &Cell) -> Option<TypeKind> {
    match cell {
        Cell::Int(_) => Some(TypeKind::Integer),
        Cell::Float(_) | Cell::Decimal(_) => Some(TypeKind::Numeric),
        Cell::Text(_) => Some(TypeKind::String),
        Cell::Bool(_) => Some(TypeKind::Boolean),
        Cell::Date(_) | Cell::Time(_) | Cell::DateTime(_) | Cell::TimestampTz(_) => Some(TypeKind::Temporal),
        Cell::Json(_) | Cell::JsonText(_) => Some(TypeKind::Structured),
        Cell::Uuid(_) => Some(TypeKind::Identifier),
        Cell::Bytes(_) | Cell::TextBytes(_) => Some(TypeKind::Binary),
        Cell::Null | Cell::Undecodable(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_cell_kind_maps_to_one_colour_class_and_null_stays_neutral() {
        let cases = [
            (Cell::Int(1), Some(TypeKind::Integer)),
            (Cell::Float(1.5), Some(TypeKind::Numeric)),
            (Cell::Decimal("1.50".parse().unwrap()), Some(TypeKind::Numeric)),
            (Cell::Text("a".into()), Some(TypeKind::String)),
            (Cell::Bool(true), Some(TypeKind::Boolean)),
            (Cell::Date("2026-11-10".parse().unwrap()), Some(TypeKind::Temporal)),
            (
                Cell::TimestampTz("2026-11-10T00:00:00Z".parse().unwrap()),
                Some(TypeKind::Temporal),
            ),
            (
                Cell::Json(Box::new(serde_json::from_str("{}").unwrap())),
                Some(TypeKind::Structured),
            ),
            (
                Cell::Uuid("9f8e0000-0000-0000-0000-000000000000".parse().unwrap()),
                Some(TypeKind::Identifier),
            ),
            (Cell::Bytes(vec![1]), Some(TypeKind::Binary)),
            (Cell::TextBytes(vec![0xff]), Some(TypeKind::Binary)),
            (Cell::Null, None),
            (Cell::Undecodable("numeric".into()), None),
        ];
        for (cell, expected) in cases {
            assert_eq!(type_kind(&cell), expected, "{cell:?}");
        }
    }

    #[test]
    fn retained_driver_values_keep_their_type_colors() {
        use chrono::TimeZone;
        let date = bookie_core::Value::TimestampTz(chrono::Utc.with_ymd_and_hms(10000, 1, 1, 0, 0, 0).unwrap());
        let decimal = bookie_core::Value::Decimal("12.50".parse().unwrap());
        let json = bookie_core::Value::Json(Box::new(serde_json::json!({"n": 1})));
        for (value, expected) in [
            (date, TypeKind::Temporal),
            (decimal, TypeKind::Numeric),
            (json, TypeKind::Structured),
        ] {
            assert_eq!(type_kind(&value), Some(expected));
        }
    }
}
