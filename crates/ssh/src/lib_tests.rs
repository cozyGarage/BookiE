use super::*;

#[tokio::test(start_paused = true)]
async fn host_key_prompt_does_not_consume_the_ssh_handshake_timeout() {
    let (events, receiver) = tokio::sync::mpsc::unbounded_channel();
    let (reply, wait_for_reply) = tokio::sync::oneshot::channel();
    let prompt = tokio::spawn(async move {
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_secs(60)).await;
        reply.send(()).unwrap();
    });
    let handshake = async move {
        events.send(HostKeyPromptEvent::WaitingForUser).unwrap();
        wait_for_reply.await.unwrap();
        events
            .send(HostKeyPromptEvent::UserResponded {
                declined_fingerprint: None,
            })
            .unwrap();
        Ok::<_, ()>("connected")
    };

    let result = wait_for_handshake(handshake, receiver, Duration::from_secs(10)).await;
    prompt.await.unwrap();
    assert!(matches!(result, Ok("connected")));
}

#[tokio::test(start_paused = true)]
async fn ssh_handshake_timeout_resumes_after_host_key_prompt_response() {
    let (events, receiver) = tokio::sync::mpsc::unbounded_channel();
    let (reply, wait_for_reply) = tokio::sync::oneshot::channel();
    let prompt = tokio::spawn(async move {
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_secs(60)).await;
        reply.send(()).unwrap();
    });
    let handshake = async move {
        events.send(HostKeyPromptEvent::WaitingForUser).unwrap();
        wait_for_reply.await.unwrap();
        events
            .send(HostKeyPromptEvent::UserResponded {
                declined_fingerprint: None,
            })
            .unwrap();
        tokio::time::sleep(Duration::from_secs(11)).await;
        Ok::<_, ()>("connected")
    };

    let result = wait_for_handshake(handshake, receiver, Duration::from_secs(10)).await;
    prompt.await.unwrap();
    assert!(matches!(result, Err(HandshakeWaitError::Timeout)));
}

#[tokio::test(start_paused = true)]
async fn host_key_prompt_resumes_only_the_remaining_handshake_budget() {
    let (events, receiver) = tokio::sync::mpsc::unbounded_channel();
    let (prompt_started, wait_for_prompt) = tokio::sync::oneshot::channel();
    let (reply, wait_for_reply) = tokio::sync::oneshot::channel();
    let prompt = tokio::spawn(async move {
        wait_for_prompt.await.unwrap();
        tokio::time::advance(Duration::from_secs(60)).await;
        reply.send(()).unwrap();
    });
    let handshake = async move {
        tokio::time::sleep(Duration::from_secs(8)).await;
        events.send(HostKeyPromptEvent::WaitingForUser).unwrap();
        prompt_started.send(()).unwrap();
        wait_for_reply.await.unwrap();
        events
            .send(HostKeyPromptEvent::UserResponded {
                declined_fingerprint: None,
            })
            .unwrap();
        tokio::time::sleep(Duration::from_secs(3)).await;
        Ok::<_, ()>("connected")
    };

    let result = wait_for_handshake(handshake, receiver, Duration::from_secs(10)).await;
    prompt.await.unwrap();
    assert!(matches!(result, Err(HandshakeWaitError::Timeout)));
}

#[test]
fn client_config_enables_keepalive_so_a_dead_bastion_is_eventually_detected() {
    let config = client_config(&[]);
    assert_eq!(
        config.keepalive_interval,
        Some(KEEPALIVE_INTERVAL),
        "without a keepalive interval, russh never notices an unresponsive peer and \
             a dead bastion hangs until the driver's own timeout fires"
    );
    assert!(
        config.keepalive_max > 0,
        "keepalive_max must stay enabled to bound detection time"
    );
}

#[test]
fn a_server_offering_only_keyboard_interactive_reports_it_is_unsupported() {
    let remaining = russh::MethodSet::from(&[russh::MethodKind::KeyboardInteractive][..]);
    let auth = client::AuthResult::Failure {
        remaining_methods: remaining,
        partial_success: false,
    };
    let error = auth_failure_error(&auth);
    assert!(
        matches!(error, SshError::KeyboardInteractiveUnsupported),
        "expected KeyboardInteractiveUnsupported, got {error:?}"
    );
}

