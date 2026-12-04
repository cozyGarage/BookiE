use super::{
    ColumnInfo, MAX_QUERY_RESULT_BYTES, MAX_QUERY_RESULT_CELLS, MAX_QUERY_ROWS, QualifiedTypeName, QueryResult,
    QueryResultBatch, QueryResultBudget, QueryRows, Value, ValueSortKind,
};

#[test]
fn enum_catalog_metadata_does_not_change_column_info_wire_shape() {
    let column = ColumnInfo {
        name: "status".into(),
        data_type: "status_type".into(),
        nullable: true,
        primary_key: false,
        is_auto_increment: false,
        default_value: None,
        is_generated: false,
        comment: None,
        collation: None,
        ddl_data_type: None,
        enum_type: Some(QualifiedTypeName {
            schema: "app".into(),
            name: "status_type".into(),
        }),
        domain_type: None,
    };

    let wire = serde_json::to_value(&column).unwrap();
    assert!(wire.get("enum_type").is_none());
    let decoded: ColumnInfo = serde_json::from_value(wire).unwrap();
    assert_eq!(decoded.enum_type, None);
}

#[test]
fn result_cells_stay_within_four_machine_words() {
    assert!(std::mem::size_of::<Value>() <= 32);
}

#[test]
fn catalog_ddl_type_survives_column_metadata_serialization() {
    let value = serde_json::json!({"name":"value", "data_type":"mood", "nullable":true,
        "primary_key":false, "ddl_data_type":"public.mood"});
    let column: ColumnInfo = serde_json::from_value(value).unwrap();
    let encoded = serde_json::to_value(&column).unwrap();
    let decoded: ColumnInfo = serde_json::from_value(encoded).unwrap();
    assert_eq!(decoded.data_type, "mood");
    assert_eq!(decoded.ddl_data_type.as_deref(), Some("public.mood"));
}

#[test]
fn value_sort_contract_uses_native_families_and_keeps_null_last() {
    assert_eq!(Value::Int(1).sort_kind(), Some(ValueSortKind::Int));
    assert_eq!(Value::Json(serde_json::Value::Null.into()).sort_kind(), None);
    assert_eq!(
        Value::Text("a".into()).compare_for_sort(&Value::Text("b".into()), true),
        Some(std::cmp::Ordering::Less)
    );
    assert_eq!(
        Value::Int(1).compare_for_sort(&Value::Int(2), false),
        Some(std::cmp::Ordering::Greater)
    );
    assert_eq!(
        Value::Null.compare_for_sort(&Value::Int(1), false),
        Some(std::cmp::Ordering::Greater)
    );
    assert_eq!(Value::Int(1).compare_for_sort(&Value::Text("1".into()), true), None);
}

#[test]
fn result_budget_counts_json_document_storage() {
    let scalar = QueryResult {
        columns: Vec::new(),
        rows: vec![vec![Value::Int(1)]].into(),
        truncated: false,
    };
    let json = QueryResult {
        columns: Vec::new(),
        rows: vec![vec![Value::Json(serde_json::Value::Bool(true).into())]].into(),
        truncated: false,
    };

    assert!(json.estimated_row_bytes() >= scalar.estimated_row_bytes() + std::mem::size_of::<serde_json::Value>());
}

#[test]
fn result_budget_rejects_raw_row_before_value_decode() {
    let mut budget = QueryResultBudget::default();
    let mut decoded = false;
    let row = budget
        .decode_and_admit_row(1, MAX_QUERY_RESULT_BYTES, || {
            decoded = true;
            Ok::<_, ()>(vec![Value::Text(String::new())])
        })
        .unwrap();

    assert!(row.is_none());
    assert!(!decoded);
}

