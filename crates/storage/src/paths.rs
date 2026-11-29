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
}