#[test]
fn a_server_still_offering_password_reports_a_plain_auth_failure() {
    let remaining = russh::MethodSet::from(&[russh::MethodKind::KeyboardInteractive, russh::MethodKind::Password][..]);
    let auth = client::AuthResult::Failure {
        remaining_methods: remaining,
        partial_success: false,
    };
    let error = auth_failure_error(&auth);
    assert!(matches!(error, SshError::Auth), "expected Auth, got {error:?}");
}

#[test]
fn unknown_host_key_error_does_not_advise_running_ssh() {
    let known_hosts = PathBuf::from("/home/user/.config/bookie/known_hosts");
    let error = unknown_host_key("db.example.com", 5432, "fp".to_string(), &known_hosts);
    let message = error.to_string();
    assert!(
        !message.contains("or ssh"),
        "message should not advise running the system ssh client, which writes a different known_hosts file: {message}"
    );
    assert!(
        message.contains(known_hosts.display().to_string().as_str()),
        "message should point at this client's own known_hosts path: {message}"
    );
}

#[test]
fn ssh_auth_password_redacts_in_debug() {
    let auth = SshAuth::Password {
        password: SecretString::new("topsecret".to_string().into()),
    };
    let dbg = format!("{auth:?}");
    assert!(!dbg.contains("topsecret"), "password leaked in Debug: {dbg}");
}

#[test]
fn empty_chain_is_rejected() {
    let result = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(SshTunnel::open_chain(&[], "db".into(), 5432, UnknownHostKey::Learn));
    assert!(matches!(result, Err(SshError::EmptyChain)));
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
#[tokio::test]
async fn tcp_built_in_forwards_are_refused_without_peer_identity_support() {
    let hop = SshConfig {
        host: "127.0.0.1".into(),
        port: 22,
        username: "test".into(),
        auth: SshAuth::Agent,
        local_port: None,
    };

    assert!(matches!(
        SshTunnel::open(hop.clone(), "db.internal".into(), 5432, UnknownHostKey::Learn).await,
        Err(SshError::TcpPeerIdentityUnavailable)
    ));
    assert!(matches!(
        SshTunnel::open_chain_on_port(
            std::slice::from_ref(&hop),
            "db.internal".into(),
            5432,
            15432,
            UnknownHostKey::Learn
        )
        .await,
        Err(SshError::TcpPeerIdentityUnavailable)
    ));
    assert!(matches!(
        SshTunnel::open_chain_socket(
            &[hop.clone(), hop],
            "db.internal".into(),
            5432,
            "db.sock",
            UnknownHostKey::Learn
        )
        .await,
        Err(SshError::TcpPeerIdentityUnavailable)
    ));
}

#[test]
fn open_is_single_hop_wrapper_shape() {
    let cfg = SshConfig {
        host: "bastion.example".into(),
        port: 22,
        username: "deploy".into(),
        auth: SshAuth::Password {
            password: SecretString::new("x".to_string().into()),
        },
        local_port: None,
    };
    let hops = std::slice::from_ref(&cfg);
    assert_eq!(hops.len(), 1);
    assert_eq!(hops[0].host, "bastion.example");
}

#[test]
fn ssh_auth_private_key_redacts_passphrase_in_debug() {
    let auth = SshAuth::PrivateKey {
        path: PathBuf::from("/home/user/.ssh/id_ed25519"),
        passphrase: Some(SecretString::new("topsecret".to_string().into())),
    };
    let dbg = format!("{auth:?}");
    assert!(!dbg.contains("topsecret"), "passphrase leaked in Debug: {dbg}");
}

#[test]
fn map_connect_error_prefers_a_recorded_host_key_mismatch_over_the_raw_connect_error() {
    let known_hosts = PathBuf::from("/nonexistent/known_hosts");
    let outcome = Arc::new(Mutex::new(Some(HostKeyOutcome::Changed {
        fingerprint: "new-fp".to_string(),
        line: 3,
    })));
    let err = map_connect_error(russh::Error::Disconnect, "db.example.com", 5432, &known_hosts, &outcome);
    match err {
        SshError::HostKeyMismatch {
            host,
            port,
            new_fingerprint,
            line,
            ..
        } => {
            assert_eq!(host, "db.example.com");
            assert_eq!(port, 5432);
            assert_eq!(new_fingerprint, "new-fp");
            assert_eq!(line, 3);
        }
        other => panic!("expected HostKeyMismatch, got {other:?}"),
    }
}

#[test]
fn map_connect_error_falls_back_to_a_generic_connect_error_without_a_recorded_outcome() {
    let known_hosts = PathBuf::from("/nonexistent/known_hosts");
    let outcome = Arc::new(Mutex::new(None));
    let err = map_connect_error(russh::Error::Disconnect, "db.example.com", 5432, &known_hosts, &outcome);
    assert!(matches!(err, SshError::Connect(_)), "expected Connect, got {err:?}");
}

#[test]
fn check_socket_path_length_accepts_exactly_the_limit() {
    assert!(check_socket_path_length(MAX_SOCKET_PATH_LEN).is_ok());
}

#[test]
fn check_socket_path_length_rejects_one_byte_over_the_limit() {
    let error = check_socket_path_length(MAX_SOCKET_PATH_LEN + 1).unwrap_err();
    let SshError::Bind(error) = error else {
        panic!("expected Bind, got {error}");
    };
    assert!(
        error.to_string().contains("forwarded socket path is too long"),
        "expected the length guard's own message, got: {error}"
    );
}

#[test]
fn bind_local_rejects_a_socket_name_that_makes_the_path_too_long() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let result = runtime.block_on(bind_local(LocalBind::Socket {
        name: "x".repeat(MAX_SOCKET_PATH_LEN + 1),
    }));
    assert!(matches!(result, Err(SshError::Bind(_))));
}