#[test]
fn result_budget_tracks_decoded_row_bytes_after_preflight() {
    let mut budget = QueryResultBudget {
        bytes: MAX_QUERY_RESULT_BYTES - 128,
        ..QueryResultBudget::default()
    };
    let expanded = budget
        .decode_and_admit_row(1, 1, || Ok::<_, ()>(vec![Value::Text("x".repeat(256))]))
        .unwrap();
    assert!(expanded.is_none());

    let row = budget
        .decode_and_admit_row(1, 1, || Ok::<_, ()>(vec![Value::Text("x".into())]))
        .unwrap();

    assert_eq!(row, Some(vec![Value::Text("x".into())]));
}

#[test]
fn result_budget_into_reuses_the_scratch_row_and_preserves_typed_values() {
    let mut budget = QueryResultBudget::default();
    let mut row = Vec::with_capacity(4);
    row.push(Value::Text("discarded".into()));
    let capacity = row.capacity();
    let bytes = Value::Bytes(vec![0, 255]);
    let json = Value::Json(Box::new(serde_json::json!({"number": "1.2300"})));

    assert!(
        budget
            .decode_and_admit_row_into(3, 0, &mut row, |values| {
                values.extend([Value::Int(i64::MIN), bytes.clone(), json.clone()]);
                Ok::<_, ()>(())
            })
            .unwrap()
    );
    assert_eq!(row, [Value::Int(i64::MIN), bytes.clone(), json.clone()]);
    assert_eq!(row.capacity(), capacity);

    assert!(
        budget
            .decode_and_admit_row_into(1, 0, &mut row, |values| {
                values.push(Value::Undecodable("numeric".into()));
                Ok::<_, ()>(())
            })
            .unwrap()
    );
    assert_eq!(row, [Value::Undecodable("numeric".into())]);
    assert_eq!(budget.rows, 2);
    assert_eq!(budget.cells, 4);
}

#[test]
fn result_budget_into_clears_refused_rows_without_changing_counts() {
    let mut budget = QueryResultBudget {
        bytes: MAX_QUERY_RESULT_BYTES - 128,
        ..QueryResultBudget::default()
    };
    let mut row = Vec::new();
    let admitted = budget
        .decode_and_admit_row_into(1, 1, &mut row, |values| {
            values.push(Value::Text(String::with_capacity(256)));
            Ok::<_, ()>(())
        })
        .unwrap();

    assert!(!admitted);
    assert!(row.is_empty());
    assert_eq!(budget.rows, 0);
    assert_eq!(budget.cells, 0);
    assert_eq!(budget.bytes, MAX_QUERY_RESULT_BYTES - 128);
}

#[test]
fn result_budget_precheck_rejects_partial_payload_before_decoding() {
    let budget = QueryResultBudget {
        bytes: MAX_QUERY_RESULT_BYTES - 128,
        ..QueryResultBudget::default()
    };

    assert!(budget.can_admit_row_payload(1, 0));
    assert!(!budget.can_admit_row_payload(1, 128));
    assert_eq!(budget.rows, 0);
    assert_eq!(budget.cells, 0);
    assert_eq!(budget.bytes, MAX_QUERY_RESULT_BYTES - 128);
}

#[test]
fn result_budget_precheck_admits_a_row_that_fills_the_byte_budget_exactly() {
    let fixed_row_bytes = std::mem::size_of::<Value>() + std::mem::size_of::<usize>();
    let payload = 64;
    let budget = QueryResultBudget {
        bytes: MAX_QUERY_RESULT_BYTES - fixed_row_bytes - payload,
        ..QueryResultBudget::default()
    };

    assert!(budget.can_admit_row_payload(1, payload));
    assert!(!budget.can_admit_row_payload(1, payload + 1));
}

