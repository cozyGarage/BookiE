use super::tab_mark::TabMark;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak, mpsc};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::workspace_disk;
use crate::preferences::{DEFAULT_PAGE_SIZE, bounded_page_size};

#[derive(Clone)]
pub struct WorkspaceStore {
    inner: Arc<WorkspaceStoreInner>,
}

#[derive(Clone)]
pub struct WorkspaceSaveToken {
    enabled: Arc<AtomicBool>,
    generation: Uuid,
}

struct WorkspaceStoreInner {
    file_lock: Arc<Mutex<()>>,
    save_lock: Mutex<()>,
    memory: Mutex<Memory>,
    writer: WorkspaceWriter,
    paths: WorkspacePaths,
}

#[derive(Clone)]
struct WorkspacePaths {
    state: Option<std::path::PathBuf>,
    drafts: std::path::PathBuf,
}

#[derive(Default)]
struct Memory {
    cache: HashMap<Uuid, Option<Arc<ConnectionWorkspaceState>>>,
    generations: HashMap<Uuid, Uuid>,
    saved_at: HashMap<Uuid, u64>,
    clock: u64,
}

struct WorkspaceWriter {
    wake: mpsc::SyncSender<()>,
    queue: Arc<Mutex<WorkspaceQueue>>,
}

#[derive(Default)]
struct WorkspaceQueue {
    forgotten: HashSet<Uuid>,
    save_tokens: HashMap<Uuid, (Weak<AtomicBool>, Uuid)>,
    wake_pending: bool,
    active_sequence: Option<u64>,
    next_sequence: u64,
    persisted_sequence: u64,
    pending: HashMap<Uuid, PendingWorkspace>,
    flushes: Vec<(u64, mpsc::Sender<Result<(), WorkspaceFlushError>>)>,
}

struct PendingWorkspace {
    sequence: u64,
    state: Arc<ConnectionWorkspaceState>,
    generation: Uuid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum WorkspaceFlushError {
    #[error("the workspace file could not be written")]
    WriteFailed,
    #[error("the workspace writer is not running")]
    WriterUnavailable,
}

impl WorkspaceQueue {
    #[cfg(test)]
    fn save(&mut self, id: Uuid, state: Arc<ConnectionWorkspaceState>) {
        self.save_with_generation(id, state, Uuid::nil());
    }

    fn save_with_generation(&mut self, id: Uuid, state: Arc<ConnectionWorkspaceState>, generation: Uuid) {
        self.next_sequence = self.next_sequence.wrapping_add(1);
        self.pending.insert(
            id,
            PendingWorkspace {
                sequence: self.next_sequence,
                state,
                generation,
            },
        );
    }

    fn flush(&mut self, sender: mpsc::Sender<Result<(), WorkspaceFlushError>>) {
        if self.persisted_sequence >= self.next_sequence {
            let _ = sender.send(Ok(()));
        } else {
            self.flushes.push((self.next_sequence, sender));
        }
    }

    fn take_pending(&mut self) -> Vec<(Uuid, PendingWorkspace)> {
        self.pending.drain().collect()
    }

    fn begin_attempt(&mut self) -> Vec<(Uuid, PendingWorkspace)> {
        self.wake_pending = false;
        let pending = self.take_pending();
        self.active_sequence = pending.iter().map(|(_, entry)| entry.sequence).max();
        pending
    }

    fn restore_pending(&mut self, pending: Vec<(Uuid, PendingWorkspace)>) {
        for (id, entry) in pending {
            if self
                .pending
                .get(&id)
                .is_none_or(|current| current.sequence < entry.sequence)
            {
                self.pending.insert(id, entry);
            }
        }
    }

    fn complete_attempt(&mut self, sequence: u64, result: Result<(), WorkspaceFlushError>) {
        self.active_sequence = None;
        if result.is_ok() {
            self.persisted_sequence = self.persisted_sequence.max(sequence);
        }
        let mut waiting = Vec::new();
        self.flushes.retain(|(target, sender)| {
            if *target <= sequence {
                waiting.push(sender.clone());
                false
            } else {
                true
            }
        });
        for sender in waiting {
            let _ = sender.send(result);
        }
    }

