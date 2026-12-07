use std::rc::Rc;

use gpui::{App, Entity};
use gpui_kit::component::input::{EditorState, Position};

use crate::GridView;
use crate::editor::runs::RunSlot;
use crate::editor::sql_editor::SqlSnippetSession;
use crate::editor::sql_editor_marks::SqlMarkRevision;
use crate::grid::grid_pane::GridPane;
use crate::panel_state::RunTabs;

pub(crate) struct QueryTab {
    pub pane: Entity<GridPane>,
    pub editor: Entity<EditorState>,
    pub mark_revision: Rc<SqlMarkRevision>,
    pub runs: RunTabs,
    pub last_edit: Option<Position>,
    pub snippet_session: Option<SqlSnippetSession>,
}

impl QueryTab {
    pub(crate) fn new(
        pane: Entity<GridPane>,
        editor: Entity<EditorState>,
        mark_revision: Rc<SqlMarkRevision>,
        runs: RunTabs,
    ) -> Self {
        Self {
            pane,
            editor,
            mark_revision,
            runs,
            last_edit: None,
            snippet_session: None,
        }
    }
}

impl GridView {
    pub(crate) fn query_pane(&self, cx: &App) -> Entity<GridPane> {
        self.query_tab.read(cx).pane.clone()
    }

    pub(crate) fn sql_input(&self, cx: &App) -> Entity<EditorState> {
        self.query_tab.read(cx).editor.clone()
    }

    pub(crate) fn sql_mark_revision<'a>(&self, cx: &'a App) -> &'a SqlMarkRevision {
        &self.query_tab.read(cx).mark_revision
    }

    pub(crate) fn runs<'a>(&self, cx: &'a App) -> &'a RunTabs {
        &self.query_tab.read(cx).runs
    }

    pub(crate) fn update_runs<R>(&self, cx: &mut App, update: impl FnOnce(&mut RunTabs) -> R) -> R {
        self.query_tab.update(cx, |tab, _| update(&mut tab.runs))
    }

    pub(crate) fn update_last_run<R>(&self, cx: &mut App, update: impl FnOnce(&mut RunSlot) -> R) -> Option<R> {
        self.update_runs(cx, |runs| runs.slots.last_mut().map(update))
    }
}
