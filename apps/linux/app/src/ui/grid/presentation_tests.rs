use super::*;

#[test]
fn runtime_values_and_column_ownership_both_gate_edits() {
    let mut column = ColumnInfo {
        name: "value".into(),
        data_type: "BOOLEAN".into(),
        nullable: true,
        primary_key: false,
        is_auto_increment: false,
        is_generated: false,
        comment: None,
        default_value: None,
        collation: None,
        ddl_data_type: None,
        enum_type: None,
        domain_type: None,
    };
    for value in [Value::Bytes(vec![1]), Value::Text("true".into()), Value::Int(2)] {
        assert!(!cell_allows_inline_edit(&column, &value));
    }
    for value in [Value::Null, Value::Bool(false), Value::Bool(true)] {
        assert!(cell_allows_inline_edit(&column, &value));
    }
    column.primary_key = true;
    assert!(!cell_allows_inline_edit(&column, &Value::Bool(true)));
}

#[test]
fn cached_column_eligibility_preserves_inline_edit_decisions() {
    for data_type in ["BOOLEAN", "bit(1)", "NUMERIC", "mixed", "geometry"] {
        for (primary_key, generated, auto_increment) in [
            (false, false, false),
            (true, false, false),
            (false, true, false),
            (false, false, true),
        ] {
            let column = ColumnInfo {
                name: "value".into(),
                data_type: data_type.into(),
                nullable: true,
                primary_key,
                is_auto_increment: auto_increment,
                is_generated: generated,
                comment: None,
                default_value: None,
                collation: None,
                ddl_data_type: None,
                enum_type: None,
                domain_type: None,
            };
            let cached_column_eligible = column_is_editable(&column);
            for value in [
                Value::Null,
                Value::Bool(true),
                Value::Int(0),
                Value::Int(2),
                Value::Bytes(vec![1]),
                Value::Text("value".into()),
                Value::Undecodable(data_type.into()),
            ] {
                assert_eq!(
                    cell_allows_inline_edit_with_column_eligibility(&column, &value, cached_column_eligible),
                    cell_allows_inline_edit(&column, &value),
                    "{data_type}, primary_key={primary_key}, generated={generated}, auto_increment={auto_increment}, {value:?}"
                );
            }
        }
    }
}

#[test]
fn an_undecodable_value_is_never_inline_editable() {
    let column = ColumnInfo {
        name: "amount".into(),
        data_type: "NUMERIC".into(),
        nullable: true,
        primary_key: false,
        is_auto_increment: false,
        is_generated: false,
        comment: None,
        default_value: None,
        collation: None,
        ddl_data_type: None,
        enum_type: None,
        domain_type: None,
    };
    assert!(cell_allows_inline_edit(&column, &Value::Null));
    assert!(!cell_allows_inline_edit(&column, &Value::Undecodable("NUMERIC".into())));
}

#[test]
fn mixed_bson_columns_are_read_only() {
    let column = ColumnInfo {
        name: "value".into(),
        data_type: "mixed".into(),
        nullable: true,
        primary_key: false,
        is_auto_increment: false,
        is_generated: false,
        comment: None,
        default_value: None,
        collation: None,
        ddl_data_type: None,
        enum_type: None,
        domain_type: None,
    };
    assert!(!cell_allows_inline_edit(&column, &Value::Text("same text".into())));
    assert!(!column_is_editable(&column));
}

#[test]
fn ordinary_text_columns_remain_editable() {
    let column = ColumnInfo {
        name: "note".into(),
        data_type: "VARCHAR".into(),
        nullable: true,
        primary_key: false,
        is_auto_increment: false,
        is_generated: false,
        comment: None,
        default_value: None,
        collation: None,
        ddl_data_type: None,
        enum_type: None,
        domain_type: None,
    };
    assert!(column_is_editable(&column));
    assert!(cell_allows_inline_edit(&column, &Value::Text("editable".into())));
}