    fn fail_flushes(&mut self, error: WorkspaceFlushError) {
        for (_, sender) in self.flushes.drain(..) {
            let _ = sender.send(Err(error));
        }
    }
}

const MAX_TABS_PER_CONNECTION: usize = 32;
const MAX_OTHER_DATABASES: usize = 16;
const MAX_TABLE_NAME_BYTES: usize = 256;
const MAX_COLLAPSED_GROUPS: usize = 256;
const MAX_COLLAPSED_KEY_BYTES: usize = 600;
const MAX_SCHEMA_NAME_BYTES: usize = 256;
const MAX_HIDDEN_SCHEMAS: usize = 256;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct WorkspaceState {
    #[serde(default)]
    pub connections: HashMap<String, ConnectionWorkspaceState>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub connection_generations: HashMap<String, Uuid>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ConnectionWorkspaceState {
    pub tabs: Vec<WorkspaceTabRecord>,
    #[serde(default)]
    pub active_idx: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub collapsed_groups: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hidden_schemas: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub database: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub other_databases: BTreeMap<String, ConnectionWorkspaceState>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub omitted_tabs: u32,
}

fn is_zero(count: &u32) -> bool {
    *count == 0
}

impl ConnectionWorkspaceState {
    pub fn for_database(mut self, database: &str) -> Option<Self> {
        match self.database.as_deref() {
            None => Some(self),
            Some(saved) if saved == database => Some(self),
            Some(_) => self.other_databases.remove(database),
        }
    }

    pub fn with_database(existing: Option<Self>, database: &str, mut current: Self) -> Self {
        let mut others = BTreeMap::new();
        if let Some(mut previous) = existing {
            others = std::mem::take(&mut previous.other_databases);
            if let Some(name) = previous.database.clone()
                && name != database
            {
                others.insert(name, previous);
            }
        }
        others.remove(database);
        current.database = Some(database.to_owned());
        current.other_databases = others;
        current
    }

    pub fn all_tabs_mut(&mut self) -> impl Iterator<Item = &mut WorkspaceTabRecord> {
        let nested = self
            .other_databases
            .values_mut()
            .flat_map(|other| other.tabs.iter_mut());
        self.tabs.iter_mut().chain(nested)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WorkspaceTabRecord {
    Browse {
        schema: Option<String>,
        table: String,
        #[serde(default)]
        offset: u64,
        #[serde(default = "default_page_size")]
        page_size: u64,
        #[serde(default)]
        sort_col: Option<usize>,
        #[serde(default)]
        sort_asc: Option<bool>,
    },
    Editor {
        #[serde(default, skip_serializing_if = "String::is_empty")]
        query: String,
        #[serde(default)]
        draft_id: Option<Uuid>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        file: Option<std::path::PathBuf>,
        #[serde(default, skip_serializing_if = "TabMark::is_empty")]
        mark: TabMark,
    },
    Structure {
        schema: Option<String>,
        table: String,
        #[serde(default, skip_serializing_if = "TabMark::is_empty")]
        mark: TabMark,
    },
    Table {
        schema: Option<String>,
        table: String,
        #[serde(default)]
        mode: PersistedTableMode,
        #[serde(default)]
        offset: u64,
        #[serde(default = "default_page_size")]
        page_size: u64,
        #[serde(default)]
        sort_col: Option<usize>,
        #[serde(default)]
        sort_asc: Option<bool>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        preview: bool,
        #[serde(default, skip_serializing_if = "TabMark::is_empty")]
        mark: TabMark,
    },
    #[serde(other)]
    Unknown,
}

fn default_page_size() -> u64 {
    DEFAULT_PAGE_SIZE
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PersistedTableMode {
    #[default]
    Data,
    Structure,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RestoredWorkspaceTab {
    Editor {
        query: String,
        draft_id: Option<Uuid>,
        file: Option<std::path::PathBuf>,
        mark: TabMark,
    },
    Table {
        schema: Option<String>,
        table: String,
        offset: u64,
        page_size: u64,
        sort: Option<(usize, bool)>,
        preview: bool,
        mark: TabMark,
    },
    Structure {
        schema: Option<String>,
        table: String,
        mark: TabMark,
    },
}

pub fn restored_workspace_tab(record: &WorkspaceTabRecord) -> Option<RestoredWorkspaceTab> {
    match record {
        WorkspaceTabRecord::Editor {
            query,
            draft_id,
            file,
            mark,
        } => Some(RestoredWorkspaceTab::Editor {
            query: query.clone(),
            draft_id: *draft_id,
            file: file.clone(),
            mark: mark.clone(),
        }),
        WorkspaceTabRecord::Table {
            schema,
            table,
            mode: PersistedTableMode::Data,
            offset,
            page_size,
            sort_col,
            sort_asc,
            preview,
            mark,
        } => Some(RestoredWorkspaceTab::Table {
            schema: schema.clone(),
            table: table.clone(),
            offset: *offset,
            page_size: *page_size,
            sort: match (sort_col, sort_asc) {
                (Some(column), Some(ascending)) => Some((*column, *ascending)),
                _ => None,
            },
            preview: *preview,
            mark: mark.clone(),
        }),
        WorkspaceTabRecord::Table {
            schema,
            table,
            mode: PersistedTableMode::Structure,
            mark,
            ..
        }
        | WorkspaceTabRecord::Structure { schema, table, mark } => {
            if table.is_empty() {
                None
            } else {
                Some(RestoredWorkspaceTab::Structure {
                    schema: schema.clone(),
                    table: table.clone(),
                    mark: mark.clone(),
                })
            }
        }
        WorkspaceTabRecord::Browse { .. } | WorkspaceTabRecord::Unknown => None,
    }
}

mod preview_tabs;

#[derive(Default)]
struct WorkspacePrefetch {
    state: WorkspaceState,
    unreadable: HashSet<Uuid>,
}

fn prefetch_locked(paths: &WorkspacePaths, ids: &[Uuid]) -> Result<WorkspacePrefetch, WorkspaceFlushError> {
    let path = paths.state.as_deref().ok_or(WorkspaceFlushError::WriteFailed)?;
    workspace_disk::with_process_lock(path, || {
        let mut state = workspace_disk::load_metadata_unlocked(path)?;
        for id in state.connections.keys() {
            Uuid::parse_str(id).map_err(std::io::Error::other)?;
        }
        let mut unreadable = HashSet::new();
        state
            .connections
            .retain(|id, _| Uuid::parse_str(id).is_ok_and(|id| ids.contains(&id)));
        for (id, workspace) in &mut state.connections {
            let id = Uuid::parse_str(id).map_err(std::io::Error::other)?;
            if let Err(error) = workspace_disk::load_connection_drafts(id, workspace, &paths.drafts) {
                tracing::warn!(connection = %id, %error, "workspace draft could not be read; existing files will be preserved");
                unreadable.insert(id);
            }
        }
        clamp(&mut state);
        Ok(WorkspacePrefetch { state, unreadable })
    })
    .map_err(|error| {
        tracing::warn!(%error, "workspace could not be read; existing files will be preserved");
        WorkspaceFlushError::WriteFailed
    })
}

impl WorkspaceStore {
    pub fn new(state: Option<std::path::PathBuf>, drafts: std::path::PathBuf) -> Self {
        let paths = WorkspacePaths { state, drafts };
        let writer_paths = paths.clone();
        let file_lock = Arc::new(Mutex::new(()));
        let (wake, receiver) = mpsc::sync_channel(1);
        let queue = Arc::new(Mutex::new(WorkspaceQueue::default()));
        let writer_queue = Arc::clone(&queue);
        let writer_file_lock = Arc::clone(&file_lock);
        let _writer = std::thread::spawn(move || run_writer(receiver, writer_queue, writer_file_lock, writer_paths));
        Self {
            inner: Arc::new(WorkspaceStoreInner {
                file_lock,
                save_lock: Mutex::new(()),
                memory: Mutex::new(Memory::default()),
                writer: WorkspaceWriter { wake, queue },
                paths,
            }),
        }
    }

    pub fn prefetch_connections(&self, ids: &[Uuid]) -> Result<(), WorkspaceFlushError> {
        prefetch_connections_coordinated(
            &self.inner.memory,
            ids,
            || {
                let receiver = self.flush();
                receiver.recv().map_err(|_| WorkspaceFlushError::WriterUnavailable)?
            },
            || {
                let _guard = self
                    .inner
                    .file_lock
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                prefetch_locked(&self.inner.paths, ids)
            },
        )
    }

    pub fn load_connection(&self, id: Uuid) -> Option<ConnectionWorkspaceState> {
        self.inner
            .memory
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .cache
            .get(&id)
            .and_then(Option::as_deref)
            .cloned()
    }

    pub fn load_database(&self, id: Uuid, database: &str) -> Option<ConnectionWorkspaceState> {
        self.load_connection(id)?.for_database(database)
    }

    #[cfg(test)]
    pub fn save_database(&self, id: Uuid, database: &str, conn_state: ConnectionWorkspaceState) {
        let existing = match self.saved_record(id) {
            Ok(existing) => existing,
            Err(error) => {
                tracing::warn!(%id, %error, "workspace could not be read; existing files will be preserved");
                return;
            }
        };
        let merged = ConnectionWorkspaceState::with_database(existing, database, conn_state);
        self.save_connection(id, merged);
    }

    fn saved_record(&self, id: Uuid) -> std::io::Result<Option<ConnectionWorkspaceState>> {
        if let Some(cached) = self
            .inner
            .memory
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .cache
            .get(&id)
        {
            return Ok(cached.as_deref().cloned());
        }
        let _guard = self
            .inner
            .file_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(path) = self.inner.paths.state.as_deref() else {
            return Ok(None);
        };
        let Some(mut workspace) = workspace_disk::load_connection(path, &self.inner.paths.drafts, id)? else {
            return Ok(None);
        };
        clamp_connection(&mut workspace);
        Ok(Some(workspace))
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn save_connection(&self, id: Uuid, mut conn_state: ConnectionWorkspaceState) {
        clamp_connection(&mut conn_state);
        self.connection_generation(id);
        if save_connection_coordinated(&self.inner.memory, &self.inner.writer.queue, id, conn_state, None) {
            wake_writer(&self.inner.writer);
        }
    }

    fn connection_generation(&self, id: Uuid) -> Option<Uuid> {
        let lock = || {
            self.inner
                .memory
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        };
        if let Some(known) = lock().generations.get(&id) {
            return Some(*known);
        }
        let read = self
            .inner
            .paths
            .state
            .as_deref()
            .map(|path| workspace_disk::connection_generation(path, id));
        match read {
            Some(Ok(generation)) => Some(*lock().generations.entry(id).or_insert(generation)),
            Some(Err(_)) => None,
            None => Some(Uuid::default()),
        }
    }

    pub fn connection_save_token(&self, id: Uuid) -> WorkspaceSaveToken {
        loop {
            let generation = self.connection_generation(id).unwrap_or_default();
            let token = self.register_save_token(id, generation);
            let current = self
                .inner
                .memory
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .generations
                .get(&id)
                .copied();
            if current.is_none_or(|current| current == token.generation) {
                return token;
            }
            self.inner
                .writer
                .queue
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .save_tokens
                .remove(&id);
        }
    }

    fn register_save_token(&self, id: Uuid, generation: Uuid) -> WorkspaceSaveToken {
        let mut queue = self
            .inner
            .writer
            .queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if queue.forgotten.contains(&id) {
            return WorkspaceSaveToken {
                enabled: Arc::new(AtomicBool::new(false)),
                generation,
            };
        }
        queue.save_tokens.retain(|_, (token, _)| token.strong_count() > 0);
        if let Some((token, generation)) = queue
            .save_tokens
            .get(&id)
            .and_then(|(token, generation)| Weak::upgrade(token).map(|token| (token, *generation)))
        {
            return WorkspaceSaveToken {
                enabled: token,
                generation,
            };
        }
        let enabled = Arc::new(AtomicBool::new(true));
        queue.save_tokens.insert(id, (Arc::downgrade(&enabled), generation));
        WorkspaceSaveToken { enabled, generation }
    }

    pub fn save_database_for_session(
        &self,
        id: Uuid,
        database: &str,
        token: &WorkspaceSaveToken,
        conn_state: ConnectionWorkspaceState,
    ) {
        let _save_guard = self
            .inner
            .save_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !token.enabled.load(Ordering::Acquire) {
            return;
        }
        let existing = match self.saved_record(id) {
            Ok(existing) => existing,
            Err(error) => {
                tracing::warn!(%id, %error, "workspace could not be read; existing files will be preserved");
                return;
            }
        };
        let merged = ConnectionWorkspaceState::with_database(existing, database, conn_state);
        if save_connection_coordinated(&self.inner.memory, &self.inner.writer.queue, id, merged, Some(token)) {
            wake_writer(&self.inner.writer);
        }
    }

    pub fn forget_connection(&self, id: Uuid) {
        let _guard = self
            .inner
            .file_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        {
            let mut memory = self
                .inner
                .memory
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            memory.cache.remove(&id);
            memory.clock += 1;
            let clock = memory.clock;
            memory.saved_at.insert(id, clock);
            let mut queue = self
                .inner
                .writer
                .queue
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            queue.forgotten.insert(id);
            if let Some(token) = queue.save_tokens.remove(&id).and_then(|(token, _)| token.upgrade()) {
                token.store(false, Ordering::Release);
            }
        }
        let result = if let Some(path) = self.inner.paths.state.as_deref() {
            workspace_disk::forget_connection(path, &self.inner.paths.drafts, id)
        } else {
            match std::fs::remove_dir_all(self.inner.paths.drafts.join(id.to_string())) {
                Ok(()) => Ok(Uuid::new_v4()),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Uuid::new_v4()),
                Err(error) => Err(error),
            }
        };
        let mut memory = self
            .inner
            .memory
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match result {
            Ok(generation) => {
                memory.generations.insert(id, generation);
            }
            Err(error) => {
                memory.generations.remove(&id);
                tracing::warn!(%id, %error, "could not forget connection workspace");
            }
        }
    }

    pub async fn allow_connection_saves(&self, id: Uuid) -> Result<(), WorkspaceFlushError> {
        let forgotten = self
            .inner
            .writer
            .queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .forgotten
            .contains(&id);
        if !forgotten {
            return Ok(());
        }
        let store = self.clone();
        tokio::task::spawn_blocking(move || {
            store
                .flush()
                .recv()
                .map_err(|_| WorkspaceFlushError::WriterUnavailable)??;
            let _guard = store
                .inner
                .file_lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            store
                .inner
                .writer
                .queue
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .forgotten
                .remove(&id);
            Ok(())
        })
        .await
        .map_err(|_| WorkspaceFlushError::WriterUnavailable)?
    }

    pub fn flush(&self) -> mpsc::Receiver<Result<(), WorkspaceFlushError>> {
        let (sender, receiver) = mpsc::channel();
        self.inner
            .writer
            .queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .flush(sender);
        if !wake_writer(&self.inner.writer) {
            self.inner
                .writer
                .queue
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .fail_flushes(WorkspaceFlushError::WriterUnavailable);
        }
        receiver
    }
}

fn prefetch_connections_coordinated(
    memory: &Mutex<Memory>,
    ids: &[Uuid],
    flush: impl FnOnce() -> Result<(), WorkspaceFlushError>,
    load: impl FnOnce() -> Result<WorkspacePrefetch, WorkspaceFlushError>,
) -> Result<(), WorkspaceFlushError> {
    let started = memory.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clock;
    flush()?;
    let loaded = load()?;
    let mut memory = memory.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    for id in ids {
        if loaded.unreadable.contains(id) || memory.saved_at.get(id).is_some_and(|saved| *saved > started) {
            continue;
        }
        memory.generations.insert(
            *id,
            loaded
                .state
                .connection_generations
                .get(&id.to_string())
                .copied()
                .unwrap_or_default(),
        );
        memory.cache.insert(
            *id,
            loaded.state.connections.get(&id.to_string()).cloned().map(Arc::new),
        );
    }
    if !loaded.unreadable.is_empty() {
        return Err(WorkspaceFlushError::WriteFailed);
    }
    Ok(())
}

fn save_connection_coordinated(
    memory: &Mutex<Memory>,
    queue: &Mutex<WorkspaceQueue>,
    id: Uuid,
    state: ConnectionWorkspaceState,
    token: Option<&WorkspaceSaveToken>,
) -> bool {
    let mut memory = memory.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let generation = token.map_or_else(
        || memory.generations.get(&id).copied().unwrap_or_default(),
        |token| token.generation,
    );
    let mut queue = queue.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if queue.forgotten.contains(&id)
        || token.is_some_and(|token| {
            !token.enabled.load(Ordering::Acquire)
                || !queue
                    .save_tokens
                    .get(&id)
                    .is_some_and(|(registered, _)| registered.ptr_eq(&Arc::downgrade(&token.enabled)))
        })
    {
        return false;
    }
    memory.clock += 1;
    let clock = memory.clock;
    memory.saved_at.insert(id, clock);
    let state = Arc::new(state);
    memory.cache.insert(id, Some(Arc::clone(&state)));
    queue.save_with_generation(id, state, generation);
    true
}

fn wake_writer(writer: &WorkspaceWriter) -> bool {
    let mut queue = writer.queue.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if queue.wake_pending
        || queue
            .active_sequence
            .is_some_and(|sequence| sequence >= queue.next_sequence)
    {
        return true;
    }
    queue.wake_pending = true;
    match writer.wake.try_send(()) {
        Ok(()) | Err(mpsc::TrySendError::Full(())) => true,
        Err(mpsc::TrySendError::Disconnected(())) => {
            queue.wake_pending = false;
            tracing::warn!("workspace_state: writer unavailable");
            false
        }
    }
}

fn run_writer(
    receiver: mpsc::Receiver<()>,
    queue: Arc<Mutex<WorkspaceQueue>>,
    file_lock: Arc<Mutex<()>>,
    paths: WorkspacePaths,
) {
    while receiver.recv().is_ok() {
        let pending = queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .begin_attempt();
        if pending.is_empty() {
            continue;
        }
        let attempted_sequence = pending.iter().map(|(_, entry)| entry.sequence).max().unwrap_or(0);
        let result = {
            let _guard = file_lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            match paths.state.as_deref() {
                Some(path) => {
                    let updates = {
                        let queue = queue.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                        pending
                            .iter()
                            .filter(|(id, _)| !queue.forgotten.contains(id))
                            .map(|(id, entry)| (*id, entry.generation, entry.state.as_ref().clone()))
                            .collect()
                    };
                    workspace_disk::save_connections(path, &paths.drafts, updates).map_err(|error| {
                        tracing::warn!(%error, "workspace could not be saved");
                        WorkspaceFlushError::WriteFailed
                    })
                }
                None => Err(WorkspaceFlushError::WriteFailed),
            }
        };
        let mut queue = queue.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if result.is_err() {
            queue.restore_pending(pending);
        }
        queue.complete_attempt(attempted_sequence, result);
    }
}

pub(super) fn clamp(state: &mut WorkspaceState) {
    for conn in state.connections.values_mut() {
        clamp_connection(conn);
    }
}

pub(super) fn clamp_connection(conn: &mut ConnectionWorkspaceState) {
    for other in conn.other_databases.values_mut() {
        other.other_databases.clear();
        clamp_connection(other);
    }
    drop_table_only_databases_over_limit(conn);
    conn.collapsed_groups.retain(|key| key.len() <= MAX_COLLAPSED_KEY_BYTES);
    conn.collapsed_groups.truncate(MAX_COLLAPSED_GROUPS);
    conn.hidden_schemas
        .retain(|schema| !schema.is_empty() && schema.len() <= MAX_SCHEMA_NAME_BYTES);
    conn.hidden_schemas.sort();
    conn.hidden_schemas.dedup();
    conn.hidden_schemas.truncate(MAX_HIDDEN_SCHEMAS);
    retain_known_tabs(conn);
    drop_non_editor_tabs_over_limit(conn);
    migrate_legacy_tabs(conn);
    for tab in &mut conn.tabs {
        normalize_tab(tab);
    }
    if (conn.active_idx as usize) >= conn.tabs.len() {
        conn.active_idx = 0;
    }
}

fn drop_table_only_databases_over_limit(conn: &mut ConnectionWorkspaceState) {
    while conn.other_databases.len() > MAX_OTHER_DATABASES {
        let Some(name) = conn
            .other_databases
            .iter()
            .find(|(_, other)| {
                !other
                    .tabs
                    .iter()
                    .any(|tab| matches!(tab, WorkspaceTabRecord::Editor { .. }))
            })
            .map(|(name, _)| name.clone())
        else {
            return;
        };
        conn.other_databases.remove(&name);
    }
}

fn drop_non_editor_tabs_over_limit(conn: &mut ConnectionWorkspaceState) {
    let mut surplus = conn.tabs.len().saturating_sub(MAX_TABS_PER_CONNECTION);
    let selected = conn.active_idx as usize;
    let mut active_index = None;
    let mut kept = 0;
    let mut keep = vec![true; conn.tabs.len()];
    for (index, tab) in conn.tabs.iter().enumerate().rev() {
        if surplus > 0 && !matches!(tab, WorkspaceTabRecord::Editor { .. }) {
            keep[index] = false;
            surplus -= 1;
            conn.omitted_tabs = conn.omitted_tabs.saturating_add(1);
        }
    }
    let mut index = 0;
    conn.tabs.retain(|_| {
        let retained = keep[index];
        if retained {
            if index == selected {
                active_index = Some(kept);
            }
            kept += 1;
        }
        index += 1;
        retained
    });
    conn.active_idx = active_index.unwrap_or(0);
}

fn retain_known_tabs(conn: &mut ConnectionWorkspaceState) {
    let selected = conn.active_idx as usize;
    let mut original_index = 0;
    let mut retained_index = 0;
    let mut active_index = None;
    conn.tabs.retain(|tab| {
        let keep = match tab {
            WorkspaceTabRecord::Unknown => false,
            WorkspaceTabRecord::Structure { table, .. }
            | WorkspaceTabRecord::Table {
                table,
                mode: PersistedTableMode::Structure,
                ..
            } => !table.is_empty(),
            _ => true,
        };
        if keep {
            if original_index == selected {
                active_index = Some(retained_index);
            }
            retained_index += 1;
        }
        original_index += 1;
        keep
    });
    conn.active_idx = active_index.unwrap_or(0);
}

fn migrate_legacy_tabs(conn: &mut ConnectionWorkspaceState) {
    for tab in &mut conn.tabs {
        let migrated = match std::mem::replace(tab, WorkspaceTabRecord::Unknown) {
            WorkspaceTabRecord::Browse {
                schema,
                table,
                offset,
                page_size,
                sort_col,
                sort_asc,
            } => WorkspaceTabRecord::Table {
                schema,
                table,
                mode: PersistedTableMode::Data,
                offset,
                page_size,
                sort_col,
                sort_asc,
                preview: false,
                mark: TabMark::default(),
            },
            WorkspaceTabRecord::Structure { schema, table, mark } => WorkspaceTabRecord::Table {
                schema,
                table,
                mode: PersistedTableMode::Structure,
                offset: 0,
                page_size: DEFAULT_PAGE_SIZE,
                sort_col: None,
                sort_asc: None,
                preview: false,
                mark,
            },
            other => other,
        };
        *tab = migrated;
    }
}

fn normalize_tab(tab: &mut WorkspaceTabRecord) {
    match tab {
        WorkspaceTabRecord::Editor { file, .. } => {
            if file.as_deref().is_some_and(|path| !is_restorable_file(path)) {
                *file = None;
            }
        }
        WorkspaceTabRecord::Table {
            schema,
            table,
            page_size,
            ..
        } => {
            if table.len() > MAX_TABLE_NAME_BYTES {
                let boundary = floor_char_boundary(table, MAX_TABLE_NAME_BYTES);
                table.truncate(boundary);
            }
            if let Some(s) = schema.as_mut()
                && s.len() > MAX_SCHEMA_NAME_BYTES
            {
                let boundary = floor_char_boundary(s, MAX_SCHEMA_NAME_BYTES);
                s.truncate(boundary);
            }
            *page_size = bounded_page_size(*page_size);
        }
        WorkspaceTabRecord::Browse { .. } | WorkspaceTabRecord::Structure { .. } => {}
        WorkspaceTabRecord::Unknown => {}
    }
}

fn floor_char_boundary(s: &str, idx: usize) -> usize {
    if idx >= s.len() {
        return s.len();
    }
    let mut b = idx;
    while b > 0 && !s.is_char_boundary(b) {
        b -= 1;
    }
    b
}

const MAX_FILE_PATH_BYTES: usize = 4096;

fn is_restorable_file(path: &std::path::Path) -> bool {
    path.is_absolute() && path.as_os_str().len() <= MAX_FILE_PATH_BYTES
}

#[cfg(test)]
mod persistence_tests;
#[cfg(test)]
mod staging_tests;
#[cfg(test)]
mod tests;
