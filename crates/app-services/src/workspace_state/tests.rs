use super::*;

fn editor_with_file(path: &str) -> WorkspaceTabRecord {
    WorkspaceTabRecord::Editor {
        mark: Default::default(),
        query: "SELECT 1".into(),
        draft_id: None,
        file: Some(std::path::PathBuf::from(path)),
    }
}

fn file_of(record: &WorkspaceTabRecord) -> Option<&std::path::Path> {
    match record {
        WorkspaceTabRecord::Editor { file, .. } => file.as_deref(),
        _ => None,
    }
}

#[test]
fn only_an_absolute_bounded_file_path_is_restored() {
    let long = format!("/{}", "a".repeat(MAX_FILE_PATH_BYTES));
    let mut state = ConnectionWorkspaceState {
        tabs: vec![
            editor_with_file("/home/me/report.sql"),
            editor_with_file("relative/report.sql"),
            editor_with_file(&long),
        ],
        active_idx: 0,
        ..Default::default()
    };
    clamp_connection(&mut state);

    assert_eq!(
        file_of(&state.tabs[0]),
        Some(std::path::Path::new("/home/me/report.sql"))
    );
    assert_eq!(file_of(&state.tabs[1]), None);
    assert_eq!(file_of(&state.tabs[2]), None);
}

#[test]
fn an_editor_record_without_a_file_keeps_the_older_format() {
    let json = serde_json::to_value(editor("SELECT 1")).unwrap();
    assert!(json.get("file").is_none(), "{json}");
    let back: WorkspaceTabRecord = serde_json::from_value(json).unwrap();
    assert_eq!(file_of(&back), None);

    let with_file = serde_json::to_value(editor_with_file("/tmp/a.sql")).unwrap();
    let restored: WorkspaceTabRecord = serde_json::from_value(with_file).unwrap();
    assert_eq!(file_of(&restored), Some(std::path::Path::new("/tmp/a.sql")));
}

#[test]
fn dropping_unknown_tabs_preserves_the_selected_editor() {
    let mut state = ConnectionWorkspaceState {
        tabs: vec![WorkspaceTabRecord::Unknown, editor("selected"), editor("other")],
        active_idx: 1,
        ..Default::default()
    };
    clamp_connection(&mut state);
    assert!(
        matches!(&state.tabs[state.active_idx as usize], WorkspaceTabRecord::Editor { query, .. } if query == "selected")
    );
}

#[test]
fn a_removed_active_tab_falls_back_to_the_first_retained_tab() {
    let mut state = ConnectionWorkspaceState {
        tabs: vec![editor("first"), WorkspaceTabRecord::Unknown, editor("last")],
        active_idx: 1,
        ..Default::default()
    };
    clamp_connection(&mut state);
    assert_eq!(state.active_idx, 0);
}

fn browse(table: &str) -> WorkspaceTabRecord {
    WorkspaceTabRecord::Browse {
        schema: None,
        table: table.into(),
        offset: 0,
        page_size: DEFAULT_PAGE_SIZE,
        sort_col: None,
        sort_asc: None,
    }
}

fn editor(query: &str) -> WorkspaceTabRecord {
    WorkspaceTabRecord::Editor {
        mark: Default::default(),
        query: query.into(),
        draft_id: None,
        file: None,
    }
}

fn connection(query: &str) -> ConnectionWorkspaceState {
    ConnectionWorkspaceState {
        tabs: vec![editor(query)],
        active_idx: 0,
        ..Default::default()
    }
}

#[test]
fn saving_caches_and_queues_one_shared_query_allocation() {
    let memory = Mutex::new(Memory::default());
    let queue = Mutex::new(WorkspaceQueue::default());
    let id = Uuid::new_v4();
    let query = "x".repeat(1024);

    save_connection_coordinated(&memory, &queue, id, connection(&query), None);

    let memory = memory.lock().unwrap();
    let cached = memory.cache.get(&id).and_then(Option::as_ref).unwrap();
    let cached_query = match &cached.tabs[0] {
        WorkspaceTabRecord::Editor { query, .. } => Some(query.as_str()),
        _ => None,
    };
    let queue = queue.lock().unwrap();
    let pending = &queue.pending.get(&id).unwrap().state;
    let pending_query = match &pending.tabs[0] {
        WorkspaceTabRecord::Editor { query, .. } => Some(query.as_str()),
        _ => None,
    };

    assert_eq!(cached_query, Some(query.as_str()));
    assert_eq!(pending_query, Some(query.as_str()));
    assert_eq!(cached_query.map(str::as_ptr), pending_query.map(str::as_ptr));
}

#[test]
fn workspace_store_state_is_shared_only_with_its_clones() {
    let dir = tempfile::tempdir().unwrap();
    let path = Some(dir.path().join("workspace.json"));
    let drafts = dir.path().join("drafts");
    let first = WorkspaceStore::new(path.clone(), drafts.clone());
    let clone = first.clone();
    let separate = WorkspaceStore::new(path, drafts);
    let id = Uuid::new_v4();
    first
        .inner
        .memory
        .lock()
        .unwrap()
        .cache
        .insert(id, Some(Arc::new(connection("SELECT 1"))));

    assert!(clone.load_connection(id).is_some());
    assert!(separate.load_connection(id).is_none());
}

