pub fn parse_process_id(text: &str) -> Option<i64> {
    text.trim().parse::<i64>().ok().filter(|id| *id > 0)
}

pub fn cancel_statement(driver_id: &str, process_id: i64) -> Option<String> {
    if process_id <= 0 {
        return None;
    }
    match driver_id {
        "postgres" => Some(format!("SELECT pg_cancel_backend({process_id});")),
        "mysql" => Some(format!("KILL QUERY {process_id};")),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{cancel_statement, parse_process_id};

    #[test]
    fn a_process_id_is_a_positive_whole_number() {
        assert_eq!(parse_process_id(" 4242 "), Some(4242));
        for bad in ["0", "-3", "1.5", "pid", ""] {
            assert_eq!(parse_process_id(bad), None, "{bad}");
        }
    }

    #[test]
    fn postgres_and_mysql_name_only_positive_process_ids() {
        assert_eq!(
            cancel_statement("postgres", 4242).as_deref(),
            Some("SELECT pg_cancel_backend(4242);")
        );
        assert_eq!(cancel_statement("mysql", 7).as_deref(), Some("KILL QUERY 7;"));
        for driver_id in ["sqlite", "mongodb", "redis", "clickhouse", "mssql", ""] {
            assert_eq!(cancel_statement(driver_id, 1), None, "{driver_id}");
        }
        for process_id in [0, -1] {
            assert_eq!(cancel_statement("postgres", process_id), None, "{process_id}");
            assert_eq!(cancel_statement("mysql", process_id), None, "{process_id}");
        }
    }

    #[test]
    fn generated_cancellation_statements_remain_single_administrative_writes() {
        for (driver, process_id) in [("postgres", 42), ("mysql", 42)] {
            let sql = cancel_statement(driver, process_id).unwrap();
            let facts = bookie_policy::classify(&sql, driver);
            assert_eq!(facts.class, bookie_policy::StatementClass::Administrative, "{sql}");
            assert!(facts.writes(), "{sql}");
            assert_eq!(bookie_core::sql_lex::split_statements(&sql, driver).len(), 1, "{sql}");
        }
    }
}
