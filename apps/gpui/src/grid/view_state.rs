use crate::{Cursor, Mode, Pager, Selection};

pub(crate) struct ViewState {
    pub mode: Mode,
    pub pager: Pager,
    pub selection: Option<Selection>,
    pub cell_cursor: Option<Cursor>,
    pub local_order: Option<std::sync::Arc<Vec<u32>>>,
    pub local_sort: Option<bookie_app_services::sort_keys::SortKeys>,
    pub table_sort: Option<bookie_app_services::sort_keys::SortKeys>,
    pub source: crate::Source,
    pub compare: Option<std::sync::Arc<crate::Diff>>,
}

impl ViewState {
    pub(crate) fn new(pager: Pager, source: crate::Source) -> Self {
        Self {
            mode: Mode::All,
            pager,
            selection: None,
            cell_cursor: None,
            local_order: None,
            local_sort: None,
            table_sort: None,
            source,
            compare: None,
        }
    }

    pub(crate) fn set_mode(&mut self, mode: Mode) {
        self.mode = mode;
        self.local_order = None;
        self.local_sort = None;
        self.pager = self.pager.with_total(self.dataset_count());
        self.selection = None;
        self.cell_cursor = None;
    }

    pub(crate) fn set_local_order(
        &mut self,
        order: Option<std::sync::Arc<Vec<u32>>>,
        sort: Option<bookie_app_services::sort_keys::SortKeys>,
    ) {
        self.local_order = order;
        self.local_sort = sort;
        self.pager = self.pager.with_total(self.dataset_count());
        self.selection = None;
        self.cell_cursor = None;
    }

    pub(crate) fn show_source(&mut self, source: crate::Source) {
        self.source = source;
        self.compare = None;
        self.set_mode(Mode::All);
    }

    pub(crate) fn dataset_count(&self) -> u64 {
        if let Some(order) = &self.local_order {
            return order.len() as u64;
        }
        match &self.mode {
            Mode::All => self.source.total(),
            Mode::Filtered { kept, .. } => kept.len() as u64,
        }
    }
}
