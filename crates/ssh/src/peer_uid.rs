use std::net::SocketAddr;

pub(crate) const fn tcp_peer_identity_supported() -> bool {
    cfg!(any(target_os = "linux", target_os = "macos"))
}

pub(crate) async fn is_same_user(client: SocketAddr, listener: SocketAddr) -> bool {
    #[cfg(target_os = "linux")]
    {
        let (SocketAddr::V4(client), SocketAddr::V4(listener)) = (client, listener) else {
            return false;
        };
        let ours = rustix::process::geteuid().as_raw();
        tokio::task::spawn_blocking(move || {
            let owner = std::fs::read_to_string("/proc/net/tcp")
                .ok()
                .and_then(|table| owner_of_connection(&table, client, listener));
            owner_matches_user(owner, ours)
        })
        .await
        .unwrap_or(false)
    }
    #[cfg(target_os = "macos")]
    {
        tokio::task::spawn_blocking(move || connected_from_this_process(client, listener))
            .await
            .unwrap_or(false)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (client, listener);
        false
    }
}

#[cfg(any(target_os = "macos", test))]
fn connected_from_this_process(client: SocketAddr, listener: SocketAddr) -> bool {
    let descriptors = unsafe { libc::getdtablesize() }.max(0);
    (0..descriptors).any(|fd| socket_address(fd, false) == Some(client) && socket_address(fd, true) == Some(listener))
}

#[cfg(any(target_os = "macos", test))]
fn socket_address(fd: libc::c_int, peer: bool) -> Option<SocketAddr> {
    let mut storage: libc::sockaddr_storage = unsafe { std::mem::zeroed() };
    let mut length = libc::socklen_t::try_from(std::mem::size_of::<libc::sockaddr_storage>()).ok()?;
    let address = std::ptr::addr_of_mut!(storage).cast::<libc::sockaddr>();
    let status = unsafe {
        if peer {
            libc::getpeername(fd, address, &mut length)
        } else {
            libc::getsockname(fd, address, &mut length)
        }
    };
    if status != 0 {
        return None;
    }
    match libc::c_int::from(storage.ss_family) {
        libc::AF_INET => {
            let v4 = unsafe { &*std::ptr::addr_of!(storage).cast::<libc::sockaddr_in>() };
            Some(SocketAddr::from((
                std::net::Ipv4Addr::from(u32::from_be(v4.sin_addr.s_addr)),
                u16::from_be(v4.sin_port),
            )))
        }
        libc::AF_INET6 => {
            let v6 = unsafe { &*std::ptr::addr_of!(storage).cast::<libc::sockaddr_in6>() };
            Some(SocketAddr::from((
                std::net::Ipv6Addr::from(v6.sin6_addr.s6_addr),
                u16::from_be(v6.sin6_port),
            )))
        }
        _ => None,
    }
}

#[cfg(target_os = "linux")]
fn owner_matches_user(owner: Option<u32>, expected: u32) -> bool {
    owner == Some(expected)
}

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
    fn peer_identity_support_matches_the_implemented_platform() {
        assert_eq!(
            tcp_peer_identity_supported(),
            cfg!(any(target_os = "linux", target_os = "macos"))
        );
    }

    #[tokio::test]
    async fn a_socket_of_this_process_is_found_and_an_unknown_one_is_not() {
        let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let address = listener.local_addr().unwrap();
        let client = tokio::net::TcpStream::connect(address).await.unwrap();
        let (_accepted, peer) = listener.accept().await.unwrap();
        assert_eq!(peer, client.local_addr().unwrap());
        assert!(
            tokio::task::spawn_blocking(move || connected_from_this_process(peer, address))
                .await
                .unwrap()
        );
        let stranger = SocketAddr::from((Ipv4Addr::LOCALHOST, 9));
        assert!(!connected_from_this_process(stranger, address));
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
    #[test]
    fn only_a_verified_matching_uid_is_accepted() {
        assert!(owner_matches_user(Some(1000), 1000));
        assert!(!owner_matches_user(Some(1001), 1000));
        assert!(!owner_matches_user(None, 1000));
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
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

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[tokio::test]
    async fn an_unlisted_connection_is_refused() {
        let listener = SocketAddr::from((Ipv4Addr::LOCALHOST, 9));
        let client = SocketAddr::from((Ipv4Addr::LOCALHOST, 10));
        assert!(!is_same_user(client, listener).await);
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    #[tokio::test]
    async fn tcp_peer_identity_is_not_assumed_without_kernel_support() {
        let listener = SocketAddr::from((Ipv4Addr::LOCALHOST, 9));
        let client = SocketAddr::from((Ipv4Addr::LOCALHOST, 10));
        assert!(!is_same_user(client, listener).await);
    }
}
