use gpui::{Entity, FocusHandle, Subscription};
use gpui_kit::component::table::TableState;

use crate::grid::grid_table::GridDelegate;

pub(crate) struct GridPane {
    pub table: Entity<TableState<GridDelegate>>,
    pub focus: FocusHandle,
    pub synced_width: f32,
    pub cell_edit: crate::panel_state::CellEditState,
    pub filters: crate::grid::filter_state::FilterState,
    _table_events: Subscription,
}

impl GridPane {
    pub(crate) fn new(
        table: Entity<TableState<GridDelegate>>,
        focus: FocusHandle,
        cell_edit: crate::panel_state::CellEditState,
        filters: crate::grid::filter_state::FilterState,
        table_events: Subscription,
    ) -> Self {
        Self {
            table,
            focus,
            synced_width: 0.0,
            cell_edit,
            filters,
            _table_events: table_events,
        }
    }
}
