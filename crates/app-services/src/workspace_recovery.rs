use std::path::Path;

use uuid::Uuid;

use crate::closed_drafts::ClosedDraft;
use crate::workspace_state::WorkspaceTabRecord;

pub fn read_default_saved_sql(connection: Uuid) -> Result<Vec<ClosedDraft>, String> {
    let metadata = crate::config_io::xdg_config_path("workspace_state.json")
        .ok_or("The workspace config directory is unavailable")?;
    let drafts = bookie_storage::data_path("drafts").map_err(|error| error.to_string())?;
    read_saved_sql(&metadata, &drafts, connection).map_err(|error| error.to_string())
}

pub fn read_saved_sql(metadata: &Path, drafts: &Path, connection: Uuid) -> std::io::Result<Vec<ClosedDraft>> {
    crate::workspace_disk::with_process_lock(metadata, || read_saved_sql_locked(metadata, drafts, connection))
}

fn read_saved_sql_locked(metadata: &Path, drafts: &Path, connection: Uuid) -> std::io::Result<Vec<ClosedDraft>> {
    let mut state = crate::workspace_disk::load_metadata_unlocked(metadata)?;
    let Some(mut workspace) = state.connections.remove(&connection.to_string()) else {
        return Ok(Vec::new());
    };
    let mut sql = Vec::new();
    let mut total_bytes = 0usize;
    let groups = std::iter::once((workspace.database.as_deref(), &mut workspace.tabs)).chain(
        workspace
            .other_databases
            .iter_mut()
            .map(|(database, state)| (Some(database.as_str()), &mut state.tabs)),
    );
    for (database, tabs) in groups {
        for tab in tabs {
            if let WorkspaceTabRecord::Editor { query, draft_id, .. } = tab {
                let text = if let Some(id) = draft_id {
                    crate::workspace_disk::read_draft(&drafts.join(connection.to_string()).join(format!("{id}.sql")))?
                } else {
                    std::mem::take(query)
                };
                if !text.trim().is_empty() {
                    total_bytes = total_bytes.saturating_add(text.len());
                    if sql.len() >= crate::closed_drafts::MAX_DRAFTS
                        || total_bytes > crate::closed_drafts::MAX_RETAINED_BYTES
                    {
                        return Err(std::io::Error::other(
                            "The saved workspace exceeds the draft recovery limits; the original workspace is unchanged",
                        ));
                    }
                    sql.push(ClosedDraft {
                        sql: text,
                        connection: Some(connection),
                        database: database.map(str::to_owned),
                        from_workspace: true,
                        bookmarks: Vec::new(),
                    });
                }
            }
        }
    }
    Ok(sql)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_reads_draft_and_legacy_sql_without_changing_sources() {
        let dir = tempfile::tempdir().unwrap();
        let connection = Uuid::new_v4();
        let draft = Uuid::new_v4();
        let metadata = dir.path().join("workspace.json");
        let drafts = dir.path().join("drafts");
        let folder = drafts.join(connection.to_string());
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join(format!("{draft}.sql"));
        std::fs::write(&path, "SELECT 1").unwrap();
        let source = serde_json::json!({"connections": {(connection.to_string()): {"database": "main", "tabs": [
            {"kind": "editor", "draft_id": draft},
            {"kind": "editor", "query": "SELECT 2"}
        ], "other_databases": {"archive": {"tabs": [{"kind": "editor", "query": "SELECT 3"}]}}}}});
        let bytes = serde_json::to_vec(&source).unwrap();
        std::fs::write(&metadata, &bytes).unwrap();
        let recovered = read_saved_sql(&metadata, &drafts, connection).unwrap();
        assert_eq!(
            recovered.iter().map(|draft| draft.sql.as_str()).collect::<Vec<_>>(),
            ["SELECT 1", "SELECT 2", "SELECT 3"]
        );
        assert_eq!(recovered[0].database.as_deref(), Some("main"));
        assert_eq!(recovered[2].database.as_deref(), Some("archive"));
        assert!(recovered.iter().all(|draft| draft.from_workspace));
        assert_eq!(std::fs::read(&metadata).unwrap(), bytes);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "SELECT 1");
        assert!(read_saved_sql(&metadata, &drafts, Uuid::new_v4()).unwrap().is_empty());
        std::fs::remove_file(path).unwrap();
        assert!(read_saved_sql(&metadata, &drafts, connection).is_err());
        assert_eq!(std::fs::read(&metadata).unwrap(), bytes);
    }

    #[test]
    fn recovery_refuses_a_workspace_that_cannot_fit_in_the_draft_store() {
        let dir = tempfile::tempdir().unwrap();
        let connection = Uuid::new_v4();
        let metadata = dir.path().join("workspace.json");
        let tabs: Vec<_> = (0..=crate::closed_drafts::MAX_DRAFTS)
            .map(|index| serde_json::json!({"kind": "editor", "query": format!("SELECT {index}")}))
            .collect();
        let bytes = serde_json::to_vec(&serde_json::json!({"connections": {(connection.to_string()): {"tabs": tabs}}}))
            .unwrap();
        std::fs::write(&metadata, &bytes).unwrap();
        assert!(read_saved_sql(&metadata, dir.path(), connection).is_err());
        assert_eq!(std::fs::read(&metadata).unwrap(), bytes);
    }
}
