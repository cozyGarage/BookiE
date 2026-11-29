use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio_util::sync::CancellationToken;

use crate::bridge::McpBridge;
use crate::server::serve_json_rpc_lines;

const MAX_CONNECTIONS: usize = 8;

pub fn default_socket_path() -> Option<PathBuf> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
    #[cfg(target_os = "macos")]
    let temporary = Some(std::env::temp_dir());
    #[cfg(not(target_os = "macos"))]
    let temporary = None;
    socket_path(runtime, temporary, rustix::process::geteuid().as_raw())
}

fn socket_path(runtime: Option<PathBuf>, temporary: Option<PathBuf>, uid: u32) -> Option<PathBuf> {
    runtime
        .filter(|directory| directory.is_absolute())
        .map(|directory| directory.join("bookie/mcp.sock"))
        .or_else(|| {
            temporary
                .filter(|directory| directory.is_absolute())
                .map(|directory| directory.join(format!("bookie-{uid}/mcp.sock")))
        })
}

pub async fn serve_unix_socket_until(
    bridge: Arc<McpBridge>,
    path: PathBuf,
    shutdown: CancellationToken,
) -> Result<(), String> {
    serve_for_owner(bridge, path, shutdown, None).await
}

async fn serve_for_owner(
    bridge: Arc<McpBridge>,
    path: PathBuf,
    shutdown: CancellationToken,
    expected_owner: Option<u32>,
) -> Result<(), String> {
    let listener = bind_private_socket(&path).await?;
    let owner = match expected_owner {
        Some(owner) => owner,
        None => std::fs::metadata(&path).map_err(|error| error.to_string())?.uid(),
    };
    tracing::info!(path = %path.display(), "MCP socket listening");
    let slots = Arc::new(tokio::sync::Semaphore::new(MAX_CONNECTIONS));
    loop {
        let accepted = tokio::select! {
            () = shutdown.cancelled() => break,
            accepted = listener.accept() => accepted,
        };
        let Ok((stream, _)) = accepted else {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            continue;
        };
        if !stream.peer_cred().is_ok_and(|peer| peer.uid() == owner) {
            continue;
        }
        let Ok(slot) = slots.clone().try_acquire_owned() else {
            continue;
        };
        let bridge = bridge.clone();
        tokio::spawn(async move {
            let _slot = slot;
            let (reader, writer) = stream.into_split();
            let _ = serve_json_rpc_lines(bridge, BufReader::new(reader), writer).await;
        });
    }
    let _ = std::fs::remove_file(&path);
    Ok(())
}

async fn bind_private_socket(path: &Path) -> Result<UnixListener, String> {
    let directory = path
        .parent()
        .ok_or_else(|| "the MCP socket path has no directory".to_string())?;
    match std::fs::symlink_metadata(directory) {
        Ok(metadata) => {
            let ours = rustix::process::geteuid().as_raw();
            if !metadata.is_dir() || metadata.permissions().mode() & 0o077 != 0 || metadata.uid() != ours {
                return Err(format!(
                    "{} must be a directory that only you own and can open (mode 0700)",
                    directory.display()
                ));
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(directory)
                .map_err(|error| error.to_string())?;
        }
        Err(error) => return Err(error.to_string()),
    }
    if let Ok(existing) = std::fs::symlink_metadata(path) {
        if !existing.file_type().is_socket() {
            return Err(format!("{} exists and is not a socket", path.display()));
        }
        if UnixStream::connect(path).await.is_ok() {
            return Err(format!("another BookiE is already serving {}", path.display()));
        }
        std::fs::remove_file(path).map_err(|error| error.to_string())?;
    }
    let listener = UnixListener::bind(path).map_err(|error| error.to_string())?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).map_err(|error| error.to_string())?;
    Ok(listener)
}

pub async fn relay_to_socket<R, W>(path: &Path, input: R, output: W, token: Option<String>) -> Result<(), String>
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin,
{
    let stream = UnixStream::connect(path)
        .await
        .map_err(|error| format!("cannot reach the BookiE MCP socket {}: {error}", path.display()))?;
    let (mut from_socket, mut to_socket) = stream.into_split();
    let upstream = tokio::spawn(async move {
        let mut input = BufReader::new(input);
        let mut line = String::new();
        while input.read_line(&mut line).await.is_ok_and(|read| read > 0) {
            let outgoing = token
                .as_deref()
                .map_or_else(|| line.clone(), |token| with_token(&line, token));
            if to_socket.write_all(outgoing.as_bytes()).await.is_err() {
                break;
            }
            line.clear();
        }
        let _ = to_socket.shutdown().await;
    });
    let mut output = output;
    let result = tokio::io::copy(&mut from_socket, &mut output).await;
    upstream.abort();
    result.map(|_| ()).map_err(|error| error.to_string())
}