#[test]
fn workspace_queue_coalesces_each_connection_to_its_newest_state() {
    let mut queue = WorkspaceQueue::default();
    let first = Uuid::new_v4();
    let second = Uuid::new_v4();
    queue.save(first, Arc::new(connection("SELECT 1")));
    queue.save(second, Arc::new(connection("SELECT 2")));
    queue.save(first, Arc::new(connection("SELECT 3")));

    let pending = queue.take_pending();
    assert_eq!(pending.len(), 2);
    let first_state = pending.iter().find(|(id, _)| *id == first).unwrap();
    assert_eq!(first_state.1.sequence, 3);
    assert!(matches!(&first_state.1.state.tabs[0], WorkspaceTabRecord::Editor { query, .. } if query == "SELECT 3"));
}

#[test]
fn workspace_queue_flush_waits_for_all_prior_window_saves() {
    let mut queue = WorkspaceQueue::default();
    queue.save(Uuid::new_v4(), Arc::new(connection("SELECT 1")));
    queue.save(Uuid::new_v4(), Arc::new(connection("SELECT 2")));
    let (sender, receiver) = mpsc::channel();
    queue.flush(sender);

    assert!(matches!(receiver.try_recv(), Err(mpsc::TryRecvError::Empty)));
    queue.complete_attempt(1, Ok(()));
    assert!(matches!(receiver.try_recv(), Err(mpsc::TryRecvError::Empty)));
    queue.complete_attempt(2, Ok(()));
    assert_eq!(receiver.try_recv(), Ok(Ok(())));
}

#[test]
fn workspace_queue_failed_write_is_not_acknowledged_as_persisted() {
    let mut queue = WorkspaceQueue::default();
    let id = Uuid::new_v4();
    queue.save(id, Arc::new(connection("SELECT 1")));
    let pending = queue.take_pending();
    let (sender, receiver) = mpsc::channel();
    queue.flush(sender);

    queue.restore_pending(pending);
    queue.complete_attempt(1, Err(WorkspaceFlushError::WriteFailed));

    assert_eq!(queue.persisted_sequence, 0);
    assert_eq!(queue.pending.len(), 1);
    assert_eq!(receiver.try_recv(), Ok(Err(WorkspaceFlushError::WriteFailed)));
}

#[test]
fn workspace_queue_flush_during_a_write_does_not_enqueue_a_duplicate_wake() {
    let (wake, receiver) = mpsc::sync_channel(1);
    let queue = Arc::new(Mutex::new(WorkspaceQueue::default()));
    let writer = WorkspaceWriter {
        wake,
        queue: Arc::clone(&queue),
    };
    let id = Uuid::new_v4();
    queue.lock().unwrap().save(id, Arc::new(connection("SELECT 1")));
    assert!(wake_writer(&writer));
    assert_eq!(receiver.try_recv(), Ok(()));

    let (sender, flush) = mpsc::channel();
    let pending = {
        let mut queue = queue.lock().unwrap();
        let pending = queue.begin_attempt();
        queue.flush(sender);
        pending
    };
    assert!(wake_writer(&writer));
    assert!(matches!(receiver.try_recv(), Err(mpsc::TryRecvError::Empty)));

    let mut guard = queue.lock().unwrap();
    guard.restore_pending(pending);
    guard.complete_attempt(1, Err(WorkspaceFlushError::WriteFailed));
    assert_eq!(flush.try_recv(), Ok(Err(WorkspaceFlushError::WriteFailed)));
    drop(guard);

    let (retry_sender, retry) = mpsc::channel();
    queue.lock().unwrap().flush(retry_sender);
    assert!(wake_writer(&writer));
    assert_eq!(receiver.try_recv(), Ok(()));
    assert!(matches!(retry.try_recv(), Err(mpsc::TryRecvError::Empty)));
}

#[test]
fn workspace_queue_failed_write_requires_a_successful_retry() {
    let mut queue = WorkspaceQueue::default();
    let id = Uuid::new_v4();
    queue.save(id, Arc::new(connection("SELECT 1")));
    let failed = queue.take_pending();
    let (failed_sender, failed_receiver) = mpsc::channel();
    queue.flush(failed_sender);

    queue.restore_pending(failed);
    queue.complete_attempt(1, Err(WorkspaceFlushError::WriteFailed));
    assert_eq!(failed_receiver.try_recv(), Ok(Err(WorkspaceFlushError::WriteFailed)));

    let (retry_sender, retry_receiver) = mpsc::channel();
    queue.flush(retry_sender);
    assert!(matches!(retry_receiver.try_recv(), Err(mpsc::TryRecvError::Empty)));
    let retried = queue.take_pending();
    assert_eq!(retried.len(), 1);
    queue.complete_attempt(1, Ok(()));

    assert_eq!(queue.persisted_sequence, 1);
    assert_eq!(retry_receiver.try_recv(), Ok(Ok(())));
}

