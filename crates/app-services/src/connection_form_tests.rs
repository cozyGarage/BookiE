use bookie_core::DriverCapabilities;

use super::*;

fn capabilities() -> DriverCapabilities {
    DriverCapabilities::default()
}

#[test]
fn local_socket_path_shape_comes_from_capabilities() {
    let file = DriverCapabilities {
        supports_local_socket: true,
        supports_local_socket_file: true,
        ..capabilities()
    };
    let directory = DriverCapabilities {
        supports_local_socket: true,
        supports_local_socket_directory: true,
        ..capabilities()
    };
    assert_eq!(local_socket_path_kind(file), Some(LocalSocketPathKind::File));
    assert_eq!(local_socket_path_kind(directory), Some(LocalSocketPathKind::Directory));
}

#[test]
fn selected_socket_options_preserve_the_declared_path_shape() {
    let file = local_socket_options(Some(LocalSocketPathKind::File), "/run/mysqld/mysqld.sock");
    let directory = local_socket_options(Some(LocalSocketPathKind::Directory), "/run/postgresql");

    assert_eq!(file, (None, Some(std::path::PathBuf::from("/run/mysqld/mysqld.sock"))));
    assert_eq!(directory, (Some(std::path::PathBuf::from("/run/postgresql")), None));
    assert_eq!(local_socket_options(None, "/tmp/socket"), (None, None));
}

#[test]
fn local_socket_paths_must_be_absolute() {
    assert!(socket_path_is_absolute("/run/postgresql"));
    assert!(socket_path_is_absolute("/tmp/mysqld.sock"));
    assert!(!socket_path_is_absolute("run/postgresql"));
    assert!(!socket_path_is_absolute(""));
    assert!(!socket_path_is_absolute("~/sockets"));
}

#[test]
fn postgres_socket_resolution_uses_the_directory_and_port() {
    assert_eq!(
        resolved_postgres_socket_path("/run/postgresql", 5432),
        std::path::PathBuf::from("/run/postgresql/.s.PGSQL.5432")
    );
    assert_eq!(
        resolved_postgres_socket_path("/tmp", 6543),
        std::path::PathBuf::from("/tmp/.s.PGSQL.6543")
    );
}
