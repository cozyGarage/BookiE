use std::path::{Path, PathBuf};

use bookie_core::DriverCapabilities;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalSocketPathKind {
    File,
    Directory,
}

pub fn local_socket_path_kind(capabilities: DriverCapabilities) -> Option<LocalSocketPathKind> {
    match (
        capabilities.supports_local_socket,
        capabilities.supports_local_socket_file,
        capabilities.supports_local_socket_directory,
    ) {
        (true, true, false) => Some(LocalSocketPathKind::File),
        (true, false, true) => Some(LocalSocketPathKind::Directory),
        _ => None,
    }
}

pub fn local_socket_options(kind: Option<LocalSocketPathKind>, endpoint: &str) -> (Option<PathBuf>, Option<PathBuf>) {
    if endpoint.trim().is_empty() {
        return (None, None);
    }
    match kind {
        Some(LocalSocketPathKind::Directory) => (Some(PathBuf::from(endpoint)), None),
        Some(LocalSocketPathKind::File) => (None, Some(PathBuf::from(endpoint))),
        None => (None, None),
    }
}

pub fn socket_path_is_absolute(path: &str) -> bool {
    Path::new(path).is_absolute()
}

pub fn resolved_postgres_socket_path(directory: &str, port: u16) -> PathBuf {
    Path::new(directory).join(format!(".s.PGSQL.{port}"))
}

#[cfg(test)]
#[path = "connection_form_tests.rs"]
mod tests;
