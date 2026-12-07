use bookie_app_services::workspace_state::{
    ConnectionWorkspaceState, PersistedTableMode, RestoredWorkspaceTab, WorkspaceSaveToken, WorkspaceStore,
    WorkspaceTabRecord, restored_workspace_tab,
};
use bookie_core::TableInfo;
use bookie_gpui::shell::{Tab, Tabs};
use gpui::{Context, Window};

use crate::GridView;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Remembered {
    Table(TableInfo),
    Query,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct TabSnapshot {
    pub tabs: Vec<Remembered>,
    pub active: Option<usize>,
    pub hidden_schemas: Vec<String>,
}

pub(crate) fn snapshot(tabs: &Tabs) -> TabSnapshot {
    let mut remembered = Vec::new();
    let mut active = None;
    for (index, tab) in tabs.items.iter().enumerate() {
        let item = match tab {
            Tab::Table(table) => Remembered::Table(table.clone()),
            Tab::Query => Remembered::Query,
            _ => continue,
        };
        if index == tabs.active {
            active = Some(remembered.len());
        }
        remembered.push(item);
    }
    TabSnapshot {
        tabs: remembered,
        active,
        hidden_schemas: Vec::new(),
    }
}

pub(crate) fn to_state(snapshot: &TabSnapshot) -> ConnectionWorkspaceState {
    let tabs = snapshot
        .tabs
        .iter()
        .map(|item| match item {
            Remembered::Table(table) => WorkspaceTabRecord::Table {
                schema: table.schema.clone(),
                table: table.name.clone(),
                mode: PersistedTableMode::Data,
                offset: 0,
                page_size: bookie_app_services::preferences::DEFAULT_PAGE_SIZE,
                sort_col: None,
                sort_asc: None,
                preview: false,
                mark: Default::default(),
            },
            Remembered::Query => WorkspaceTabRecord::Editor {
                query: String::new(),
                draft_id: None,
                file: None,
                mark: Default::default(),
            },
        })
        .collect();
    ConnectionWorkspaceState {
        tabs,
        active_idx: snapshot.active.and_then(|index| u32::try_from(index).ok()).unwrap_or(0),
        hidden_schemas: snapshot.hidden_schemas.clone(),
        ..Default::default()
    }
}

pub(crate) fn restore_plan(state: &ConnectionWorkspaceState, catalog: &[TableInfo]) -> TabSnapshot {
    let mut tabs = Vec::new();
    let mut active = None;
    for (index, record) in state.tabs.iter().enumerate() {
        let item = match restored_workspace_tab(record) {
            Some(RestoredWorkspaceTab::Table { schema, table, .. }) => {
                let info = TableInfo { schema, name: table };
                if !catalog.contains(&info) || tabs.contains(&Remembered::Table(info.clone())) {
                    continue;
                }
                Remembered::Table(info)
            }
            Some(RestoredWorkspaceTab::Editor { .. }) => {
                if tabs.contains(&Remembered::Query) {
                    continue;
                }
                Remembered::Query
            }
            _ => continue,
        };
        if usize::try_from(state.active_idx).is_ok_and(|saved| saved == index) {
            active = Some(tabs.len());
        }
        tabs.push(item);
    }
    TabSnapshot {
        tabs,
        active,
        hidden_schemas: state.hidden_schemas.clone(),
    }
}

pub(crate) fn apply(tabs: &mut Tabs, plan: &TabSnapshot) -> Option<TableInfo> {
    for item in &plan.tabs {
        let tab = match item {
            Remembered::Table(table) => Tab::Table(table.clone()),
            Remembered::Query => Tab::Query,
        };
        if !tabs.items.contains(&tab) {
            tabs.items.push(tab);
        }
    }
    match plan.active.and_then(|index| plan.tabs.get(index)) {
        Some(Remembered::Table(table)) if tabs.current() != &Tab::Table(table.clone()) => Some(table.clone()),
        Some(Remembered::Query) => {
            if let Some(index) = tabs.items.iter().position(|tab| *tab == Tab::Query) {
                tabs.active = index;
            }
            None
        }
        _ => None,
    }
}

pub(crate) struct WorkspaceSync {
    store: Option<WorkspaceStore>,
    saved: Option<(uuid::Uuid, String, TabSnapshot)>,
    token: Option<WorkspaceSaveToken>,
    restore_generation: u64,
    restoring: bool,
    show_all_during_restore: bool,
    pending_load: Option<TableInfo>,
    pending_saves: Vec<WorkspaceSave>,
    saving: bool,
    save_task: Option<gpui::Task<()>>,
}

struct WorkspaceSave {
    id: uuid::Uuid,
    database: String,
    token: WorkspaceSaveToken,
    state: ConnectionWorkspaceState,
}

impl WorkspaceSync {
    pub(crate) fn open() -> Self {
        let store = if cfg!(test) {
            None
        } else {
            bookie_app_services::gpui_config_path("workspace_state.json")
                .ok()
                .zip(bookie_app_services::gpui_config_path("workspace-drafts").ok())
                .map(|(state, drafts)| WorkspaceStore::new(Some(state), drafts))
        };
        Self::with_store(store)
    }

    pub(crate) fn with_store(store: Option<WorkspaceStore>) -> Self {
        Self {
            store,
            saved: None,
            token: None,
            restore_generation: 0,
            restoring: false,
            show_all_during_restore: false,
            pending_load: None,
            pending_saves: Vec::new(),
            saving: false,
            save_task: None,
        }
    }
}

impl GridView {
    pub(crate) fn clear_workspace_hidden_schemas(&mut self, cx: &mut Context<Self>) {
        self.workspace.show_all_during_restore = self.workspace.restoring;
        self.sidebar.hidden_schemas.clear();
        self.queue_workspace_save(cx);
    }

    pub(crate) fn begin_workspace_restore(&mut self, cx: &mut Context<Self>) {
        self.workspace.restore_generation = self.workspace.restore_generation.wrapping_add(1);
        self.workspace.restoring = false;
        self.workspace.show_all_during_restore = false;
        self.workspace.saved = None;
        self.workspace.pending_load = None;
        self.workspace.token = None;
        let (Some(store), Some(id)) = (self.workspace.store.clone(), self.saved_connection_id()) else {
            return;
        };
        let generation = self.workspace.restore_generation;
        let database = self.catalog.database.clone();
        self.workspace.restoring = true;
        let connected = self.tabs.clone();
        cx.spawn(async move |this, cx| {
            let (token, read) = cx
                .background_executor()
                .spawn(async move {
                    let token = store.connection_save_token(id);
                    (token, store.prefetch_connections(&[id]).is_ok())
                })
                .await;
            this.update(cx, |this, cx| {
                if this.workspace.restore_generation == generation
                    && this.saved_connection_id() == Some(id)
                    && this.catalog.database == database
                {
                    this.workspace.token = Some(token);
                    this.finish_workspace_restore(id, connected, read, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn finish_workspace_restore(
        &mut self,
        id: uuid::Uuid,
        connected: Tabs,
        read: bool,
        cx: &mut Context<Self>,
    ) {
        if self.saved_connection_id() != Some(id) {
            return;
        }
        self.workspace.restoring = false;
        let show_all = std::mem::take(&mut self.workspace.show_all_during_restore);
        let database = self.catalog.database.clone();
        let saved = self
            .workspace
            .store
            .as_ref()
            .and_then(|store| store.load_database(id, &database));
        if let Some(state) = saved.filter(|_| read) {
            if !show_all {
                self.sidebar.hidden_schemas.extend(state.hidden_schemas.iter().cloned());
            }
            if self.tabs != connected {
                cx.notify();
                return;
            }
            let plan = restore_plan(&state, &self.catalog.tables);
            let restore_query = matches!(
                plan.active.and_then(|index| plan.tabs.get(index)),
                Some(Remembered::Query)
            );
            self.workspace.pending_load = apply(&mut self.tabs, &plan);
            if restore_query {
                self.sync_grid_owner(cx);
            }
        }
        cx.notify();
    }

    pub(crate) fn load_restored_workspace_table(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(table) = self.workspace.pending_load.take() {
            self.open_table_named(&table, window, cx);
        }
    }

    pub(crate) fn queue_workspace_save(&mut self, cx: &mut Context<Self>) {
        if self.workspace.restoring || self.workspace.pending_load.is_some() {
            return;
        }
        let (Some(store), Some(token), Some(id)) = (
            self.workspace.store.clone(),
            self.workspace.token.clone(),
            self.saved_connection_id(),
        ) else {
            return;
        };
        let mut current = snapshot(&self.tabs);
        current.hidden_schemas = self.sidebar.hidden_schemas.iter().cloned().collect();
        current.hidden_schemas.sort();
        let database = &self.catalog.database;
        if self
            .workspace
            .saved
            .as_ref()
            .is_some_and(|(saved_id, saved_database, saved)| {
                *saved_id == id && saved_database == database && *saved == current
            })
        {
            return;
        }
        let database = database.clone();
        let state = to_state(&current);
        self.workspace.saved = Some((id, database.clone(), current));
        self.workspace
            .pending_saves
            .retain(|pending| pending.id != id || pending.database != database);
        self.workspace.pending_saves.push(WorkspaceSave {
            id,
            database,
            token,
            state,
        });
        if self.workspace.saving {
            return;
        }
        self.workspace.saving = true;
        self.workspace.save_task = Some(cx.spawn(async move |this, cx| {
            while let Ok(Some(save)) = this.update(cx, |this, _| {
                let next = this.workspace.pending_saves.pop();
                this.workspace.saving = next.is_some();
                next
            }) {
                let store = store.clone();
                cx.background_executor()
                    .spawn(async move {
                        store.save_database_for_session(save.id, &save.database, &save.token, save.state);
                    })
                    .await;
            }
        }));
    }

    pub(crate) fn finish_workspace_saves(&mut self, cx: &mut Context<Self>) -> gpui::Task<()> {
        self.queue_workspace_save(cx);
        let task = self.workspace.save_task.take();
        let store = self.workspace.store.clone();
        cx.spawn(async move |_, cx| {
            if let Some(task) = task {
                task.await;
            }
            if let Some(store) = store {
                cx.background_executor()
                    .spawn(async move {
                        if let Err(error) = store
                            .flush()
                            .recv()
                            .map_err(|error| error.to_string())
                            .and_then(|result| result.map_err(|error| error.to_string()))
                        {
                            tracing::warn!(%error, "could not save open tabs");
                        }
                    })
                    .await;
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::test::TestWindowExt;

    fn table(name: &str) -> TableInfo {
        TableInfo {
            schema: None,
            name: name.into(),
        }
    }

    fn tabs(items: Vec<Tab>, active: usize) -> Tabs {
        Tabs { items, active }
    }

    #[test]
    fn only_table_and_query_tabs_are_remembered_and_the_active_one_is_marked() {
        let tabs = tabs(
            vec![
                Tab::Home,
                Tab::Table(table("a")),
                Tab::History,
                Tab::Query,
                Tab::Table(table("b")),
            ],
            3,
        );
        let snapshot = snapshot(&tabs);
        assert_eq!(
            snapshot.tabs,
            [
                Remembered::Table(table("a")),
                Remembered::Query,
                Remembered::Table(table("b"))
            ]
        );
        assert_eq!(snapshot.active, Some(1));
    }

    #[test]
    fn a_saved_state_round_trips_and_drops_tables_the_database_no_longer_has() {
        let before = snapshot(&tabs(
            vec![Tab::Home, Tab::Table(table("a")), Tab::Table(table("gone")), Tab::Query],
            2,
        ));
        let state = to_state(&before);
        let plan = restore_plan(&state, &[table("a"), table("b")]);
        assert_eq!(plan.tabs, [Remembered::Table(table("a")), Remembered::Query]);
        assert_eq!(plan.active, None, "the active tab was a table that is gone");
        let state = to_state(&snapshot(&tabs(
            vec![Tab::Home, Tab::Table(table("a")), Tab::Table(table("b"))],
            2,
        )));
        let plan = restore_plan(&state, &[table("a"), table("b")]);
        assert_eq!(plan.active, Some(1));
    }

    #[test]
    fn restoring_adds_missing_tabs_once_and_names_the_table_to_load() {
        let plan = TabSnapshot {
            tabs: vec![
                Remembered::Table(table("a")),
                Remembered::Table(table("b")),
                Remembered::Query,
            ],
            active: Some(1),
            ..Default::default()
        };
        let mut current = tabs(vec![Tab::Home, Tab::Table(table("a"))], 1);
        let to_load = apply(&mut current, &plan);
        assert_eq!(to_load, Some(table("b")));
        assert_eq!(
            current.items,
            [Tab::Home, Tab::Table(table("a")), Tab::Table(table("b")), Tab::Query]
        );
        assert_eq!(apply(&mut current, &plan), Some(table("b")));
        assert_eq!(current.items.len(), 4, "a second apply adds nothing");
    }

    #[test]
    fn an_active_query_tab_is_selected_without_loading_a_table() {
        let plan = TabSnapshot {
            tabs: vec![Remembered::Table(table("a")), Remembered::Query],
            active: Some(1),
            ..Default::default()
        };
        let mut current = tabs(vec![Tab::Home, Tab::Table(table("a"))], 1);
        assert_eq!(apply(&mut current, &plan), None);
        assert_eq!(current.current(), &Tab::Query);
    }

    fn store(directory: &std::path::Path) -> WorkspaceStore {
        WorkspaceStore::new(Some(directory.join("workspace_state.json")), directory.join("drafts"))
    }

    #[gpui::test]
    fn open_tabs_are_restored_when_a_saved_connection_opens_and_saved_when_they_change(cx: &mut gpui::TestAppContext) {
        let (view, cx, _orders) = crate::ui_tests::live_ui_tests::open_live(cx);
        let directory = tempfile::tempdir().unwrap();
        let (id, database, tables) = view.read_with(cx, |view, _| {
            (
                view.saved_connection_id().expect("a saved id"),
                view.catalog.database.clone(),
                view.catalog.tables.clone(),
            )
        });
        let remembered = TabSnapshot {
            tabs: vec![Remembered::Table(tables[0].clone()), Remembered::Query],
            active: Some(1),
            ..Default::default()
        };
        assert!(view.read_with(cx, |view, cx| view.shown_table_pane(cx).read(cx).view.source.total()) > 0);
        let writer = store(directory.path());
        writer.save_database_for_session(id, &database, &writer.connection_save_token(id), to_state(&remembered));
        writer.flush().recv().unwrap().unwrap();

        let view_store = store(directory.path());
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.workspace = WorkspaceSync::with_store(Some(view_store.clone()));
                view.tabs = Tabs {
                    items: vec![Tab::Home, Tab::Table(tables[0].clone())],
                    active: 1,
                };
                view.begin_workspace_restore(cx);
                assert!(
                    view.workspace.restoring,
                    "nothing is saved while the old state is being read"
                );
            })
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.render_frame(cx));
        view.read_with(cx, |view, cx| {
            assert!(!view.workspace.restoring);
            assert!(view.tabs.items.contains(&Tab::Query), "the editor tab came back");
            assert_eq!(view.tabs.current(), &Tab::Query, "the saved active tab is selected");
            assert_eq!(
                view.grid(cx).source.total(),
                0,
                "the restored query tab must not show table rows"
            );
        });

        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.tabs.items.retain(|tab| *tab != Tab::Query);
                view.tabs.active = 1;
                view.queue_workspace_save(cx);
                view.tabs.open_query();
                view.queue_workspace_save(cx);
                view.tabs.items.retain(|tab| *tab != Tab::Query);
                view.tabs.active = 1;
                view.queue_workspace_save(cx);
                assert_eq!(view.workspace.pending_saves.len(), 1);
            })
        });
        cx.update(|window, cx| window.render_frame(cx));
        cx.run_until_parked();
        view_store.flush().recv().unwrap().unwrap();
        let reader = store(directory.path());
        reader.prefetch_connections(&[id]).unwrap();
        let saved = reader
            .load_database(id, &database)
            .expect("the changed tabs were saved");
        let plan = restore_plan(&saved, &tables);
        assert_eq!(
            plan.tabs,
            [Remembered::Table(tables[0].clone())],
            "the closed editor tab is gone from disk"
        );
    }

    #[gpui::test]
    fn hidden_schemas_are_saved_with_the_connection_and_restored_when_it_opens(cx: &mut gpui::TestAppContext) {
        let (view, cx, _orders) = crate::ui_tests::live_ui_tests::open_live(cx);
        let directory = tempfile::tempdir().unwrap();
        let (id, database) = view.read_with(cx, |view, _| {
            (
                view.saved_connection_id().expect("a saved id"),
                view.catalog.database.clone(),
            )
        });
        let view_store = store(directory.path());
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.workspace = WorkspaceSync::with_store(Some(view_store.clone()));
                view.begin_workspace_restore(cx);
            })
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.run_schema_menu_item(crate::sidebar::schema_ui::SchemaMenuItem::Hide, "private", window, cx);
            })
        });
        cx.run_until_parked();
        view_store.flush().recv().unwrap().unwrap();
        let reader = store(directory.path());
        reader.prefetch_connections(&[id]).unwrap();
        let saved = reader
            .load_database(id, &database)
            .expect("the hidden schema was saved");
        assert_eq!(saved.hidden_schemas, ["private"]);

        let reopened_store = store(directory.path());
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.workspace = WorkspaceSync::with_store(Some(reopened_store.clone()));
                view.sidebar.hidden_schemas.clear();
                view.begin_workspace_restore(cx);
                view.run_schema_menu_item(crate::sidebar::schema_ui::SchemaMenuItem::Hide, "recent", window, cx);
            })
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert!(
                view.sidebar.hidden_schemas.contains("private"),
                "the hidden schema came back"
            );
            assert!(view.sidebar.hidden_schemas.contains("recent"));
        });
        reopened_store.flush().recv().unwrap().unwrap();
        let reader = store(directory.path());
        reader.prefetch_connections(&[id]).unwrap();
        assert_eq!(
            reader.load_database(id, &database).unwrap().hidden_schemas,
            ["private", "recent"]
        );

        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.sidebar.hidden_schemas.clear();
                view.begin_workspace_restore(cx);
                view.run_schema_menu_item(crate::sidebar::schema_ui::SchemaMenuItem::Hide, "temporary", window, cx);
                view.show_hidden_schemas(cx);
            })
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| assert!(view.sidebar.hidden_schemas.is_empty()));
        reopened_store.flush().recv().unwrap().unwrap();
        let reader = store(directory.path());
        reader.prefetch_connections(&[id]).unwrap();
        assert!(reader.load_database(id, &database).unwrap().hidden_schemas.is_empty());
    }

    #[gpui::test]
    fn hidden_schemas_stay_with_their_own_connection(cx: &mut gpui::TestAppContext) {
        let (view, cx, _orders) = crate::ui_tests::live_ui_tests::open_live(cx);
        let directory = tempfile::tempdir().unwrap();
        let (id, database) = view.read_with(cx, |view, _| {
            (
                view.saved_connection_id().expect("a saved id"),
                view.catalog.database.clone(),
            )
        });
        let other = uuid::Uuid::new_v4();
        let seed = store(directory.path());
        seed.save_database_for_session(
            other,
            &database,
            &seed.connection_save_token(other),
            bookie_app_services::workspace_state::ConnectionWorkspaceState {
                hidden_schemas: vec!["other_only".into()],
                ..Default::default()
            },
        );
        seed.flush().recv().unwrap().unwrap();

        let view_store = store(directory.path());
        view_store.prefetch_connections(&[id, other]).unwrap();
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.workspace = WorkspaceSync::with_store(Some(view_store.clone()));
                view.sidebar.hidden_schemas.clear();
                view.begin_workspace_restore(cx);
                view.run_schema_menu_item(crate::sidebar::schema_ui::SchemaMenuItem::Hide, "private", window, cx);
            })
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert!(
                !view.sidebar.hidden_schemas.contains("other_only"),
                "another connection's hidden schema is not applied"
            );
            assert!(view.sidebar.hidden_schemas.contains("private"));
        });
        view_store.flush().recv().unwrap().unwrap();

        let reader = store(directory.path());
        reader.prefetch_connections(&[id, other]).unwrap();
        assert_eq!(reader.load_database(id, &database).unwrap().hidden_schemas, ["private"]);
        assert_eq!(
            reader.load_database(other, &database).unwrap().hidden_schemas,
            ["other_only"],
            "hiding a schema on one connection leaves the other unchanged"
        );
    }
}