#[test]
fn workspace_queue_preserves_saves_queued_during_an_older_write() {
    let mut queue = WorkspaceQueue::default();
    let first = Uuid::new_v4();
    let second = Uuid::new_v4();
    queue.save(first, Arc::new(connection("SELECT 1")));
    let first_batch = queue.take_pending();

    queue.save(second, Arc::new(connection("SELECT 2")));
    queue.save(first, Arc::new(connection("SELECT 3")));
    let (sender, receiver) = mpsc::channel();
    queue.flush(sender);

    queue.complete_attempt(first_batch[0].1.sequence, Ok(()));
    assert!(matches!(receiver.try_recv(), Err(mpsc::TryRecvError::Empty)));

    let second_batch = queue.take_pending();
    assert_eq!(second_batch.len(), 2);
    let attempted_sequence = second_batch.iter().map(|(_, entry)| entry.sequence).max().unwrap();
    queue.complete_attempt(attempted_sequence, Ok(()));

    assert_eq!(queue.persisted_sequence, 3);
    assert_eq!(receiver.try_recv(), Ok(Ok(())));
}

#[test]
fn failed_older_write_does_not_replace_newer_pending_state() {
    let mut queue = WorkspaceQueue::default();
    let id = Uuid::new_v4();
    queue.save(id, Arc::new(connection("SELECT 1")));
    let failed = queue.take_pending();
    queue.save(id, Arc::new(connection("SELECT 2")));

    queue.restore_pending(failed);

    let pending = queue.take_pending();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].1.sequence, 2);
    assert!(matches!(&pending[0].1.state.tabs[0], WorkspaceTabRecord::Editor { query, .. } if query == "SELECT 2"));
}

#[test]
fn prefetch_cannot_replace_a_save_started_while_snapshot_is_loading() {
    let memory = Arc::new(Mutex::new(Memory::default()));
    let queue = Arc::new(Mutex::new(WorkspaceQueue::default()));
    let id = Uuid::new_v4();
    let mut disk_state = WorkspaceState::default();
    disk_state.connections.insert(id.to_string(), connection("SELECT old"));
    let (load_started_sender, load_started_receiver) = mpsc::sync_channel(0);
    let (continue_load_sender, continue_load_receiver) = mpsc::sync_channel(0);

    let prefetch_memory = Arc::clone(&memory);
    let prefetch = std::thread::spawn(move || {
        prefetch_connections_coordinated(
            &prefetch_memory,
            &[id],
            || Ok(()),
            || {
                load_started_sender.send(()).unwrap();
                continue_load_receiver.recv().unwrap();
                Ok(WorkspacePrefetch {
                    state: disk_state,
                    ..Default::default()
                })
            },
        )
        .unwrap();
    });
    load_started_receiver.recv().unwrap();

    save_connection_coordinated(&memory, &queue, id, connection("SELECT new"), None);

    continue_load_sender.send(()).unwrap();
    prefetch.join().unwrap();

    let cached = memory.lock().unwrap().cache.get(&id).cloned().flatten().unwrap();
    assert!(matches!(&cached.tabs[0], WorkspaceTabRecord::Editor { query, .. } if query == "SELECT new"));
    let pending = queue.lock().unwrap().take_pending();
    assert_eq!(pending.len(), 1);
    assert!(matches!(&pending[0].1.state.tabs[0], WorkspaceTabRecord::Editor { query, .. } if query == "SELECT new"));
}

#[test]
fn a_save_does_not_wait_for_a_slow_prefetch() {
    let memory = Arc::new(Mutex::new(Memory::default()));
    let queue = Arc::new(Mutex::new(WorkspaceQueue::default()));
    let id = Uuid::new_v4();
    let (load_started_sender, load_started_receiver) = mpsc::sync_channel(0);
    let (continue_load_sender, continue_load_receiver) = mpsc::sync_channel(0);

    let prefetch_memory = Arc::clone(&memory);
    let prefetch = std::thread::spawn(move || {
        prefetch_connections_coordinated(
            &prefetch_memory,
            &[id],
            || Ok(()),
            || {
                load_started_sender.send(()).unwrap();
                continue_load_receiver.recv().unwrap();
                Ok(WorkspacePrefetch::default())
            },
        )
        .unwrap();
    });
    load_started_receiver.recv().unwrap();

    let (saved_sender, saved_receiver) = mpsc::channel();
    let save_memory = Arc::clone(&memory);
    let save_queue = Arc::clone(&queue);
    let save = std::thread::spawn(move || {
        save_connection_coordinated(&save_memory, &save_queue, id, connection("SELECT new"), None);
        saved_sender.send(()).unwrap();
    });
    let finished_while_loading = saved_receiver.recv_timeout(std::time::Duration::from_secs(5)).is_ok();

    continue_load_sender.send(()).unwrap();
    prefetch.join().unwrap();
    save.join().unwrap();
    assert!(
        finished_while_loading,
        "a save must not block behind a prefetch's disk work"
    );
}

#[test]
fn clamp_truncates_tabs_beyond_limit() {
    let mut conn = ConnectionWorkspaceState {
        tabs: (0..40).map(|i| browse(&format!("t{i}"))).collect(),
        active_idx: 35,
        ..Default::default()
    };
    clamp_connection(&mut conn);
    assert_eq!(conn.tabs.len(), MAX_TABS_PER_CONNECTION);
    assert_eq!(conn.active_idx, 0);
}

