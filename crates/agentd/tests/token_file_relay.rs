#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use serde_json::Value;
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
fn daemon_binary() -> std::path::PathBuf {
    std::env::var_os("CARGO_BIN_EXE_bookie-agentd")
        .unwrap_or_else(|| env!("CARGO_BIN_EXE_bookie-agentd").into())
        .into()
}

const RELAY_WAIT: std::time::Duration = std::time::Duration::from_secs(60);

#[test]
fn relay_accepts_file_and_direct_tokens_and_rejects_conflicting_inputs() {
    use std::os::unix::net::UnixListener;
    let root = tempfile::tempdir().unwrap();
    std::fs::set_permissions(root.path(), std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    let token_path = root.path().join("token");
    std::fs::write(&token_path, "relay-secret").unwrap();
    for from_file in [false, true] {
        let socket = root.path().join("relay.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let mut command = Command::new(daemon_binary());
        command
            .arg("--connect-socket")
            .arg(&socket)
            .env_remove("BOOKIE_MCP_TOKEN")
            .env_remove("BOOKIE_MCP_TOKEN_FILE")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if from_file {
            command.env("BOOKIE_MCP_TOKEN_FILE", &token_path);
        } else {
            command.env("BOOKIE_MCP_TOKEN", "relay-secret");
        }
        let mut child = command.spawn().unwrap();
        listener.set_nonblocking(true).unwrap();
        let deadline = std::time::Instant::now() + RELAY_WAIT;
        let stream = loop {
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    if child.try_wait().unwrap().is_some() {
                        let output = child.wait_with_output().unwrap();
                        panic!("relay exited: {}", String::from_utf8_lossy(&output.stderr));
                    }
                    assert!(std::time::Instant::now() < deadline, "relay did not connect");
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                Err(error) => panic!("accept: {error}"),
            }
        };
        stream.set_read_timeout(Some(RELAY_WAIT)).unwrap();
        writeln!(child.stdin.take().unwrap(), "{{\"method\":\"tools/list\"}}").unwrap();
        let mut line = String::new();
        BufReader::new(&stream).read_line(&mut line).unwrap();
        let request: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(request["params"]["_meta"]["authorization"], "relay-secret");
        drop(stream);
        assert!(child.wait().unwrap().success());
        drop(listener);
        std::fs::remove_file(socket).unwrap();
    }
    let output = Command::new(daemon_binary())
        .arg("--connect-socket")
        .env("BOOKIE_MCP_TOKEN", "relay-secret")
        .env("BOOKIE_MCP_TOKEN_FILE", &token_path)
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(!String::from_utf8_lossy(&output.stderr).contains("relay-secret"));
    let output = Command::new(daemon_binary())
        .arg("--connect-socket")
        .env("BOOKIE_MCP_TOKEN", "")
        .env("BOOKIE_MCP_TOKEN_FILE", &token_path)
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("Set only one MCP token input"));
}

#[test]
fn help_is_available_even_when_the_token_file_is_unreadable() {
    let output = Command::new(daemon_binary())
        .arg("--help")
        .env_remove("BOOKIE_MCP_TOKEN")
        .env("BOOKIE_MCP_TOKEN_FILE", "/nonexistent/bookie-token")
        .output()
        .unwrap();
    assert!(output.status.success());
}

#[test]
fn issuing_a_token_does_not_read_the_input_token_file() {
    let root = tempfile::tempdir().unwrap();
    let policy = root.path().join("policy.toml");
    std::fs::write(&policy, "").unwrap();
    let output = Command::new(daemon_binary())
        .arg("--policy")
        .arg(&policy)
        .arg("--issue-token")
        .arg("test")
        .arg("--connection")
        .arg("00000000-0000-0000-0000-000000000001")
        .arg("--token-file")
        .arg(root.path().join("issued"))
        .env("XDG_CONFIG_HOME", root.path().join("config"))
        .env("XDG_DATA_HOME", root.path().join("data"))
        .env_remove("BOOKIE_MCP_TOKEN")
        .env("BOOKIE_MCP_TOKEN_FILE", root.path().join("missing"))
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("not found"));
}
