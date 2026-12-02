use super::*;

fn draft(sql: &str) -> ClosedDraft {
    ClosedDraft {
        sql: sql.into(),
        connection: None,
        database: None,
        from_workspace: false,
        bookmarks: Vec::new(),
    }
}

#[test]
fn import_preserves_repeated_queries_and_refuses_a_batch_that_would_not_fit() {
    let store = ClosedDraftStore::memory();
    store.import(vec![draft("SELECT 1"), draft("SELECT 1")]).unwrap();
    assert_eq!(store.len(), 2);
    assert!(store.import(vec![draft("SELECT extra"); MAX_DRAFTS]).is_err());
    assert_eq!(store.take_latest().unwrap(), Some(draft("SELECT 1")));
    assert_eq!(store.take_latest().unwrap(), Some(draft("SELECT 1")));
    assert_eq!(store.take_latest().unwrap(), None);
}

#[test]
fn older_drafts_load_and_recovered_drafts_keep_their_database() {
    let old: ClosedDraft = serde_json::from_str(r#"{"sql":"SELECT 1","connection":null}"#).unwrap();
    assert_eq!(old.database, None);
    assert!(!old.from_workspace);
    let mut recovered = old.clone();
    recovered.database = Some("archive".into());
    recovered.from_workspace = true;
    let store = ClosedDraftStore::memory();
    store.import(vec![old.clone(), recovered.clone()]).unwrap();
    store.forget_latest_if("SELECT 1", None);
    assert_eq!(store.take_latest_non_workspace().unwrap(), Some(old));
    assert_eq!(store.take_latest().unwrap(), Some(recovered));
}

#[test]
fn the_newest_closed_draft_comes_back_first_and_blank_or_repeated_drafts_are_skipped() {
    let store = ClosedDraftStore::memory();
    store.remember(draft("SELECT 1")).unwrap();
    store.remember(draft("   \n  ")).unwrap();
    store.remember(draft("SELECT 2")).unwrap();
    store.remember(draft("SELECT 2")).unwrap();
    assert_eq!(store.len(), 2);
    assert_eq!(store.take_latest().unwrap(), Some(draft("SELECT 2")));
    assert_eq!(store.take_latest().unwrap(), Some(draft("SELECT 1")));
    assert_eq!(store.take_latest().unwrap(), None);
}

#[test]
fn the_store_preserves_existing_drafts_when_the_count_limit_is_reached() {
    let store = ClosedDraftStore::memory();
    for index in 0..MAX_DRAFTS {
        store.remember(draft(&format!("SELECT {index}"))).unwrap();
    }
    assert!(store.remember(draft("SELECT extra")).is_err());
    assert_eq!(store.len(), MAX_DRAFTS);
    assert_eq!(
        store.take_latest().unwrap(),
        Some(draft(&format!("SELECT {}", MAX_DRAFTS - 1)))
    );
    assert!(store.remember(draft(&"x".repeat(MAX_DRAFT_BYTES + 1))).is_err());
    assert_eq!(store.len(), MAX_DRAFTS - 1);
}

#[test]
fn large_editor_drafts_do_not_evict_existing_drafts_when_the_byte_limit_is_reached() {
    let store = ClosedDraftStore::memory();
    let first = "a".repeat(MAX_DRAFT_BYTES);
    let second = "b".repeat(MAX_DRAFT_BYTES);
    let third = "c".repeat(MAX_DRAFT_BYTES);
    store.remember(draft(&first)).unwrap();
    store.remember(draft(&second)).unwrap();
    assert!(store.remember(draft(&third)).is_err());
    assert_eq!(store.len(), 2);
    assert_eq!(store.take_latest().unwrap(), Some(draft(&second)));
    assert_eq!(store.take_latest().unwrap(), Some(draft(&first)));
}

#[test]
fn identical_sql_for_different_connections_is_not_deduplicated() {
    let store = ClosedDraftStore::memory();
    let mut other = draft("SELECT 1");
    other.connection = Some(uuid::Uuid::new_v4());
    store.remember(draft("SELECT 1")).unwrap();
    store.remember(other.clone()).unwrap();
    assert_eq!(store.take_latest().unwrap(), Some(other));
    assert_eq!(store.take_latest().unwrap(), Some(draft("SELECT 1")));
}

#[test]
fn drafts_survive_a_reload_from_the_same_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("closed-drafts.json");
    let store = ClosedDraftStore::at(path.clone());
    store
        .remember(ClosedDraft {
            sql: "UPDATE t SET a = 1".into(),
            connection: Some(uuid::Uuid::nil()),
            database: None,
            from_workspace: false,
            bookmarks: Vec::new(),
        })
        .unwrap();
    store.flush().unwrap();
    drop(store);
    let reloaded = ClosedDraftStore::at(path);
    assert_eq!(
        reloaded.take_latest().unwrap(),
        Some(ClosedDraft {
            sql: "UPDATE t SET a = 1".into(),
            connection: Some(uuid::Uuid::nil()),
            database: None,
            from_workspace: false,
            bookmarks: Vec::new(),
        })
    );
}

