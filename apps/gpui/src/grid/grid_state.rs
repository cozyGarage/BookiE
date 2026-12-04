use crate::{Cursor, Mode, Pager, Selection};

pub(crate) struct GridState {
    pub mode: Mode,
    pub pager: Pager,
    pub selection: Option<Selection>,
    pub cell_cursor: Option<Cursor>,
    pub local_order: Option<std::sync::Arc<Vec<u32>>>,
    pub cell_edit: crate::panel_state::CellEditState,
    pub source: crate::Source,
    pub compare: Option<std::sync::Arc<crate::Diff>>,
}

impl GridState {
    pub(crate) fn new(pager: Pager, cell_edit: crate::panel_state::CellEditState, source: crate::Source) -> Self {
        Self {
            mode: Mode::All,
            pager,
            selection: None,
            cell_cursor: None,
            local_order: None,
            cell_edit,
            source,
            compare: None,
        }
    }
}
