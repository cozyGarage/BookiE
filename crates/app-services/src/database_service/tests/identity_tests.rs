use super::*;

#[tokio::test]
async fn entry_generation_survives_reconnect_and_rejects_replacement() {
    let service = DatabaseService::new();
    let id = open_memory_connection(&service, "generation").await;
    let generation = service.connections.lock().unwrap().get(&id).unwrap().generation;
    let replacement = drivers_sqlite::SqliteDriver
        .connect(ConnectOptions {
            database: ":memory:".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    {
        let entries = service.connections.lock().unwrap();
        entries.get(&id).unwrap().inner.lock().unwrap().connection = Arc::from(replacement);
    }
    assert!(
        service
            .guard_for_generation(id, generation, Principal::human_gui())
            .is_some()
    );
    service.close(id);
    let other_id = open_memory_connection(&service, "replacement").await;
    let other_generation = service.connections.lock().unwrap().get(&other_id).unwrap().generation;
    assert_ne!(generation, other_generation);
    service.close_generation(other_id, generation);
    assert!(service.is_active(other_id));
    service.close_generation(other_id, other_generation);
    assert!(!service.is_active(other_id));
}

#[tokio::test]
async fn session_identity_survives_new_guards_but_changes_on_reconnect() {
    let service = DatabaseService::new();
    let id = open_memory_connection(&service, "identity").await;
    let (first_guard, first) = service.get_with_identity(id).unwrap();
    let (second_guard, second) = service.get_with_identity(id).unwrap();
    assert!(!Arc::ptr_eq(&first_guard, &second_guard));
    assert_eq!(first, second);
    let (_, guarded_identity) = service.guard_with_identity(id, Principal::human_gui()).unwrap();
    assert_eq!(guarded_identity, first);
    let mut index = crate::completion::SchemaIndex::default();
    assert!(index.sync_connection(&first));
    index.set_columns("items", vec!["id".into()]);
    let request = index.request("items".into());
    assert!(!index.sync_connection(&second));
    assert!(index.knows_columns("items"));
    assert!(index.accepts(&request));
    let replacement = drivers_sqlite::SqliteDriver
        .connect(ConnectOptions {
            database: ":memory:".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    {
        let entries = service.connections.lock().unwrap();
        entries.get(&id).unwrap().inner.lock().unwrap().connection = Arc::from(replacement);
    }
    let current = service.identity(id).unwrap();
    assert_ne!(first, current);
    let (_, guarded_identity) = service.guard_with_identity(id, Principal::human_gui()).unwrap();
    assert_eq!(guarded_identity, current);
    assert_ne!(guarded_identity, first);
    assert!(index.sync_connection(&current));
    assert!(!index.accepts(&request));
    service.close(id);
    assert!(service.identity(id).is_none());
}

#[tokio::test]
async fn agent_handle_requires_the_engine_it_was_authorized_for() {
    let service = DatabaseService::new();
    let id = open_memory_connection(&service, "engine").await;
    let agent = Principal::Agent {
        token: "t".into(),
        client: None,
        model: None,
    };
    assert!(service.handle_for_driver(id, agent.clone(), "sqlite").is_some());
    assert!(service.handle_for_driver(id, agent.clone(), "postgres").is_none());
    assert!(service.handle_for_driver(id, agent, "").is_none());
}

#[tokio::test]
async fn app_provider_opens_an_agent_connection_only_for_its_engine() {
    use bookie_mcp::ConnectionProvider;
    let service = Arc::new(DatabaseService::new());
    let id = open_memory_connection(&service, "provider").await;
    let provider = crate::mcp_service::AppConnectionProvider::default();
    provider.register_database(&service);
    let agent = Principal::Agent {
        token: "t".into(),
        client: None,
        model: None,
    };

    assert!(
        provider
            .connection_for_driver(id, agent.clone(), "sqlite")
            .await
            .is_ok()
    );
    let refused = provider
        .connection_for_driver(id, agent, "postgres")
        .await
        .err()
        .unwrap();
    assert!(refused.contains("postgres"), "{refused}");
    assert!(
        provider
            .connection_for_driver(id, Principal::human_gui(), "sqlite")
            .await
            .is_ok()
    );
}
