use super::*;
use crate::classify::classify;
use crate::config::{PolicyConfig, WritePolicy};

fn env_policy(environment: Environment) -> EnvPolicy {
    PolicyConfig::default().for_environment(environment)
}

fn has_rule(decision: &Decision, expected: &str) -> bool {
    decision.rule_name().split('+').any(|rule| rule == expected)
}

#[test]
fn blast_radius_limit_is_inclusive_and_unknown_estimates_are_not_allowed() {
    let policy = EnvPolicy {
        agent_writes: WritePolicy::Allow,
        blast_radius_max_rows: Some(10),
        human_approve_writes: false,
        ..env_policy(Environment::Local)
    };
    let facts = classify("UPDATE items SET value = 1 WHERE id > 0", "postgres");
    let agent = Principal::Agent {
        token: "test".into(),
        client: None,
        model: None,
    };
    for (rows, agent_rule, human_rule) in [
        (Some(9), "agent_write_allow", "human_write_allow"),
        (Some(10), "agent_write_allow", "human_write_allow"),
        (Some(11), "blast_radius_exceeded", "blast_radius_approve"),
        (None, "blast_radius_unknown", "blast_radius_unknown"),
    ] {
        let agent_decision = evaluate(&agent, Environment::Local, &facts, false, &policy, rows);
        let human_decision = evaluate(
            &Principal::human_gui(),
            Environment::Local,
            &facts,
            false,
            &policy,
            rows,
        );
        assert_eq!(agent_decision.rule_name(), agent_rule);
        assert_eq!(human_decision.rule_name(), human_rule);
        let within_limit = rows.is_some_and(|rows| rows <= 10);
        assert_eq!(agent_decision.is_allow(), within_limit);
        assert_eq!(human_decision.is_allow(), within_limit);
        if !within_limit {
            assert!(matches!(agent_decision, Decision::Deny { .. }));
            assert!(matches!(human_decision, Decision::RequireApproval { .. }));
        }
    }
}

#[test]
fn dangerous_effects_join_with_write_rules_instead_of_being_skipped() {
    let human = Principal::human_gui();
    let local = env_policy(Environment::Local);
    let staging = env_policy(Environment::Staging);
    for sql in [
        "COPY items TO PROGRAM 'echo unsafe'",
        "MERGE INTO items USING staged ON items.id = staged.id WHEN MATCHED THEN DELETE",
    ] {
        for (environment, policy) in [(Environment::Local, &local), (Environment::Staging, &staging)] {
            let decision = evaluate(&human, environment, &classify(sql, "postgres"), false, policy, None);
            assert!(
                matches!(decision, Decision::RequireApproval { .. }),
                "{environment:?}: {sql}: {decision:?}"
            );
        }
    }

    let local_truncate = evaluate(
        &human,
        Environment::Local,
        &classify("TRUNCATE TABLE items", "postgres"),
        false,
        &local,
        None,
    );
    assert!(matches!(local_truncate, Decision::RequireApproval { .. }));
    assert!(has_rule(&local_truncate, "human_unscoped_dml"));
    let Decision::RequireApproval { reason, .. } = local_truncate else {
        panic!("TRUNCATE must require approval in Local");
    };
    assert!(reason.contains("TRUNCATE"), "{reason}");
    assert!(matches!(
        evaluate(
            &human,
            Environment::Staging,
            &classify("TRUNCATE TABLE items", "postgres"),
            false,
            &staging,
            None,
        ),
        Decision::RequireApproval { .. }
    ));

    let policies = PolicyConfig::default().for_environment(Environment::Local);
    let scripts = [
        "COPY items TO PROGRAM 'echo unsafe'; MERGE INTO items USING staged ON items.id = staged.id WHEN MATCHED THEN DELETE",
        "MERGE INTO items USING staged ON items.id = staged.id WHEN MATCHED THEN DELETE; COPY items TO PROGRAM 'echo unsafe'",
    ];
    let decisions = scripts.map(|sql| {
        let analysis = classify(sql, "postgres");
        evaluate_with_effects(&human, Environment::Local, &analysis, false, &policies, None)
    });
    assert_eq!(decisions[0], decisions[1]);
    assert_eq!(decisions[0].rule_name(), "human_dangerous_effect_approval");
}

