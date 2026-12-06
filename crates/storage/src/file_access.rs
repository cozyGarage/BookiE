use std::collections::HashMap;
use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::io::Read;
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};
use uuid::Uuid;

use crate::error::StorageError;

static PATH_LOCKS: OnceLock<Mutex<HashMap<PathBuf, Weak<AsyncMutex<()>>>>> = OnceLock::new();

pub(crate) struct PathLock {
    _file: File,
    _process_guard: OwnedMutexGuard<()>,
}

pub(crate) async fn lock_path(path: &Path) -> Result<PathLock, StorageError> {
    let lock = {
        let mut locks = PATH_LOCKS
            .get_or_init(|| Mutex::new(HashMap::new()))
            .lock()
            .map_err(|_| StorageError::Schema("storage path lock failed".into()))?;
        locks.retain(|_, lock| lock.strong_count() > 0);
        match locks.get(path).and_then(Weak::upgrade) {
            Some(lock) => lock,
            None => {
                let lock = Arc::new(AsyncMutex::new(()));
                locks.insert(path.to_path_buf(), Arc::downgrade(&lock));
                lock
            }
        }
    };
    let process_guard = lock.lock_owned().await;
    let lock_path = advisory_lock_path(path)?;
    if let Some(parent) = lock_path.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    let file = tokio::task::spawn_blocking(move || open_and_lock(&lock_path))
        .await
        .map_err(|error| StorageError::Schema(format!("storage lock task failed: {error}")))??;
    Ok(PathLock {
        _file: file,
        _process_guard: process_guard,
    })
}

fn advisory_lock_path(path: &Path) -> Result<PathBuf, StorageError> {
    let parent = path
        .parent()
        .ok_or_else(|| StorageError::Schema("storage path has no parent".into()))?;
    let file_name = path
        .file_name()
        .ok_or_else(|| StorageError::Schema("storage path has no file name".into()))?;
    let mut lock_name = OsString::from(".");
    lock_name.push(file_name);
    lock_name.push(".lock");
    Ok(parent.join(lock_name))
}

fn open_and_lock(path: &Path) -> Result<File, StorageError> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .mode(0o600)
        .custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW)
        .open(path)?;
    flock_retrying(file.as_raw_fd(), libc::LOCK_EX)?;
    Ok(file)
}

pub(crate) fn flock_retrying(descriptor: RawFd, operation: libc::c_int) -> std::io::Result<()> {
    retry_interrupted(|| {
        if unsafe { libc::flock(descriptor, operation) } == 0 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error())
        }
    })
}

pub(crate) fn retry_interrupted<T>(mut attempt: impl FnMut() -> std::io::Result<T>) -> std::io::Result<T> {
    loop {
        match attempt() {
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            outcome => return outcome,
        }
    }
}

pub(crate) async fn read_bounded(path: &Path, limit: usize) -> Result<Option<Vec<u8>>, StorageError> {
    let path = path.to_path_buf();
    tokio::task::spawn_blocking(move || read_bounded_blocking(&path, limit))
        .await
        .map_err(|error| StorageError::Schema(format!("storage read task failed: {error}")))?
}

fn read_bounded_blocking(path: &Path, limit: usize) -> Result<Option<Vec<u8>>, StorageError> {
    let mut file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let size = usize::try_from(file.metadata()?.len()).unwrap_or(usize::MAX);
    if size > limit {
        return Err(StorageError::TooLarge { got: size, limit });
    }
    let read_limit = u64::try_from(limit).unwrap_or(u64::MAX).saturating_add(1);
    let mut bytes = Vec::with_capacity(size);
    Read::by_ref(&mut file).take(read_limit).read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(StorageError::TooLarge {
            got: bytes.len(),
            limit,
        });
    }
    Ok(Some(bytes))
}

pub(crate) async fn read_private_bounded(path: &Path, limit: usize) -> Result<Option<Vec<u8>>, StorageError> {
    let path = path.to_path_buf();
    tokio::task::spawn_blocking(move || read_private_bounded_blocking(&path, limit))
        .await
        .map_err(|error| StorageError::Schema(format!("storage read task failed: {error}")))?
}

fn read_private_bounded_blocking(path: &Path, limit: usize) -> Result<Option<Vec<u8>>, StorageError> {
    let mut file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.uid() != unsafe { libc::geteuid() } {
        return Err(StorageError::Schema(
            "snapshot metadata file has an invalid owner or type".into(),
        ));
    }
    if metadata.permissions().mode() & 0o077 != 0 {
        return Err(StorageError::Schema("snapshot metadata file must be owner-only".into()));
    }
    let size = usize::try_from(metadata.len()).unwrap_or(usize::MAX);
    if size > limit {
        return Err(StorageError::TooLarge { got: size, limit });
    }
    let read_limit = u64::try_from(limit).unwrap_or(u64::MAX).saturating_add(1);
    let mut bytes = Vec::with_capacity(size);
    Read::by_ref(&mut file).take(read_limit).read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(StorageError::TooLarge {
            got: bytes.len(),
            limit,
        });
    }
    Ok(Some(bytes))
}