#[test]
fn reopening_a_draft_in_the_same_session_drops_only_its_stored_copy() {
    let store = ClosedDraftStore::memory();
    store.remember(draft("SELECT 1")).unwrap();
    store.remember(draft("SELECT 2")).unwrap();
    store.forget_latest_if("SELECT 1", None);
    assert_eq!(store.len(), 2, "only the newest draft can be the one reopened");
    store.forget_latest_if("SELECT 2", None);
    assert_eq!(store.take_latest().unwrap(), Some(draft("SELECT 1")));
}

#[test]
fn reopening_a_query_does_not_forget_an_identical_draft_from_another_connection() {
    let store = ClosedDraftStore::memory();
    let connection = uuid::Uuid::new_v4();
    let mut other = draft("SELECT 1");
    other.connection = Some(connection);
    store.remember(other.clone()).unwrap();
    store.forget_latest_if("SELECT 1", None);
    assert_eq!(store.take_latest().unwrap(), Some(other));
}

#[test]
fn an_unreadable_draft_file_reports_the_error_and_preserves_the_original() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("closed-drafts.json");
    let original = b"not valid json";
    std::fs::write(&path, original).unwrap();
    let store = ClosedDraftStore::at(path.clone());
    assert!(store.has_drafts().is_err());
    assert!(store.take_latest().unwrap_err().contains("could not be read"));
    assert_eq!(std::fs::read(path).unwrap(), original);
}

#[test]
fn bookmarks_survive_a_reload_and_a_repeated_close_keeps_the_latest_ones() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("closed-drafts.json");
    let store = ClosedDraftStore::at(path.clone());
    let mut bookmarked = draft("SELECT 1\nSELECT 2");
    bookmarked.bookmarks = vec![0, 1];
    store.remember(bookmarked.clone()).unwrap();
    bookmarked.bookmarks = vec![1];
    store.remember(bookmarked.clone()).unwrap();
    assert_eq!(store.len(), 1);
    store.flush().unwrap();
    drop(store);
    let reloaded = ClosedDraftStore::at(path);
    assert_eq!(reloaded.take_latest().unwrap(), Some(bookmarked));
}

#[test]
fn a_draft_without_bookmarks_stores_no_bookmark_field() {
    let json = serde_json::to_string(&draft("SELECT 1")).unwrap();
    assert!(!json.contains("bookmarks"));
}

#[test]
fn forgetting_a_reopened_draft_ignores_bookmarks_changed_since() {
    let store = ClosedDraftStore::memory();
    let mut stored = draft("SELECT 1");
    stored.bookmarks = vec![0];
    store.remember(stored).unwrap();
    store.forget_latest(&draft("SELECT 1"));
    assert!(store.is_empty());
}