#[test]
fn dangerous_effect_verdict_keeps_the_blast_radius_rule_and_reason() {
    let analysis = classify("DELETE FROM items WHERE pg_terminate_backend(pid)", "postgres");
    assert!(analysis.effects.contains(Effects::ADMIN));
    assert!(analysis.contains_mutating_dml());

    let policy = EnvPolicy {
        human_approve_writes: false,
        blast_radius_max_rows: Some(1),
        ..env_policy(Environment::Local)
    };
    let decision = evaluate_with_effects(
        &Principal::human_gui(),
        Environment::Local,
        &analysis,
        false,
        &policy,
        Some(10),
    );

    assert!(matches!(decision, Decision::RequireApproval { .. }), "{decision:?}");
    assert_eq!(
        decision.rule_name(),
        "blast_radius_approve+human_dangerous_effect_approval"
    );
    let Decision::RequireApproval { reason, .. } = decision else {
        panic!("the joined verdict must require approval");
    };
    assert!(reason.contains("would affect 10 rows"), "{reason}");
    assert!(
        reason.contains("administrative, host-access or unknown write effects"),
        "{reason}"
    );
}

#[test]
fn host_file_reads_do_not_take_the_plain_read_allow_path() {
    let analysis = classify("SELECT read_text('/etc/passwd')", "duckdb");
    assert!(analysis.effects.contains(Effects::HOST_OR_FILE_ACCESS));
    assert!(!analysis.effects.writes());
    assert!(!analysis.writes());

    let local = EnvPolicy {
        human_approve_writes: false,
        ..env_policy(Environment::Local)
    };
    let decision = evaluate_with_effects(
        &Principal::human_gui(),
        Environment::Local,
        &analysis,
        false,
        &local,
        None,
    );
    assert!(matches!(decision, Decision::RequireApproval { .. }), "{decision:?}");
    assert_eq!(decision.rule_name(), "human_dangerous_effect_approval");

    let agent_policy = EnvPolicy {
        agent_writes: WritePolicy::Allow,
        ..local
    };
    let agent = Principal::Agent {
        token: "test".into(),
        client: None,
        model: None,
    };
    let agent_decision = evaluate_with_effects(&agent, Environment::Local, &analysis, false, &agent_policy, None);
    assert!(
        matches!(
            agent_decision,
            Decision::Deny { ref rule, .. } if rule == "agent_host_access_denied"
        ),
        "agents with database-write access still may not read host files: {agent_decision:?}"
    );
}

#[test]
fn joined_verdict_is_independent_of_rule_evaluation_order_and_keeps_rule_names() {
    let allow = Decision::Allow {
        rule: "read_allow".into(),
    };
    let require_a = Decision::RequireApproval {
        rule: "human_ddl_approve".into(),
        reason: "DDL requires confirmation".into(),
        preview: Some("tables: a".into()),
    };
    let require_b = Decision::RequireApproval {
        rule: "human_write_approve".into(),
        reason: "writes require confirmation".into(),
        preview: None,
    };
    let deny = Decision::Deny {
        rule: "connection_read_only".into(),
        message: "connection is read-only".into(),
    };
    let orders = [
        vec![allow.clone(), require_a.clone(), require_b.clone(), deny.clone()],
        vec![deny.clone(), require_b.clone(), allow.clone(), require_a.clone()],
        vec![require_a.clone(), deny.clone(), require_b.clone(), allow.clone()],
        vec![require_b, allow, deny, require_a],
    ];
    let decisions = orders.map(|order| {
        Decision::join_all(order).unwrap_or(Decision::Allow {
            rule: "missing_join_result".into(),
        })
    });
    assert!(decisions.iter().all(|decision| decision == &decisions[0]));
    assert_eq!(decisions[0].rule_name(), "connection_read_only");
    assert!(matches!(decisions[0], Decision::Deny { .. }));

    let first = Decision::RequireApproval {
        rule: "human_ddl_approve".into(),
        reason: "DDL requires confirmation".into(),
        preview: Some("tables: a".into()),
    };
    let second = Decision::RequireApproval {
        rule: "human_write_approve".into(),
        reason: "writes require confirmation".into(),
        preview: None,
    };
    let forward = Decision::join_all([first.clone(), second.clone()]).unwrap_or(Decision::Allow {
        rule: "missing_join_result".into(),
    });
    let reverse = Decision::join_all([second, first]).unwrap_or(Decision::Allow {
        rule: "missing_join_result".into(),
    });
    assert_eq!(forward, reverse);
    assert_eq!(forward.rule_name(), "human_ddl_approve+human_write_approve");
}