#[test]
fn tabs_dropped_by_the_cap_are_counted_across_save_and_reopen() {
    let directory = tempfile::tempdir().unwrap();
    let path = Some(directory.path().join("workspace.json"));
    let drafts = directory.path().join("drafts");
    let id = Uuid::new_v4();
    let mut tabs: Vec<_> = (0..40).map(|i| browse(&format!("t{i}"))).collect();
    tabs.push(editor("SELECT 1"));
    let store = WorkspaceStore::new(path.clone(), drafts.clone());
    store.save_connection(
        id,
        ConnectionWorkspaceState {
            tabs,
            ..Default::default()
        },
    );
    store
        .flush()
        .recv_timeout(std::time::Duration::from_secs(10))
        .unwrap()
        .unwrap();
    let reopened = WorkspaceStore::new(path, drafts);
    reopened.prefetch_connections(&[id]).unwrap();
    let restored = reopened.load_connection(id).unwrap();
    assert_eq!(restored.tabs.len(), MAX_TABS_PER_CONNECTION);
    assert_eq!(restored.omitted_tabs, 9);
}

#[test]
fn clamp_never_drops_editor_tabs_beyond_limit() {
    let mut tabs: Vec<_> = (0..40).map(|i| browse(&format!("t{i}"))).collect();
    tabs.extend((0..3).map(|i| editor(&format!("SELECT {i}"))));
    let mut conn = ConnectionWorkspaceState {
        tabs,
        active_idx: 41,
        ..Default::default()
    };
    clamp_connection(&mut conn);
    assert_eq!(conn.tabs.len(), MAX_TABS_PER_CONNECTION);
    assert_eq!(
        conn.tabs
            .iter()
            .filter(|tab| matches!(tab, WorkspaceTabRecord::Editor { .. }))
            .count(),
        3
    );
    assert_eq!(conn.active_idx, 30);
}

#[test]
fn clamp_keeps_every_editor_even_when_they_exceed_the_limit() {
    let mut conn = ConnectionWorkspaceState {
        tabs: (0..40).map(|i| editor(&format!("SELECT {i}"))).collect(),
        ..Default::default()
    };
    clamp_connection(&mut conn);
    assert_eq!(conn.tabs.len(), 40);
}

#[test]
fn clamp_handles_mixed_browse_and_editor_tabs() {
    let mut conn = ConnectionWorkspaceState {
        tabs: vec![browse("users"), editor("SELECT 1"), browse("orders")],
        active_idx: 1,
        ..Default::default()
    };
    clamp_connection(&mut conn);
    assert_eq!(conn.tabs.len(), 3);
    assert_eq!(conn.active_idx, 1);
    assert!(matches!(conn.tabs[1], WorkspaceTabRecord::Editor { .. }));
}

#[test]
fn clamp_bounds_persisted_browse_page_sizes_and_preserves_custom_values() {
    let mut conn = ConnectionWorkspaceState {
        tabs: vec![
            WorkspaceTabRecord::Browse {
                schema: None,
                table: "custom".into(),
                offset: 0,
                page_size: 2_347,
                sort_col: None,
                sort_asc: None,
            },
            WorkspaceTabRecord::Browse {
                schema: None,
                table: "above-limit".into(),
                offset: 0,
                page_size: 9_999,
                sort_col: None,
                sort_asc: None,
            },
            WorkspaceTabRecord::Browse {
                schema: None,
                table: "zero".into(),
                offset: 0,
                page_size: 0,
                sort_col: None,
                sort_asc: None,
            },
        ],
        active_idx: 0,
        ..Default::default()
    };
    clamp_connection(&mut conn);
    for (tab, expected) in conn.tabs.iter().zip([2_347, 5_000, DEFAULT_PAGE_SIZE]) {
        match tab {
            WorkspaceTabRecord::Table { mode, page_size, .. } => {
                assert_eq!(*mode, PersistedTableMode::Data);
                assert_eq!(*page_size, expected);
            }
            _ => panic!("expected Table after migration"),
        }
    }
    let mut restored: ConnectionWorkspaceState = serde_json::from_value(serde_json::to_value(&conn).unwrap()).unwrap();
    clamp_connection(&mut restored);
    assert!(matches!(
        &restored.tabs[0],
        WorkspaceTabRecord::Table { page_size: 2_347, .. }
    ));
}

#[test]
fn clamp_preserves_the_complete_query() {
    let mut q = "a".repeat(512 * 1024);
    q.push('é');
    let mut conn = ConnectionWorkspaceState {
        tabs: vec![editor(&q)],
        active_idx: 0,
        ..Default::default()
    };
    clamp_connection(&mut conn);
    match &conn.tabs[0] {
        WorkspaceTabRecord::Editor { query, .. } => {
            assert!(query.is_char_boundary(query.len()));
            assert_eq!(query, &q);
        }
        _ => panic!("expected Editor"),
    }
}

#[test]
fn round_trip_preserves_mixed_tabs() {
    let mut state = WorkspaceState::default();
    let id = Uuid::new_v4();
    state.connections.insert(
        id.to_string(),
        ConnectionWorkspaceState {
            tabs: vec![
                browse("users"),
                editor("SELECT * FROM orders"),
                WorkspaceTabRecord::Browse {
                    schema: Some("public".into()),
                    table: "products".into(),
                    offset: 5000,
                    page_size: 5_000,
                    sort_col: Some(2),
                    sort_asc: Some(false),
                },
            ],
            active_idx: 1,
            ..Default::default()
        },
    );
    let bytes = serde_json::to_vec(&state).unwrap();
    let parsed: WorkspaceState = serde_json::from_slice(&bytes).unwrap();
    let conn = parsed.connections.get(&id.to_string()).unwrap();
    assert_eq!(conn.tabs.len(), 3);
    assert_eq!(conn.active_idx, 1);
    match &conn.tabs[2] {
        WorkspaceTabRecord::Browse { sort_col, sort_asc, .. } => {
            assert_eq!(*sort_col, Some(2));
            assert_eq!(*sort_asc, Some(false));
        }
        _ => panic!("expected Browse"),
    }
}

