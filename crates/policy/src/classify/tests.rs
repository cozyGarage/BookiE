use super::*;

#[test]
#[ignore = "prints timings measured for #571; compare exact revisions"]
fn profile_current_policy_analysis_paths() {
    use std::hint::black_box;
    use std::time::Instant;

    const WARMUP: usize = 1_000;
    const ITERATIONS: usize = 10_000;
    const SAMPLES: usize = 5;

    let masks = SensitivePatterns::new(&["*pan*".to_owned(), "*email*".to_owned()]);
    let cases = [
        (
            "select_join_projection",
            "SELECT p.id, p.card_pan, a.email FROM payments p JOIN accounts a ON a.id = p.account_id WHERE p.state = 'open'",
        ),
        (
            "joined_update",
            "UPDATE payments p SET state = 'closed' FROM accounts a WHERE a.id = p.account_id AND a.region = 'eu'",
        ),
        (
            "cte_window_join",
            "WITH ranked AS (SELECT p.account_id, p.amount, row_number() OVER (PARTITION BY p.account_id ORDER BY p.created_at DESC) AS position FROM payments p JOIN accounts a ON a.id = p.account_id WHERE a.region = 'eu') SELECT account_id, amount FROM ranked WHERE position = 1",
        ),
        (
            "nested_subqueries",
            "SELECT a.id FROM accounts a WHERE EXISTS (SELECT 1 FROM payments p WHERE p.account_id = a.id AND p.amount > (SELECT avg(p2.amount) FROM payments p2 WHERE p2.account_id = a.id))",
        ),
        (
            "mixed_script",
            "SELECT id, card_pan FROM payments WHERE state = 'open'; UPDATE payments SET state = 'closed' WHERE state = 'expired'",
        ),
    ];

    fn median_ns_per_call(mut operation: impl FnMut()) -> u128 {
        for _ in 0..WARMUP {
            operation();
        }
        let mut samples = Vec::with_capacity(SAMPLES);
        for _ in 0..SAMPLES {
            let started = Instant::now();
            for _ in 0..ITERATIONS {
                operation();
            }
            samples.push(started.elapsed().as_nanos() / ITERATIONS as u128);
        }
        samples.sort_unstable();
        samples[SAMPLES / 2]
    }

    eprintln!("path,case,median_ns_per_call,iterations_per_sample,samples");
    for (name, sql) in cases {
        let sql = black_box(sql);
        let classify_ns = median_ns_per_call(|| {
            black_box(super::classify(sql, "postgres"));
        });
        let analysis_ns = median_ns_per_call(|| {
            black_box(super::analyze_statement(sql, "postgres", Some(&masks)));
        });
        eprintln!("classify,{name},{classify_ns},{ITERATIONS},{SAMPLES}");
        eprintln!("full_analysis,{name},{analysis_ns},{ITERATIONS},{SAMPLES}");
    }
}

#[test]
fn mongodb_find_shell_is_a_read_and_write_shell_stays_a_write() {
    for command in [
        "db.people.find({})",
        "db.people.find()",
        r#"db.people.find({"team":"core"}).limit(10)"#,
        r#"db["my-coll"].find({}).skip(1).limit(5)"#,
    ] {
        let facts = classify(command, "mongodb");
        assert_eq!(facts.class, StatementClass::Select, "{command}");
        assert!(!facts.writes(), "{command}");
        assert!(facts.effects.contains(Effects::READS), "{command}");
    }
    for command in [
        "db.people.insertOne({\"name\":\"x\"})",
        "db.people.deleteMany({})",
        "db.people.updateOne({}, {\"$set\":{\"a\":1}})",
        "db.people.drop()",
        "NOT A MONGO COMMAND",
    ] {
        assert!(classify(command, "mongodb").writes(), "{command}");
    }
}

#[test]
fn redis_only_classifies_known_read_commands_as_reads() {
    assert_eq!(
        classify("SELECT \"Value\" FROM \"db12\" WHERE \"Key\" = ?", "redis").class,
        StatementClass::Select
    );
    assert!(classify("SELECT 1", "redis").writes());
    for command in [
        "GET k",
        "MGET a b",
        "TYPE k",
        "TTL k",
        "HGET h f",
        "HGETALL h",
        "LRANGE l 0 -1",
        "SMEMBERS s",
        "ZRANGE z 0 -1",
        "XRANGE x - +",
        "SCAN 0",
        "PING",
    ] {
        assert_eq!(classify(command, "redis").class, StatementClass::Select, "{command}");
    }
    for command in [
        "SET k v",
        "DEL k",
        "EVAL 'return 1' 0",
        "UNKNOWN k",
        "GET\"SET\" k",
        "GET \"unterminated",
    ] {
        assert!(classify(command, "redis").writes(), "{command}");
    }
}

#[test]
fn select_is_read() {
    let f = classify("SELECT * FROM users WHERE id = 1", "postgres");
    assert!(!f.writes());
    assert_eq!(f.class, StatementClass::Select);
    assert!(f.tables.iter().any(|t| t.contains("users")));
}