fn refusal_message(sql: &str, driver: &str) -> String {
    match shared_connection_decision(sql, driver, &classify(sql, driver)) {
        Some(Decision::Deny { message, .. }) => message,
        other => panic!("{driver}: {sql} was not refused: {other:?}"),
    }
}

#[test]
fn a_statement_that_starts_a_transaction_implicitly_is_refused_by_name() {
    for (sql, driver, named) in [
        ("SET autocommit=0", "mysql", "SET autocommit=0"),
        ("XA START 'x1'", "mysql", "XA START"),
        ("SET IMPLICIT_TRANSACTIONS ON", "mssql", "SET IMPLICIT_TRANSACTIONS ON"),
    ] {
        let message = refusal_message(sql, driver);
        assert!(message.contains(named), "{driver}: {sql} was refused with: {message}");
        assert!(
            !message.contains("BEGIN, COMMIT and ROLLBACK"),
            "{driver}: {sql} was refused as if it were BEGIN, COMMIT or ROLLBACK: {message}"
        );
        assert!(
            message.contains("Begin transaction"),
            "{driver}: {sql} does not point to Begin transaction: {message}"
        );
    }
}

#[test]
fn a_lone_begin_keeps_the_transaction_control_message() {
    assert!(refusal_message("BEGIN", "postgres").contains("BEGIN, COMMIT and ROLLBACK"));
}

#[test]
fn a_lone_transaction_statement_is_refused_and_a_whole_transaction_batch_is_not() {
    for (sql, driver) in [
        ("BEGIN", "postgres"),
        ("START TRANSACTION", "mysql"),
        ("COMMIT", "postgres"),
        ("ROLLBACK", "sqlite"),
        ("BEGIN TRANSACTION", "mssql"),
    ] {
        let decision = shared_connection_decision(sql, driver, &classify(sql, driver));
        assert_eq!(
            decision.map(|d| d.rule_name().to_string()).as_deref(),
            Some("transaction_control_needs_session"),
            "{driver}: {sql}"
        );
    }
    let batch = classify(
        "BEGIN TRANSACTION; UPDATE items SET v = 1 WHERE id = 1; ROLLBACK",
        "mssql",
    );
    assert!(
        shared_connection_decision(
            "BEGIN TRANSACTION; UPDATE items SET v = 1 WHERE id = 1; ROLLBACK",
            "mssql",
            &batch
        )
        .is_none()
    );
    assert!(shared_connection_decision("SELECT 1", "postgres", &classify("SELECT 1", "postgres")).is_none());
}

#[test]
fn shared_batches_must_not_leave_an_explicit_transaction_open() {
    let cases = [
        ("BEGIN; UPDATE items SET v = 1 WHERE id = 1", "postgres", true),
        ("BEGIN; SELECT 1", "postgres", true),
        ("BEGIN; UPDATE items SET v = 1 WHERE id = 1; COMMIT", "postgres", false),
        (
            "BEGIN; UPDATE items SET v = 1 WHERE id = 1; ROLLBACK",
            "postgres",
            false,
        ),
        ("BEGIN; SELECT 1; COMMIT AND CHAIN", "postgres", true),
        (
            "BEGIN; UPDATE items SET v = 1 WHERE id = 1; BEGIN; COMMIT",
            "postgres",
            true,
        ),
        ("UPDATE items SET v = 1 WHERE id = 1; COMMIT", "postgres", true),
        ("BEGIN; SELECT 'COMMIT; BEGIN'; COMMIT", "postgres", false),
        ("BEGIN; /* COMMIT */ SELECT 1; COMMIT", "postgres", false),
        (
            "START TRANSACTION; CREATE TABLE transaction_ddl (id INT); COMMIT",
            "mysql",
            true,
        ),
    ];
    for (sql, driver, denied) in cases {
        let decision = shared_connection_decision(sql, driver, &classify(sql, driver));
        assert_eq!(decision.is_some(), denied, "{driver}: {sql}");
    }
}

#[test]
fn human_unscoped_and_ddl_approval_survive_permissive_write_defaults() {
    let policy = EnvPolicy {
        human_approve_writes: false,
        human_approve_ddl: true,
        blast_radius_max_rows: None,
        ..env_policy(Environment::Local)
    };
    for (sql, expected) in [
        ("DELETE FROM items", "human_unscoped_dml"),
        ("DROP TABLE items", "human_ddl_approve"),
    ] {
        let decision = evaluate(
            &Principal::human_gui(),
            Environment::Local,
            &classify(sql, "postgres"),
            false,
            &policy,
            Some(1),
        );
        assert!(matches!(decision, Decision::RequireApproval { .. }));
        assert!(!decision.is_allow());
        assert_eq!(decision.rule_name(), expected);
    }
}

