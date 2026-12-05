use super::*;
use bookie_policy::Principal;
use tempfile::TempDir;

#[tokio::test]
#[ignore = "requires a running Secret Service; scripts/test-secret-service.sh provides one"]
async fn audit_journal_keeps_sql_hash_key_and_identifies_keyed_records_after_reopen() {
    use sha2::Digest;

    let dir = TempDir::new().unwrap();
    let path = dir.path().join("audit.jsonl");
    let sql = "SELECT * FROM accounts WHERE id = 7";
    let journal = AuditJournal::open_validated(path.clone()).unwrap();
    let hash = journal.hash_sql(sql).await.unwrap();
    let repeated = journal.hash_sql(sql).await.unwrap();
    let mut event = sample_event(Principal::human_gui());
    event.sql_hash = hash.value.clone();
    event.sql_hash_key_id = Some(hash.key_id);
    journal.append(event).await.unwrap();

    assert_eq!(hash, repeated);
    assert_ne!(hash.value, hex::encode(sha2::Sha256::digest(sql.as_bytes())));
    let stored = journal.recent(1).await.unwrap();
    assert_eq!(stored[0].sql_hash, hash.value);
    assert_eq!(stored[0].sql_hash_key_id, Some(hash.key_id));
    drop(journal);

    let reopened = AuditJournal::open_validated(path).unwrap();

    assert_eq!(reopened.hash_sql(sql).await.unwrap(), hash);
    assert_eq!(reopened.verify_chain().await.unwrap(), 1);
}

#[tokio::test]
async fn append_and_verify() {
    let dir = TempDir::new().unwrap();
    let journal = AuditJournal::open_validated(dir.path().join("audit.jsonl")).unwrap();
    journal.append(sample_event(Principal::human_gui())).await.unwrap();
    journal
        .append(sample_event(Principal::Agent {
            token: "abc".into(),
            client: Some("cursor".into()),
            model: None,
        }))
        .await
        .unwrap();
    assert_eq!(journal.verify_chain().await.unwrap(), 2);
    assert_eq!(journal.recent(10).await.unwrap().len(), 2);
}

#[tokio::test]
async fn recent_returns_the_requested_tail_in_chronological_order() {
    let dir = TempDir::new().unwrap();
    let journal = AuditJournal::open_validated(dir.path().join("audit.jsonl")).unwrap();
    let operation_ids = [Uuid::from_u128(1), Uuid::from_u128(2), Uuid::from_u128(3)];
    for operation_id in operation_ids {
        let mut event = sample_event(Principal::human_gui());
        event.operation_id = operation_id;
        journal.append(event).await.unwrap();
    }

    let recent = journal.recent(2).await.unwrap();
    assert_eq!(
        recent.iter().map(|event| event.operation_id).collect::<Vec<_>>(),
        operation_ids[1..].to_vec()
    );
    assert!(journal.recent(0).await.unwrap().is_empty());
}

#[tokio::test]
async fn recent_preserves_a_complete_record_without_a_line_terminator() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("audit.jsonl");
    let journal = AuditJournal::open_validated(path.clone()).unwrap();
    let event = sample_event(Principal::human_gui());
    let operation_id = event.operation_id;
    journal.append(event).await.unwrap();
    let mut bytes = tokio::fs::read(&path).await.unwrap();
    assert_eq!(bytes.pop(), Some(b'\n'));
    tokio::fs::write(&path, &bytes).await.unwrap();

    let recent = journal.recent(1).await.unwrap();

    assert_eq!(recent.len(), 1);
    assert_eq!(recent[0].operation_id, operation_id);
    assert_eq!(tokio::fs::read(path).await.unwrap(), bytes);
}

