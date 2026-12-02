use super::*;

fn store(directory: &tempfile::TempDir) -> SnippetStore {
    SnippetStore::load_at(directory.path().join("snippets.json"))
}

#[test]
fn a_snippet_survives_a_restart_and_lists_in_name_order() {
    let directory = tempfile::tempdir().unwrap();
    let snippets = store(&directory);
    snippets.save("sel", "SELECT * FROM $0 LIMIT 100;").unwrap();
    snippets.save("Count", "SELECT count(*) FROM $0;").unwrap();
    snippets.flush().unwrap();

    let reopened = store(&directory);
    let names: Vec<String> = reopened.list().into_iter().map(|snippet| snippet.name).collect();
    assert_eq!(names, ["Count", "sel"]);
    assert_eq!(reopened.get("SEL").unwrap().body, "SELECT * FROM $0 LIMIT 100;");
}

#[test]
fn live_handles_opened_for_one_path_do_not_overwrite_each_others_updates() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("snippets.json");
    let first = SnippetStore::load_at(path.clone());
    let second = SnippetStore::load_at(path.clone());

    first.save("alpha", "SELECT 1").unwrap();
    second
        .import_json(r#"{"version":1,"snippets":[{"name":"beta","body":"SELECT 2"}]}"#)
        .unwrap();
    first.flush().unwrap();
    second.flush().unwrap();
    drop(first);
    drop(second);

    let reopened = SnippetStore::load_at(path);
    let names: Vec<String> = reopened.list().into_iter().map(|snippet| snippet.name).collect();
    assert_eq!(names, ["alpha", "beta"]);
}

#[test]
fn saving_under_an_existing_name_replaces_it_whatever_the_case() {
    let directory = tempfile::tempdir().unwrap();
    let snippets = store(&directory);
    snippets.save("Top", "SELECT 1").unwrap();
    snippets.save("top", "SELECT 2").unwrap();
    let listed = snippets.list();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].body, "SELECT 2");
    assert_eq!(listed[0].name, "top");
}

#[test]
fn a_deleted_snippet_is_gone_after_a_restart() {
    let directory = tempfile::tempdir().unwrap();
    let snippets = store(&directory);
    snippets.save("a", "SELECT 1").unwrap();
    assert_eq!(snippets.delete("A"), Ok(true));
    assert_eq!(snippets.delete("a"), Ok(false));
    snippets.flush().unwrap();
    assert!(store(&directory).list().is_empty());
}

#[test]
fn names_and_bodies_outside_the_limits_are_refused() {
    let directory = tempfile::tempdir().unwrap();
    let snippets = store(&directory);
    for name in ["", "   ", "bad\nname", &"x".repeat(MAX_NAME_CHARS + 1)] {
        assert!(snippets.save(name, "SELECT 1").is_err(), "{name:?}");
    }
    assert!(snippets.save("empty", "  \n ").is_err());
    assert!(snippets.save("big", &"x".repeat(MAX_BODY_BYTES + 1)).is_err());
    assert!(snippets.list().is_empty());
}

#[test]
fn the_snippet_count_is_bounded() {
    let directory = tempfile::tempdir().unwrap();
    let snippets = store(&directory);
    for index in 0..MAX_SNIPPETS {
        snippets.save(&format!("s{index}"), "SELECT 1").unwrap();
    }
    assert!(snippets.save("one too many", "SELECT 1").is_err());
    assert!(
        snippets.save("s0", "SELECT 2").is_ok(),
        "replacing an existing name is not growth"
    );
}

#[test]
fn hand_edited_entries_that_break_the_rules_are_not_offered() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("snippets.json");
    std::fs::write(
        &path,
        r#"{"ok": {"name": "ok", "body": "SELECT 1"},
            "wrong-key": {"name": "Other", "body": "SELECT 2"},
            "empty": {"name": "empty", "body": ""}}"#,
    )
    .unwrap();
    let names: Vec<String> = SnippetStore::load_at(path).list().into_iter().map(|s| s.name).collect();
    assert_eq!(names, ["ok"]);
}

#[test]
fn expansion_puts_the_cursor_at_the_marker_and_removes_it() {
    let expansion = expand("SELECT * FROM $0 LIMIT 10;").unwrap();
    assert_eq!(expansion.text, "SELECT * FROM  LIMIT 10;");
    assert_eq!(expansion.cursor, "SELECT * FROM ".len());
}

#[test]
fn expansion_without_a_marker_leaves_the_cursor_at_the_end() {
    let expansion = expand("SELECT 1;").unwrap();
    assert_eq!((expansion.text.as_str(), expansion.cursor), ("SELECT 1;", 9));
}

#[test]
fn expansion_resolves_tab_stop_defaults_and_mirrored_repeats() {
    let expansion = expand("SELECT ${1:id} FROM ${2:table} WHERE ${1} = $0").unwrap();
    assert_eq!(expansion.text, "SELECT id FROM table WHERE id = ");
    assert_eq!(expansion.cursor, expansion.text.len());
    assert_eq!(
        expansion.tab_stops.iter().map(|stop| stop.index).collect::<Vec<_>>(),
        [1, 2, 0]
    );
    let mirrors = &expansion.tab_stops[0].ranges;
    assert_eq!(mirrors.len(), 2);
    assert!(mirrors.iter().all(|range| &expansion.text[range.clone()] == "id"));
}