#[test]
fn a_structure_record_restores_as_a_structure_tab() {
    let record = WorkspaceTabRecord::Structure {
        mark: Default::default(),
        schema: Some("public".into()),
        table: "users".into(),
    };
    assert_eq!(
        restored_workspace_tab(&record),
        Some(RestoredWorkspaceTab::Structure {
            mark: Default::default(),
            schema: Some("public".into()),
            table: "users".into(),
        })
    );
}

#[test]
fn a_table_record_in_structure_mode_restores_as_a_structure_tab() {
    let record = WorkspaceTabRecord::Table {
        mark: Default::default(),
        schema: Some("public".into()),
        table: "users".into(),
        mode: PersistedTableMode::Structure,
        offset: 100,
        page_size: DEFAULT_PAGE_SIZE,
        sort_col: Some(1),
        sort_asc: Some(true),
        preview: false,
    };
    assert_eq!(
        restored_workspace_tab(&record),
        Some(RestoredWorkspaceTab::Structure {
            mark: Default::default(),
            schema: Some("public".into()),
            table: "users".into(),
        })
    );
}

#[test]
fn a_table_record_in_data_mode_restores_browse_state() {
    let record = WorkspaceTabRecord::Table {
        mark: Default::default(),
        schema: None,
        table: "jobs".into(),
        mode: PersistedTableMode::Data,
        offset: 50,
        page_size: 100,
        sort_col: Some(2),
        sort_asc: Some(false),
        preview: false,
    };
    assert_eq!(
        restored_workspace_tab(&record),
        Some(RestoredWorkspaceTab::Table {
            mark: Default::default(),
            schema: None,
            table: "jobs".into(),
            offset: 50,
            page_size: 100,
            sort: Some((2, false)),
            preview: false,
        })
    );
}

#[test]
fn an_empty_structure_table_is_not_restored() {
    let record = WorkspaceTabRecord::Structure {
        mark: Default::default(),
        schema: None,
        table: String::new(),
    };
    assert_eq!(restored_workspace_tab(&record), None);
}

#[test]
fn legacy_record_loads_with_serde_defaults() {
    let json = r#"{"connections":{"abc":{"tabs":[{"kind":"browse","schema":null,"table":"t"},{"kind":"editor"}],"active_idx":0}}}"#;
    let parsed: WorkspaceState = serde_json::from_str(json).unwrap();
    let tabs = &parsed.connections["abc"].tabs;
    match &tabs[0] {
        WorkspaceTabRecord::Browse { offset, page_size, .. } => {
            assert_eq!(*offset, 0);
            assert_eq!(*page_size, DEFAULT_PAGE_SIZE);
        }
        _ => panic!("expected Browse"),
    }
    match &tabs[1] {
        WorkspaceTabRecord::Editor { query, .. } => assert_eq!(query, ""),
        _ => panic!("expected Editor"),
    }
}