#[test]
fn verification_starts_at_the_beginning_of_the_file() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("audit.jsonl");
    let event = sample_event(Principal::human_gui());
    let operation_id = event.operation_id;
    append_locked(&path, event, false, None).unwrap();
    let mut file = open_file(&path).unwrap().file;
    file.seek(SeekFrom::End(0)).unwrap();

    let (_, recent) = verify_locked_with_recent(&mut file, false, Some(1)).unwrap();

    assert_eq!(recent.len(), 1);
    assert_eq!(recent[0].operation_id, operation_id);
}

#[tokio::test]
async fn a_pending_write_is_distinct_from_an_unknown_outcome() {
    let dir = TempDir::new().unwrap();
    let journal = AuditJournal::open_validated(dir.path().join("audit.jsonl")).unwrap();
    let connection_id = Uuid::new_v4();
    let first = write_event(connection_id, AuditRecordPhase::Intent, AuditTerminalStatus::Pending);
    journal.record(first.clone()).await.unwrap();
    journal
        .record(write_event(
            Uuid::new_v4(),
            AuditRecordPhase::Intent,
            AuditTerminalStatus::Pending,
        ))
        .await
        .unwrap();

    let competing = write_event(connection_id, AuditRecordPhase::Intent, AuditTerminalStatus::Pending);
    assert!(matches!(
        journal.record(competing).await,
        Err(AuditError::WriteInFlight)
    ));

    journal
        .record(write_event_for(&first, AuditTerminalStatus::Succeeded))
        .await
        .unwrap();
    journal
        .record(write_event(
            connection_id,
            AuditRecordPhase::Intent,
            AuditTerminalStatus::Pending,
        ))
        .await
        .unwrap();

    let unresolved_dir = TempDir::new().unwrap();
    let unresolved = AuditJournal::open_validated(unresolved_dir.path().join("audit.jsonl")).unwrap();
    let unknown = write_event(connection_id, AuditRecordPhase::Intent, AuditTerminalStatus::Pending);
    unresolved.record(unknown.clone()).await.unwrap();
    unresolved
        .record(write_event_for(&unknown, AuditTerminalStatus::Unknown))
        .await
        .unwrap();
    let next = write_event(connection_id, AuditRecordPhase::Intent, AuditTerminalStatus::Pending);
    assert!(matches!(
        unresolved.record(next).await,
        Err(AuditError::UnresolvedWrite)
    ));
}

#[tokio::test]
async fn a_rollback_is_never_blocked_by_an_unresolved_write_but_a_commit_still_is() {
    let dir = TempDir::new().unwrap();
    let journal = AuditJournal::open_validated(dir.path().join("audit.jsonl")).unwrap();
    let connection_id = Uuid::new_v4();
    let unknown = write_event(connection_id, AuditRecordPhase::Intent, AuditTerminalStatus::Pending);
    journal.record(unknown.clone()).await.unwrap();
    journal
        .record(write_event_for(&unknown, AuditTerminalStatus::Unknown))
        .await
        .unwrap();

    let mut rollback = write_event(connection_id, AuditRecordPhase::Intent, AuditTerminalStatus::Pending);
    rollback.operation_class = AuditOperationClass::TransactionRollback;
    journal
        .record(rollback.clone())
        .await
        .expect("ending a transaction on a blocked connection is allowed");
    journal
        .record(write_event_for(&rollback, AuditTerminalStatus::Succeeded))
        .await
        .unwrap();

    let mut commit = rollback.clone();
    commit.operation_id = Uuid::new_v4();
    commit.operation_class = AuditOperationClass::TransactionCommit;
    assert!(matches!(journal.record(commit).await, Err(AuditError::UnresolvedWrite)));
    let next = write_event(connection_id, AuditRecordPhase::Intent, AuditTerminalStatus::Pending);
    assert!(
        matches!(journal.record(next).await, Err(AuditError::UnresolvedWrite)),
        "the earlier outcome stays unresolved after the rollback"
    );
}

