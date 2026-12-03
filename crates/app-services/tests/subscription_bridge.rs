#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bookie_app_services::command_bridge::{ChannelEventSink, Command, DispatchContext, Epoch, Event, dispatch};
use bookie_app_services::database_service::DatabaseService;
use bookie_app_services::driver_error_presentation::DriverFailurePresentation;
use bookie_app_services::read_session_store::{
    ReadSessionStore, SubscriptionMessage, SubscriptionRequest, SubscriptionSample, SubscriptionSampler,
};
use bookie_core::{AuthMode, ConnectOptions, DriverError, DriverRegistry, Environment, OperationControl};
use bookie_storage::SavedConnection;
use tokio::sync::oneshot;
use uuid::Uuid;

struct FixedSampler {
    started: Mutex<Option<oneshot::Sender<()>>>,
    disconnect_next: AtomicBool,
    dropped_follows: Arc<AtomicUsize>,
}

impl FixedSampler {
    fn new() -> Self {
        Self {
            started: Mutex::new(None),
            disconnect_next: AtomicBool::new(false),
            dropped_follows: Arc::new(AtomicUsize::new(0)),
        }
    }
}

struct FollowDrop(Arc<AtomicUsize>);

impl Drop for FollowDrop {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

struct ConfigHomeRestore(Option<std::ffi::OsString>);

impl Drop for ConfigHomeRestore {
    fn drop(&mut self) {
        unsafe {
            if let Some(previous) = self.0.take() {
                std::env::set_var("XDG_CONFIG_HOME", previous);
            } else {
                std::env::remove_var("XDG_CONFIG_HOME");
            }
        }
    }
}

impl SubscriptionSampler for FixedSampler {
    fn validate(&self, _: &str, _: &SubscriptionRequest) -> Result<(), DriverError> {
        Ok(())
    }

    fn sample<'a>(
        &'a self,
        _: &str,
        _: ConnectOptions,
        request: SubscriptionRequest,
    ) -> Pin<Box<dyn Future<Output = Result<SubscriptionSample, DriverError>> + Send + 'a>> {
        Box::pin(async move {
            let channel = request.patterns.first().cloned().unwrap_or_default();
            Ok(SubscriptionSample {
                messages: vec![SubscriptionMessage {
                    channel,
                    pattern: Some("events.*".into()),
                    payload: "created".into(),
                    payload_bytes: 7,
                }],
                reached_limit: false,
            })
        })
    }

    fn follow(
        &self,
        _: &str,
        _: ConnectOptions,
        _: Vec<String>,
        cancel: tokio_util::sync::CancellationToken,
        mut on_message: Box<dyn FnMut(SubscriptionMessage) + Send>,
    ) -> Pin<Box<dyn Future<Output = Result<u64, DriverError>> + Send + '_>> {
        let started = self.started.lock().unwrap().take();
        let disconnect = self.disconnect_next.swap(false, Ordering::SeqCst);
        let dropped = Arc::clone(&self.dropped_follows);
        Box::pin(async move {
            let _drop = FollowDrop(dropped);
            on_message(SubscriptionMessage {
                channel: "events.*".into(),
                pattern: Some("events.*".into()),
                payload: "created".into(),
                payload_bytes: 7,
            });
            if let Some(started) = started {
                let _ = started.send(());
            }
            if disconnect {
                return Err(DriverError::Disconnected);
            }
            cancel.cancelled().await;
            Ok(1)
        })
    }
}

async fn assert_subscription_audit(database: &DatabaseService) {
    let subscriptions: Vec<_> = database
        .recent_audit(20)
        .await
        .unwrap()
        .into_iter()
        .filter(|event| event.decision_rule == "administrative_subscribe")
        .collect();
    let intents: Vec<_> = subscriptions
        .iter()
        .filter(|event| event.phase == bookie_policy::AuditRecordPhase::Intent)
        .collect();
    let outcomes: Vec<_> = subscriptions
        .iter()
        .filter(|event| event.phase == bookie_policy::AuditRecordPhase::Outcome)
        .collect();
    assert_eq!(intents.len(), 3, "sample, stop and disconnect each record intent");
    assert_eq!(outcomes.len(), 3, "sample, stop and disconnect each record outcome");
    for intent in intents {
        assert_eq!(
            outcomes
                .iter()
                .filter(|outcome| outcome.operation_id == intent.operation_id)
                .count(),
            1,
            "each subscription intent must have one terminal outcome"
        );
    }
    for status in [
        bookie_policy::AuditTerminalStatus::Succeeded,
        bookie_policy::AuditTerminalStatus::Cancelled,
        bookie_policy::AuditTerminalStatus::Failed,
    ] {
        assert!(outcomes.iter().any(|event| event.terminal_status == status));
    }
}

