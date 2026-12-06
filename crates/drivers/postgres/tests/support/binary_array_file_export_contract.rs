#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use bookie_core::Value;

use crate::{connect, start_pg};

#[tokio::test]
#[ignore = "requires docker"]
async fn value_contract_bytea_array_escape_output_rebinds_across_output_settings() {
    let (_container, options) = start_pg().await;
    let connection = connect(options).await;
    let mut transaction = connection.begin().await.unwrap();
    transaction.execute("SET LOCAL bytea_output = 'escape'").await.unwrap();
    let output_setting = transaction
        .query("SELECT current_setting('bytea_output')")
        .await
        .unwrap();
    assert_eq!(output_setting.rows[0][0], Value::Text("escape".into()));
    let expression = "ARRAY[decode('00ff275c', 'hex'), decode('', 'hex'), NULL::bytea]::bytea[]";
    let result = transaction
        .query(&format!("SELECT {expression}::text AS value"))
        .await
        .unwrap();
    assert_eq!(result.columns[0].data_type, "TEXT");
    let Value::Text(array_text) = &result.rows[0][0] else {
        panic!("escape-format bytea[] must remain text: {:?}", result.rows[0][0]);
    };

    let native = transaction
        .query(&format!(
            "SELECT pg_typeof({expression})::text, {expression}::text, \
                    array_to_json({expression})::text, encode(array_send({expression}), 'hex')"
        ))
        .await
        .unwrap();
    assert_eq!(native.rows[0][0], Value::Text("bytea[]".into()));
    assert_eq!(native.rows[0][1], Value::Text(array_text.clone()));
    assert!(
        array_text.contains("\\\\000"),
        "escape-form bytea array text: {array_text:?}"
    );
    assert!(
        array_text.contains("\\\\377"),
        "escape-form bytea array text: {array_text:?}"
    );

    let bytes = transaction
        .query(&format!(
            "SELECT ord::bigint, encode(element, 'hex') \
             FROM unnest({expression}) WITH ORDINALITY AS items(element, ord) ORDER BY ord"
        ))
        .await
        .unwrap();
    assert_eq!(
        bytes.rows,
        vec![
            vec![Value::Int(1), Value::Text("00ff275c".into())],
            vec![Value::Int(2), Value::Text(String::new())],
            vec![Value::Int(3), Value::Null],
        ]
    );

    let rebound = transaction
        .query_params(
            "SELECT array_to_json($1::text::bytea[])::text, \
                    encode(array_send($1::text::bytea[]), 'hex')",
            std::slice::from_ref(&result.rows[0][0]),
        )
        .await
        .unwrap();
    assert_eq!(rebound.rows[0], native.rows[0][2..4]);

    transaction.execute("SET LOCAL bytea_output = 'hex'").await.unwrap();
    let output_setting = transaction
        .query("SELECT current_setting('bytea_output')")
        .await
        .unwrap();
    assert_eq!(output_setting.rows[0][0], Value::Text("hex".into()));
    let rebound_after_switch = transaction
        .query_params(
            "SELECT pg_typeof($1::text::bytea[])::text, \
                    encode(array_send($1::text::bytea[]), 'hex')",
            std::slice::from_ref(&result.rows[0][0]),
        )
        .await
        .unwrap();
    assert_eq!(rebound_after_switch.rows[0][0], Value::Text("bytea[]".into()));
    assert_eq!(rebound_after_switch.rows[0][1], native.rows[0][3]);
    transaction.rollback().await.unwrap();
}