fn write_event(connection_id: Uuid, phase: AuditRecordPhase, status: AuditTerminalStatus) -> AuditEvent {
    let mut event = sample_event(Principal::human_gui());
    event.connection_id = connection_id;
    event.operation_class = AuditOperationClass::Mutation;
    event.phase = phase;
    event.terminal_status = status;
    event
}

fn write_event_for(intent: &AuditEvent, status: AuditTerminalStatus) -> AuditEvent {
    let mut event = intent.clone();
    event.phase = AuditRecordPhase::Outcome;
    event.terminal_status = status;
    event
}

#[test]
fn durable_append_fails_when_data_sync_fails() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("audit.jsonl");
    let mut file = OpenOptions::new().create(true).append(true).open(path).unwrap();
    let error = append_to_file_with_sync(
        &mut file,
        JournalTail {
            seq: 0,
            hash: GENESIS_HASH.to_string(),
        },
        sample_event(Principal::human_gui()),
        true,
        |_| Err(std::io::Error::other("injected sync failure")),
    );

    assert!(error.is_err());
}

#[test]
fn a_record_whose_sync_failed_is_not_left_on_disk() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("audit.jsonl");
    let mut file = OpenOptions::new().create(true).append(true).open(&path).unwrap();
    let first = append_to_file_with_sync(
        &mut file,
        JournalTail {
            seq: 0,
            hash: GENESIS_HASH.to_string(),
        },
        sample_event(Principal::human_gui()),
        true,
        |_| Ok(()),
    )
    .unwrap();
    let length_after_first = std::fs::metadata(&path).unwrap().len();

    let tail_after_first = || JournalTail {
        seq: first.seq,
        hash: first.hash.clone(),
    };
    let failed = append_to_file_with_sync(
        &mut file,
        tail_after_first(),
        sample_event(Principal::human_gui()),
        true,
        |_| Err(std::io::Error::other("injected sync failure")),
    );

    assert!(failed.is_err());
    assert_eq!(
        std::fs::metadata(&path).unwrap().len(),
        length_after_first,
        "the unconfirmed record must be removed"
    );
    let next = append_to_file_with_sync(
        &mut file,
        tail_after_first(),
        sample_event(Principal::human_gui()),
        true,
        |_| Ok(()),
    )
    .unwrap();
    assert_eq!(next.seq, 2);
}

#[test]
fn durable_creation_propagates_parent_sync_failure() {
    let dir = TempDir::new().unwrap();
    let parent = dir.path().join("journal");
    std::fs::create_dir(&parent).unwrap();
    let path = parent.join("audit.jsonl");
    let opened = open_file(&path).unwrap();
    assert!(opened.created);

    let moved_parent = dir.path().join("moved-journal");
    std::fs::rename(&parent, moved_parent).unwrap();

    assert!(sync_created_file_and_parent(&opened, &path).is_err());
}

#[tokio::test]
async fn a_record_with_non_canonical_whitespace_in_its_event_json_still_verifies() {
    // Simulates a record written by a differently-formatted (but
    // semantically identical) serialization of AuditEvent -- e.g.
    // a future field-order or whitespace change. Hashing the raw
    // on-disk bytes must still validate it; re-serializing the
    // parsed struct to recompute the hash would not reproduce
    // these exact bytes and would wrongly reject it as tampered.
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("audit.jsonl");
    let event = sample_event(Principal::human_gui());
    let canonical = serde_json::to_string(&event).unwrap();
    let padded = canonical.replacen(':', ":  ", 1);
    assert_ne!(padded, canonical);
    let hash = record_hash(GENESIS_HASH, 1, padded.as_bytes());
    let line = format!(r#"{{"seq":1,"prev_hash":"{GENESIS_HASH}","hash":"{hash}","event":{padded}}}"#);
    tokio::fs::write(&path, format!("{line}\n")).await.unwrap();
    let journal = AuditJournal::open_validated(path).expect("a non-canonical but faithfully hashed record must verify");
    assert!(!journal.recovery().has_unresolved_writes());
}

#[tokio::test]
async fn detects_tamper() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("audit.jsonl");
    let journal = AuditJournal::open_validated(path.clone()).unwrap();
    journal.append(sample_event(Principal::human_gui())).await.unwrap();
    let mut text = tokio::fs::read_to_string(&path).await.unwrap();
    text = text.replace("read_allow", "read_deny");
    tokio::fs::write(&path, text).await.unwrap();
    assert!(matches!(
        journal.verify_chain().await,
        Err(StorageError::JournalCorrupt { seq: 1, .. })
    ));
    assert!(matches!(
        AuditJournal::open_validated(path),
        Err(StorageError::JournalCorrupt { seq: 1, .. })
    ));
}