#[tokio::test]
async fn subscription_sample_and_live_follow_keep_policy_and_cleanup_boundaries() {
    let directory = tempfile::tempdir().unwrap();
    let _config_home = ConfigHomeRestore(std::env::var_os("XDG_CONFIG_HOME"));
    unsafe { std::env::set_var("XDG_CONFIG_HOME", directory.path()) };
    let database_path = directory.path().join("session.db");
    std::fs::File::create(&database_path).unwrap();
    let connection = SavedConnection {
        auth_source: None,
        id: Uuid::new_v4(),
        name: "fixture".into(),
        driver_id: "sqlite".into(),
        host: String::new(),
        port: 0,
        socket_dir: None,
        socket_path: None,
        database: database_path.to_string_lossy().into_owned(),
        username: String::new(),
        use_tls: false,
        tls_mode: None,
        tls_root_cert: None,
        tls_client_cert: None,
        tls_client_key: None,
        tls_strict_encryption: false,
        read_only: true,
        auth_mode: AuthMode::Password,
        environment: Environment::Local,
        ssh: None,
        last_opened_at: None,
        connect_timeout_secs: None,
        query_timeout_secs: None,
        attached_databases: Vec::new(),
    };
    bookie_storage::save_connections(std::slice::from_ref(&connection))
        .await
        .unwrap();
    let mut registry = DriverRegistry::new();
    registry.register(Arc::new(drivers_sqlite::SqliteDriver));
    let sampler = Arc::new(FixedSampler::new());
    let sessions = Arc::new(
        ReadSessionStore::new(Arc::new(registry), Arc::new(DatabaseService::new_isolated()))
            .with_subscription_sampler(sampler.clone()),
    );
    let control = OperationControl::with_timeout(Duration::from_secs(5));
    let opened = sessions.open_saved(connection.id, &control).await.unwrap();
    let (sender, mut receiver) = tokio::sync::mpsc::channel(2);
    let sink = ChannelEventSink::new(sender);
    let cancellation = tokio_util::sync::CancellationToken::new();
    cancellation.cancel();
    let cancelled = OperationControl::new(cancellation, None);

    dispatch(
        DispatchContext::Sessions(sessions.as_ref()),
        Command::SampleSubscription {
            epoch: Epoch(89),
            session_id: opened.session_id,
            request: SubscriptionRequest {
                patterns: vec!["events.*".into()],
                max_messages: 10,
                window: Duration::from_secs(2),
            },
        },
        &cancelled,
        &sink,
    )
    .await
    .unwrap();
    assert!(matches!(
        receiver.try_recv().unwrap(),
        Event::SubscriptionSampled {
            epoch: Epoch(89),
            outcome: Err(DriverFailurePresentation::Cancelled)
        }
    ));

    dispatch(
        DispatchContext::Sessions(sessions.as_ref()),
        Command::SampleSubscription {
            epoch: Epoch(90),
            session_id: opened.session_id,
            request: SubscriptionRequest {
                patterns: vec!["events.*".into()],
                max_messages: 10,
                window: Duration::from_secs(2),
            },
        },
        &control,
        &sink,
    )
    .await
    .unwrap();

    let Event::SubscriptionSampled { epoch, outcome } = receiver.try_recv().unwrap() else {
        panic!("subscription command returned a different event");
    };
    assert_eq!(epoch, Epoch(90));
    assert_eq!(
        outcome.unwrap(),
        SubscriptionSample {
            messages: vec![SubscriptionMessage {
                channel: "events.*".into(),
                pattern: Some("events.*".into()),
                payload: "created".into(),
                payload_bytes: 7,
            }],
            reached_limit: false,
        }
    );

    let (started_tx, started_rx) = oneshot::channel();
    *sampler.started.lock().unwrap() = Some(started_tx);
    let cancellation = tokio_util::sync::CancellationToken::new();
    let follow_control = OperationControl::new(cancellation.clone(), None);
    let (message_tx, mut message_rx) = tokio::sync::mpsc::unbounded_channel();
    let follow_sessions = Arc::clone(&sessions);
    let session_id = opened.session_id;
    let follow = tokio::spawn(async move {
        follow_sessions
            .follow_subscription(
                session_id,
                vec!["events.*".into()],
                &follow_control,
                Box::new(move |message| {
                    let _ = message_tx.send(message);
                }),
            )
            .await
    });
    started_rx.await.unwrap();
    assert_eq!(
        message_rx.recv().await.unwrap(),
        SubscriptionMessage {
            channel: "events.*".into(),
            pattern: Some("events.*".into()),
            payload: "created".into(),
            payload_bytes: 7,
        }
    );
    cancellation.cancel();
    assert!(matches!(
        follow.await.unwrap(),
        Err(DriverFailurePresentation::Cancelled)
    ));
    assert_eq!(sampler.dropped_follows.load(Ordering::SeqCst), 1);

    let (started_tx, started_rx) = oneshot::channel();
    *sampler.started.lock().unwrap() = Some(started_tx);
    sampler.disconnect_next.store(true, Ordering::SeqCst);
    let disconnect_control = OperationControl::with_timeout(Duration::from_secs(5));
    let disconnected = sessions
        .follow_subscription(
            session_id,
            vec!["events.*".into()],
            &disconnect_control,
            Box::new(|_| {}),
        )
        .await;
    started_rx.await.unwrap();
    assert!(matches!(disconnected, Err(DriverFailurePresentation::Disconnected)));
    assert_eq!(sampler.dropped_follows.load(Ordering::SeqCst), 2);

    assert_subscription_audit(sessions.database_service()).await;
}
