use std::path::PathBuf;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::config_io::xdg_config_path;
use crate::state_file::StateFile;

pub const MAX_DRAFTS: usize = 20;
pub const MAX_DRAFT_BYTES: usize = crate::sql_text::EDITOR_MAX_SQL_BYTES as usize;
const MAX_RETAINED_BYTES: usize = 2 * MAX_DRAFT_BYTES;
const FILE: &str = "closed-drafts.json";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClosedDraft {
    pub sql: String,
    pub connection: Option<Uuid>,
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
            if drafts.last() == Some(&draft) {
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

    pub fn forget_latest_if(&self, sql: &str, connection: Option<Uuid>) {
        let _ = self.file.update(|drafts| {
            if drafts
                .last()
                .is_some_and(|last| last.sql == sql && last.connection == connection)
            {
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