#[test]
fn deny_write_policy_denies_every_agent_write_route() {
    let policy = EnvPolicy {
        agent_writes: WritePolicy::Deny,
        ..env_policy(Environment::Prod)
    };
    for sql in [
        "UPDATE t SET a = 1 WHERE id = 1",
        "DELETE FROM t WHERE id = 1",
        "CREATE TABLE t (id int)",
        "INSERT INTO t VALUES (1)",
    ] {
        let facts = classify(sql, "postgres");
        let Some(decision) = Decision::join_all(evaluate_agent_write_decisions(
            Environment::Prod,
            &facts,
            &policy,
            Some(1),
        )) else {
            panic!("{sql} produced no verdict");
        };
        let Decision::Deny { rule, .. } = &decision else {
            panic!("{sql} produced {decision:?}");
        };
        assert!(
            rule.split('+').any(|name| name == "agent_writes_denied"),
            "{sql}: {rule}"
        );
        if facts.contains_ddl() {
            assert!(rule.split('+').any(|name| name == "agent_ddl_denied"), "{sql}: {rule}");
        }
    }
}

#[test]
fn agent_denied_on_prod_write() {
    let facts = classify("DELETE FROM t WHERE id = 1", "postgres");
    let d = evaluate(
        &Principal::Agent {
            token: "tok".into(),
            client: Some("cursor".into()),
            model: None,
        },
        Environment::Prod,
        &facts,
        false,
        &env_policy(Environment::Prod),
        Some(1),
    );
    assert!(matches!(d, Decision::Deny { .. }), "{d:?}");
}

#[test]
fn human_allowed_local_write() {
    let facts = classify("UPDATE t SET a = 1 WHERE id = 1", "postgres");
    let d = evaluate(
        &Principal::human_gui(),
        Environment::Local,
        &facts,
        false,
        &env_policy(Environment::Local),
        Some(1),
    );
    assert!(d.is_allow(), "{d:?}");
    assert_eq!(d.rule_name(), "human_write_allow");
}

#[test]
fn read_only_connection_blocks_write() {
    let facts = classify("DELETE FROM t WHERE id = 1", "postgres");
    let d = evaluate(
        &Principal::human_gui(),
        Environment::Local,
        &facts,
        true,
        &env_policy(Environment::Local),
        None,
    );
    assert!(matches!(d, Decision::Deny { ref rule, .. } if rule == "connection_read_only"));
    assert!(!d.is_allow(), "denial is not authorization");
    assert_eq!(d.rule_name(), "connection_read_only");
}

#[test]
fn read_only_mongodb_allows_find_and_denies_write_shell() {
    let policy = env_policy(Environment::Local);
    let find = classify("db.people.find({})", "mongodb");
    let allowed = evaluate(&Principal::human_gui(), Environment::Local, &find, true, &policy, None);
    assert!(allowed.is_allow(), "{allowed:?}");

    let write = classify("db.people.insertOne({\"name\":\"x\"})", "mongodb");
    let denied = evaluate(&Principal::human_gui(), Environment::Local, &write, true, &policy, None);
    assert!(matches!(denied, Decision::Deny { ref rule, .. } if rule == "connection_read_only"));
}

#[test]
fn read_only_connection_denies_select_into() {
    let facts = classify("SELECT * INTO backup FROM accounts", "postgres");
    let read_only = evaluate(
        &Principal::human_gui(),
        Environment::Local,
        &facts,
        true,
        &env_policy(Environment::Local),
        None,
    );
    assert_eq!(read_only.rule_name(), "connection_read_only");
    assert!(!read_only.is_allow(), "{read_only:?}");
}

#[test]
fn agent_unparseable_denied() {
    let facts = classify("NOT SQL AT ALL !!!", "postgres");
    let d = evaluate(
        &Principal::Agent {
            token: "t".into(),
            client: None,
            model: None,
        },
        Environment::Dev,
        &facts,
        false,
        &env_policy(Environment::Dev),
        None,
    );
    assert!(matches!(d, Decision::Deny { .. }));
}

#[test]
fn read_only_human_cannot_approve_unparseable_sql() {
    let facts = classify("NOT SQL AT ALL !!!", "postgres");
    let decision = evaluate(
        &Principal::human_gui(),
        Environment::Prod,
        &facts,
        true,
        &env_policy(Environment::Prod),
        None,
    );
    assert!(matches!(decision, Decision::Deny { ref rule, .. } if rule == "connection_read_only"));
}