#[tokio::test]
async fn recent_with_a_short_limit_still_detects_tampering_in_older_records() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("audit.jsonl");
    let journal = AuditJournal::open_validated(path.clone()).unwrap();
    for _ in 0..3 {
        journal.append(sample_event(Principal::human_gui())).await.unwrap();
    }
    let mut text = tokio::fs::read_to_string(&path).await.unwrap();
    text = text.replacen("read_allow", "read_deny", 1);
    tokio::fs::write(path, text).await.unwrap();

    assert!(matches!(
        journal.recent(1).await,
        Err(StorageError::JournalCorrupt { seq: 1, .. })
    ));
}

extern "C" fn ignore_signal(_: libc::c_int) {}

#[test]
fn a_signal_during_a_blocking_journal_lock_does_not_fail_the_append() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("journal.lock");
    let holder = File::create(&path).unwrap();
    let held = FileLock::exclusive(&holder).unwrap();
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = ignore_signal as *const () as libc::sighandler_t;
        action.sa_flags = 0;
        libc::sigemptyset(&mut action.sa_mask);
        assert_eq!(libc::sigaction(libc::SIGUSR2, &action, std::ptr::null_mut()), 0);
    }
    let waiter_file = File::open(&path).unwrap();
    let (thread_id, thread) = {
        let (send, receive) = std::sync::mpsc::channel();
        let waiter = std::thread::spawn(move || {
            send.send(unsafe { libc::pthread_self() }).unwrap();
            FileLock::exclusive(&waiter_file).map(|lock| (lock, waiter_file))
        });
        (receive.recv().unwrap(), waiter)
    };
    std::thread::sleep(std::time::Duration::from_millis(200));
    for _ in 0..3 {
        unsafe { libc::pthread_kill(thread_id, libc::SIGUSR2) };
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(!thread.is_finished(), "the waiter must still be waiting for the lock");
    drop(held);
    assert!(
        thread.join().unwrap().is_ok(),
        "an interrupted wait for the journal lock must continue, not fail"
    );
}

#[test]
fn read_intents_are_not_durable_but_write_and_commit_records_are() {
    let mut event = sample_event(Principal::human_gui());
    event.phase = AuditRecordPhase::Intent;
    assert!(!requires_durable_append(&event));
    event.operation_class = AuditOperationClass::Mutation;
    assert!(requires_durable_append(&event));
    event.phase = AuditRecordPhase::Outcome;
    event.operation_class = AuditOperationClass::TransactionCommit;
    assert!(requires_durable_append(&event));
}

#[tokio::test]
async fn interrupted_read_does_not_block_a_later_write() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("audit.jsonl");
    let connection_id = Uuid::new_v4();
    let journal = AuditJournal::open_validated(path.clone()).unwrap();
    let mut read = sample_event(Principal::human_gui());
    read.connection_id = connection_id;
    read.phase = AuditRecordPhase::Intent;
    read.terminal_status = AuditTerminalStatus::Pending;
    journal.record(read).await.unwrap();
    drop(journal);
    let reopened = AuditJournal::open_validated(path).unwrap();
    assert!(!reopened.recovery().has_unresolved_writes());
    reopened
        .record(write_event(
            connection_id,
            AuditRecordPhase::Intent,
            AuditTerminalStatus::Pending,
        ))
        .await
        .unwrap();
    assert_eq!(reopened.verify_chain().await.unwrap(), 3);
}

