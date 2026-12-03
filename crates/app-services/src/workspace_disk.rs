use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;

use uuid::Uuid;

use super::config_io::{atomic_write_bytes, atomic_write_json};
use super::workspace_state::{ConnectionWorkspaceState, WorkspaceState, WorkspaceTabRecord};

#[cfg(test)]
pub fn load(path: &Path, drafts: &Path) -> std::io::Result<WorkspaceState> {
    with_process_lock(path, || {
        let mut state = load_metadata_unlocked(path)?;
        for (connection, workspace) in &mut state.connections {
            let connection = Uuid::parse_str(connection).map_err(std::io::Error::other)?;
            load_connection_drafts(connection, workspace, drafts)?;
        }
        Ok(state)
    })
}

pub fn load_connection(
    path: &Path,
    drafts: &Path,
    connection: Uuid,
) -> std::io::Result<Option<ConnectionWorkspaceState>> {
    with_process_lock(path, || {
        let mut state = load_metadata_unlocked(path)?;
        let Some(mut workspace) = state.connections.remove(&connection.to_string()) else {
            return Ok(None);
        };
        load_connection_drafts(connection, &mut workspace, drafts)?;
        Ok(Some(workspace))
    })
}

#[cfg(test)]
pub fn load_metadata(path: &Path) -> std::io::Result<WorkspaceState> {
    with_process_lock(path, || load_metadata_unlocked(path))
}

pub fn connection_generation(path: &Path, connection: Uuid) -> std::io::Result<Uuid> {
    with_process_lock(path, || {
        Ok(load_metadata_unlocked(path)?
            .connection_generations
            .get(&connection.to_string())
            .copied()
            .unwrap_or_default())
    })
}

pub(super) fn load_metadata_unlocked(path: &Path) -> std::io::Result<WorkspaceState> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(WorkspaceState::default()),
        Err(error) => return Err(error),
    };
    serde_json::from_slice(&bytes).map_err(std::io::Error::other)
}

#[cfg(test)]
pub fn save(path: &Path, drafts: &Path, state: WorkspaceState) -> std::io::Result<()> {
    with_process_lock(path, || save_unlocked(path, drafts, state))
}

pub fn update(path: &Path, drafts: &Path, update: impl FnOnce(&mut WorkspaceState) -> bool) -> std::io::Result<bool> {
    with_process_lock(path, || {
        let mut state = load_metadata_unlocked(path)?;
        for (connection, workspace) in &mut state.connections {
            let connection = Uuid::parse_str(connection).map_err(std::io::Error::other)?;
            load_connection_drafts(connection, workspace, drafts)?;
        }
        if !update(&mut state) {
            return Ok(false);
        }
        save_unlocked(path, drafts, state)?;
        Ok(true)
    })
}

fn save_unlocked(path: &Path, drafts: &Path, mut state: WorkspaceState) -> std::io::Result<()> {
    super::config_io::prepare_private_file(path)?;
    let existing = read_existing(path)?;
    let mut previous: WorkspaceState = existing
        .as_ref()
        .map(|bytes| serde_json::from_slice(bytes).map_err(std::io::Error::other))
        .transpose()?
        .unwrap_or_default();
    for (connection, generation) in previous.connection_generations.drain() {
        if state
            .connection_generations
            .get(&connection)
            .copied()
            .unwrap_or_default()
            != generation
        {
            state.connections.remove(&connection);
        }
        state.connection_generations.insert(connection, generation);
    }
    if let Some(bytes) = &existing
        && has_legacy_draft(&previous)
    {
        let backup = path.with_extension("before-drafts.json");
        if !backup.try_exists()? {
            atomic_write_bytes(&backup, bytes)?;
        }
    }
    let mut batch = staged_drafts::DraftBatch::new(drafts, &mut previous);
    for (connection, workspace) in &mut state.connections {
        let connection = Uuid::parse_str(connection).map_err(std::io::Error::other)?;
        clean_previous_drafts(drafts, connection, &mut previous)?;
        batch.stage(connection, workspace, drafts)?;
    }
    batch.publish(|| atomic_write_json(path, &state))?;
    for (connection, workspace) in &mut state.connections {
        retired_drafts::remove(
            drafts,
            Uuid::parse_str(connection).map_err(std::io::Error::other)?,
            workspace,
        )?;
    }
    Ok(())
}