fn with_token(line: &str, token: &str) -> String {
    let Ok(mut message) = serde_json::from_str::<serde_json::Value>(line) else {
        return line.to_owned();
    };
    let Some(object) = message.as_object_mut().filter(|object| object.contains_key("method")) else {
        return line.to_owned();
    };
    let carries_token = object
        .get("params")
        .is_some_and(|params| crate::server::extract_token_str(params).is_some());
    if !carries_token
        && let Some(meta) = object
            .entry("params")
            .or_insert_with(|| serde_json::json!({}))
            .as_object_mut()
            .and_then(|params| {
                params
                    .entry("_meta")
                    .or_insert_with(|| serde_json::json!({}))
                    .as_object_mut()
            })
    {
        meta.insert("authorization".into(), serde_json::json!(token));
    }
    format!("{message}\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tokens::TokenStore;
    use async_trait::async_trait;
    use bookie_core::Connection;
    use tokio::io::AsyncReadExt;

    #[test]
    fn socket_path_prefers_runtime_and_requires_absolute_fallback() {
        let runtime = PathBuf::from("/run/user/123");
        let temp = PathBuf::from("/tmp/user-123");
        assert_eq!(
            socket_path(Some(runtime.clone()), Some(temp.clone()), 123),
            Some(runtime.join("bookie/mcp.sock"))
        );
        assert_eq!(
            socket_path(None, Some(temp.clone()), 123),
            Some(temp.join("bookie-123/mcp.sock"))
        );
        assert_eq!(socket_path(Some(PathBuf::from("relative")), None, 123), None);
        assert_eq!(socket_path(None, Some(PathBuf::from("relative")), 123), None);
    }

    #[tokio::test]
    async fn temporary_socket_rejects_symlinked_directory() {
        let temporary = tempfile::tempdir().unwrap();
        let target = tempfile::tempdir().unwrap();
        let path = socket_path(None, Some(temporary.path().to_path_buf()), own_uid()).unwrap();
        std::os::unix::fs::symlink(target.path(), path.parent().unwrap()).unwrap();
        assert!(bind_private_socket(&path).await.is_err());
        assert!(!target.path().join("mcp.sock").exists());
    }

    struct NoProvider;

    #[async_trait]
    impl crate::bridge::ConnectionProvider for NoProvider {
        async fn list_saved_connections(&self) -> Result<Vec<bookie_storage::SavedConnection>, String> {
            Ok(Vec::new())
        }

        async fn connection(&self, _: uuid::Uuid, _: bookie_policy::Principal) -> Result<Arc<dyn Connection>, String> {
            Err("unused".into())
        }
    }

    async fn answer_to_ping(expected_owner: u32) -> Vec<u8> {
        let directory = tempfile::tempdir().unwrap();
        let tokens = Arc::new(TokenStore::open(directory.path().join("tokens.json")).unwrap());
        let bridge = Arc::new(McpBridge::new(Arc::new(NoProvider), tokens));
        let path = directory.path().join("run").join("mcp.sock");
        let shutdown = CancellationToken::new();
        let server = tokio::spawn(serve_for_owner(
            bridge,
            path.clone(),
            shutdown.clone(),
            Some(expected_owner),
        ));
        for _ in 0..200 {
            if std::fs::symlink_metadata(&path).is_ok() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let stream = UnixStream::connect(&path).await.unwrap();
        let (mut reader, mut writer) = stream.into_split();
        let _ = writer
            .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n")
            .await;
        let mut received = Vec::new();
        let mut line = [0u8; 256];
        let read = tokio::time::timeout(std::time::Duration::from_secs(5), reader.read(&mut line)).await;
        if let Ok(Ok(count)) = read {
            received.extend_from_slice(&line[..count]);
        }
        shutdown.cancel();
        let _ = server.await;
        received
    }

    fn own_uid() -> u32 {
        rustix::process::geteuid().as_raw()
    }

    #[tokio::test]
    async fn a_connection_from_another_user_is_dropped_without_an_answer() {
        let received = answer_to_ping(own_uid() + 1).await;
        assert!(
            received.is_empty(),
            "a stranger got: {}",
            String::from_utf8_lossy(&received)
        );
    }

    #[tokio::test]
    async fn a_connection_from_the_owner_gets_an_answer() {
        let received = answer_to_ping(own_uid()).await;
        assert!(
            String::from_utf8_lossy(&received).contains("\"result\""),
            "{}",
            String::from_utf8_lossy(&received)
        );
    }
}