#[test]
fn guard_analysis_supplies_classification_masking_and_blast_radius_from_one_parse() {
    let patterns = crate::mask::SensitivePatterns::new(&["pan".to_owned()]);
    let read = analyze_statement("SELECT pan AS p FROM cards", "postgres", Some(&patterns));
    assert!(read.facts.effects.contains(Effects::READS));
    assert_eq!(read.sensitive_positions, Some(vec![true]));
    assert!(read.blast_radius.is_none());

    let mutation = analyze_statement("UPDATE cards SET pan = 'x' WHERE id = 1", "postgres", Some(&patterns));
    assert!(mutation.facts.effects.contains(Effects::WRITES_ROWS));
    assert!(mutation.sensitive_positions.is_none());
    assert!(matches!(
        mutation.blast_radius,
        Some(blast_radius::BlastRadiusRewrite::CountQuery(_))
    ));
    assert_eq!(mutation.known_statement_rows, vec![None]);

    let insert = analyze_statement("INSERT INTO cards (pan) VALUES ('x')", "postgres", Some(&patterns));
    assert_eq!(insert.known_statement_rows, vec![Some(1)]);
    assert_eq!(insert.blast_radius, Some(blast_radius::BlastRadiusRewrite::Known(1)));
}

#[test]
fn clickhouse_backslash_string_does_not_hide_a_sensitive_projection() {
    let patterns = crate::mask::SensitivePatterns::new(&["*password*".to_owned()]);
    let analysis = analyze_statement(
        r#"SELECT 'x\'' , password AS p FROM users -- '"#,
        "clickhouse",
        Some(&patterns),
    );

    assert_eq!(analysis.sensitive_positions, Some(vec![false, true]));
}