#[test]
fn agent_cannot_terminate_postgres_session() {
    let facts = classify("SELECT pg_terminate_backend(42)", "postgres");
    let decision = evaluate(
        &Principal::Agent {
            token: "token".into(),
            client: None,
            model: None,
        },
        Environment::Local,
        &facts,
        false,
        &env_policy(Environment::Local),
        None,
    );
    assert!(matches!(decision, Decision::Deny { ref rule, .. } if rule == "agent_admin_denied"));
}

#[test]
fn agent_cannot_call_postgres_side_effecting_function() {
    let facts = classify("SELECT nextval('jobs_id_seq')", "postgres");
    let decision = evaluate(
        &Principal::Agent {
            token: "token".into(),
            client: None,
            model: None,
        },
        Environment::Local,
        &facts,
        false,
        &env_policy(Environment::Local),
        None,
    );
    assert!(matches!(decision, Decision::Deny { ref rule, .. } if rule == "agent_admin_denied"));
}

#[test]
fn read_only_connection_blocks_postgres_side_effecting_function() {
    let facts = classify("SELECT nextval('jobs_id_seq')", "postgres");
    let decision = evaluate(
        &Principal::human_gui(),
        Environment::Local,
        &facts,
        true,
        &env_policy(Environment::Local),
        None,
    );
    assert!(matches!(decision, Decision::Deny { ref rule, .. } if rule == "connection_read_only"));
}

#[test]
fn agent_cannot_hide_ddl_in_mixed_script() {
    let facts = classify(
        "DROP TABLE protected_data; INSERT INTO audit_log VALUES (1)",
        "postgres",
    );
    let mut policy = EnvPolicy::local_defaults();
    policy.agent_writes = WritePolicy::Allow;
    policy.agent_allow_multi_statement = true;
    policy.agent_allow_ddl = false;
    let decision = evaluate(
        &Principal::Agent {
            token: "token".into(),
            client: None,
            model: None,
        },
        Environment::Local,
        &facts,
        false,
        &policy,
        None,
    );
    assert!(matches!(decision, Decision::Deny { .. }));
    assert!(has_rule(&decision, "agent_ddl_denied"), "{decision:?}");
}

#[test]
fn agent_cannot_hide_scoped_dml_blast_radius_in_mixed_script() {
    let facts = classify(
        "UPDATE protected_data SET value = 'x' WHERE tenant_id = 42; INSERT INTO audit_log VALUES (1)",
        "postgres",
    );
    let mut policy = EnvPolicy::local_defaults();
    policy.agent_writes = WritePolicy::Allow;
    policy.agent_allow_multi_statement = true;
    let decision = evaluate(
        &Principal::Agent {
            token: "token".into(),
            client: None,
            model: None,
        },
        Environment::Local,
        &facts,
        false,
        &policy,
        None,
    );
    assert!(matches!(decision, Decision::Deny { ref rule, .. } if rule == "blast_radius_unknown"));
}

#[test]
fn human_scoped_dml_blast_radius_in_mixed_script_requires_approval() {
    let facts = classify(
        "UPDATE protected_data SET value = 'x' WHERE tenant_id = 42; INSERT INTO audit_log VALUES (1)",
        "postgres",
    );
    let decision = evaluate(
        &Principal::human_gui(),
        Environment::Local,
        &facts,
        false,
        &env_policy(Environment::Local),
        None,
    );
    assert!(matches!(decision, Decision::RequireApproval { ref rule, .. } if rule == "blast_radius_unknown"));
}

#[test]
fn agent_cannot_hide_unscoped_dml_in_mixed_script() {
    let facts = classify(
        "CREATE TABLE replacement(id integer); DELETE FROM protected_data",
        "postgres",
    );
    let mut policy = EnvPolicy::local_defaults();
    policy.agent_writes = WritePolicy::Allow;
    policy.agent_allow_multi_statement = true;
    policy.agent_allow_ddl = true;
    let decision = evaluate(
        &Principal::Agent {
            token: "token".into(),
            client: None,
            model: None,
        },
        Environment::Local,
        &facts,
        false,
        &policy,
        None,
    );
    assert!(matches!(decision, Decision::Deny { .. }));
    assert!(has_rule(&decision, "agent_no_unscoped_dml"), "{decision:?}");
}

