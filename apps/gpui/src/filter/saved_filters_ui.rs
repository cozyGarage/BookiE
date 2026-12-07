use std::path::PathBuf;

use bookie_app_services::named_filter_presets::NamedFilterPresetsStore;
use bookie_app_services::simple_filter::{SimpleOp, simple_filter_parts, simple_filter_set};
use uuid::Uuid;

use crate::*;

#[derive(Default)]
pub(crate) struct SavedFilters {
    path: Option<PathBuf>,
    store: Option<NamedFilterPresetsStore>,
    pub names: Vec<String>,
}

impl SavedFilters {
    #[cfg(test)]
    pub(crate) fn at(path: PathBuf) -> Self {
        Self {
            path: Some(path),
            ..Self::default()
        }
    }

    fn store(&mut self) -> Option<&NamedFilterPresetsStore> {
        if self.store.is_none() {
            self.store = match &self.path {
                Some(path) => Some(NamedFilterPresetsStore::load_at(path.clone())),
                None => NamedFilterPresetsStore::open(),
            };
        }
        self.store.as_ref()
    }
}

fn operator_word(op: SimpleOp) -> &'static str {
    match op {
        SimpleOp::Contains => "contains",
        SimpleOp::Eq => "=",
        SimpleOp::NotEq => "!=",
    }
}

fn model_op(op: SimpleOp) -> Op {
    match op {
        SimpleOp::Contains => Op::Contains,
        SimpleOp::Eq => Op::Equals,
        SimpleOp::NotEq => Op::NotEquals,
    }
}

fn simple_op(op: Op) -> SimpleOp {
    match op {
        Op::Contains => SimpleOp::Contains,
        Op::Equals => SimpleOp::Eq,
        Op::NotEquals => SimpleOp::NotEq,
    }
}

impl GridView {
    fn saved_filter_target(&self) -> Option<(Uuid, Option<String>, String)> {
        let (id, _) = self.saved_connection()?;
        (!self.grid_is_query).then(|| {
            (
                *id,
                self.catalog.grid_table.schema.clone(),
                self.catalog.grid_table.name.clone(),
            )
        })
    }

    pub(crate) fn saved_filter_enabled(&self) -> bool {
        self.saved_filter_target().is_some()
    }

    pub(crate) fn refresh_saved_filter_names(&mut self) {
        let Some((id, schema, table)) = self.saved_filter_target() else {
            self.saved_filters.names.clear();
            return;
        };
        let names = self
            .saved_filters
            .store()
            .map(|store| store.list(id, schema.as_deref(), &table))
            .unwrap_or_default();
        self.saved_filters.names = names;
    }

    pub(crate) fn current_filter_text(&self, cx: &App) -> String {
        self.filters(cx).filter.read(cx).content().trim().to_string()
    }

    pub(crate) fn save_current_filter_as(&mut self, name: &str, cx: &mut Context<Self>) {
        let Some((id, schema, table)) = self.saved_filter_target() else {
            self.status = "Open a table of a saved connection to save a filter".into();
            return;
        };
        let text = self.current_filter_text(cx);
        let active_rules = self
            .server_filter(cx)
            .applied
            .iter()
            .find(|(identity, _, _)| *identity == self.catalog.grid_table)
            .and_then(|(_, _, rules)| rules.clone());
        let server_side = active_rules.is_some();
        let set = if let Some(rules) = active_rules {
            if !text.is_empty() {
                self.status = "Clear the quick filter before saving the table rules".into();
                cx.notify();
                return;
            }
            rules
        } else {
            let predicate = match parse_predicate(&text, self.grid(cx).source.columns()) {
                Ok(predicate) => predicate,
                Err(message) => {
                    self.status = message;
                    return;
                }
            };
            let column = &self.grid(cx).source.columns()[predicate.column].name;
            simple_filter_set(column, simple_op(predicate.op), &predicate.text)
        };
        let saved = self.saved_filters.store().map(|store| {
            store
                .save_with_scope(id, schema.as_deref(), &table, name, set, server_side)
                .and_then(|()| store.flush())
        });
        match saved {
            Some(Ok(())) => self.report_success(format!("Saved the filter \u{201c}{}\u{201d}", name.trim())),
            Some(Err(message)) => self.report_failure("save the filter", &message),
            None => self.status = "Saved filters are unavailable on this system".into(),
        }
        self.refresh_saved_filter_names();
        cx.notify();
    }

    pub(crate) fn apply_saved_filter(&mut self, name: &str, cx: &mut Context<Self>) {
        let Some((id, schema, table)) = self.saved_filter_target() else {
            return;
        };
        let set = self
            .saved_filters
            .store()
            .and_then(|store| store.load_with_scope(id, schema.as_deref(), &table, name));
        let Some((set, server_side)) = set else {
            self.status = format!("The filter \u{201c}{name}\u{201d} is unavailable");
            cx.notify();
            return;
        };
        let Some((column, op, text)) = (!server_side).then(|| simple_filter_parts(&set)).flatten() else {
            self.apply_filter_set(set, cx);
            return;
        };
        let columns = self.grid(cx).source.columns();
        let Some(index) = columns.iter().position(|meta| meta.name == column) else {
            self.status =
                format!("The filter \u{201c}{name}\u{201d} names the column {column}, which this table does not have");
            return;
        };
        if text.len() > 256 {
            self.status = "The text to match is longer than 256 characters".into();
            return;
        }
        let line = format!("{column} {} {text}", operator_word(op));
        let filter = self.update_filters(cx, |filters| {
            filters.filter_visible = true;
            filters.filter.clone()
        });
        filter.update(cx, |input, cx| input.set_content_quiet(&line, cx));
        let predicate = Predicate {
            column: index,
            op: model_op(op),
            text,
            rules: None,
        };
        self.apply_predicate(predicate, cx);
    }

    pub(crate) fn delete_saved_filter(&mut self, name: &str, cx: &mut Context<Self>) {
        let Some((id, schema, table)) = self.saved_filter_target() else {
            return;
        };
        let removed = self.saved_filters.store().map(|store| {
            store
                .delete(id, schema.as_deref(), &table, name)
                .and_then(|gone| store.flush().map(|()| gone))
        });
        match removed {
            Some(Ok(true)) => self.report_success(format!("Deleted the filter \u{201c}{name}\u{201d}")),
            Some(Ok(false)) => self.status = "That filter no longer exists".into(),
            Some(Err(message)) => self.report_failure("delete the filter", &message),
            None => self.status = "Saved filters are unavailable on this system".into(),
        }
        self.refresh_saved_filter_names();
        cx.notify();
    }
}