#[test]
fn mysql_no_backslash_escapes_does_not_hide_a_following_write() {
    let facts = classify(r#"SELECT 'x\'; DELETE FROM users WHERE id = 1 -- '"#, "mysql");

    assert!(facts.writes(), "{facts:?}");
}

#[test]
fn insert_is_mutating_dml() {
    let f = classify("INSERT INTO t (a) VALUES (1)", "postgres");
    assert!(f.writes());
    assert_eq!(f.class, StatementClass::Insert);
    assert!(
        f.contains_mutating_dml(),
        "an unbounded INSERT ... SELECT must still be subject to a blast-radius check"
    );
}

#[test]
fn grant_copy_and_merge_name_their_targets() {
    let grant = classify("GRANT ALL ON payments TO evil", "postgres");
    assert_eq!(grant.tables, vec!["payments".to_string()]);
    assert_eq!(grant.class, StatementClass::Ddl);

    let revoke = classify("REVOKE ALL ON payments FROM evil", "postgres");
    assert_eq!(revoke.tables, vec!["payments".to_string()]);

    let copy_from = classify("COPY payments FROM '/tmp/x.csv'", "postgres");
    assert_eq!(copy_from.tables, vec!["payments".to_string()]);

    let copy_to = classify("COPY payments TO STDOUT", "postgres");
    assert_eq!(copy_to.tables, vec!["payments".to_string()]);

    let merge = classify(
        "MERGE INTO payments USING staged ON payments.id = staged.id WHEN MATCHED THEN DELETE",
        "postgres",
    );
    assert_eq!(merge.tables, vec!["payments".to_string()]);
    assert!(
        merge.contains_unknown_write(),
        "MERGE stays on the fail-closed catch-all"
    );

    let create_fn = classify(
        "CREATE FUNCTION audit_hook() RETURNS void AS $$ SELECT 1 $$ LANGUAGE sql",
        "postgres",
    );
    assert_eq!(create_fn.tables, vec!["audit_hook".to_string()]);
}

#[test]
fn delete_without_where() {
    let f = classify("DELETE FROM payments", "postgres");
    assert!(f.writes());
    assert_eq!(f.class, StatementClass::Delete);
    assert!(!f.has_where);
}

#[test]
fn update_with_where() {
    let f = classify("UPDATE payments SET status = 'ok' WHERE id = 1", "postgres");
    assert!(f.writes());
    assert_eq!(f.class, StatementClass::Update);
    assert!(f.has_where);
}

#[test]
fn data_modifying_cte_is_write() {
    let sql = "WITH d AS (DELETE FROM payments WHERE id = 1 RETURNING *) SELECT * FROM d";
    let f = classify(sql, "postgres");
    assert!(f.writes(), "data-modifying CTE must report writes=true: {f:?}");
}

#[test]
fn values_and_recursive_values_cte_are_reads() {
    for sql in [
        "VALUES (1), (2)",
        "WITH RECURSIVE counter(value) AS (VALUES(0) UNION ALL SELECT value + 1 FROM counter WHERE value < 10) SELECT sum(value) FROM counter",
    ] {
        let facts = classify(sql, "sqlite");
        assert_eq!(facts.class, StatementClass::Select, "SQL: {sql}, facts: {facts:?}");
        assert!(!facts.writes(), "SQL: {sql}, facts: {facts:?}");
    }
}

#[test]
fn insert_select_cte_write() {
    let sql = "WITH x AS (INSERT INTO t(a) VALUES (1) RETURNING a) SELECT * FROM x";
    let f = classify(sql, "postgres");
    assert!(f.writes());
}

#[test]
fn multi_statement_flagged() {
    let f = classify("SELECT 1; DELETE FROM t", "postgres");
    assert!(f.is_multi_statement);
    assert!(f.writes());
}

#[test]
fn mixed_script_preserves_ddl_in_both_orders() {
    for sql in [
        "DROP TABLE protected_data; INSERT INTO audit_log VALUES (1)",
        "INSERT INTO audit_log VALUES (1); DROP TABLE protected_data",
    ] {
        let facts = classify(sql, "postgres");
        assert!(facts.contains_ddl(), "SQL: {sql}");
    }
}

#[test]
fn mixed_script_preserves_unknown_writes_in_both_orders() {
    for sql in [
        "SET session_replication_role = replica; INSERT INTO jobs(id) VALUES (1)",
        "INSERT INTO jobs(id) VALUES (1); SET session_replication_role = replica",
    ] {
        let facts = classify(sql, "postgres");
        assert!(facts.contains_unknown_write(), "SQL: {sql}");
    }
}

#[test]
fn mixed_script_preserves_unscoped_dml_in_both_orders() {
    for sql in [
        "DELETE FROM protected_data; CREATE TABLE replacement(id integer)",
        "CREATE TABLE replacement(id integer); DELETE FROM protected_data",
    ] {
        let facts = classify(sql, "postgres");
        assert!(facts.contains_mutating_dml(), "SQL: {sql}");
        assert!(facts.contains_unscoped_dml, "SQL: {sql}");
    }
}

#[test]
fn parse_failure_fail_closed() {
    let f = classify("SELECCT * FROM", "postgres");
    assert_eq!(f.class, StatementClass::Unparseable);
    assert!(f.writes());
    assert!(f.parse_error.is_some());
}

#[test]
fn truncate_is_ddl_write() {
    let f = classify("TRUNCATE TABLE payments", "postgres");
    assert!(f.writes() && f.contains_mutating_dml() && f.contains_unscoped_dml);
    assert_eq!(f.class, StatementClass::Ddl);
}

#[test]
fn broader_schema_and_privilege_changes_are_ddl() {
    for sql in [
        "CREATE SCHEMA reporting",
        "CREATE SEQUENCE job_ids",
        "CREATE FUNCTION answer() RETURNS integer LANGUAGE SQL AS 'SELECT 42'",
        "GRANT SELECT ON TABLE jobs TO analyst",
        "REVOKE SELECT ON TABLE jobs FROM analyst",
    ] {
        let facts = classify(sql, "postgres");
        assert!(facts.contains_ddl(), "SQL: {sql}, facts: {facts:?}");
    }
}

#[test]
fn restarting_a_sequence_is_a_governed_write() {
    let facts = classify("ALTER SEQUENCE \"public\".\"job_ids\" RESTART WITH 42", "postgres");
    assert_eq!(facts.class, StatementClass::Ddl, "{facts:?}");
    assert_eq!(facts.tables, ["public.job_ids"]);
    assert!(facts.contains_ddl(), "{facts:?}");
}

#[test]
fn sequence_restart_fallback_requires_one_complete_statement() {
    for sql in [
        "ALTER SEQUENCE job_ids RESTART WITH 42; DROP TABLE users",
        "ALTER SEQUENCE job_ids RESTART WITH 42 extra",
        "ALTER SEQUENCE job_ids RESTART WITH",
    ] {
        let facts = classify(sql, "postgres");
        assert_eq!(facts.class, StatementClass::Unparseable, "{facts:?}");
        assert!(facts.writes(), "{facts:?}");
    }
    let facts = classify("ALTER SEQUENCE job_ids RESTART WITH 42", "mysql");
    assert_eq!(facts.class, StatementClass::Unparseable, "{facts:?}");
    for sql in [
        "ALTER SEQUENCE job_ids RESTART",
        "ALTER SEQUENCE job_ids RESTART WITH -42;",
    ] {
        assert_eq!(classify(sql, "postgres").class, StatementClass::Ddl, "{sql}");
    }
}

#[test]
fn mysql_delete() {
    let f = classify("DELETE FROM t WHERE id = 1", "mysql");
    assert_eq!(f.class, StatementClass::Delete);
    assert!(f.has_where);
}

#[test]
fn mysql_executable_comment_cannot_hide_a_file_write_from_policy() {
    for sql in [
        "SELECT 'payload' /*! INTO OUTFILE '/tmp/bookiee-policy.csv' */",
        "SELECT 1 /*M!100100 INTO OUTFILE '/tmp/bookiee-policy.csv' */",
    ] {
        let facts = classify(sql, "mysql");
        assert_eq!(facts.class, StatementClass::Unparseable, "SQL: {sql}, facts: {facts:?}");
        assert!(facts.writes(), "SQL: {sql}, facts: {facts:?}");
    }

    for sql in [
        "SELECT '/*! INTO OUTFILE ''/tmp/file'' */'",
        "SELECT 1 /* INTO OUTFILE '/tmp/file' */",
    ] {
        let facts = classify(sql, "mysql");
        assert_eq!(facts.class, StatementClass::Select, "SQL: {sql}, facts: {facts:?}");
        assert!(!facts.writes(), "SQL: {sql}, facts: {facts:?}");
    }
}

#[test]
fn postgres_unicode_escaped_identifier_cannot_hide_a_name_from_policy() {
    for sql in [
        r#"SELECT U&"pg_terminate\005Fbackend"(pid) FROM pg_stat_activity"#,
        r#"SELECT u&"p\0061n" AS x FROM cards"#,
        r#"SELECT U&"p!0061n" UESCAPE '!' FROM cards"#,
        r#"SELECT t.U&"p\0061n" FROM cards t"#,
    ] {
        let facts = classify(sql, "postgres");
        assert_eq!(facts.class, StatementClass::Unparseable, "SQL: {sql}, facts: {facts:?}");
        assert!(facts.writes(), "SQL: {sql}, facts: {facts:?}");
    }

    for sql in [
        r#"SELECT u & "flags" FROM t"#,
        r#"SELECT U&'d\0061ta'"#,
        r#"SELECT 'U&"pan"'"#,
        r#"SELECT cpu&"mask" FROM t"#,
        r#"SELECT "U"&"flags" FROM t"#,
        r#"SELECT u/**/&"flags" FROM t"#,
    ] {
        let facts = classify(sql, "postgres");
        assert_eq!(facts.class, StatementClass::Select, "SQL: {sql}, facts: {facts:?}");
        assert!(!facts.writes(), "SQL: {sql}, facts: {facts:?}");
    }
}

#[test]
fn mssql_update() {
    let f = classify("UPDATE dbo.t SET a = 1 WHERE a = 2", "mssql");
    assert_eq!(f.class, StatementClass::Update);
    assert!(f.has_where);
}

#[test]
fn postgres_terminate_backend_is_administrative() {
    let facts = classify("SELECT pg_terminate_backend(42)", "postgres");
    assert_eq!(facts.class, StatementClass::Administrative);
    assert!(facts.writes());
}

#[test]
fn postgres_side_effecting_functions_are_administrative() {
    for sql in [
        "SELECT pg_promote()",
        "SELECT nextval('jobs_id_seq')",
        "SELECT setval('jobs_id_seq', 10)",
        "SELECT pg_advisory_lock(42)",
        "SELECT pg_try_advisory_lock(42)",
        "SELECT pg_wal_replay_pause()",
        "SELECT pg_wal_replay_resume()",
        "SELECT set_config('work_mem', '64MB', false)",
        "SELECT pg_file_write('/tmp/x', 'y', false)",
        "SELECT pg_file_unlink('/tmp/x')",
        "SELECT dblink_open('c', 'select 1')",
        "SELECT dblink_fetch('c', 10)",
        "SELECT dblink_connect_u('c', 'dbname=x')",
        "SELECT pg_stat_statements_reset()",
    ] {
        let facts = classify(sql, "postgres");
        assert_eq!(facts.class, StatementClass::Administrative, "SQL: {sql}");
        assert!(facts.writes(), "SQL: {sql}");
    }
}

#[test]
fn sqlite_fileio_functions_are_administrative() {
    for sql in [
        "SELECT writefile('/home/user/.bashrc', 'evil')",
        "SELECT readfile('/etc/shadow')",
        "SELECT load_extension('/tmp/evil.so')",
    ] {
        let facts = classify(sql, "sqlite");
        assert_eq!(facts.class, StatementClass::Administrative, "SQL: {sql}");
        assert!(facts.writes(), "SQL: {sql}");
    }
    let facts = classify("SELECT writefile(a, b) FROM t", "postgres");
    assert_ne!(facts.class, StatementClass::Administrative);
}

#[test]
fn clickhouse_unknown_functions_are_administrative() {
    for sql in [
        "SELECT app.purge_old_orders()",
        "SELECT run_external_script('cleanup')",
        "SELECT * FROM app.external_rows()",
        "SELECT dictGet('users', 'name', toUInt64(1))",
        "SELECT file('secrets.txt')",
        "SELECT sleep(3)",
    ] {
        let facts = classify(sql, "clickhouse");
        assert_eq!(
            facts.class,
            StatementClass::Administrative,
            "SQL: {sql}, facts: {facts:?}"
        );
        assert!(facts.writes(), "SQL: {sql}, facts: {facts:?}");
    }
    for sql in [
        "SELECT count() FROM orders",
        "SELECT lower(name), toString(id) FROM orders",
        "SELECT getSetting('readonly'), map('a', 1) FROM orders",
        "SELECT toUnixTimestamp64Milli(ts), toTypeName(ts) FROM orders",
        "SELECT number FROM numbers(10)",
        "SELECT URLHierarchy(url) FROM orders",
        "SELECT uniq(user_id), quantile(0.9)(latency) FROM events",
        "SELECT toStartOfDay(ts), dateDiff('day', ts, now()), countIf(ok) FROM events GROUP BY 1",
        "SELECT arrayMap(x -> x * 2, values), splitByChar(',', tags), formatReadableSize(bytes) FROM events",
        "SELECT uniqIf(user_id, ok), quantileState(0.5)(latency) FROM events",
    ] {
        let facts = classify(sql, "clickhouse");
        assert_eq!(facts.class, StatementClass::Select, "SQL: {sql}, facts: {facts:?}");
        assert!(!facts.writes(), "SQL: {sql}, facts: {facts:?}");
    }
}

#[test]
fn clickhouse_unregistered_function_alias_is_administrative() {
    let facts = classify("SELECT to_date('2025-01-01')", "clickhouse");

    assert_eq!(facts.class, StatementClass::Administrative);
    assert!(facts.writes());
}

#[test]
fn clickhouse_table_function_allowlist_does_not_allow_scalar_calls() {
    let table_function = classify("SELECT number FROM numbers(10)", "clickhouse");
    assert_eq!(table_function.class, StatementClass::Select);
    assert!(!table_function.writes());

    let scalar_function = classify("SELECT numbers(10)", "clickhouse");
    assert_eq!(scalar_function.class, StatementClass::Administrative);
    assert!(scalar_function.writes());
}

#[test]
fn administrative_function_nested_in_expression_is_detected() {
    let facts = classify("SELECT coalesce(pg_cancel_backend(42), false)", "postgres");
    assert_eq!(facts.class, StatementClass::Administrative);
    assert!(facts.writes());
}

#[test]
fn administrative_function_in_predicate_is_detected() {
    let facts = classify("SELECT 1 WHERE pg_terminate_backend(42)", "postgres");
    assert_eq!(facts.class, StatementClass::Administrative);
    assert!(facts.writes());
}

#[test]
fn administrative_function_name_in_literal_or_comment_is_not_a_call() {
    for sql in [
        "SELECT 'pg_terminate_backend(42)'",
        "SELECT 1 -- pg_terminate_backend(42)",
        "SELECT 1 /* pg_terminate_backend(42) */",
    ] {
        let facts = classify(sql, "postgres");
        assert_eq!(facts.class, StatementClass::Select, "SQL: {sql}");
        assert!(!facts.writes(), "SQL: {sql}");
    }
}

#[test]
fn mysql_kill_is_administrative() {
    let facts = classify("KILL 42", "mysql");
    assert_eq!(facts.class, StatementClass::Administrative);
    assert!(facts.writes());
}

#[test]
fn plain_explain_of_a_select_is_a_read() {
    let facts = classify("EXPLAIN SELECT id FROM users", "postgres");
    assert_eq!(facts.class, StatementClass::Select);
    assert!(!facts.writes());
    assert!(!facts.contains_unknown_write());
    assert_eq!(facts.tables, vec!["users".to_string()]);
}

#[test]
fn plain_explain_of_a_write_does_not_execute_it() {
    let facts = classify("EXPLAIN DELETE FROM users", "postgres");
    assert_eq!(facts.class, StatementClass::Select);
    assert!(!facts.writes());
    assert!(!facts.contains_mutating_dml());
    assert!(!facts.contains_unscoped_dml);
}

#[test]
fn explain_verbose_of_a_select_is_a_read() {
    let facts = classify("EXPLAIN (VERBOSE) SELECT id FROM users", "postgres");
    assert_eq!(facts.class, StatementClass::Select);
    assert!(!facts.writes());
}

#[test]
fn explain_analyze_keeps_the_inner_statement_facts() {
    let facts = classify("EXPLAIN ANALYZE DELETE FROM users", "postgres");
    assert_eq!(facts.class, StatementClass::Delete);
    assert!(facts.writes());
    assert!(facts.contains_mutating_dml());
    assert!(facts.contains_unscoped_dml);
    assert_eq!(facts.tables, vec!["users".to_string()]);
}

#[test]
fn explain_with_a_parenthesized_analyze_option_is_a_write() {
    let facts = classify("EXPLAIN (ANALYZE) UPDATE users SET name = 'x'", "postgres");
    assert_eq!(facts.class, StatementClass::Update);
    assert!(facts.writes());
    assert!(facts.contains_unscoped_dml);
}

#[test]
fn explain_with_analyze_disabled_is_a_read() {
    for sql in [
        "EXPLAIN (ANALYZE false) DELETE FROM users",
        "EXPLAIN (ANALYZE off) DELETE FROM users",
        "EXPLAIN (ANALYZE 0) DELETE FROM users",
    ] {
        let facts = classify(sql, "postgres");
        assert_eq!(facts.class, StatementClass::Select, "SQL: {sql}");
        assert!(!facts.writes(), "SQL: {sql}");
    }
}

#[test]
fn describe_table_is_a_read() {
    let facts = classify("DESCRIBE users", "mysql");
    assert_eq!(facts.class, StatementClass::Select);
    assert!(!facts.writes());
}

#[test]
fn only_a_provable_read_skips_the_write_capability_check() {
    for sql in ["SELECT 1", "SELECT id FROM t WHERE id = 1"] {
        assert!(!statement_requires_write_capability(sql, "postgres"), "{sql}");
    }
    for sql in [
        "DELETE FROM t WHERE id = 1",
        "CREATE TABLE t (id int)",
        "SELECT pg_read_file('/etc/passwd')",
        "COPY t TO PROGRAM 'sh'",
        "this is not sql at all",
        "",
    ] {
        assert!(statement_requires_write_capability(sql, "postgres"), "{sql}");
    }
}

#[test]
fn a_single_read_has_no_write_session_file_or_admin_effect() {
    for sql in [
        "SELECT * FROM accounts",
        "SELECT lower(name) FROM accounts WHERE id = 1",
    ] {
        assert!(classify(sql, "postgres").is_single_read(), "{sql}");
    }
    for sql in [
        "SELECT 1; SELECT 2",
        "SELECT * FROM accounts FOR UPDATE",
        "DELETE FROM accounts",
        "SELECT set_config('search_path', 'x', false)",
        "SELECT pg_read_file('/etc/hostname')",
        "SELECT pg_terminate_backend(1)",
    ] {
        assert!(!classify(sql, "postgres").is_single_read(), "{sql}");
    }
}

#[test]
fn oracle_stored_functions_are_not_plain_reads() {
    for sql in [
        "SELECT bookie_it.delayed_write() FROM dual",
        "SELECT delayed_write() FROM dual",
    ] {
        let facts = classify(sql, "oracle");
        assert_eq!(
            facts.class,
            StatementClass::Administrative,
            "SQL: {sql}, facts: {facts:?}"
        );
        assert!(facts.writes(), "SQL: {sql}, facts: {facts:?}");
    }
}

#[test]
fn oracle_syntax_keywords_before_a_parenthesis_are_not_function_calls() {
    for sql in [
        "SELECT id FROM orders WHERE id IN (1, 2)",
        "SELECT id FROM orders WHERE id NOT IN (1, 2)",
        "SELECT o.id FROM orders o WHERE o.id IN (SELECT i.order_id FROM items i)",
        "SELECT o.id FROM orders o WHERE EXISTS (SELECT 1 FROM items i WHERE i.order_id = o.id)",
        "WITH c AS (SELECT id FROM orders) SELECT c.id FROM c",
        "SELECT id, COUNT(*) OVER (PARTITION BY total) FROM orders",
        "SELECT id FROM orders WHERE total > ALL (SELECT total FROM items)",
    ] {
        let facts = classify(sql, "oracle");
        assert_eq!(facts.class, StatementClass::Select, "SQL: {sql}, facts: {facts:?}");
        assert!(!facts.writes(), "SQL: {sql}, facts: {facts:?}");
    }
    for sql in [
        "SELECT id FROM orders WHERE id IN (audit_pkg.log_and_return(1))",
        "SELECT \"IN\"(1) FROM dual",
        "SELECT pkg.in(1) FROM dual",
    ] {
        assert!(classify(sql, "oracle").writes(), "{sql}");
    }
}

#[test]
fn oracle_insert_and_update_syntax_before_a_parenthesis_is_not_a_call() {
    for (sql, class) in [
        ("INSERT INTO orders (id) VALUES (1)", StatementClass::Insert),
        (
            "INSERT INTO app.orders (id, total) VALUES (1, 2)",
            StatementClass::Insert,
        ),
        ("INSERT INTO orders (id) SELECT id FROM items", StatementClass::Insert),
        (
            "UPDATE orders SET (id, total) = (SELECT 1, 2 FROM dual)",
            StatementClass::Update,
        ),
        (
            "MERGE INTO orders o USING items s ON (o.id = s.order_id) WHEN NOT MATCHED THEN INSERT (id) VALUES (s.order_id)",
            StatementClass::Other,
        ),
    ] {
        let facts = classify(sql, "oracle");
        assert_eq!(facts.class, class, "SQL: {sql}, facts: {facts:?}");
    }
    for sql in [
        "INSERT INTO orders (id) VALUES (audit_pkg.log_and_return(1))",
        "INSERT INTO orders (id) VALUES (app.audit(1))",
        "UPDATE orders SET total = audit(1)",
        "INSERT INTO orders (id) SELECT app.into(1) FROM dual",
    ] {
        assert_eq!(classify(sql, "oracle").class, StatementClass::Administrative, "{sql}");
    }
}

#[test]
fn common_oracle_builtins_remain_reads_but_qualified_calls_need_governance() {
    for sql in [
        "SELECT COUNT(*) FROM dual",
        "SELECT LOWER('BOOKIE'), NVL(NULL, 1), TO_CHAR(SYSDATE, 'YYYY') FROM dual",
    ] {
        assert_eq!(classify(sql, "oracle").class, StatementClass::Select, "{sql}");
    }

    let facts = classify("SELECT SYS.STANDARD.UPPER('bookie') FROM dual", "oracle");
    assert_eq!(facts.class, StatementClass::Administrative);
    assert!(facts.writes());
}

const DATA_MODIFYING_SUBQUERIES: [&str; 3] = [
    "WITH d AS (DELETE FROM x RETURNING 1) SELECT * FROM d",
    "WITH u AS (UPDATE x SET a = 1 RETURNING a) SELECT a FROM u",
    "SELECT 1 INTO scratch",
];

#[test]
fn a_data_modifying_subquery_inside_any_all_or_some_is_a_write() {
    for inner in DATA_MODIFYING_SUBQUERIES {
        for comparison in ["= ANY", "= ALL", "= SOME", "> ANY", "<> ALL"] {
            for position in ["WHERE", "HAVING"] {
                let sql = format!("SELECT a FROM t GROUP BY a {position} a {comparison} ({inner})");
                let facts = classify(&sql, "postgres");
                assert!(facts.writes(), "{sql}: {facts:?}");
            }
        }
    }
}

#[test]
fn a_data_modifying_subquery_inside_a_projection_or_join_comparison_is_a_write() {
    for inner in DATA_MODIFYING_SUBQUERIES {
        for sql in [
            format!("SELECT a = ANY ({inner}) FROM t"),
            format!("SELECT * FROM t JOIN u ON t.a = ANY ({inner})"),
            format!("SELECT * FROM t WHERE NOT (a = ALL ({inner}))"),
        ] {
            let facts = classify(&sql, "postgres");
            assert!(facts.writes(), "{sql}: {facts:?}");
        }
    }
}

#[test]
fn a_read_only_subquery_inside_any_all_or_some_stays_a_read() {
    for comparison in ["= ANY", "= ALL", "= SOME", "> ANY"] {
        let sql = format!("SELECT a FROM t WHERE a {comparison} (SELECT id FROM u WHERE u.k > 1)");
        let facts = classify(&sql, "postgres");
        assert!(!facts.writes(), "{sql}: {facts:?}");
        assert_eq!(facts.class, StatementClass::Select, "{sql}");
    }
}

#[test]
fn a_write_nested_in_any_subquery_clauses_that_classification_does_not_scan_is_still_a_write() {
    let write = "(WITH d AS (DELETE FROM x RETURNING 1) SELECT * FROM d)";
    for clause in [
        format!("SELECT 1 ORDER BY (SELECT 1 FROM {write} z)"),
        format!("SELECT 1 LIMIT (SELECT 1 FROM {write} z)"),
        format!("SELECT 1 GROUP BY (SELECT 1 FROM {write} z)"),
        format!("SELECT 1 OFFSET (SELECT 1 FROM {write} z)"),
        format!("SELECT 1 FROM generate_series(1, (SELECT 1 FROM {write} z))"),
        format!("SELECT 1 WHERE 1 = ANY (SELECT 1 FROM {write} z)"),
    ] {
        let sql = format!("SELECT * FROM t WHERE a = ANY ({clause})");
        let facts = classify(&sql, "postgres");
        assert!(facts.writes(), "{sql}: {facts:?}");
    }
}

#[test]
fn a_locking_read_inside_any_all_or_some_is_a_write_in_a_transaction_script_too() {
    for lock in ["FOR UPDATE", "FOR SHARE"] {
        for comparison in ["= ANY", "= ALL", "= SOME"] {
            for wrapper in ["BEGIN; {} ; COMMIT", "START TRANSACTION; {} ; COMMIT", "{}"] {
                let statement = format!("SELECT * FROM t WHERE a {comparison} (SELECT a FROM x {lock})");
                let sql = wrapper.replace("{}", &statement);
                let facts = classify(&sql, "postgres");
                assert!(facts.writes(), "{sql}: {facts:?}");
            }
        }
    }
}

#[test]
fn each_nested_query_is_classified_once() {
    for template in [
        "SELECT * FROM ({}) AS d",
        "SELECT ({}) AS v",
        "SELECT coalesce(({}), 0)",
        "SELECT * FROM a JOIN ({}) AS d ON true",
    ] {
        let mut sql = "SELECT 1".to_owned();
        for _ in 0..12 {
            sql = template.replace("{}", &sql);
        }
        let parsed = ParsedSql::new(&sql, "postgres");
        let statements = parsed.statements().unwrap();
        super::query_walks::reset();
        let details = classify_statement(&statements[0]);
        assert_eq!(details.class, StatementClass::Select, "{template}");
        assert_eq!(super::query_walks::count(), 13, "{template}");
    }
}
#[test]
fn mysql_table_comment_fallback_rejects_trailing_or_ambiguous_sql() {
    for sql in [
        "ALTER TABLE `sales`.`orders` COMMENT = 'owner''s note'",
        "ALTER TABLE `sales`.`orders` COMMENT = '' ;",
        "ALTER TABLE t COMMENT = 'issue #12 -- /* text */'",
    ] {
        let facts = classify(sql, "mysql");
        assert_eq!(facts.class, StatementClass::Ddl, "{sql}: {facts:?}");
        assert!(facts.contains_ddl());
    }
    for sql in [
        "ALTER TABLE t COMMENT = 'x'; SELECT 1",
        "ALTER TABLE t COMMENT = 'x' DROP COLUMN secret",
        "ALTER TABLE a.b.c COMMENT = 'x'",
        "ALTER TABLE t COMMENT = 'x\\y'",
        "ALTER TABLE t COMMENT = 'x' /*! , DROP COLUMN secret */",
        "ALTER TABLE t COMMENT = 'x' # trailing comment",
    ] {
        assert_eq!(classify(sql, "mysql").class, StatementClass::Unparseable, "{sql}");
    }
}

#[test]
fn clickhouse_scalar_with_is_a_read() {
    for sql in [
        "WITH 1 AS one SELECT one",
        "WITH now() - INTERVAL 1 DAY AS since SELECT count() FROM events WHERE ts > since",
        "WITH (SELECT max(id) FROM events) AS top SELECT * FROM events WHERE id = top",
    ] {
        let facts = classify(sql, "clickhouse");
        assert_eq!(facts.class, StatementClass::Select, "{sql}: {facts:?}");
        assert!(!facts.writes(), "{sql}: {facts:?}");
    }
}

#[test]
fn clickhouse_scalar_with_still_sees_a_following_write_and_refuses_bad_text() {
    let facts = classify("WITH 1 AS one SELECT one; DROP TABLE events", "clickhouse");
    assert!(facts.writes(), "{facts:?}");
    assert_eq!(
        classify("WITH 1 AS one", "clickhouse").class,
        StatementClass::Unparseable
    );
    assert_eq!(
        classify("WITH 1 AS one SELECT one", "postgres").class,
        StatementClass::Unparseable
    );
}

#[test]
fn a_tsql_block_is_classified_by_what_it_contains_not_as_a_transaction() {
    for sql in [
        "BEGIN DELETE FROM accounts; END",
        "BEGIN UPDATE accounts SET balance = 0 END",
        "BEGIN EXEC sp_executesql N'DROP TABLE t' END",
    ] {
        let facts = classify(sql, "mssql");
        assert!(facts.writes(), "{sql}: {facts:?}");
    }
    assert_eq!(
        classify("BEGIN TRANSACTION", "mssql").class,
        StatementClass::Transaction
    );
}

#[test]
fn clickhouse_lake_and_cluster_table_functions_are_external_sources() {
    for function in [
        "icebergLocal('/var/lib/clickhouse/x')",
        "icebergS3('http://internal/x')",
        "deltaLakeLocal('/x')",
        "paimonS3('http://internal/x')",
        "s3Cluster('c', 'http://internal/x')",
        "ytsaurus('http://internal', '//t', 'a Int32')",
    ] {
        let sql = format!("SELECT * FROM {function}");
        assert!(classify(&sql, "clickhouse").writes(), "{sql}");
    }
    assert!(!classify("SELECT URLHierarchy(u) FROM t", "clickhouse").writes());
}

#[test]
fn postgres_functions_that_write_index_pages_or_statistics_are_not_reads() {
    for sql in [
        "SELECT brin_summarize_new_values('idx')",
        "SELECT gin_clean_pending_list('idx')",
        "SELECT pg_restore_relation_stats('relation', 't'::regclass)",
        "SELECT pg_import_system_collations('public')",
    ] {
        assert!(classify(sql, "postgres").writes(), "{sql}");
    }
}

#[test]
fn sqlite_fileio_directory_and_zip_functions_touch_the_host() {
    for sql in [
        "SELECT name FROM fsdir('/home')",
        "SELECT name FROM zipfile('/tmp/a.zip')",
    ] {
        assert!(classify(sql, "sqlite").writes(), "{sql}");
    }
}

#[test]
fn a_clickhouse_scalar_with_containing_an_escaped_string_cannot_hide_a_write() {
    let facts = classify(
        r"WITH 'x\\' AS a SELECT 1; DROP TABLE t; SELECT 'y' AS b SELECT 2",
        "clickhouse",
    );
    assert!(facts.writes(), "{facts:?}");
}