#[test]
fn agent_cannot_run_or_hide_unclassified_write() {
    for sql in [
        "SET application_name = 'agent'",
        "SET session_replication_role = replica; INSERT INTO jobs(id) VALUES (1)",
        "INSERT INTO jobs(id) VALUES (1); SET session_replication_role = replica",
    ] {
        let facts = classify(sql, "postgres");
        let mut policy = EnvPolicy::local_defaults();
        policy.agent_writes = WritePolicy::Allow;
        policy.agent_allow_multi_statement = true;
        let decision = evaluate(
            &Principal::Agent {
                token: "token".into(),
                client: None,
                model: None,
            },
            Environment::Local,
            &facts,
            false,
            &policy,
            None,
        );
        assert!(
            matches!(decision, Decision::Deny { .. }),
            "SQL: {sql}, decision: {decision:?}"
        );
        assert!(
            has_rule(&decision, "agent_unknown_write_denied"),
            "SQL: {sql}, decision: {decision:?}"
        );
    }
}

#[test]
fn agent_denied_when_blast_radius_unknown() {
    let facts = classify("DELETE FROM t WHERE id = 1", "postgres");
    let d = evaluate(
        &Principal::Agent {
            token: "tok".into(),
            client: None,
            model: None,
        },
        Environment::Dev,
        &facts,
        false,
        &env_policy(Environment::Dev),
        None,
    );
    assert!(
        matches!(d, Decision::Deny { ref rule, .. } if rule == "blast_radius_unknown"),
        "{d:?}"
    );
}

#[test]
fn human_requires_approval_when_blast_radius_unknown() {
    let facts = classify("DELETE FROM t WHERE id = 1", "postgres");
    let d = evaluate(
        &Principal::human_gui(),
        Environment::Staging,
        &facts,
        false,
        &env_policy(Environment::Staging),
        None,
    );
    assert!(
        matches!(d, Decision::RequireApproval { ref rule, .. } if rule == "blast_radius_unknown"),
        "{d:?}"
    );
}

#[test]
fn connection_override_policy_is_used_directly() {
    let facts = classify("DELETE FROM t WHERE id = 1", "postgres");
    let mut override_policy = EnvPolicy::prod_defaults();
    override_policy.agent_writes = WritePolicy::Allow;
    let d = evaluate(
        &Principal::Agent {
            token: "tok".into(),
            client: None,
            model: None,
        },
        Environment::Prod,
        &facts,
        false,
        &override_policy,
        Some(1),
    );
    assert!(d.is_allow(), "{d:?}");
}

fn human_decision(sql: &str, driver: &str) -> Decision {
    evaluate(
        &Principal::human_gui(),
        Environment::Local,
        &classify(sql, driver),
        false,
        &env_policy(Environment::Local),
        None,
    )
}

#[test]
fn read_only_show_statements_run_without_a_prompt_on_a_local_connection() {
    for sql in [
        "SHOW STATUS LIKE 'Ssl_cipher'",
        "SHOW VARIABLES LIKE 'max_connections'",
        "SHOW TABLES",
        "SHOW CREATE TABLE items",
        "SHOW COLUMNS FROM items",
        "SHOW DATABASES",
        "SHOW PROCESSLIST",
    ] {
        let decision = human_decision(sql, "mysql");
        assert!(
            matches!(decision, Decision::Allow { .. }),
            "{sql} was held: {decision:?}"
        );
    }
}

#[test]
fn statements_that_are_not_recognised_reads_keep_their_prompt() {
    for sql in [
        "SHOW STATUS LIKE",
        "FLUSH TABLES",
        "SET GLOBAL max_connections = 1",
        "LOAD DATA INFILE 'x' INTO TABLE t",
    ] {
        let decision = human_decision(sql, "mysql");
        assert!(
            matches!(decision, Decision::RequireApproval { .. }),
            "{sql} was not held: {decision:?}"
        );
    }
}

#[test]
fn the_approval_text_of_a_copy_unit_hides_its_data_and_other_statements_are_unchanged() {
    let unit = "COPY t (id, note) FROM STDIN;\n1\tpaid; DROP TABLE t\n\\.";
    let shown = approval_text(unit);
    assert!(shown.starts_with("COPY t (id, note) FROM STDIN;"), "{shown}");
    assert!(
        shown.contains("[COPY data: ") && !shown.contains("DROP TABLE"),
        "{shown}"
    );
    for sql in ["SELECT 1", "COPY t TO STDOUT", "INSERT INTO t VALUES (1)"] {
        assert_eq!(approval_text(sql), sql);
    }
}