pub fn forget_connection(path: &Path, drafts: &Path, connection: Uuid) -> std::io::Result<Uuid> {
    with_process_lock(path, || {
        let mut state = load_metadata_unlocked(path)?;
        state.connections.remove(&connection.to_string());
        let generation = Uuid::new_v4();
        state.connection_generations.insert(connection.to_string(), generation);
        atomic_write_json(path, &state)?;
        match std::fs::remove_dir_all(drafts.join(connection.to_string())) {
            Ok(()) => Ok(generation),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(generation),
            Err(error) => Err(error),
        }
    })
}

pub fn save_connections(
    path: &Path,
    drafts: &Path,
    updates: Vec<(Uuid, Uuid, ConnectionWorkspaceState)>,
) -> std::io::Result<()> {
    with_process_lock(path, || save_connections_unlocked(path, drafts, updates))
}

fn save_connections_unlocked(
    path: &Path,
    drafts: &Path,
    updates: Vec<(Uuid, Uuid, ConnectionWorkspaceState)>,
) -> std::io::Result<()> {
    super::config_io::prepare_private_file(path)?;
    let existing = read_existing(path)?;
    let mut state = match &existing {
        Some(bytes) => serde_json::from_slice(bytes).map_err(std::io::Error::other)?,
        None => WorkspaceState::default(),
    };
    if existing.as_ref().is_some_and(|_| has_legacy_draft(&state)) {
        let backup = path.with_extension("before-drafts.json");
        if !backup.try_exists()?
            && let Some(bytes) = &existing
        {
            atomic_write_bytes(&backup, bytes)?;
        }
    }
    let mut previous = state.clone();
    super::workspace_state::clamp(&mut state);
    let updates: Vec<_> = updates
        .into_iter()
        .filter(|(connection, generation, _)| {
            state
                .connection_generations
                .get(&connection.to_string())
                .copied()
                .unwrap_or_default()
                == *generation
        })
        .collect();
    let updated: Vec<Uuid> = updates.iter().map(|(connection, _, _)| *connection).collect();
    let mut batch = staged_drafts::DraftBatch::new(drafts, &mut previous);
    for (connection, _, mut workspace) in updates {
        super::workspace_state::clamp_connection(&mut workspace);
        clean_previous_drafts(drafts, connection, &mut previous)?;
        batch.stage(connection, &mut workspace, drafts)?;
        state.connections.insert(connection.to_string(), workspace);
    }
    batch.publish(|| atomic_write_json(path, &state))?;
    for connection in updated {
        if let Some(workspace) = state.connections.get_mut(&connection.to_string()) {
            retired_drafts::remove(drafts, connection, workspace)?;
        }
    }
    Ok(())
}

pub(super) fn with_process_lock<T>(path: &Path, operation: impl FnOnce() -> std::io::Result<T>) -> std::io::Result<T> {
    let _lock = acquire_process_lock(path)?;
    operation()
}

fn acquire_process_lock(path: &Path) -> std::io::Result<File> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)?;
    std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))?;
    let mut name = OsString::from(
        path.file_name()
            .ok_or_else(|| std::io::Error::other("workspace path has no file name"))?,
    );
    name.push(".lock");
    let lock_path = path.with_file_name(name);
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .mode(0o600)
        .custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&lock_path)?;
    let metadata = file.metadata()?;
    if !metadata.file_type().is_file() || metadata.uid() != unsafe { libc::geteuid() } {
        return Err(std::io::Error::other(
            "workspace lock must be a regular file owned by the current user",
        ));
    }
    file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    file.lock()?;
    Ok(file)
}