#[test]
fn local_socket_directory_fits_a_short_socket_name() {
    let name = "pg.sock";
    let directory = LocalSocketDir::create(name.len()).unwrap();
    let path = directory.path.join(name);
    assert!(path.as_os_str().len() <= MAX_SOCKET_PATH_LEN);
}

#[test]
fn socket_dir_path_fits_exactly_at_the_limit() {
    assert!(socket_dir_path_fits(MAX_SOCKET_PATH_LEN - 1 - 7, 7));
}

#[test]
fn socket_dir_path_fits_rejects_one_byte_over_the_limit() {
    assert!(!socket_dir_path_fits(MAX_SOCKET_PATH_LEN - 7, 7));
}

struct FakeChannel {
    incoming: tokio::sync::mpsc::UnboundedReceiver<ChannelMsg>,
    sent: Arc<Mutex<Vec<u8>>>,
    eof_calls: Arc<std::sync::atomic::AtomicUsize>,
}

impl RelayChannel for FakeChannel {
    async fn send(&mut self, bytes: &[u8]) -> bool {
        self.sent.lock().unwrap().extend_from_slice(bytes);
        true
    }

    async fn send_eof(&mut self) {
        self.eof_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }

    async fn next_message(&mut self) -> Option<ChannelMsg> {
        self.incoming.recv().await
    }
}

struct RelayHarness {
    client: tokio::io::DuplexStream,
    remote: tokio::sync::mpsc::UnboundedSender<ChannelMsg>,
    sent: Arc<Mutex<Vec<u8>>>,
    eof_calls: Arc<std::sync::atomic::AtomicUsize>,
    task: tokio::task::JoinHandle<()>,
}

fn start_relay() -> RelayHarness {
    let (client, server) = tokio::io::duplex(1024);
    let (remote, incoming) = tokio::sync::mpsc::unbounded_channel();
    let sent = Arc::new(Mutex::new(Vec::new()));
    let eof_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let channel = FakeChannel {
        incoming,
        sent: sent.clone(),
        eof_calls: eof_calls.clone(),
    };
    let task = tokio::spawn(relay(server, channel, CancellationToken::new()));
    RelayHarness {
        client,
        remote,
        sent,
        eof_calls,
        task,
    }
}