#[test]
fn collapsed_groups_round_trip_and_an_older_file_has_none() {
    let mut conn = connection("SELECT 1");
    conn.collapsed_groups = vec!["schema:public/views".into()];
    let json = serde_json::to_string(&conn).unwrap();
    let restored: ConnectionWorkspaceState = serde_json::from_str(&json).unwrap();
    assert_eq!(restored.collapsed_groups, vec!["schema:public/views".to_string()]);

    let older: ConnectionWorkspaceState = serde_json::from_str(r#"{"tabs":[],"active_idx":0}"#).unwrap();
    assert!(older.collapsed_groups.is_empty());
    assert!(!serde_json::to_string(&older).unwrap().contains("collapsed_groups"));
}

#[test]
fn collapsed_groups_are_bounded_when_saved() {
    let mut conn = connection("SELECT 1");
    conn.collapsed_groups = (0..MAX_COLLAPSED_GROUPS + 10)
        .map(|index| format!("schema:s{index}/tables"))
        .collect();
    conn.collapsed_groups.push("x".repeat(MAX_COLLAPSED_KEY_BYTES + 1));
    clamp_connection(&mut conn);
    assert_eq!(conn.collapsed_groups.len(), MAX_COLLAPSED_GROUPS);
    assert!(
        conn.collapsed_groups
            .iter()
            .all(|key| key.len() <= MAX_COLLAPSED_KEY_BYTES)
    );
}

#[test]
fn hidden_schemas_round_trip_and_are_bounded_when_saved() {
    let mut conn = connection("SELECT 1");
    conn.hidden_schemas = vec!["private".into(), "private".into(), String::new()];
    conn.hidden_schemas.push("x".repeat(MAX_SCHEMA_NAME_BYTES + 1));
    conn.hidden_schemas
        .extend((0..MAX_HIDDEN_SCHEMAS + 2).map(|i| format!("s{i}")));
    clamp_connection(&mut conn);

    let restored: ConnectionWorkspaceState = serde_json::from_str(&serde_json::to_string(&conn).unwrap()).unwrap();
    assert_eq!(restored.hidden_schemas, conn.hidden_schemas);
    assert_eq!(restored.hidden_schemas.len(), MAX_HIDDEN_SCHEMAS);
    assert!(
        restored
            .hidden_schemas
            .iter()
            .all(|schema| !schema.is_empty() && schema.len() <= MAX_SCHEMA_NAME_BYTES)
    );
}

#[test]
fn an_older_workspace_defaults_to_no_hidden_schemas() {
    let older: ConnectionWorkspaceState = serde_json::from_str(r#"{"tabs":[],"active_idx":0}"#).unwrap();
    assert!(older.hidden_schemas.is_empty());
}

fn tabs_for(table: &str) -> ConnectionWorkspaceState {
    ConnectionWorkspaceState {
        tabs: vec![browse(table)],
        ..Default::default()
    }
}

fn table_of(state: &ConnectionWorkspaceState) -> &str {
    match &state.tabs[0] {
        WorkspaceTabRecord::Browse { table, .. } | WorkspaceTabRecord::Table { table, .. } => table,
        _ => "",
    }
}

#[test]
fn switching_databases_keeps_each_databases_own_workspace() {
    let first = ConnectionWorkspaceState::with_database(None, "sales", tabs_for("sales_orders"));
    let both = ConnectionWorkspaceState::with_database(Some(first), "hr", tabs_for("hr_people"));
    assert_eq!(table_of(&both.clone().for_database("hr").unwrap()), "hr_people");
    assert_eq!(table_of(&both.clone().for_database("sales").unwrap()), "sales_orders");
    assert!(both.clone().for_database("billing").is_none());

    let back = ConnectionWorkspaceState::with_database(Some(both), "sales", tabs_for("sales_refunds"));
    assert_eq!(table_of(&back.clone().for_database("sales").unwrap()), "sales_refunds");
    assert_eq!(table_of(&back.clone().for_database("hr").unwrap()), "hr_people");
    assert_eq!(
        back.other_databases.len(),
        1,
        "the current database is never stored twice"
    );
}

#[test]
fn a_workspace_saved_before_per_database_state_restores_for_the_current_database() {
    let legacy = tabs_for("orders");
    assert_eq!(table_of(&legacy.clone().for_database("anything").unwrap()), "orders");
    let json = serde_json::to_string(&legacy).unwrap();
    assert!(
        !json.contains("database"),
        "an untagged record keeps its old file shape"
    );
}

#[test]
fn set_aside_databases_are_clamped_and_capped_without_dropping_editor_text() {
    let mut conn = ConnectionWorkspaceState::default();
    for index in 0..40 {
        let mut other = tabs_for(&format!("t{index}"));
        if index < 3 {
            other.tabs.push(editor("SELECT kept"));
        }
        other.other_databases.insert("nested".into(), tabs_for("deeper"));
        conn.other_databases.insert(format!("db{index:02}"), other);
    }
    clamp_connection(&mut conn);
    assert_eq!(conn.other_databases.len(), MAX_OTHER_DATABASES);
    for kept in ["db00", "db01", "db02"] {
        assert!(conn.other_databases.contains_key(kept), "{kept} holds editor text");
    }
    assert!(
        conn.other_databases
            .values()
            .all(|other| other.other_databases.is_empty())
    );
}

#[test]
fn simultaneous_database_saves_preserve_both_workspaces() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("workspace.json");
    let drafts = dir.path().join("drafts");
    let id = Uuid::new_v4();
    let store = WorkspaceStore::new(Some(state.clone()), drafts.clone());
    let token = store.connection_save_token(id);
    let barrier = Arc::new(std::sync::Barrier::new(3));
    let workers: Vec<_> = [("sales", "sales_orders"), ("hr", "hr_people")]
        .into_iter()
        .map(|(database, table)| {
            let store = store.clone();
            let token = token.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                barrier.wait();
                store.save_database_for_session(id, database, &token, tabs_for(table));
            })
        })
        .collect();
    barrier.wait();
    for worker in workers {
        worker.join().unwrap();
    }
    assert_eq!(store.flush().recv().unwrap(), Ok(()));
    let restored = WorkspaceStore::new(Some(state), drafts);
    restored.prefetch_connections(&[id]).unwrap();
    assert_eq!(table_of(&restored.load_database(id, "sales").unwrap()), "sales_orders");
    assert_eq!(table_of(&restored.load_database(id, "hr").unwrap()), "hr_people");
}

#[test]
fn saving_with_a_cold_cache_keeps_the_other_databases_on_disk() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("workspace.json");
    let drafts = dir.path().join("drafts");
    let id = Uuid::new_v4();
    let first = WorkspaceStore::new(Some(state.clone()), drafts.clone());
    first.save_database(id, "sales", tabs_for("sales_orders"));
    first.save_database(id, "hr", tabs_for("hr_people"));
    assert!(matches!(first.flush().recv(), Ok(Ok(()))));

    let restarted = WorkspaceStore::new(Some(state), drafts);
    restarted.save_database(id, "hr", tabs_for("hr_payroll"));
    assert!(matches!(restarted.flush().recv(), Ok(Ok(()))));
    restarted.prefetch_connections(&[id]).unwrap();
    assert_eq!(table_of(&restarted.load_database(id, "sales").unwrap()), "sales_orders");
    assert_eq!(table_of(&restarted.load_database(id, "hr").unwrap()), "hr_payroll");
}

