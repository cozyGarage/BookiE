use bookie_core::TableInfo;
use bookie_gpui::shell::{Tab, table_label};
use bookie_gpui::source::Source;
use gpui::{App, Context, Entity};

use crate::grid::grid_pane::GridPane;
use crate::{GridView, Pager, grid_table};

static NO_TABLE: TableInfo = TableInfo {
    schema: None,
    name: String::new(),
};

impl GridView {
    pub(crate) fn grid_table(&self) -> &TableInfo {
        self.table_panes.last().map_or(&NO_TABLE, |(table, _)| table)
    }

    pub(crate) fn shown_table_pane(&self, cx: &App) -> Entity<GridPane> {
        self.table_panes
            .last()
            .map_or_else(|| self.query_pane(cx), |(_, pane)| pane.clone())
    }

    pub(crate) fn table_pane_for(&self, table: &TableInfo) -> Option<&Entity<GridPane>> {
        self.table_panes
            .iter()
            .find(|(identity, _)| identity == table)
            .map(|(_, pane)| pane)
    }

    pub(crate) fn quick_open_table(&self) -> TableInfo {
        match self.table_panes.last() {
            Some((table, _)) => table.clone(),
            None => self.catalog.tables.first().unwrap_or(&NO_TABLE).clone(),
        }
    }

    pub(crate) fn shows_grid(&self) -> bool {
        match self.tabs.current() {
            Tab::Query => true,
            Tab::Table(table) => !self.table_panes.is_empty() && table == self.grid_table(),
            _ => false,
        }
    }

    pub(crate) fn shows_table_grid_for(&self, table: &TableInfo) -> bool {
        !self.grid_is_query
            && self.grid_table() == table
            && matches!(self.tabs.current(), Tab::Table(current) if current == table)
    }

    pub(crate) fn pane_has_edits(pane: &Entity<GridPane>, cx: &App) -> bool {
        let edit = &pane.read(cx).cell_edit;
        edit.active.is_some() || !edit.edits.is_empty()
    }

    pub(crate) fn is_open_table_pane(&self, pane: &Entity<GridPane>) -> bool {
        self.table_panes.iter().any(|(_, open)| open == pane)
    }

    pub(crate) fn bring_table_pane_forward(&mut self, table: &TableInfo) -> bool {
        let Some(index) = self.table_panes.iter().position(|(identity, _)| identity == table) else {
            return false;
        };
        let entry = self.table_panes.remove(index);
        self.table_panes.push(entry);
        true
    }

    pub(crate) fn grid_switch_refusal(&self, cx: &App) -> Option<&'static str> {
        if self.save.in_flight() || self.form_open() {
            return Some("Finish or cancel the save before switching grids");
        }
        self.cell_edit(cx)
            .active
            .is_some()
            .then_some("Finish or discard the active cell edit using Commands before switching grids")
    }

    pub(crate) fn active_grid_close_refusal(&self) -> Option<&'static str> {
        if self.save.in_flight() {
            return Some("Finish or cancel the save before closing the tab");
        }
        self.form_open()
            .then_some("Finish or cancel the active form before closing the tab")
    }

    pub(crate) fn drop_closed_table_panes(&mut self) {
        let shown = self.table_panes.last().map(|(_, pane)| pane.entity_id());
        let tabs = &self.tabs.items;
        self.table_panes
            .retain(|(table, _)| tabs.iter().any(|tab| matches!(tab, Tab::Table(open) if open == table)));
        if !self.grid_is_query && self.table_panes.last().map(|(_, pane)| pane.entity_id()) != shown {
            self.invalidate_grid_work();
            self.clear_fk_peek();
            self.row_inspector.reset();
        }
    }

    pub(crate) fn table_pane_or_new(&mut self, table: &TableInfo, cx: &mut Context<Self>) -> Option<Entity<GridPane>> {
        if let Some(pane) = self.table_pane_for(table) {
            return Some(pane.clone());
        }
        let owner = cx.weak_entity();
        let id = cx.entity_id();
        let grid = App::with_window(cx, id, |window, cx| Self::new_grid_table(owner, window, cx))?;
        let pane = self.new_table_pane(grid, cx);
        self.table_panes.insert(0, (table.clone(), pane.clone()));
        Some(pane)
    }

    fn new_table_pane(
        &self,
        grid: Entity<gpui_kit::component::table::TableState<grid_table::GridDelegate>>,
        cx: &mut Context<Self>,
    ) -> Entity<GridPane> {
        let query = self.query_pane(cx).read(cx);
        let mut cell_edit = crate::panel_state::CellEditState::new(
            query.cell_edit.editor.clone(),
            query.cell_edit.value_editor.clone(),
        );
        if let Some((_, shown)) = self.table_panes.last() {
            cell_edit.send_mode = shown.read(cx).cell_edit.send_mode;
        }
        let mut pager = Pager::new(0).resized(self.fonts.settings.page_size);
        pager.append = query.view.pager.append;
        let source: Source = std::sync::Arc::new(crate::catalog_nav::EmptySource("Loading".into()));
        let display = self.fonts.settings.display;
        grid.update(cx, |grid, _| grid.delegate_mut().display = display);
        Self::init_grid_pane(
            cell_edit,
            crate::grid::view_state::ViewState::new(pager, source),
            grid,
            cx,
        )
    }

    pub(crate) fn fill_table_pane(
        &mut self,
        identity: &TableInfo,
        source: Source,
        cx: &mut Context<Self>,
    ) -> Option<Entity<GridPane>> {
        let pane = self.table_pane_or_new(identity, cx)?;
        Self::reset_pane_history(&pane, cx);
        Self::reset_find_cursor(&pane, cx);
        Self::reset_pane_view(&pane, source, cx);
        pane.update(cx, |pane, _| pane.cell_edit.edits.clear());
        let tab = Tab::Table(identity.clone());
        if !self.tabs.items.contains(&tab) {
            self.tabs.items.push(tab);
        }
        Some(pane)
    }

    pub(crate) fn refuse_reload_over_edits(&mut self, identity: &TableInfo, cx: &App) -> bool {
        if !self
            .table_pane_for(identity)
            .is_some_and(|pane| Self::pane_has_edits(pane, cx))
        {
            return false;
        }
        let text = format!(
            "{} was not reloaded because it has pending edits; save or discard them first",
            table_label(identity)
        );
        self.notices
            .push(text.clone(), crate::notifications::NoticeKind::Warning);
        self.status = text;
        true
    }

    pub(crate) fn replace_table_panes(&mut self, identity: &TableInfo, source: Source, cx: &mut Context<Self>) {
        self.table_panes.clear();
        if let Some(pane) = self.table_pane_or_new(identity, cx) {
            Self::reset_pane_view(&pane, source, cx);
        }
    }

    pub(crate) fn rekey_shown_table_pane(&mut self, identity: TableInfo, cx: &mut App) {
        let Some(mut shown) = self.table_panes.pop() else {
            return;
        };
        shown.0 = identity;
        shown.1.update(cx, |pane, _| pane.view.table_sort = None);
        self.table_panes = vec![shown];
    }

    #[cfg(test)]
    pub(crate) fn set_grid_table(&mut self, table: TableInfo) {
        if let Some(shown) = self.table_panes.last_mut() {
            shown.0 = table;
        }
    }
}