const RELAY_DEADLINE: Duration = Duration::from_secs(2);

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn relay_sends_one_eof_after_the_local_client_closes_and_does_not_spin() {
    let mut harness = start_relay();
    harness.client.write_all(b"select 1").await.unwrap();
    harness.client.shutdown().await.unwrap();

    tokio::time::sleep(Duration::from_millis(200)).await;

    assert_eq!(harness.eof_calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(harness.sent.lock().unwrap().as_slice(), b"select 1");
    assert!(!harness.task.is_finished());

    harness
        .remote
        .send(ChannelMsg::Data {
            data: b"row".to_vec().into(),
        })
        .unwrap();
    harness.remote.send(ChannelMsg::Close).unwrap();
    tokio::time::timeout(RELAY_DEADLINE, harness.task)
        .await
        .unwrap()
        .unwrap();

    let mut received = Vec::new();
    harness.client.read_to_end(&mut received).await.unwrap();
    assert_eq!(received, b"row");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn relay_stops_and_closes_the_local_client_when_the_remote_sends_eof() {
    let mut harness = start_relay();
    harness.remote.send(ChannelMsg::Eof).unwrap();

    tokio::time::timeout(RELAY_DEADLINE, harness.task)
        .await
        .unwrap()
        .unwrap();

    let mut received = Vec::new();
    harness.client.read_to_end(&mut received).await.unwrap();
    assert!(received.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn relay_stops_when_the_remote_channel_is_gone() {
    let harness = start_relay();
    drop(harness.remote);

    tokio::time::timeout(RELAY_DEADLINE, harness.task)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn relay_stops_when_the_local_client_is_dropped_and_the_remote_closes() {
    let harness = start_relay();
    drop(harness.client);
    tokio::time::sleep(Duration::from_millis(100)).await;

    assert_eq!(harness.eof_calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    harness.remote.send(ChannelMsg::Close).unwrap();
    tokio::time::timeout(RELAY_DEADLINE, harness.task)
        .await
        .unwrap()
        .unwrap();
}

#[test]
fn only_resource_exhaustion_and_aborted_connections_are_transient_accept_errors() {
    use std::io::{Error, ErrorKind};
    for transient in [
        Error::from_raw_os_error(libc::EMFILE),
        Error::from_raw_os_error(libc::ENFILE),
        Error::from_raw_os_error(libc::ENOBUFS),
        Error::from_raw_os_error(libc::ENOMEM),
        Error::from(ErrorKind::ConnectionAborted),
        Error::from(ErrorKind::Interrupted),
    ] {
        assert!(is_transient_accept_error(&transient), "{transient:?}");
    }
    for fatal in [
        Error::from_raw_os_error(libc::EBADF),
        Error::from_raw_os_error(libc::EINVAL),
        Error::from(ErrorKind::PermissionDenied),
    ] {
        assert!(!is_transient_accept_error(&fatal), "{fatal:?}");
    }
}

#[test]
fn agent_signing_failures_are_not_reported_as_server_attempt_limits() {
    let error = russh::AgentAuthError::Key(russh::keys::Error::KeyIsEncrypted);
    assert!(matches!(
        super::agent_auth_error(error, 2, 8),
        super::SshError::Agent(_)
    ));
    let error = russh::AgentAuthError::Send(russh::SendError {});
    assert!(matches!(
        super::agent_auth_error(error, 2, 8),
        super::SshError::AgentKeyLimit { refused: 2, total: 8 }
    ));
}

#[tokio::test(start_paused = true)]
async fn a_forward_channel_that_never_opens_fails_with_a_timeout_instead_of_hanging() {
    let outcome = open_within(CHANNEL_OPEN_TIMEOUT, std::future::pending::<Result<(), russh::Error>>()).await;
    assert!(matches!(outcome, Err(russh::Error::ConnectionTimeout)), "{outcome:?}");
}

#[tokio::test(start_paused = true)]
async fn a_forward_channel_that_opens_in_time_is_passed_through_untouched() {
    let opened = open_within(CHANNEL_OPEN_TIMEOUT, async { Ok::<_, russh::Error>(7) }).await;
    assert!(matches!(opened, Ok(7)));
    let refused = open_within(CHANNEL_OPEN_TIMEOUT, async { Err::<u8, _>(russh::Error::Disconnect) }).await;
    assert!(matches!(refused, Err(russh::Error::Disconnect)), "{refused:?}");
}

fn names<T: AsRef<str>>(items: &[T]) -> Vec<&str> {
    items.iter().map(AsRef::as_ref).collect()
}

#[test]
fn the_built_in_client_never_offers_a_weak_algorithm() {
    let preferred = client_config(&[]).preferred;
    assert!(!preferred.key.contains(&Algorithm::Rsa { hash: None }));
    assert!(!preferred.key.iter().any(|key| matches!(key, Algorithm::Dsa)));
    for cipher in names(&preferred.cipher) {
        assert!(
            !["cbc", "3des", "blowfish", "arcfour", "rc4"]
                .iter()
                .any(|weak| cipher.contains(weak)),
            "{cipher}"
        );
    }
    for mac in names(&preferred.mac) {
        assert!(!mac.contains("sha1") && !mac.contains("md5"), "{mac}");
    }
    for kex in names(&preferred.kex) {
        assert!(!kex.contains("sha1"), "{kex}");
    }
}

#[test]
fn the_built_in_client_still_offers_the_modern_algorithms() {
    let preferred = client_config(&[]).preferred;
    for key in [
        Algorithm::Ed25519,
        Algorithm::Rsa {
            hash: Some(HashAlg::Sha256),
        },
        Algorithm::Rsa {
            hash: Some(HashAlg::Sha512),
        },
    ] {
        assert!(preferred.key.contains(&key), "{key:?}");
    }
    assert!(names(&preferred.cipher).contains(&"chacha20-poly1305@openssh.com"));
    assert!(names(&preferred.cipher).contains(&"aes256-gcm@openssh.com"));
    assert!(names(&preferred.mac).contains(&"hmac-sha2-256-etm@openssh.com"));
    assert!(names(&preferred.kex).contains(&"curve25519-sha256"));
}

#[test]
fn a_failed_negotiation_maps_to_its_named_class_and_compression_stays_generic() {
    let refusal = |kind| russh::Error::NoCommonAlgo {
        kind,
        ours: Vec::new(),
        theirs: vec!["ssh-rsa".to_owned(), "ssh-dss".to_owned()],
    };
    match algorithm_refusal(&refusal(russh::AlgorithmKind::Key)) {
        Some(SshError::NoAcceptableAlgorithm { class, offered }) => {
            assert_eq!(class, AlgorithmClass::HostKey);
            assert_eq!(offered, "ssh-rsa, ssh-dss");
        }
        other => panic!("{other:?}"),
    }
    assert!(algorithm_refusal(&refusal(russh::AlgorithmKind::Compression)).is_none());
    assert!(algorithm_refusal(&russh::Error::Kex).is_none());
}

#[test]
fn the_refusal_message_names_the_class_and_the_offer() {
    let message = SshError::NoAcceptableAlgorithm {
        class: AlgorithmClass::Cipher,
        offered: "3des-cbc".into(),
    }
    .to_string();
    assert!(message.contains("no acceptable cipher algorithm"), "{message}");
    assert!(message.contains("The server offered: 3des-cbc"), "{message}");
}

fn block_on<F: std::future::Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(future)
}

#[test]
fn an_ephemeral_bind_gets_a_nonzero_port() {
    let (_listener, port, _) = block_on(bind_local(LocalBind::Tcp)).unwrap();
    assert_ne!(port, 0);
}

#[test]
fn a_fixed_bind_listens_on_the_requested_port() {
    let free = std::net::TcpListener::bind(("127.0.0.1", 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let (_listener, port, _) = block_on(bind_local(LocalBind::FixedTcp { port: free })).unwrap();
    assert_eq!(port, free);
}

#[test]
fn a_fixed_bind_on_a_busy_port_names_the_port_in_a_bind_error() {
    let held = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let busy = held.local_addr().unwrap().port();
    let Err(SshError::Bind(error)) = block_on(bind_local(LocalBind::FixedTcp { port: busy })) else {
        panic!("expected a bind error");
    };
    assert_eq!(error.kind(), std::io::ErrorKind::AddrInUse);
    assert!(error.to_string().contains(&busy.to_string()), "{error}");
}

#[test]
fn the_built_in_client_asks_first_for_the_key_type_it_already_knows() {
    let key_order = |recorded: &[Algorithm]| client_config(recorded).preferred.key.to_vec();
    let ecdsa = Algorithm::Ecdsa {
        curve: EcdsaCurve::NistP256,
    };
    assert_eq!(key_order(&[])[0], Algorithm::Ed25519);
    let ecdsa_known = key_order(std::slice::from_ref(&ecdsa));
    assert_eq!(ecdsa_known[0], ecdsa);
    assert_eq!(ecdsa_known.len(), HOST_KEY_ALGORITHMS.len());
    let rsa_known = key_order(&[Algorithm::Rsa { hash: None }]);
    assert!(
        rsa_known[..2].iter().all(|key| matches!(key, Algorithm::Rsa { .. })),
        "{rsa_known:?}"
    );
}

#[test]
fn a_named_pipe_private_key_is_refused_instead_of_blocking_the_connect() {
    let dir = tempfile::tempdir().unwrap();
    let pipe = dir.path().join("id_ed25519");
    let path = std::ffi::CString::new(pipe.to_str().unwrap()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || sender.send(load_private_key(&pipe, None).is_err()).ok());

    let refused = receiver
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("opening a named pipe must not block");
    assert!(refused);
}