#[test]
fn saving_rejects_unclosed_and_nested_tab_stops_without_changing_the_store() {
    let directory = tempfile::tempdir().unwrap();
    let snippets = store(&directory);
    snippets.save("keep", "SELECT 1").unwrap();

    for body in ["SELECT ${1:column", "SELECT ${1:${2:column}}"] {
        let error = snippets.save("bad", body).expect_err(body);
        assert!(error.contains("byte"), "{error}");
    }

    assert!(snippets.get("bad").is_none());
    assert_eq!(snippets.list().len(), 1);
}

#[test]
fn a_doubled_dollar_is_a_literal_dollar_and_only_the_first_marker_counts() {
    let expansion = expand("SELECT '$$5' $0 $0 $x").unwrap();
    assert_eq!(expansion.text, "SELECT '$5'   $x");
    assert_eq!(expansion.cursor, "SELECT '$5' ".len());
}

#[test]
fn the_cursor_offset_is_a_byte_offset_on_a_character_boundary() {
    let expansion = expand("-- ünï\n$0").unwrap();
    assert!(expansion.text.is_char_boundary(expansion.cursor));
    assert_eq!(expansion.cursor, "-- ünï\n".len());
}

#[test]
fn expansion_never_runs_anything_or_reads_the_environment() {
    let expansion = expand("$HOME ${USER} $(whoami) `id`").unwrap();
    assert_eq!(expansion.text, "$HOME ${USER} $(whoami) `id`");
}

#[test]
fn a_doubled_dollar_keeps_a_database_parameter_literal() {
    assert_eq!(expand("SELECT $$1").unwrap().text, "SELECT $1");
}

#[test]
fn escaped_dollars_preserve_postgres_dollar_quotes_and_parameters() {
    assert_eq!(
        expand("SELECT $$$$body$$$$, $$1;").unwrap().text,
        "SELECT $$body$$, $1;"
    );
}

#[test]
fn an_export_imports_back_into_another_store_unchanged() {
    let directory = tempfile::tempdir().unwrap();
    let source = store(&directory);
    source.save("sel", "SELECT * FROM $0;").unwrap();
    source.save("Count", "SELECT count(*) FROM $0;").unwrap();
    let (exported, count) = source.export_json().unwrap();
    assert_eq!(count, 2);

    let other = tempfile::tempdir().unwrap();
    let target = store(&other);
    assert_eq!(target.import_json(&exported), Ok(2));

    assert_eq!(target.list(), source.list());
    assert!(exported.contains("\"version\": 1"), "{exported}");
}

#[test]
fn the_common_editor_snippet_format_imports_with_joined_body_lines() {
    let directory = tempfile::tempdir().unwrap();
    let snippets = store(&directory);
    let editor = r#"{
        "Top rows": { "prefix": "top", "body": ["SELECT *", "FROM $0", "LIMIT 10;"], "description": "first rows" },
        "Count": { "prefix": "cnt", "body": "SELECT count(*) FROM $0;" }
    }"#;

    assert_eq!(snippets.import_json(editor), Ok(2));

    assert_eq!(snippets.get("top rows").unwrap().body, "SELECT *\nFROM $0\nLIMIT 10;");
    assert_eq!(snippets.get("count").unwrap().body, "SELECT count(*) FROM $0;");
}

#[test]
fn a_malformed_import_changes_nothing_and_says_why() {
    let directory = tempfile::tempdir().unwrap();
    let snippets = store(&directory);
    snippets.save("keep", "SELECT 1").unwrap();
    let cases = [
        ("not json", "not valid JSON"),
        (r#"{"version": 2, "snippets": []}"#, "version 2"),
        (
            r#"{"version": 1, "snippets": [{"name": "ok", "body": "SELECT 2"}, {"name": "", "body": "SELECT 3"}]}"#,
            "entry 2",
        ),
        (
            r#"{"version": 1, "snippets": [{"name": "a", "body": "x"}, {"name": "A", "body": "y"}]}"#,
            "twice",
        ),
    ];
    for (text, reason) in cases {
        let error = snippets.import_json(text).expect_err(text);
        assert!(error.contains(reason), "{text}: {error}");
    }
    let oversized = "x".repeat(MAX_IMPORT_BYTES + 1);
    assert!(snippets.import_json(&oversized).is_err());

    let names: Vec<String> = snippets.list().into_iter().map(|snippet| snippet.name).collect();
    assert_eq!(names, ["keep"]);
}

#[test]
fn an_import_that_would_pass_the_snippet_limit_writes_nothing() {
    let directory = tempfile::tempdir().unwrap();
    let snippets = store(&directory);
    for index in 0..MAX_SNIPPETS {
        snippets.save(&format!("s{index}"), "SELECT 1").unwrap();
    }
    let error = snippets
        .import_json(r#"{"version": 1, "snippets": [{"name": "new", "body": "SELECT 2"}]}"#)
        .expect_err("over the limit");
    assert!(error.contains(&MAX_SNIPPETS.to_string()), "{error}");
    assert!(snippets.get("new").is_none());
}