#[test]
fn a_workspace_with_only_unrestorable_structure_tabs_becomes_empty() {
    let records = [
        WorkspaceTabRecord::Structure {
            mark: Default::default(),
            schema: None,
            table: String::new(),
        },
        WorkspaceTabRecord::Table {
            mark: Default::default(),
            schema: None,
            table: String::new(),
            mode: PersistedTableMode::Structure,
            offset: 0,
            page_size: 100,
            sort_col: None,
            sort_asc: None,
            preview: false,
        },
    ];
    for record in records {
        let mut state = ConnectionWorkspaceState {
            tabs: vec![record],
            ..Default::default()
        };
        clamp_connection(&mut state);
        assert!(state.tabs.is_empty());
        assert_eq!(state.active_idx, 0);
    }
}

#[test]
fn dropping_unrestorable_structure_tabs_preserves_the_selected_editor() {
    let mut state = ConnectionWorkspaceState {
        tabs: vec![
            WorkspaceTabRecord::Structure {
                mark: Default::default(),
                schema: None,
                table: String::new(),
            },
            editor("selected"),
            editor("other"),
        ],
        active_idx: 1,
        ..Default::default()
    };
    clamp_connection(&mut state);
    assert!(
        matches!(&state.tabs[state.active_idx as usize], WorkspaceTabRecord::Editor { query, .. } if query == "selected")
    );
    assert_eq!(state.tabs.len(), 2);
}

#[test]
fn deleting_another_connection_does_not_read_or_replace_unreadable_drafts() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("workspace.json");
    let drafts = dir.path().join("drafts");
    let retained = Uuid::new_v4();
    let deleted = Uuid::new_v4();
    let store = WorkspaceStore::new(Some(path.clone()), drafts.clone());
    for id in [retained, deleted] {
        store.save_connection(
            id,
            ConnectionWorkspaceState {
                tabs: vec![editor("SELECT 'recoverable'")],
                ..Default::default()
            },
        );
    }
    assert_eq!(store.flush().recv().unwrap(), Ok(()));
    let draft_path = std::fs::read_dir(drafts.join(retained.to_string()))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let sql = std::fs::read(&draft_path).unwrap();
    std::fs::write(&draft_path, [0xff]).unwrap();
    store.forget_connection(deleted);
    let metadata = workspace_disk::load_metadata(&path).unwrap();
    assert!(!metadata.connections.contains_key(&deleted.to_string()));
    assert_eq!(std::fs::read(&draft_path).unwrap(), [0xff]);
    std::fs::write(&draft_path, sql).unwrap();
    let restored = workspace_disk::load_connection(&path, &drafts, retained)
        .unwrap()
        .unwrap();
    assert!(matches!(&restored.tabs[0], WorkspaceTabRecord::Editor { query, .. } if query == "SELECT 'recoverable'"));
}

#[test]
fn saving_a_database_after_a_failed_draft_read_preserves_the_previous_workspace() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("workspace.json");
    let drafts = dir.path().join("drafts");
    let id = Uuid::new_v4();
    let store = WorkspaceStore::new(Some(path.clone()), drafts.clone());
    store.save_database(
        id,
        "sales",
        ConnectionWorkspaceState {
            tabs: vec![editor("SELECT 'sales'")],
            ..Default::default()
        },
    );
    assert_eq!(store.flush().recv().unwrap(), Ok(()));
    let metadata = std::fs::read(&path).unwrap();
    let draft = std::fs::read_dir(drafts.join(id.to_string()))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    std::fs::write(&draft, [0xff]).unwrap();
    let reopened = WorkspaceStore::new(Some(path.clone()), drafts.clone());
    reopened.save_database(
        id,
        "hr",
        ConnectionWorkspaceState {
            tabs: vec![editor("SELECT 'hr'")],
            ..Default::default()
        },
    );
    assert_eq!(reopened.flush().recv().unwrap(), Ok(()));
    assert_eq!(std::fs::read(&path).unwrap(), metadata);
    assert_eq!(std::fs::read(&draft).unwrap(), [0xff]);
    std::fs::write(&draft, "SELECT 'sales'").unwrap();
    let restored = workspace_disk::load_connection(&path, &drafts, id).unwrap().unwrap();
    let sales = restored.for_database("sales").unwrap();
    assert!(matches!(&sales.tabs[0], WorkspaceTabRecord::Editor { query, .. } if query == "SELECT 'sales'"));
}

#[test]
fn forgotten_connection_drafts_are_not_recreated_by_a_late_save() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("workspace.json");
    let drafts = directory.path().join("drafts");
    let id = Uuid::new_v4();
    let store = WorkspaceStore::new(Some(path.clone()), drafts.clone());
    store.save_connection(id, connection("SELECT before_delete"));
    store
        .flush()
        .recv_timeout(std::time::Duration::from_secs(10))
        .unwrap()
        .unwrap();
    store.forget_connection(id);
    store.save_connection(id, connection("SELECT after_delete"));
    store
        .flush()
        .recv_timeout(std::time::Duration::from_secs(10))
        .unwrap()
        .unwrap();
    let reopened = WorkspaceStore::new(Some(path), drafts.clone());
    reopened.prefetch_connections(&[id]).unwrap();
    assert!(
        reopened.load_connection(id).is_none(),
        "deleted workspace was recreated"
    );
    assert!(
        !drafts.join(id.to_string()).exists(),
        "deleted SQL draft directory was recreated"
    );
}