#[tokio::test]
async fn lost_read_intent_does_not_block_a_later_write() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("audit.jsonl");
    let connection_id = Uuid::new_v4();
    let journal = AuditJournal::open_validated(path.clone()).unwrap();
    let mut read = sample_event(Principal::human_gui());
    read.connection_id = connection_id;
    read.phase = AuditRecordPhase::Intent;
    read.terminal_status = AuditTerminalStatus::Pending;
    journal.record(read).await.unwrap();
    drop(journal);
    std::fs::write(&path, []).unwrap();
    let reopened = AuditJournal::open_validated(path).unwrap();
    assert!(!reopened.recovery().has_unresolved_writes());
    reopened
        .record(write_event(
            connection_id,
            AuditRecordPhase::Intent,
            AuditTerminalStatus::Pending,
        ))
        .await
        .unwrap();
    assert_eq!(reopened.verify_chain().await.unwrap(), 1);
}

#[tokio::test]
async fn torn_read_tail_preserves_durable_history_and_allows_later_writes() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("audit.jsonl");
    let connection_id = Uuid::new_v4();
    let journal = AuditJournal::open_validated(path.clone()).unwrap();
    journal
        .record(write_event(
            connection_id,
            AuditRecordPhase::Outcome,
            AuditTerminalStatus::Succeeded,
        ))
        .await
        .unwrap();
    let durable_length = std::fs::metadata(&path).unwrap().len();
    let mut read = sample_event(Principal::human_gui());
    read.connection_id = connection_id;
    read.phase = AuditRecordPhase::Intent;
    read.terminal_status = AuditTerminalStatus::Pending;
    journal.record(read).await.unwrap();
    drop(journal);
    let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
    file.set_len(durable_length + 20).unwrap();
    drop(file);
    let reopened = AuditJournal::open_validated(path).unwrap();
    assert!(!reopened.recovery().has_unresolved_writes());
    reopened
        .record(write_event(
            connection_id,
            AuditRecordPhase::Intent,
            AuditTerminalStatus::Pending,
        ))
        .await
        .unwrap();
    assert_eq!(reopened.verify_chain().await.unwrap(), 2);
}

#[test]
fn a_correlation_id_round_trips_and_older_records_without_one_still_parse() {
    let mut event = sample_event(Principal::human_gui());
    assert!(
        serde_json::to_value(&event).unwrap().get("correlation_id").is_none(),
        "an event with no link keeps its old wire format"
    );
    event.correlation_id = Some(Uuid::new_v4());
    let text = serde_json::to_string(&event).unwrap();
    let back: AuditEvent = serde_json::from_str(&text).unwrap();
    assert_eq!(back.correlation_id, event.correlation_id);

    let mut older = serde_json::to_value(&event).unwrap();
    older.as_object_mut().unwrap().remove("correlation_id");
    let parsed: AuditEvent = serde_json::from_value(older).unwrap();
    assert_eq!(parsed.correlation_id, None);
}

#[test]
fn the_first_record_line_is_read_without_loading_the_rest_of_the_journal() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("audit.jsonl");
    std::fs::write(&path, b"\n  \n{\"first\":1}\n{\"second\":2}\n").unwrap();
    assert_eq!(
        first_record_line(&path).unwrap().as_deref(),
        Some(&b"{\"first\":1}"[..])
    );
    std::fs::write(&path, b"{\"only\":1}").unwrap();
    assert_eq!(first_record_line(&path).unwrap().as_deref(), Some(&b"{\"only\":1}"[..]));
    std::fs::write(&path, b"\n \n").unwrap();
    assert_eq!(first_record_line(&path).unwrap(), None);
}
