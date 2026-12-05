use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use super::argv::ControlOp;
use super::error::spawn_failure;
use super::stderr_classify::{ClassifyContext, classify};
use super::supervisor::{ForwardCancel, run_control};
use super::{ForwardTarget, LocalEndpoint, OpenSshError, OpenSshSession, TimeoutPhase};

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ForwardRoute {
    #[default]
    UnixSocket,
    NamedUnixSocket(String),
    LoopbackTcp,
    FixedLoopbackTcp(u16),
}

#[derive(Debug)]
pub struct OpenSshForward {
    session: Arc<OpenSshSession>,
    target: ForwardTarget,
    local: LocalEndpoint,
    ssh_listen: LocalEndpoint,
    relay: Option<tokio::task::JoinHandle<()>>,
}

impl OpenSshForward {
    pub fn local_endpoint(&self) -> &LocalEndpoint {
        &self.local
    }

    pub fn target(&self) -> &ForwardTarget {
        &self.target
    }

    pub fn session(&self) -> &Arc<OpenSshSession> {
        &self.session
    }
}

impl OpenSshSession {
    pub async fn forward(
        self: &Arc<Self>,
        target: ForwardTarget,
        route: ForwardRoute,
    ) -> Result<OpenSshForward, OpenSshError> {
        let retries = usize::from(route == ForwardRoute::LoopbackTcp);
        let mut attempt = 0;
        loop {
            match self.forward_once(target.clone(), route.clone()).await {
                Err(OpenSshError::ForwardRejected { .. }) if attempt < retries => attempt += 1,
                result => return result,
            }
        }
    }

    async fn forward_once(
        self: &Arc<Self>,
        target: ForwardTarget,
        route: ForwardRoute,
    ) -> Result<OpenSshForward, OpenSshError> {
        if self.is_closed() {
            return Err(self.master_exited());
        }
        if !crate::peer_uid::tcp_peer_identity_supported()
            && matches!(&route, ForwardRoute::LoopbackTcp | ForwardRoute::FixedLoopbackTcp(_))
        {
            return Err(OpenSshError::TcpPeerIdentityUnavailable);
        }
        let (listener, ssh_listen) = match route {
            ForwardRoute::LoopbackTcp | ForwardRoute::FixedLoopbackTcp(_) => {
                let port = match route {
                    ForwardRoute::FixedLoopbackTcp(port) => port,
                    _ => 0,
                };
                (
                    Some(bind_loopback(port).await?),
                    self.local_endpoint(ForwardRoute::UnixSocket)?,
                )
            }
            route => (None, self.local_endpoint(route)?),
        };
        let request = run_control(
            &self.ssh_program,
            &self.control,
            ControlOp::Forward {
                listen: &ssh_listen,
                target: &target,
            },
        );
        let output = tokio::time::timeout(self.timeouts.channel_open, request)
            .await
            .map_err(|_| OpenSshError::Timeout {
                phase: TimeoutPhase::ChannelOpen,
            })?
            .map_err(|error| spawn_failure(&self.ssh_program, &error))?;
        if !output.status.success() {
            let target_text = target.to_string();
            let context = ClassifyContext {
                host: &self.host,
                forward_target: Some(&target_text),
                declined_host_key: None,
            };
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(classify(output.status.code(), &stderr, &context));
        }
        let (local, relay) = match (listener, &ssh_listen) {
            (Some(listener), LocalEndpoint::Unix(socket)) => {
                let address = listener.local_addr().map_err(|error| OpenSshError::LocalBind {
                    detail: error.to_string(),
                })?;
                (
                    LocalEndpoint::Tcp(address),
                    Some(tokio::spawn(relay_same_user(listener, socket.clone()))),
                )
            }
            _ => (ssh_listen.clone(), None),
        };
        Ok(OpenSshForward {
            session: self.clone(),
            target,
            local,
            ssh_listen,
            relay,
        })
    }

    fn local_endpoint(&self, route: ForwardRoute) -> Result<LocalEndpoint, OpenSshError> {
        match route {
            ForwardRoute::UnixSocket => {
                let index = self.next_forward.fetch_add(1, Ordering::Relaxed);
                Ok(LocalEndpoint::Unix(self.master_dir.join(format!("f{index}"))))
            }
            ForwardRoute::NamedUnixSocket(name) => self.named_socket(&name),
            ForwardRoute::LoopbackTcp | ForwardRoute::FixedLoopbackTcp(_) => {
                let index = self.next_forward.fetch_add(1, Ordering::Relaxed);
                Ok(LocalEndpoint::Unix(self.master_dir.join(format!("f{index}"))))
            }
        }
    }

