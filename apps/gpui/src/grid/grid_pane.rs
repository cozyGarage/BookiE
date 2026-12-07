use gpui::{Entity, FocusHandle, Subscription};
use gpui_kit::component::table::TableState;

use crate::grid::grid_table::GridDelegate;

pub(crate) struct GridPane {
    pub table: Entity<TableState<GridDelegate>>,
    pub focus: FocusHandle,
    pub synced_width: f32,
    pub cell_edit: crate::panel_state::CellEditState,
    pub filters: crate::grid::filter_state::FilterState,
    pub view: crate::grid::view_state::ViewState,
    pub auto_refresh: bool,
    pub auto_refresh_generation: u64,
    _table_events: Subscription,
}

impl GridPane {
    pub(crate) fn new(
        table: Entity<TableState<GridDelegate>>,
        focus: FocusHandle,
        cell_edit: crate::panel_state::CellEditState,
        filters: crate::grid::filter_state::FilterState,
        view: crate::grid::view_state::ViewState,
        table_events: Subscription,
    ) -> Self {
        Self {
            table,
            focus,
            synced_width: 0.0,
            cell_edit,
            filters,
            view,
            auto_refresh: false,
            auto_refresh_generation: 0,
            _table_events: table_events,
        }
    }
}
