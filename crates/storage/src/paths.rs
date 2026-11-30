use std::path::PathBuf;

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
    if let Some(dir) = crate::isolated_test_state_dir() {
        let path = dir.join("runtime");
        ensure_owner_only_dir(&path)?;
        return Ok(path);
    }
    if let Some(xdg) = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|directory| directory.is_absolute())
    {
        return Ok(xdg);
    }
    let temporary = std::env::temp_dir();
    if !temporary.is_absolute() {
        return Err(StorageError::Schema("temporary directory is not absolute".into()));
    }
    let path = temporary.join(format!("bookie-{}", current_uid()));
    ensure_owner_only_dir(&path)?;
    Ok(path)
}

pub fn mcp_socket_path() -> Option<PathBuf> {
    if let Some(dir) = crate::isolated_test_state_dir() {
        return Some(dir.join("runtime").join("bookie").join("mcp.sock"));
    }
    match std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|directory| directory.is_absolute())
    {
        Some(directory) => Some(directory.join("bookie").join("mcp.sock")),
        None => {
            let temporary = std::env::temp_dir();
            temporary
                .is_absolute()
                .then(|| temporary.join(format!("bookie-{}", current_uid())).join("mcp.sock"))
        }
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

fn ensure_owner_only_dir(path: &std::path::Path) -> Result<(), StorageError> {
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
        let expected = config_base().unwrap().join("bookie-gpui");
        assert_eq!(
            gpui_config_path("settings.json").unwrap(),
            expected.join("settings.json")
        );
        assert_eq!(gpui_config_path("window.json").unwrap(), expected.join("window.json"));
    }

    #[test]
    fn mcp_socket_prefers_xdg_runtime_and_falls_back_to_tmpdir() {
        let xdg = PathBuf::from("/run/user/1000");
        assert_eq!(
            socket_path_for(Some(xdg.clone()), Some(PathBuf::from("/tmp")), 1000),
            Some(xdg.join("bookie").join("mcp.sock"))
        );
        assert_eq!(
            socket_path_for(None, Some(PathBuf::from("/tmp")), 1000),
            Some(PathBuf::from("/tmp/bookie-1000/mcp.sock"))
        );
        assert_eq!(socket_path_for(Some(PathBuf::from("relative")), None, 1000), None);
        assert_eq!(socket_path_for(None, Some(PathBuf::from("relative")), 1000), None);
    }

    fn socket_path_for(runtime: Option<PathBuf>, temporary: Option<PathBuf>, uid: u32) -> Option<PathBuf> {
        runtime
            .filter(|directory| directory.is_absolute())
            .map(|directory| directory.join("bookie").join("mcp.sock"))
            .or_else(|| {
                temporary
                    .filter(|directory| directory.is_absolute())
                    .map(|directory| directory.join(format!("bookie-{uid}")).join("mcp.sock"))
            })
    }
}