    fn named_socket(&self, name: &str) -> Result<LocalEndpoint, OpenSshError> {
        if name.is_empty() || name.contains('/') || name == "." || name == ".." {
            return Err(OpenSshError::LocalBind {
                detail: "a forwarded socket name must be a single path component".into(),
            });
        }
        let index = self.next_forward.fetch_add(1, Ordering::Relaxed);
        let directory = self.master_dir.join(format!("f{index}"));
        std::os::unix::fs::DirBuilderExt::mode(&mut std::fs::DirBuilder::new(), 0o700)
            .create(&directory)
            .map_err(|error| OpenSshError::LocalBind {
                detail: error.to_string(),
            })?;
        Ok(LocalEndpoint::Unix(directory.join(name)))
    }
}

async fn bind_loopback(port: u16) -> Result<tokio::net::TcpListener, OpenSshError> {
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    tokio::net::TcpListener::bind(address)
        .await
        .map_err(|error| OpenSshError::LocalBind {
            detail: format!("bind {address}: {error}"),
        })
}

async fn relay_same_user(listener: tokio::net::TcpListener, socket: PathBuf) {
    let Ok(local) = listener.local_addr() else {
        return;
    };
    let mut connections = tokio::task::JoinSet::new();
    loop {
        let (mut client, peer) = match listener.accept().await {
            Ok(accepted) => accepted,
            Err(error) if crate::is_transient_accept_error(&error) => {
                tracing::warn!(%error, "ssh tunnel accept failed; retrying");
                tokio::time::sleep(crate::ACCEPT_RETRY_DELAY).await;
                continue;
            }
            Err(error) => {
                tracing::warn!(%error, "ssh tunnel stopped accepting connections");
                return;
            }
        };
        while connections.try_join_next().is_some() {}
        if !crate::peer_uid::is_same_user(peer, local).await {
            tracing::warn!(%peer, "refused a local SSH tunnel connection without verified same-user ownership");
            continue;
        }
        let socket = socket.clone();
        connections.spawn(async move {
            match tokio::net::UnixStream::connect(&socket).await {
                Ok(mut upstream) => {
                    let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
                }
                Err(error) => tracing::warn!(%error, "ssh tunnel relay could not reach the forwarded socket"),
            }
        });
    }
}

impl Drop for OpenSshForward {
    fn drop(&mut self) {
        if let Some(relay) = self.relay.take() {
            relay.abort();
        }
        let request = ForwardCancel {
            listen: self.ssh_listen.clone(),
            target: self.target.clone(),
        };
        if self.session.forwards.send(request).is_err() {
            tracing::debug!("the ssh supervisor has stopped; the forward ends with the master");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[tokio::test]
    async fn the_loopback_relay_carries_a_same_user_connection_to_the_private_socket() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let directory = tempfile::tempdir().unwrap();
        let socket = directory.path().join("f0");
        let upstream = tokio::net::UnixListener::bind(&socket).unwrap();
        tokio::spawn(async move {
            let (mut stream, _) = upstream.accept().await.unwrap();
            let mut buffer = [0u8; 4];
            stream.read_exact(&mut buffer).await.unwrap();
            stream.write_all(&buffer).await.unwrap();
            std::future::pending::<()>().await;
        });
        let listener = bind_loopback(0).await.unwrap();
        let address = listener.local_addr().unwrap();
        assert!(address.ip().is_loopback() && address.port() != 0);
        let relay = tokio::spawn(relay_same_user(listener, socket));

        let mut client = tokio::net::TcpStream::connect(address).await.unwrap();
        client.write_all(b"ping").await.unwrap();
        let mut echoed = [0u8; 4];
        tokio::time::timeout(std::time::Duration::from_secs(5), client.read_exact(&mut echoed))
            .await
            .expect("the relay forwards to the private socket")
            .unwrap();
        assert_eq!(&echoed, b"ping");

        relay.abort();
        let mut rest = [0u8; 1];
        let closed = tokio::time::timeout(std::time::Duration::from_secs(5), client.read(&mut rest))
            .await
            .expect("stopping the relay closes its open connections");
        assert!(matches!(closed, Ok(0) | Err(_)), "{closed:?}");
    }
}
