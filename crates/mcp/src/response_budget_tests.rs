use serde_json::{Value, json};

use super::{encoded_size, enforce_response_budget};

#[test]
fn response_budget_keeps_a_prefix_across_result_sets_and_marks_each_cut() {
    let response = json!({
        "rows": [["first row"], ["second row"]],
        "additional_result_sets": [{
            "rows": [["third row"]],
            "truncated": false,
        }],
        "truncated": false,
    });
    let empty_rows = json!({
        "rows": [],
        "additional_result_sets": [{"rows": [], "truncated": false}],
        "truncated": false,
    });
    let limit = encoded_size(&empty_rows).unwrap() + encoded_size(&json!(["first row"])).unwrap();

    let bounded = enforce_response_budget(response, limit).unwrap();

    assert!(encoded_size(&bounded).unwrap() <= limit);
    assert_eq!(bounded["rows"].as_array().unwrap().len(), 1);
    assert_eq!(
        bounded["additional_result_sets"][0]["rows"].as_array().unwrap().len(),
        0
    );
    assert_eq!(bounded["additional_result_sets"][0]["truncated"], true);
    assert_eq!(bounded["truncated"], true);
}

#[test]
fn response_budget_keeps_a_table_prefix_and_marks_catalog_output_truncated() {
    let response = serde_json::json!({
        "tables": [
            {"schema": "public", "name": "first"},
            {"schema": "public", "name": "second"},
            {"schema": "public", "name": "third"},
        ],
        "truncated": false,
    });
    let limit = encoded_size(&serde_json::json!({
        "tables": [{"schema": "public", "name": "first"}],
        "truncated": true,
    }))
    .unwrap();

    let bounded = enforce_response_budget(response, limit).unwrap();

    assert_eq!(
        bounded["tables"],
        serde_json::json!([{"schema": "public", "name": "first"}])
    );
    assert_eq!(bounded["truncated"], true);
    assert!(encoded_size(&bounded).unwrap() <= limit);
}

#[test]
fn a_response_one_byte_over_budget_drops_a_row_and_marks_truncation() {
    let response = json!({
        "rows": [["x"]],
        "truncated": false,
    });
    let limit = encoded_size(&response).unwrap() - 1;

    let bounded = enforce_response_budget(response, limit).unwrap();

    assert_eq!(bounded["rows"], json!([]));
    assert_eq!(bounded["truncated"], true);
    assert!(encoded_size(&bounded).unwrap() <= limit);
}

#[test]
fn response_budget_keeps_schema_context_table_count_in_sync() {
    let response = json!({
        "tables": [
            {"schema": "public", "name": "first"},
            {"schema": "public", "name": "second"},
            {"schema": "public", "name": "third"},
        ],
        "table_count": 3,
        "table_count_complete": true,
        "included_tables": 3,
        "skipped_tables": 0,
        "truncated": false,
        "catalog_truncated": false,
        "limit": null,
    });
    let expected = json!({
        "tables": [{"schema": "public", "name": "first"}],
        "table_count": 3,
        "table_count_complete": true,
        "included_tables": 1,
        "skipped_tables": 0,
        "truncated": true,
        "catalog_truncated": false,
        "limit": "bytes",
    });
    let limit = encoded_size(&expected).unwrap();

    let bounded = enforce_response_budget(response, limit).unwrap();

    assert_eq!(bounded["tables"].as_array().unwrap().len(), 1);
    assert_eq!(bounded["included_tables"], 1);
    assert_eq!(bounded["table_count"], 3);
    assert_eq!(bounded["table_count_complete"], true);
    assert_eq!(bounded["truncated"], true);
    assert_eq!(bounded["limit"], "bytes");
    assert!(encoded_size(&bounded).unwrap() <= limit);
}

#[test]
fn metadata_that_cannot_fit_is_returned_as_an_error() {
    let response = json!({"columns": ["very long column metadata"]});

    assert!(enforce_response_budget(response, 1).is_err());
}

#[test]
fn truncation_marker_reserves_space_before_keeping_rows() {
    let response = json!({
        "plan_rows": [["first row"], ["second row is long enough to fund the marker"], ["third row"]],
    });
    let largest_prefix_without_marker = json!({
        "plan_rows": [["first row"], ["second row is long enough to fund the marker"]],
    });
    let limit = encoded_size(&largest_prefix_without_marker).unwrap();

    let bounded = enforce_response_budget(response, limit).unwrap();

    assert_eq!(bounded["plan_rows"].as_array().unwrap().len(), 1);
    assert_eq!(bounded["truncated"], true);
    assert!(encoded_size(&bounded).unwrap() <= limit);
}

#[test]
fn row_arrays_are_counted_without_allocating_a_serialized_copy() {
    let response = json!({"rows": [["value"]]});
    let encoded = serde_json::to_vec(&response).unwrap();
    let count = encoded_size(&response).unwrap();

    assert_eq!(count, encoded.len());
    assert_eq!(response["rows"][0][0], Value::String("value".into()));
}
