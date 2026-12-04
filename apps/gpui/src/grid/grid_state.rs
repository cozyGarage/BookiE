use crate::{Cursor, Mode, Pager, Selection};

pub(crate) struct GridState {
    pub mode: Mode,
    pub pager: Pager,
    pub selection: Option<Selection>,
    pub cell_cursor: Option<Cursor>,
    pub local_order: Option<std::sync::Arc<Vec<u32>>>,
}

impl GridState {
    pub(crate) fn new(pager: Pager) -> Self {
        Self {
            mode: Mode::All,
            pager,
            selection: None,
            cell_cursor: None,
            local_order: None,
        }
    }
}
