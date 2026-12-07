use bookie_core::{FilterSet, cell_filter_rule};

use crate::*;

impl GridView {
    pub(crate) fn cell_filter_enabled(&self) -> bool {
        self.grid.cell_cursor.is_some() && self.grid.compare.is_none() && self.status_shows_grid()
    }

    pub(crate) fn filter_by_active_cell(&mut self, exclude: bool, cx: &mut Context<Self>) {
        let Some(cursor) = self.grid.cell_cursor.filter(|_| self.cell_filter_enabled()) else {
            return;
        };
        let names = self.column_names();
        let source_row = self.source_row(self.base() + cursor.row as u64);
        let cells = self.grid.source.row(source_row);
        let (Some(column), Some(value)) = (names.get(cursor.column), cells.get(cursor.column)) else {
            return;
        };
        match cell_filter_rule(column, value, exclude) {
            Some(rule) => {
                self.update_filters(cx, |filters| filters.rule.open = false);
                self.apply_filter_set(
                    FilterSet {
                        rules: vec![rule],
                        ..FilterSet::default()
                    },
                    cx,
                );
            }
            None => {
                self.status = "A binary, JSON or undecodable value cannot be used as a filter".into();
                cx.notify();
            }
        }
    }
}