fn read_existing(path: &Path) -> std::io::Result<Option<Vec<u8>>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn has_legacy_draft(state: &WorkspaceState) -> bool {
    state.connections.values().any(|workspace| {
        workspace
            .tabs
            .iter()
            .any(|tab| matches!(tab, WorkspaceTabRecord::Editor { draft_id: None, .. }))
    })
}

pub(super) fn load_connection_drafts(
    connection: Uuid,
    workspace: &mut ConnectionWorkspaceState,
    drafts: &Path,
) -> std::io::Result<()> {
    for tab in workspace.all_tabs_mut() {
        if let WorkspaceTabRecord::Editor { query, draft_id, .. } = tab
            && let Some(id) = *draft_id
        {
            match read_draft(&drafts.join(connection.to_string()).join(format!("{id}.sql"))) {
                Ok(text) => *query = text,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    tracing::warn!(
                        %connection,
                        %id,
                        %error,
                        "workspace draft could not be read; the tab will restore with an empty query"
                    );
                    query.clear();
                    *draft_id = None;
                }
                Err(error) => return Err(error),
            }
        }
    }
    Ok(())
}

pub(super) fn read_draft(path: &Path) -> std::io::Result<String> {
    use std::io::Read;

    let limit = crate::sql_text::EDITOR_MAX_SQL_BYTES;
    let mut text = String::new();
    std::fs::File::open(path)?
        .take(limit.saturating_add(1))
        .read_to_string(&mut text)?;
    if text.len() as u64 > limit {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "workspace draft is larger than the editor accepts",
        ));
    }
    Ok(text)
}

fn clean_previous_drafts(drafts: &Path, connection: Uuid, previous: &mut WorkspaceState) -> std::io::Result<()> {
    let mut empty = ConnectionWorkspaceState::default();
    let workspace = previous
        .connections
        .get_mut(&connection.to_string())
        .unwrap_or(&mut empty);
    retired_drafts::remove(drafts, connection, workspace)
}

mod staged_drafts;

