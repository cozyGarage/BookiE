use std::path::{Path, PathBuf};

use crate::StorageError;

pub fn storage_dir_name() -> &'static str {
    if option_env!("BOOKIE_PROFILE") == Some("development") {
        "bookie-devel"
    } else {
        "bookie"
    }
}

pub fn secret_schema() -> &'static str {
    if option_env!("BOOKIE_PROFILE") == Some("development") {
        "com.bookie.linux.Devel.Password"
    } else {
        "com.bookie.linux.Password"
    }
}

pub fn config_path(filename: &str) -> Result<PathBuf, StorageError> {
    Ok(config_dir()?.join(filename))
}

pub fn gpui_config_path(filename: &str) -> Result<PathBuf, StorageError> {
    if let Some(dir) = crate::isolated_test_state_dir() {
        return Ok(dir.join("config").join("bookie-gpui").join(filename));
    }
    Ok(config_base()?.join("bookie-gpui").join(filename))
}

pub fn connections_config_path() -> Result<PathBuf, StorageError> {
    Ok(append_connections_file(config_dir()?))
}

pub fn data_path(filename: &str) -> Result<PathBuf, StorageError> {
    if let Some(dir) = crate::isolated_test_state_dir() {
        return Ok(dir.join("data").join(storage_dir_name()).join(filename));
    }
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")))
        .ok_or_else(|| StorageError::Schema("neither XDG_DATA_HOME nor HOME is set".into()))?;
    Ok(base.join(storage_dir_name()).join(filename))
}

pub fn runtime_dir() -> Result<PathBuf, StorageError> {
    runtime_dir_from(
        crate::isolated_test_state_dir(),
        std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from),
        std::env::temp_dir(),
        current_uid(),
    )
}

pub fn mcp_socket_path() -> Option<PathBuf> {
    mcp_socket_path_from(
        crate::isolated_test_state_dir(),
        std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from),
        std::env::temp_dir(),
        current_uid(),
    )
}

fn runtime_dir_from(
    isolated: Option<&Path>,
    xdg_runtime: Option<PathBuf>,
    temporary: PathBuf,
    uid: u32,
) -> Result<PathBuf, StorageError> {
    if let Some(dir) = isolated {
        let path = dir.join("runtime");
        ensure_owner_only_dir(&path)?;
        return Ok(path);
    }
    if let Some(xdg) = xdg_runtime.filter(|directory| directory.is_absolute()) {
        return Ok(xdg);
    }
    if !temporary.is_absolute() {
        return Err(StorageError::Schema("temporary directory is not absolute".into()));
    }
    let path = temporary.join(format!("bookie-{uid}"));
    ensure_owner_only_dir(&path)?;
    Ok(path)
}

fn mcp_socket_path_from(
    isolated: Option<&Path>,
    xdg_runtime: Option<PathBuf>,
    temporary: PathBuf,
    uid: u32,
) -> Option<PathBuf> {
    if let Some(dir) = isolated {
        return Some(dir.join("runtime").join("bookie").join("mcp.sock"));
    }
    match xdg_runtime.filter(|directory| directory.is_absolute()) {
        Some(directory) => Some(directory.join("bookie").join("mcp.sock")),
        None => temporary
            .is_absolute()
            .then(|| temporary.join(format!("bookie-{uid}")).join("mcp.sock")),
    }
}

fn config_dir() -> Result<PathBuf, StorageError> {
    if let Some(dir) = crate::isolated_test_state_dir() {
        return Ok(dir.join("config").join(storage_dir_name()));
    }
    Ok(config_base()?.join(storage_dir_name()))
}

fn config_base() -> Result<PathBuf, StorageError> {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
        .ok_or_else(|| StorageError::Schema("neither XDG_CONFIG_HOME nor HOME is set".into()))
}

fn append_connections_file(mut dir: PathBuf) -> PathBuf {
    dir.push("connections");
    dir.set_extension("json");
    dir
}

fn current_uid() -> u32 {
    unsafe { libc::geteuid() }
}