#[test]
fn a_writer_batch_waiting_for_the_file_lock_skips_a_forgotten_connection() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("workspace.json");
    let drafts = directory.path().join("drafts");
    let id = Uuid::new_v4();
    let store = WorkspaceStore::new(Some(path.clone()), drafts.clone());
    let file_guard = store.inner.file_lock.lock().unwrap();
    store.save_connection(id, connection("SELECT queued_before_delete"));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !store.inner.writer.queue.lock().unwrap().pending.is_empty() {
        assert!(
            std::time::Instant::now() < deadline,
            "writer did not take pending batch"
        );
        std::thread::yield_now();
    }
    store.inner.writer.queue.lock().unwrap().forgotten.insert(id);
    drop(file_guard);
    store
        .flush()
        .recv_timeout(std::time::Duration::from_secs(10))
        .unwrap()
        .unwrap();
    let reopened = WorkspaceStore::new(Some(path), drafts.clone());
    reopened.prefetch_connections(&[id]).unwrap();
    assert!(reopened.load_connection(id).is_none());
    assert!(!drafts.join(id.to_string()).exists());
}

#[test]
fn forgetting_one_connection_preserves_another_connections_drafts() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("workspace.json");
    let drafts = directory.path().join("drafts");
    let deleted = Uuid::new_v4();
    let retained = Uuid::new_v4();
    let store = WorkspaceStore::new(Some(path.clone()), drafts.clone());
    store.save_connection(deleted, connection("SELECT deleted"));
    store.save_connection(retained, connection("SELECT retained"));
    store
        .flush()
        .recv_timeout(std::time::Duration::from_secs(10))
        .unwrap()
        .unwrap();
    store.forget_connection(deleted);
    let clone = store.clone();
    clone.save_connection(deleted, connection("SELECT late_deleted"));
    clone.save_connection(retained, connection("SELECT updated_retained"));
    clone
        .flush()
        .recv_timeout(std::time::Duration::from_secs(10))
        .unwrap()
        .unwrap();
    let reopened = WorkspaceStore::new(Some(path), drafts.clone());
    reopened.prefetch_connections(&[deleted, retained]).unwrap();
    assert!(reopened.load_connection(deleted).is_none());
    let restored = reopened.load_connection(retained).unwrap();
    assert!(
        matches!(&restored.tabs[0], WorkspaceTabRecord::Editor { query, .. } if query == "SELECT updated_retained")
    );
    assert!(!drafts.join(deleted.to_string()).exists());
}

#[test]
fn a_late_prefetch_cannot_restore_a_deleted_connection_but_keeps_unrelated_workspaces() {
    let directory = tempfile::tempdir().unwrap();
    let deleted = Uuid::new_v4();
    let retained = Uuid::new_v4();
    let store = WorkspaceStore::new(
        Some(directory.path().join("workspace.json")),
        directory.path().join("drafts"),
    );
    store.save_connection(deleted, connection("SELECT deleted"));
    store.save_connection(retained, connection("SELECT retained"));
    assert_eq!(
        store.flush().recv_timeout(std::time::Duration::from_secs(15)).unwrap(),
        Ok(())
    );
    prefetch_connections_coordinated(
        &store.inner.memory,
        &[deleted, retained],
        || Ok(()),
        || {
            let snapshot = prefetch_locked(&store.inner.paths, &[deleted, retained])?;
            store.forget_connection(deleted);
            Ok(snapshot)
        },
    )
    .unwrap();
    assert!(
        store.load_connection(deleted).is_none(),
        "a deleted workspace was recached"
    );
    let surviving = store.load_connection(retained).unwrap();
    assert!(matches!(&surviving.tabs[0], WorkspaceTabRecord::Editor { query, .. } if query == "SELECT retained"));
    let disk = workspace_disk::load(store.inner.paths.state.as_deref().unwrap(), &store.inner.paths.drafts).unwrap();
    assert!(!disk.connections.contains_key(&deleted.to_string()));
}

#[test]
fn failed_prefetch_flush_preserves_the_newer_cached_draft() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("workspace.json");
    let drafts = root.path().join("drafts");
    let id = Uuid::new_v4();
    let mut previous = WorkspaceState::default();
    previous.connections.insert(id.to_string(), connection("SELECT old"));
    std::fs::write(&path, serde_json::to_vec(&previous).unwrap()).unwrap();
    std::fs::write(&drafts, b"blocked").unwrap();
    let store = WorkspaceStore::new(Some(path), drafts);
    store.save_connection(id, connection("SELECT new"));

    let result = store.prefetch_connections(&[id]);
    let cached = store.load_connection(id).unwrap();
    assert!(matches!(&cached.tabs[0], WorkspaceTabRecord::Editor { query, .. } if query == "SELECT new"));
    assert_eq!(result, Err(WorkspaceFlushError::WriteFailed));
}

#[test]
fn a_flush_error_reads_as_words_for_a_log_or_a_status_line() {
    let messages =
        [WorkspaceFlushError::WriteFailed, WorkspaceFlushError::WriterUnavailable].map(|error| error.to_string());
    assert!(
        messages
            .iter()
            .all(|message| !message.is_empty() && !message.contains("::")),
        "{messages:?}"
    );
    assert_ne!(messages[0], messages[1]);
}