#[cfg(test)]
mod tests {
    use super::super::workspace_state::ConnectionWorkspaceState;
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn a_workspace_write_creates_a_private_process_lock_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("workspace.json");
        let drafts = dir.path().join("drafts");
        save_connections(
            &path,
            &drafts,
            vec![(Uuid::new_v4(), Uuid::nil(), ConnectionWorkspaceState::default())],
        )
        .unwrap();
        let metadata = std::fs::symlink_metadata(dir.path().join("workspace.json.lock")).unwrap();
        assert!(metadata.file_type().is_file());
        assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
    }

    #[test]
    fn workspace_lock_is_exclusive_across_processes() {
        const CHILD_LOCK: &str = "BOOKIE_WORKSPACE_TEST_CHILD_LOCK";
        const TEST: &str = "workspace_disk::tests::workspace_lock_is_exclusive_across_processes";

        if let Some(path) = std::env::var_os(CHILD_LOCK) {
            let file = OpenOptions::new().read(true).write(true).open(path).unwrap();
            let locked = file.try_lock().is_err();
            assert_eq!(
                locked,
                std::env::var_os("BOOKIE_WORKSPACE_TEST_EXPECT_LOCKED").unwrap() == "1"
            );
            return;
        }

        let dir = tempfile::tempdir().unwrap();
        let first = acquire_process_lock(&dir.path().join("workspace.json")).unwrap();
        let check = |expected: &str| {
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", TEST])
                .env(CHILD_LOCK, dir.path().join("workspace.json.lock"))
                .env("BOOKIE_WORKSPACE_TEST_EXPECT_LOCKED", expected)
                .output()
                .unwrap();
            assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stdout));
            assert!(String::from_utf8_lossy(&result.stdout).contains("1 passed"));
        };
        check("1");
        drop(first);
        check("0");
    }

    #[test]
    fn a_draft_larger_than_the_editor_limit_is_refused_and_left_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("workspace.json");
        let drafts = dir.path().join("drafts");
        let connection = Uuid::new_v4();
        let draft = Uuid::new_v4();
        let mut state = WorkspaceState::default();
        state.connections.insert(
            connection.to_string(),
            ConnectionWorkspaceState {
                tabs: vec![WorkspaceTabRecord::Editor {
                    mark: Default::default(),
                    query: "SELECT 1".into(),
                    draft_id: Some(draft),
                    file: None,
                }],
                ..Default::default()
            },
        );
        save(&path, &drafts, state).unwrap();
        let draft_path = drafts.join(connection.to_string()).join(format!("{draft}.sql"));
        let limit = crate::sql_text::EDITOR_MAX_SQL_BYTES as usize;

        std::fs::write(&draft_path, "a".repeat(limit)).unwrap();
        assert!(load_connection(&path, &drafts, connection).is_ok());

        std::fs::write(&draft_path, "a".repeat(limit + 1)).unwrap();
        assert!(load(&path, &drafts).is_err());
        assert!(load_connection(&path, &drafts, connection).is_err());
        assert_eq!(std::fs::metadata(&draft_path).unwrap().len() as usize, limit + 1);
    }

    #[test]
    fn an_unreadable_draft_fails_both_load_paths_without_changing_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("workspace.json");
        let drafts = dir.path().join("drafts");
        let connection = Uuid::new_v4();
        let draft = Uuid::new_v4();
        let mut state = WorkspaceState::default();
        state.connections.insert(
            connection.to_string(),
            ConnectionWorkspaceState {
                tabs: vec![WorkspaceTabRecord::Editor {
                    mark: Default::default(),
                    query: "SELECT 1".into(),
                    draft_id: Some(draft),
                    file: None,
                }],
                ..Default::default()
            },
        );
        save(&path, &drafts, state).unwrap();
        let draft_path = drafts.join(connection.to_string()).join(format!("{draft}.sql"));
        std::fs::write(&draft_path, [0xff]).unwrap();
        let metadata = std::fs::read(&path).unwrap();
        assert!(load(&path, &drafts).is_err());
        assert!(load_connection(&path, &drafts, connection).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), metadata);
        assert_eq!(std::fs::read(&draft_path).unwrap(), [0xff]);
    }

    #[test]
    fn large_legacy_drafts_migrate_without_truncation_and_keep_a_backup() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("workspace.json");
        let drafts = dir.path().join("drafts");
        let id = Uuid::new_v4().to_string();
        let query = "SELECT 'é';\n".repeat(50_000);
        let mut state = WorkspaceState::default();
        state.connections.insert(
            id.clone(),
            ConnectionWorkspaceState {
                tabs: vec![WorkspaceTabRecord::Editor {
                    mark: Default::default(),
                    query: query.clone(),
                    draft_id: None,
                    file: None,
                }],
                active_idx: 0,
                ..Default::default()
            },
        );
        atomic_write_json(&path, &state).unwrap();
        let legacy = std::fs::read(&path).unwrap();
        save(&path, &drafts, load(&path, &drafts).unwrap()).unwrap();
        assert_eq!(
            std::fs::read(path.with_extension("before-drafts.json")).unwrap(),
            legacy
        );
        assert!(std::fs::metadata(&path).unwrap().len() < 1024);
        let loaded = load(&path, &drafts).unwrap();
        assert!(
            matches!(&loaded.connections[&id].tabs[0], WorkspaceTabRecord::Editor { query: text, draft_id: Some(_), .. } if text == &query)
        );
        save(&path, &drafts, loaded).unwrap();
        assert_eq!(
            std::fs::read(path.with_extension("before-drafts.json")).unwrap(),
            legacy
        );
        assert_eq!(std::fs::read_dir(drafts.join(&id)).unwrap().count(), 1);
    }

    #[test]
    fn editor_text_of_a_database_that_is_not_current_survives_a_save_and_load() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("workspace.json");
        let drafts = dir.path().join("drafts");
        let id = Uuid::new_v4().to_string();
        let editor = |query: &str| ConnectionWorkspaceState {
            tabs: vec![WorkspaceTabRecord::Editor {
                mark: Default::default(),
                query: query.into(),
                draft_id: None,
                file: None,
            }],
            ..Default::default()
        };
        let sales = ConnectionWorkspaceState::with_database(None, "sales", editor("SELECT 'sales'"));
        let mut state = WorkspaceState::default();
        state.connections.insert(
            id.clone(),
            ConnectionWorkspaceState::with_database(Some(sales), "hr", editor("SELECT 'hr'")),
        );
        save(&path, &drafts, state).unwrap();
        let on_disk = std::fs::read_to_string(&path).unwrap();
        assert!(
            !on_disk.contains("SELECT"),
            "editor text lives in draft files, not the state file"
        );
        let loaded = load(&path, &drafts).unwrap();
        let query = |workspace: Option<ConnectionWorkspaceState>| match &workspace.unwrap().tabs[0] {
            WorkspaceTabRecord::Editor { query, .. } => query.clone(),
            _ => String::new(),
        };
        assert_eq!(
            query(loaded.connections[&id].clone().for_database("sales")),
            "SELECT 'sales'"
        );
        assert_eq!(query(loaded.connections[&id].clone().for_database("hr")), "SELECT 'hr'");
    }

    #[test]
    fn a_missing_draft_only_drops_its_own_tab_and_leaves_other_connections_intact() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("workspace.json");
        let drafts = dir.path().join("drafts");
        let broken_id = Uuid::new_v4().to_string();
        let healthy_id = Uuid::new_v4().to_string();
        let healthy_draft = Uuid::new_v4();
        let mut state = WorkspaceState::default();
        state.connections.insert(
            broken_id.clone(),
            ConnectionWorkspaceState {
                tabs: vec![WorkspaceTabRecord::Editor {
                    mark: Default::default(),
                    query: "SELECT 1".into(),
                    draft_id: Some(Uuid::new_v4()),
                    file: Some("/home/me/report.sql".into()),
                }],
                active_idx: 0,
                ..Default::default()
            },
        );
        state.connections.insert(
            healthy_id.clone(),
            ConnectionWorkspaceState {
                tabs: vec![WorkspaceTabRecord::Editor {
                    mark: Default::default(),
                    query: "SELECT 2".into(),
                    draft_id: Some(healthy_draft),
                    file: None,
                }],
                active_idx: 0,
                ..Default::default()
            },
        );
        atomic_write_json(&path, &state).unwrap();
        std::fs::create_dir_all(drafts.join(&healthy_id)).unwrap();
        std::fs::write(
            drafts.join(&healthy_id).join(format!("{healthy_draft}.sql")),
            "SELECT 2",
        )
        .unwrap();

        let loaded = load(&path, &drafts).unwrap();
        assert!(
            matches!(&loaded.connections[&broken_id].tabs[0], WorkspaceTabRecord::Editor { query, draft_id: None, file: Some(file), .. } if query.is_empty() && file.ends_with("report.sql"))
        );
        assert!(
            matches!(&loaded.connections[&healthy_id].tabs[0], WorkspaceTabRecord::Editor { query, .. } if query == "SELECT 2")
        );
    }

    #[test]
    fn failed_write_does_not_replace_the_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("workspace.json");
        let drafts = dir.path().join("drafts");
        let id = Uuid::new_v4().to_string();
        let mut state = WorkspaceState::default();
        state.connections.insert(
            id,
            ConnectionWorkspaceState {
                tabs: vec![WorkspaceTabRecord::Editor {
                    mark: Default::default(),
                    query: "SELECT 1".into(),
                    draft_id: Some(Uuid::new_v4()),
                    file: None,
                }],
                active_idx: 0,
                ..Default::default()
            },
        );
        atomic_write_json(&path, &state).unwrap();
        let original = std::fs::read(&path).unwrap();
        std::fs::write(&drafts, "not a directory").unwrap();
        assert!(save(&path, &drafts, state.clone()).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), original);
        std::fs::write(&path, "broken").unwrap();
        assert!(save(&path, &drafts, state.clone()).is_err());
        assert_eq!(std::fs::read(path).unwrap(), b"broken");
    }
}

#[cfg(test)]
mod cleanup_tests;

mod retired_drafts;