fn ensure_owner_only_dir(path: &Path) -> Result<(), StorageError> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};

    match std::fs::DirBuilder::new().recursive(true).mode(0o700).create(path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error.into()),
    }
    let metadata = std::fs::symlink_metadata(path)?;
    if !metadata.is_dir() {
        return Err(StorageError::Schema(format!("{} is not a directory", path.display())));
    }
    if metadata.uid() != current_uid() {
        return Err(StorageError::Schema(format!(
            "{} belongs to another user",
            path.display()
        )));
    }
    if metadata.permissions().mode() & 0o077 != 0 {
        return Err(StorageError::Schema(format!("{} must be mode 0700", path.display())));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn profile_paths_and_secrets_share_an_identity() {
        if option_env!("BOOKIE_PROFILE") == Some("development") {
            assert_eq!(storage_dir_name(), "bookie-devel");
            assert_eq!(secret_schema(), "com.bookie.linux.Devel.Password");
        } else {
            assert_eq!(storage_dir_name(), "bookie");
            assert_eq!(secret_schema(), "com.bookie.linux.Password");
        }
    }

    #[test]
    fn connections_file_uses_stem_and_json_extension() {
        let path = append_connections_file(PathBuf::from("/tmp").join(storage_dir_name()));
        assert_eq!(
            path,
            PathBuf::from("/tmp").join(storage_dir_name()).join("connections.json")
        );
        assert_eq!(path.file_stem().and_then(|name| name.to_str()), Some("connections"));
        assert_eq!(path.extension().and_then(|ext| ext.to_str()), Some("json"));
    }

    #[test]
    fn gpui_files_keep_the_existing_namespace() {
        let base = crate::isolated_test_state_dir().map_or_else(|| config_base().unwrap(), |dir| dir.join("config"));
        let expected = base.join("bookie-gpui");
        assert_eq!(
            gpui_config_path("settings.json").unwrap(),
            expected.join("settings.json")
        );
        assert_eq!(gpui_config_path("window.json").unwrap(), expected.join("window.json"));
    }

    #[test]
    fn mcp_socket_prefers_xdg_runtime_and_falls_back_to_tmpdir() {
        let xdg = PathBuf::from("/run/user/1000");
        let temporary = PathBuf::from("/tmp");
        assert_eq!(
            mcp_socket_path_from(None, Some(xdg.clone()), temporary.clone(), 1000),
            Some(xdg.join("bookie").join("mcp.sock"))
        );
        assert_eq!(
            mcp_socket_path_from(None, None, temporary, 1000),
            Some(PathBuf::from("/tmp/bookie-1000/mcp.sock"))
        );
        assert_eq!(
            mcp_socket_path_from(None, Some(PathBuf::from("relative")), PathBuf::from("/tmp"), 1000),
            Some(PathBuf::from("/tmp/bookie-1000/mcp.sock"))
        );
        assert_eq!(
            mcp_socket_path_from(None, Some(PathBuf::from("relative")), PathBuf::from("relative"), 1000),
            None
        );
        assert_eq!(mcp_socket_path_from(None, None, PathBuf::from("relative"), 1000), None);
    }

    #[test]
    fn mcp_socket_uses_isolated_test_state_before_runtime_env() {
        let isolated = tempfile::tempdir().unwrap();
        let xdg = PathBuf::from("/run/user/1000");
        assert_eq!(
            mcp_socket_path_from(Some(isolated.path()), Some(xdg), PathBuf::from("/tmp"), 1000),
            Some(isolated.path().join("runtime").join("bookie").join("mcp.sock"))
        );
    }

    #[test]
    fn runtime_fallback_creates_an_owner_only_directory() {
        let temporary = tempfile::tempdir().unwrap();
        let uid = current_uid();
        let path = runtime_dir_from(None, None, temporary.path().to_path_buf(), uid).unwrap();
        assert_eq!(path, temporary.path().join(format!("bookie-{uid}")));
        let metadata = std::fs::symlink_metadata(&path).unwrap();
        assert!(metadata.is_dir());
        assert_eq!(metadata.permissions().mode() & 0o777, 0o700);
        assert_eq!(
            mcp_socket_path_from(None, None, temporary.path().to_path_buf(), uid),
            Some(path.join("mcp.sock"))
        );
    }

    #[test]
    fn isolated_runtime_creates_an_owner_only_directory() {
        let isolated = tempfile::tempdir().unwrap();
        let path = runtime_dir_from(
            Some(isolated.path()),
            Some(PathBuf::from("/run/user/1000")),
            PathBuf::from("/tmp"),
            current_uid(),
        )
        .unwrap();
        assert_eq!(path, isolated.path().join("runtime"));
        let metadata = std::fs::symlink_metadata(&path).unwrap();
        assert_eq!(metadata.permissions().mode() & 0o777, 0o700);
    }

    #[test]
    fn relative_runtime_inputs_are_rejected_for_fallback_creation() {
        let error = runtime_dir_from(None, Some(PathBuf::from("relative")), PathBuf::from("relative"), 1).unwrap_err();
        assert!(matches!(error, StorageError::Schema(_)));
    }

    #[test]
    fn a_world_writable_fallback_directory_is_refused() {
        let temporary = tempfile::tempdir().unwrap();
        let uid = current_uid();
        let path = temporary.path().join(format!("bookie-{uid}"));
        std::fs::create_dir(&path).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o777)).unwrap();
        let error = runtime_dir_from(None, None, temporary.path().to_path_buf(), uid).unwrap_err();
        assert!(matches!(error, StorageError::Schema(_)));
    }

    #[cfg(feature = "isolated-test-state")]
    #[test]
    fn public_helpers_follow_isolated_test_state() {
        let dir = crate::isolated_test_state_dir().expect("isolated test state");
        assert_eq!(
            mcp_socket_path(),
            Some(dir.join("runtime").join("bookie").join("mcp.sock"))
        );
        let runtime = runtime_dir().unwrap();
        assert_eq!(runtime, dir.join("runtime"));
        let metadata = std::fs::symlink_metadata(&runtime).unwrap();
        assert_eq!(metadata.permissions().mode() & 0o777, 0o700);
    }
}
