use std::net::SocketAddr;

/// Whether the process on the other end of a loopback TCP connection runs as the same user as this
/// process. Linux only: it reads the owner of the connecting socket from `/proc/net/tcp`. Any other
/// platform, an address that is not IPv4 loopback, or a table that cannot be read or has no matching
/// row answers `false` where a check is possible (fail closed) and `true` where it is not.
pub(crate) async fn is_same_user(client: SocketAddr, listener: SocketAddr) -> bool {
    #[cfg(target_os = "linux")]
    {
        let (SocketAddr::V4(client), SocketAddr::V4(listener)) = (client, listener) else {
            return false;
        };
        let ours = rustix::process::geteuid().as_raw();
        tokio::task::spawn_blocking(move || {
            std::fs::read_to_string("/proc/net/tcp")
                .ok()
                .and_then(|table| owner_of_connection(&table, client, listener))
                == Some(ours)
        })
        .await
        .unwrap_or(false)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (client, listener);
        true
    }
}

/// The user id of the socket whose local address is `client` and whose peer is `listener`, read from
/// the text of `/proc/net/tcp`.
#[cfg(any(target_os = "linux", test))]
fn owner_of_connection(table: &str, client: std::net::SocketAddrV4, listener: std::net::SocketAddrV4) -> Option<u32> {
    let local = proc_address_for(client);
    let remote = proc_address_for(listener);
    table.lines().skip(1).find_map(|line| {
        let mut fields = line.split_whitespace();
        let (local_field, remote_field) = (fields.nth(1)?, fields.next()?);
        if local_field != local || remote_field != remote {
            return None;
        }
        fields.nth(4)?.parse().ok()
    })
}

#[cfg(any(target_os = "linux", test))]
fn proc_address_for(address: std::net::SocketAddrV4) -> String {
    format!(
        "{:08X}:{:04X}",
        u32::from_le_bytes(address.ip().octets()),
        address.port()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, SocketAddrV4};

    const TABLE: &str = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
   0: 0100007F:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 11111 1 0000000000000000 100 0 0 10 0\n\
   1: 0100007F:C350 0100007F:1F90 01 00000000:00000000 00:00000000 00000000  1001        0 22222 1 0000000000000000 20 4 30 10 -1\n\
   2: 0100007F:1F90 0100007F:C350 01 00000000:00000000 00:00000000 00000000  1000        0 33333 1 0000000000000000 20 4 30 10 -1\n";

    fn loopback(port: u16) -> SocketAddrV4 {
        SocketAddrV4::new(Ipv4Addr::LOCALHOST, port)
    }

    #[test]
    fn the_owner_is_the_user_of_the_connecting_socket_not_the_listener() {
        assert_eq!(
            owner_of_connection(TABLE, loopback(0xC350), loopback(0x1F90)),
            Some(1001)
        );
    }

    #[test]
    fn an_unknown_connection_has_no_owner() {
        assert_eq!(owner_of_connection(TABLE, loopback(0xC351), loopback(0x1F90)), None);
        assert_eq!(owner_of_connection("", loopback(1), loopback(2)), None);
        assert_eq!(
            owner_of_connection("header\ngarbage line", loopback(1), loopback(2)),
            None
        );
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_connection_from_this_process_is_the_same_user() {
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let client = tokio::net::TcpStream::connect(address).await.unwrap();
        let (_accepted, peer) = listener.accept().await.unwrap();
        assert_eq!(peer, client.local_addr().unwrap());
        assert!(is_same_user(peer, address).await);
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn an_unlisted_connection_is_refused() {
        let listener = SocketAddr::from((Ipv4Addr::LOCALHOST, 9));
        let client = SocketAddr::from((Ipv4Addr::LOCALHOST, 10));
        assert!(!is_same_user(client, listener).await);
    }
}