#[test]
fn result_budget_caps_cells_and_dynamic_value_storage() {
    assert_eq!(MAX_QUERY_RESULT_BYTES, 67_108_864);
    let row = vec![Value::Text("x".into())];
    let mut byte_budget = QueryResultBudget {
        bytes: super::MAX_QUERY_RESULT_BYTES - super::row_size(&row),
        ..QueryResultBudget::default()
    };
    assert!(byte_budget.admit(&row));
    assert!(!byte_budget.admit(&row));

    let one_cell = [Value::Null];
    let mut exact_cell_budget = QueryResultBudget {
        cells: MAX_QUERY_RESULT_CELLS - 1,
        ..QueryResultBudget::default()
    };
    assert!(exact_cell_budget.admit(&one_cell));
    assert!(!exact_cell_budget.admit(&one_cell));
    let mut cell_budget = QueryResultBudget {
        cells: MAX_QUERY_RESULT_CELLS,
        ..QueryResultBudget::default()
    };
    assert!(!cell_budget.admit(&[Value::Null]));
    let mut row_budget = QueryResultBudget {
        rows: MAX_QUERY_ROWS - 1,
        ..QueryResultBudget::default()
    };
    assert!(row_budget.admit(&one_cell));
    assert!(!row_budget.admit(&one_cell));
}

#[test]
fn result_budget_counts_dynamic_value_storage() {
    let text = Value::Text(String::with_capacity(32));
    let undecodable = Value::Undecodable(String::with_capacity(32));
    let bytes = Value::Bytes(vec![0; 32]);
    let json_string = serde_json::json!("a dynamically stored JSON string");
    let json_array = serde_json::json!(["a dynamically stored JSON array"]);
    let json_object = serde_json::json!({"key": "a dynamically stored JSON object"});

    for value in [&text, &undecodable, &bytes] {
        assert!(super::value_size(value) > 1);
    }
    for value in [&json_string, &json_array, &json_object] {
        assert!(super::json_heap_size(value) > 1);
        assert!(super::value_size(&Value::Json(Box::new(value.clone()))) > 1);
    }

    let empty_row = super::row_size(&[]);
    let one_cell = super::row_size(&[Value::Null]);
    assert!(empty_row > 1);
    assert!(one_cell > empty_row);
}

#[test]
fn first_result_keeps_truncation_from_either_batch_or_result_set() {
    for (batch_truncated, result_truncated, expected) in [
        (true, false, true),
        (false, true, true),
        (true, true, true),
        (false, false, false),
    ] {
        let batch = QueryResultBatch {
            result_sets: vec![QueryResult {
                columns: Vec::new(),
                rows: QueryRows::new(),
                truncated: result_truncated,
            }],
            truncated: batch_truncated,
            messages: Default::default(),
            rows_affected: None,
        };

        assert_eq!(batch.into_first().truncated, expected);
    }
}

#[test]
fn caller_budget_stops_before_decoding_when_row_or_byte_limit_is_exhausted() {
    let mut rows = QueryResultBudget::with_limits(1, usize::MAX);
    assert!(rows.admit(&[]));
    let mut decoded = Vec::new();
    let admitted = rows
        .decode_and_admit_row_into(0, 0, &mut decoded, |_| -> Result<(), ()> {
            panic!("row beyond the limit was decoded")
        })
        .unwrap();
    assert!(!admitted);
    let mut bytes = QueryResultBudget::with_limits(10, 0);
    assert!(!bytes.admit(&[]));
    let mut capped = QueryResultBudget::with_limits(usize::MAX, usize::MAX);
    capped.rows = MAX_QUERY_ROWS;
    assert!(!capped.admit(&[]));
}

#[test]
fn caller_byte_budget_accepts_exact_boundary_and_rejects_the_next_row() {
    let row = [Value::Text("exact".into())];
    let row_bytes = super::estimated_row_size(&row);
    let mut budget = QueryResultBudget::with_limits(10, row_bytes);
    assert!(budget.admit(&row));
    assert!(!budget.admit(&row));
    let mut too_small = QueryResultBudget::with_limits(10, row_bytes - 1);
    assert!(!too_small.admit(&row));
}

#[test]
fn result_budget_counts_admitted_rows_to_the_limit() {
    let mut budget = QueryResultBudget {
        rows: MAX_QUERY_ROWS - 1,
        ..QueryResultBudget::default()
    };

    assert!(budget.admit(&[]));
    assert!(!budget.admit(&[]));
}

