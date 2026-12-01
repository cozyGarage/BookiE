#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use bookie_core::sql_lex::{copy_in_parts, is_copy_from_stdin, skip_span, split_statements, statement_at_cursor};
use proptest::prelude::*;

const DRIVERS: [&str; 7] = ["postgres", "mysql", "sqlite", "mssql", "clickhouse", "duckdb", "oracle"];

fn driver() -> impl Strategy<Value = &'static str> {
    prop::sample::select(DRIVERS.to_vec())
}

fn hostile_sql() -> impl Strategy<Value = String> {
    let piece = prop::sample::select(vec![
        "'",
        "\"",
        "`",
        "$",
        "$$",
        "$a$",
        "$a",
        "--",
        "/*",
        "*/",
        "/*/",
        "#",
        "\\",
        "[",
        "]",
        ";",
        "\n",
        "\r\n",
        " ",
        "E'",
        "e'",
        "x",
        "1",
        "SELECT",
        "COPY t FROM STDIN;\n",
        "\\.",
        "é",
        "日本",
        "😀",
        "\u{0}",
        "\u{301}",
    ]);
    prop::collection::vec(piece, 0..40).prop_map(|pieces| pieces.concat())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn splitting_never_panics_and_keeps_text_from_the_input(sql in hostile_sql(), driver in driver()) {
        for statement in split_statements(&sql, driver) {
            prop_assert!(sql.contains(statement.as_str()), "{statement:?} is not part of {sql:?}");
        }
    }

    #[test]
    fn a_skipped_span_makes_progress_and_stays_on_a_character_boundary(sql in hostile_sql(), driver in driver()) {
        for (start, _) in sql.char_indices() {
            let rest = &sql[start..];
            if let Some(length) = skip_span(rest, driver) {
                prop_assert!(length >= 1, "no progress at {start} of {sql:?}");
                prop_assert!(length <= rest.len(), "span past the end at {start} of {sql:?}");
                prop_assert!(rest.is_char_boundary(length), "span splits a character at {start} of {sql:?}");
            }
        }
    }

    #[test]
    fn the_statement_at_any_cursor_is_text_from_the_input(
        sql in hostile_sql(),
        driver in driver(),
        cursor in 0usize..200,
    ) {
        if let Some(statement) = statement_at_cursor(&sql, driver, cursor) {
            prop_assert!(sql.contains(statement.as_str()), "{statement:?} is not part of {sql:?}");
        }
    }

    #[test]
    fn copy_detection_never_panics(sql in hostile_sql(), driver in driver()) {
        let _ = is_copy_from_stdin(&sql, driver);
        if let Some(copy) = copy_in_parts(&sql, driver) {
            prop_assert!(sql.contains(copy.command), "{:?} is not part of {sql:?}", copy.command);
        }
    }
}