#[test]
fn mysql_bit_and_spatial_cells_follow_their_decoded_value_contract() {
    let bit1 = ColumnInfo {
        name: "tiny_bits".into(),
        data_type: "bit(1)".into(),
        nullable: true,
        primary_key: false,
        is_auto_increment: false,
        is_generated: false,
        comment: None,
        default_value: None,
        collation: None,
        ddl_data_type: None,
        enum_type: None,
        domain_type: None,
    };
    assert!(cell_allows_inline_edit(&bit1, &Value::Int(0)));
    assert!(cell_allows_inline_edit(&bit1, &Value::Int(1)));
    assert!(!cell_allows_inline_edit(&bit1, &Value::Int(2)));

    let bit8 = ColumnInfo {
        data_type: "bit(8)".into(),
        ..bit1.clone()
    };
    assert!(cell_allows_inline_edit(&bit8, &Value::Int(170)));

    for data_type in ["geometry", "point", "multipolygon"] {
        let spatial = ColumnInfo {
            data_type: data_type.into(),
            ..bit1.clone()
        };
        assert!(!column_is_editable(&spatial), "{data_type}");
        assert!(!cell_allows_inline_edit(&spatial, &Value::Bytes(vec![1, 2, 3])));
    }
    let too_wide = Value::Bytes(vec![0x80, 0, 0, 0, 0, 0, 0, 0]);
    assert!(!cell_allows_inline_edit(&bit8, &too_wide));
}

#[test]
fn the_editability_gate_agrees_with_the_display_gate_on_every_runtime_value() {
    let column = ColumnInfo {
        name: "payload".into(),
        data_type: "TEXT".into(),
        nullable: true,
        primary_key: false,
        is_auto_increment: false,
        is_generated: false,
        comment: None,
        default_value: None,
        collation: None,
        ddl_data_type: None,
        enum_type: None,
        domain_type: None,
    };
    for value in [
        Value::Null,
        Value::Int(1),
        Value::Text("a".into()),
        Value::Bytes(vec![1]),
        Value::Undecodable("INTERVAL".into()),
    ] {
        assert_eq!(
            cell_allows_inline_edit(&column, &value),
            value_is_inline_editable(&value)
        );
    }
}

#[test]
fn set_to_null_needs_an_editable_nullable_cell() {
    let mut column = ColumnInfo {
        name: "note".into(),
        data_type: "VARCHAR".into(),
        nullable: true,
        primary_key: false,
        is_auto_increment: false,
        is_generated: false,
        comment: None,
        default_value: None,
        collation: None,
        ddl_data_type: None,
        enum_type: None,
        domain_type: None,
    };
    let value = Value::Text("x".into());
    assert!(cell_allows_set_null(&column, &value));
    column.nullable = false;
    assert!(!cell_allows_set_null(&column, &value));
    column.nullable = true;
    column.primary_key = true;
    assert!(!cell_allows_set_null(&column, &value));
    column.primary_key = false;
    column.data_type = "BYTEA".into();
    assert!(!cell_allows_set_null(&column, &value));
}

#[test]
fn set_cells_accepts_large_text_values_but_keeps_boolean_representation_safe() {
    let text = ColumnInfo {
        name: "payload".into(),
        data_type: "TEXT".into(),
        nullable: true,
        primary_key: false,
        is_auto_increment: false,
        is_generated: false,
        comment: None,
        default_value: None,
        collation: None,
        ddl_data_type: None,
        enum_type: None,
        domain_type: None,
    };
    assert!(cell_allows_set_cells(&text, &Value::Text("x".repeat(16_384))));
    let boolean = ColumnInfo {
        data_type: "BOOLEAN".into(),
        ..text
    };
    assert!(cell_allows_set_cells(&boolean, &Value::Null));
    assert!(!cell_allows_set_cells(&boolean, &Value::Text("true".into())));
}

#[test]
fn sql_server_udt_columns_reject_inline_and_bulk_edits() {
    let udt = ColumnInfo {
        name: "shape".into(),
        data_type: "udt".into(),
        nullable: true,
        primary_key: false,
        is_auto_increment: false,
        is_generated: false,
        default_value: None,
        comment: None,
        collation: None,
        ddl_data_type: None,
        enum_type: None,
        domain_type: None,
    };
    let raw_value = Value::Bytes(vec![0xE6, 0x10, 0x00, 0x00, 0x01]);

    assert!(!cell_allows_inline_edit(&udt, &raw_value));
    assert!(!cell_allows_set_cells(&udt, &Value::Text("replacement".into())));
    assert!(!cell_allows_set_cells(&udt, &raw_value));
}