#[test]
fn value_size_counts_owned_text_bytes_and_json_storage() {
    let text = String::with_capacity(32);
    let text_capacity = text.capacity();
    assert_eq!(super::value_size(&Value::Text(text)), text_capacity);
    let undecodable = String::from("wide");
    let undecodable_capacity = undecodable.capacity();
    assert_eq!(
        super::value_size(&Value::Undecodable(undecodable)),
        undecodable_capacity
    );

    let bytes = vec![0; 24];
    let byte_capacity = bytes.capacity();
    assert_eq!(super::value_size(&Value::Bytes(bytes)), byte_capacity);

    let json_string = String::with_capacity(48);
    let json_capacity = json_string.capacity();
    assert_eq!(
        super::value_size(&Value::Json(Box::new(serde_json::Value::String(json_string)))),
        std::mem::size_of::<serde_json::Value>() + json_capacity
    );

    let json_text = String::with_capacity(48);
    let json_text_capacity = json_text.capacity();
    assert_eq!(super::value_size(&Value::JsonText(json_text)), json_text_capacity);
}

#[test]
fn json_heap_size_counts_strings_nested_arrays_and_object_keys() {
    let string = String::with_capacity(20);
    let string_capacity = string.capacity();
    assert_eq!(
        super::json_heap_size(&serde_json::Value::String(string)),
        string_capacity
    );

    let nested = String::with_capacity(30);
    let nested_capacity = nested.capacity();
    let mut array = Vec::with_capacity(3);
    array.push(serde_json::Value::String(nested));
    let array_size = array.capacity() * std::mem::size_of::<serde_json::Value>() + nested_capacity;
    assert_eq!(super::json_heap_size(&serde_json::Value::Array(array)), array_size);

    let key = String::with_capacity(12);
    let key_capacity = key.capacity();
    let value = String::with_capacity(40);
    let value_capacity = value.capacity();
    let mut object = serde_json::Map::new();
    object.insert(key, serde_json::Value::String(value));
    let object_size = std::mem::size_of::<(String, serde_json::Value)>() + key_capacity + value_capacity;
    assert_eq!(super::json_heap_size(&serde_json::Value::Object(object)), object_size);
}

#[test]
fn result_row_estimate_counts_owned_capacity_and_row_containers() {
    let mut text = String::with_capacity(128);
    text.push('x');
    let capacity = text.capacity();
    let result = QueryResult {
        columns: Vec::new(),
        rows: vec![vec![Value::Text(text)], vec![]].into(),
        truncated: false,
    };
    assert_eq!(
        result.estimated_row_bytes(),
        capacity + std::mem::size_of::<Value>() + 2 * std::mem::size_of::<usize>()
    );
}

#[test]
fn row_size_counts_container_and_owned_value_storage() {
    let text = String::with_capacity(64);
    let text_capacity = text.capacity();
    let row = [Value::Text(text)];

    assert_eq!(
        super::row_size(&row),
        std::mem::size_of::<Value>() + std::mem::size_of::<usize>() + text_capacity
    );
}

#[test]
fn retained_rows_sums_all_result_sets() {
    let batch = QueryResultBatch {
        result_sets: vec![
            QueryResult {
                columns: Vec::new(),
                rows: vec![Vec::new(), Vec::new()].into(),
                truncated: false,
            },
            QueryResult {
                columns: Vec::new(),
                rows: vec![Vec::new()].into(),
                truncated: false,
            },
        ],
        truncated: false,
        messages: Default::default(),
        rows_affected: None,
    };

    assert_eq!(batch.retained_rows(), 3);
}

#[test]
fn partial_cell_descriptors_keep_the_byte_count_and_prefix() {
    let value = super::partial_value(4097, "prefix\u{1}tail");
    let super::Value::Undecodable(kind) = value else {
        panic!("partial values must not be editable scalars")
    };
    assert_eq!(super::parse_partial(&kind), Some((4097, "prefix\u{1}tail")));
    for invalid in ["partial x bytes\u{1}tail", "partial 42", "ordinary stored text"] {
        assert_eq!(super::parse_partial(invalid), None);
    }
}
