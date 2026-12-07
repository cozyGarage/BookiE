use crate::{Cursor, Mode, Pager, Selection};

pub(crate) struct GridState {
    pub mode: Mode,
    pub pager: Pager,
    pub selection: Option<Selection>,
    pub cell_cursor: Option<Cursor>,
    pub local_order: Option<std::sync::Arc<Vec<u32>>>,
    pub source: crate::Source,
    pub saved: crate::saved_filters_ui::SavedFilters,
    pub values: crate::value_search_ui::ValueSearchState,
    pub compare: Option<std::sync::Arc<crate::Diff>>,
}

impl GridState {
    pub(crate) fn new(pager: Pager, source: crate::Source) -> Self {
        Self {
            mode: Mode::All,
            pager,
            selection: None,
            cell_cursor: None,
            local_order: None,
            source,
            compare: None,
            saved: Default::default(),
            values: Default::default(),
        }
    }
}
