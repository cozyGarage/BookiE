use std::path::PathBuf;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::config_io::xdg_config_path;
use crate::state_file::StateFile;

pub const MAX_DRAFTS: usize = 20;
pub const MAX_DRAFT_BYTES: usize = crate::sql_text::EDITOR_MAX_SQL_BYTES as usize;
pub const MAX_RETAINED_BYTES: usize = 2 * MAX_DRAFT_BYTES;
const FILE: &str = "closed-drafts.json";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClosedDraft {
    pub sql: String,
    pub connection: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub database: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub from_workspace: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bookmarks: Vec<u32>,
}

impl ClosedDraft {
    fn same_query(&self, other: &Self) -> bool {
        self.sql == other.sql
            && self.connection == other.connection
            && self.database == other.database
            && self.from_workspace == other.from_workspace
    }
}

fn is_false(value: &bool) -> bool {
    !value
}

#[derive(Clone)]
pub struct ClosedDraftStore {
    file: Arc<StateFile<Vec<ClosedDraft>>>,
}

impl ClosedDraftStore {
    pub fn open() -> Option<Self> {
        Some(Self::at(xdg_config_path(FILE)?))
    }

    pub fn at(path: PathBuf) -> Self {
        Self {
            file: Arc::new(StateFile::load(path)),
        }
    }

    pub fn memory() -> Self {
        Self {
            file: Arc::new(StateFile::memory()),
        }
    }

    pub fn remember(&self, draft: ClosedDraft) -> Result<(), String> {
        if draft.sql.trim().is_empty() {
            return Ok(());
        }
        if draft.sql.len() > MAX_DRAFT_BYTES {
            return Err("The query is too large to keep as a draft".into());
        }
        let mut full = false;
        self.file.update(|drafts| {
            if let Some(last) = drafts.last_mut().filter(|last| last.same_query(&draft)) {
                last.bookmarks = draft.bookmarks;
                return;
            }
            let bytes = drafts
                .iter()
                .fold(draft.sql.len(), |total, kept| total.saturating_add(kept.sql.len()));
            if drafts.len() >= MAX_DRAFTS || bytes > MAX_RETAINED_BYTES {
                full = true;
                return;
            }
            drafts.push(draft);
        })?;
        if full {
            return Err("Draft storage is full; reopen or save existing drafts first".into());
        }
        Ok(())
    }

    pub fn take_latest(&self) -> Result<Option<ClosedDraft>, String> {
        let mut taken = None;
        self.file.update(|drafts| taken = drafts.pop())?;
        Ok(taken)
    }

    pub fn take_latest_non_workspace(&self) -> Result<Option<ClosedDraft>, String> {
        let mut taken = None;
        self.file.update(|drafts| {
            if let Some(index) = drafts.iter().rposition(|draft| !draft.from_workspace) {
                taken = Some(drafts.remove(index));
            }
        })?;
        Ok(taken)
    }

    pub fn import(&self, drafts: Vec<ClosedDraft>) -> Result<(), String> {
        if drafts.iter().any(|draft| draft.sql.len() > MAX_DRAFT_BYTES) {
            return Err("A query is too large to keep as a draft".into());
        }
        let mut full = false;
        self.file.update(|existing| {
            let count = existing.len().saturating_add(drafts.len());
            let bytes = existing
                .iter()
                .chain(&drafts)
                .fold(0usize, |total, draft| total.saturating_add(draft.sql.len()));
            if count > MAX_DRAFTS || bytes > MAX_RETAINED_BYTES {
                full = true;
            } else {
                existing.extend(drafts);
            }
        })?;
        if full {
            return Err("Draft storage is full; reopen or save existing drafts first".into());
        }
        Ok(())
    }

    pub fn forget_latest_if(&self, sql: &str, connection: Option<Uuid>) {
        let _ = self.file.update(|drafts| {
            if drafts
                .last()
                .is_some_and(|last| last.sql == sql && last.connection == connection && !last.from_workspace)
            {
                drafts.pop();
            }
        });
    }

    pub fn forget_latest(&self, draft: &ClosedDraft) {
        let _ = self.file.update(|drafts| {
            if drafts.last().is_some_and(|last| last.same_query(draft)) {
                drafts.pop();
            }
        });
    }

    pub fn len(&self) -> usize {
        self.file.read(Vec::len).unwrap_or(0)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn has_drafts(&self) -> Result<bool, String> {
        self.file.read_checked(|drafts| !drafts.is_empty())
    }

    pub fn flush(&self) -> Result<(), String> {
        self.file.flush()
    }
}

#[cfg(test)]
#[path = "closed_drafts_tests.rs"]
mod tests;