pub(crate) async fn write_atomically(path: &Path, bytes: &[u8]) -> Result<(), StorageError> {
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    let path = path.to_path_buf();
    let bytes = bytes.to_vec();
    tokio::task::spawn_blocking(move || write_atomically_blocking(&path, &bytes))
        .await
        .map_err(|error| StorageError::Schema(format!("storage write task failed: {error}")))?
}

fn write_atomically_blocking(path: &Path, bytes: &[u8]) -> Result<(), StorageError> {
    let parent = path
        .parent()
        .ok_or_else(|| StorageError::Schema("storage path has no parent".into()))?;
    let file_name = path
        .file_name()
        .and_then(std::ffi::OsStr::to_str)
        .ok_or_else(|| StorageError::Schema("storage path has no valid file name".into()))?;
    let temp_path = parent.join(format!(".{file_name}.{}.tmp", Uuid::new_v4()));
    bookie_core::atomic_file::replace_private_file(path, &temp_path, bytes)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use tempfile::TempDir;

    use super::*;

    #[test]
    fn separate_processes_serialize_on_the_same_storage_path() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("connections.json");
        let first_marker = dir.path().join("first-acquired");
        let second_marker = dir.path().join("second-acquired");
        let release = dir.path().join("release-first");
        let executable = std::env::current_exe().unwrap();
        let mut first = Command::new(&executable)
            .args(["--exact", "file_access::tests::subprocess_holds_path_lock", "--ignored"])
            .env("BOOKIE_LOCK_TEST_PATH", &path)
            .env("BOOKIE_LOCK_TEST_MARKER", &first_marker)
            .env("BOOKIE_LOCK_TEST_RELEASE", &release)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        wait_for_path(&first_marker);
        let mut second = Command::new(executable)
            .args(["--exact", "file_access::tests::subprocess_holds_path_lock", "--ignored"])
            .env("BOOKIE_LOCK_TEST_PATH", &path)
            .env("BOOKIE_LOCK_TEST_MARKER", &second_marker)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();

        std::thread::sleep(Duration::from_millis(100));
        assert!(!second_marker.exists());
        std::fs::write(&release, b"go").unwrap();
        assert!(first.wait().unwrap().success());
        assert!(second.wait().unwrap().success());
        assert!(second_marker.exists());
    }

    #[test]
    fn an_interrupted_attempt_is_retried_until_it_finishes() {
        let mut calls = 0;
        let outcome = retry_interrupted(|| {
            calls += 1;
            if calls < 4 {
                Err(std::io::Error::from(std::io::ErrorKind::Interrupted))
            } else {
                Ok(calls)
            }
        });
        assert_eq!(outcome.unwrap(), 4);
    }

    #[test]
    fn any_other_error_is_returned_at_once_and_never_retried() {
        let mut calls = 0;
        let outcome: std::io::Result<()> = retry_interrupted(|| {
            calls += 1;
            Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied))
        });
        assert_eq!(outcome.unwrap_err().kind(), std::io::ErrorKind::PermissionDenied);
        assert_eq!(calls, 1);
    }

    #[test]
    fn a_free_file_locks_and_a_conflicting_non_blocking_lock_is_reported_and_not_retried() {
        let directory = TempDir::new().unwrap();
        let first = File::create(directory.path().join("lock")).unwrap();
        let second = File::open(directory.path().join("lock")).unwrap();
        flock_retrying(first.as_raw_fd(), libc::LOCK_EX).unwrap();
        let error = flock_retrying(second.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::WouldBlock);
    }

    fn wait_for_path(path: &Path) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !path.exists() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[tokio::test]
    #[ignore = "helper process spawned by other tests through --exact --ignored, not a standalone test"]
    async fn subprocess_holds_path_lock() {
        let path = PathBuf::from(std::env::var_os("BOOKIE_LOCK_TEST_PATH").unwrap());
        let marker = PathBuf::from(std::env::var_os("BOOKIE_LOCK_TEST_MARKER").unwrap());
        let _guard = lock_path(&path).await.unwrap();
        std::fs::write(marker, b"acquired").unwrap();
        if let Some(release) = std::env::var_os("BOOKIE_LOCK_TEST_RELEASE") {
            wait_for_path(Path::new(&release));
        }
    }
}
