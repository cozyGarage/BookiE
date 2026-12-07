use bookie_core::{FilterSet, TableInfo};
use bookie_gpui::theme::Tokens as _;

use crate::surfaces::{ButtonKind, compact_button, truncated};
use crate::*;

const FILTER_KEYWORDS: [&str; 9] = ["AND", "BETWEEN", "ESCAPE", "IN", "IS", "LIKE", "NOT", "NULL", "OR"];

pub(super) fn completion_name(driver_id: &str, column: &str) -> String {
    bookie_core::sql_dialect::quote_ident(driver_id, column)
}

const PLACEHOLDER: &str = "e.g. status = 'open' AND total > 100";

#[derive(Default)]
pub(crate) struct ServerFilterState {
    pub input: Option<Entity<TextInput>>,
    pub applied: Vec<(TableInfo, String, Option<FilterSet>)>,
    pub shown_for: Option<TableInfo>,
    visible: bool,
}

impl GridView {
    pub(crate) fn table_where(&self, table: &TableInfo, cx: &App) -> String {
        let Some(pane) = self.table_pane_for(table) else {
            return String::new();
        };
        pane.read(cx)
            .filters
            .server
            .applied
            .iter()
            .find(|(identity, _, _)| identity == table)
            .map(|(_, where_sql, _)| where_sql.clone())
            .unwrap_or_default()
    }

    pub(crate) fn shows_server_filter(&self) -> bool {
        self.shows_live_table() && matches!(self.tabs.current(), Tab::Table(_)) && self.driver_takes_where()
    }

    fn driver_takes_where(&self) -> bool {
        self.live.as_ref().is_none_or(|live| {
            drivers_registry::default_registry()
                .get(&live.driver_id)
                .is_none_or(|driver| driver.capabilities().data_model == bookie_core::DataModel::Relational)
        })
    }

    pub(crate) fn server_filter_actions(&self, cx: &App) -> Vec<Action> {
        let enabled = self.shows_server_filter();
        vec![
            Action {
                id: "where",
                label: "Filter this table on the server with WHERE".to_string(),
                enabled,
            },
            Action {
                id: "clear-where",
                label: "Clear the server WHERE filter".to_string(),
                enabled: enabled && !self.table_where(self.grid_table(), cx).is_empty(),
            },
        ]
    }

    pub(crate) fn prepare_server_filter(&mut self, cx: &mut Context<Self>) {
        let input = match self.server_filter(cx).input.clone() {
            Some(input) => input,
            None => {
                let input = cx.new(|cx| TextInput::new(PLACEHOLDER, cx));
                cx.subscribe(&input, |this, _, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Submit) {
                        this.apply_where(cx);
                    }
                })
                .detach();
                self.update_server_filter(cx, |server| server.input = Some(input.clone()));
                input
            }
        };
        let driver_id = self.live.as_ref().map_or("sqlite", |live| live.driver_id.as_str());
        let names = self
            .shown_table_pane()
            .read(cx)
            .view
            .source
            .columns()
            .iter()
            .map(|column| completion_name(driver_id, &column.name))
            .chain(FILTER_KEYWORDS.iter().map(|keyword| (*keyword).to_owned()))
            .collect();
        input.update(cx, |input, _| input.set_completions(names));
        if self.server_filter(cx).shown_for.as_ref() != Some(self.grid_table()) {
            let text = self.table_where(self.grid_table(), cx);
            input.update(cx, |input, cx| input.set_content_quiet(&text, cx));
            let table = self.grid_table().clone();
            self.update_server_filter(cx, |server| server.shown_for = Some(table));
        }
    }

    pub(crate) fn focus_where(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self
            .server_filter(cx)
            .input
            .clone()
            .filter(|_| self.shows_server_filter())
        {
            Some(input) => {
                self.update_server_filter(cx, |server| server.visible = true);
                window.focus(&input.read(cx).focus_handle(cx), cx);
                cx.notify();
            }
            None => self.status = "Open a table to filter it on the server".into(),
        }
    }

    pub(crate) fn apply_where(&mut self, cx: &mut Context<Self>) {
        let Some(input) = self.server_filter(cx).input.clone() else {
            return;
        };
        let where_sql = input.read(cx).content().trim().to_string();
        self.load_where(where_sql, cx);
    }

    pub(crate) fn clear_where(&mut self, cx: &mut Context<Self>) {
        if let Some(input) = self.server_filter(cx).input.clone() {
            input.update(cx, |input, cx| input.set_content_quiet("", cx));
        }
        self.load_where(String::new(), cx);
    }

    pub(crate) fn load_where(&mut self, where_sql: String, cx: &mut Context<Self>) {
        self.load_where_with_rules(where_sql, None, cx);
    }

    pub(crate) fn load_where_with_rules(
        &mut self,
        where_sql: String,
        rules: Option<FilterSet>,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.live.clone().filter(|_| self.shows_server_filter()) else {
            self.status = "Open a table to filter it on the server".into();
            return;
        };
        if self.reject_table_edits(cx) {
            cx.notify();
            return;
        }
        let table = self.grid_table().clone();
        let pane = self.shown_table_pane().clone();
        let sort = self.table_sort(&table, cx).cloned();
        let local_sort = pane.read(cx).view.local_sort.clone();
        let keep_local_sort = local_sort.clone();
        let current_session = session.clone();
        let active_tab = self.tabs.current().clone();
        let loading_status = format!("Loading {} from the server…", table_label(&table));
        self.status.clone_from(&loading_status);
        self.begin_background_with_context(
            Work::Load,
            cx,
            move |cancel| {
                let (identity, source) =
                    crate::catalog_nav::load(&session, &table, sort.as_ref(), &where_sql, &cancel)?;
                let order = local_sort
                    .as_ref()
                    .and_then(|sort| crate::local_sort::resort_loaded(source.as_ref(), sort, &cancel));
                Ok::<_, String>(((identity, source), where_sql, order))
            },
            move |this, result, cx| {
                if !this.is_current_session(&current_session)
                    || this.tabs.current() != &active_tab
                    || this.grid_is_query
                {
                    if this.status == loading_status {
                        this.status.clear();
                    }
                    return;
                }
                let ((identity, source), where_sql, order) = match result {
                    Ok(loaded) => loaded,
                    Err(message) => {
                        this.report_failure("apply the WHERE filter", &message);
                        return;
                    }
                };
                if this.table_pane_for(&identity) != Some(&pane) || this.grid_table() != &identity {
                    if this.status == loading_status {
                        this.status.clear();
                    }
                    return;
                }
                if this.reject_table_edits(cx) {
                    return;
                }
                let sort_unchanged = pane.read(cx).view.local_sort == keep_local_sort;
                if !this.show_loaded_table(identity.clone(), source, cx) {
                    return;
                }
                this.start_fk_labels(cx);
                pane.update(cx, |pane, _| {
                    let server = &mut pane.filters.server;
                    server.applied.retain(|(table, _, _)| *table != identity);
                    if !where_sql.is_empty() {
                        server.applied.push((identity.clone(), where_sql.clone(), rules));
                    }
                });
                if let (true, Some(order), Some(sort)) = (sort_unchanged, order, keep_local_sort) {
                    pane.update(cx, |pane, _| {
                        pane.view.set_local_order(Some(std::sync::Arc::new(order)), Some(sort));
                    });
                }
                if this.tabs.current() == &active_tab {
                    this.status = if where_sql.is_empty() {
                        "Showing the table without a WHERE filter".into()
                    } else {
                        format!(
                            "Loaded {} WHERE {where_sql}",
                            bookie_gpui::counts::count_noun(this.dataset_count(cx), "row", "rows")
                        )
                    };
                } else if this.status == loading_status {
                    this.status.clear();
                }
            },
        );
        self.table_load_owner = Some((self.grid_table().clone(), self.status.clone()));
    }

    fn sort_chip(&self, cx: &App) -> Option<(String, String)> {
        self.current_sort(cx).and_then(sort_chip_parts)
    }

    pub(crate) fn current_sort<'a>(&'a self, cx: &'a App) -> Option<&'a bookie_app_services::sort_keys::SortKeys> {
        if self.grid(cx).compare.is_some() {
            return None;
        }
        let sort = if self.grid_is_query {
            self.grid(cx).local_sort.as_ref()
        } else {
            self.table_sort(self.grid_table(), cx)
                .or(self.grid(cx).local_sort.as_ref())
        };
        sort.filter(|sort| !sort.is_empty())
    }

    pub(crate) fn can_clear_filters(&self, cx: &App) -> bool {
        self.active_filter_count(cx) > 0 || self.filters(cx).filter_visible || self.server_filter(cx).visible
    }

    pub(crate) fn active_filter_count(&self, cx: &App) -> usize {
        let server = self.shows_server_filter() && !self.table_where(self.grid_table(), cx).is_empty();
        let loaded = matches!(self.grid(cx).mode, crate::Mode::Filtered { .. });
        usize::from(server) + usize::from(loaded)
    }

    pub(crate) fn sort_selected_column(&mut self, order: Option<bool>, cx: &mut Context<Self>) {
        if order.is_none() {
            if self.current_sort(cx).is_some() {
                self.apply_sort_keys(bookie_app_services::sort_keys::SortKeys::default(), None, cx);
            }
            return;
        }
        let Some(cursor) = self.painted_cursor(cx) else {
            self.status = "Select a cell to sort by its column".into();
            return;
        };
        let Some(name) = self
            .grid(cx)
            .source
            .columns()
            .get(cursor.column)
            .map(|column| column.name.clone())
        else {
            return;
        };
        self.sort_current_column(cursor.column, &name, order, cx);
    }

    pub(crate) fn filter_funnel(&self, theme: Theme, cx: &mut Context<Self>) -> Div {
        use gpui_kit::component::menu::DropdownMenu as _;
        let active = self.active_filter_count(cx);
        let clearable = self.can_clear_filters(cx);
        let (by_rule, with_sql) = (self.can_filter_by_rule(cx), self.shows_server_filter());
        let can_sort = self.sort_state(cx).0 && self.painted_cursor(cx).is_some();
        let sorted = self.sort_chip(cx).is_some();
        let can_sort_by = self.sort_state(cx).0;
        let label = (active > 0).then(|| active.to_string());
        let owner = cx.entity().downgrade();
        let funnel = crate::surfaces::menu_button(
            "grid-filter-menu",
            crate::surfaces::MenuTrigger::new(self.grid_command_tip("filter"), crate::surfaces::Bar::Compact)
                .icon("funnel")
                .label(label.as_deref()),
            theme,
        )
        .dropdown_menu(move |menu, _, _| {
            type Run = fn(&mut GridView, &mut Window, &mut Context<GridView>);
            let entries: [(&'static str, bool, Run); 8] = [
                ("Filter by column rule…", by_rule, |this, _, cx| {
                    this.open_filter_rule_bar(cx)
                }),
                ("Filter with SQL WHERE…", with_sql, |this, window, cx| {
                    this.focus_where(window, cx)
                }),
                ("Filter loaded rows…", true, |this, window, cx| {
                    this.run_palette_id("filter", window, cx)
                }),
                ("Clear all filters", clearable, |this, _, cx| this.clear_all_filters(cx)),
                ("Sort ascending by the selected column", can_sort, |this, _, cx| {
                    this.sort_selected_column(Some(true), cx)
                }),
                ("Sort descending by the selected column", can_sort, |this, _, cx| {
                    this.sort_selected_column(Some(false), cx)
                }),
                ("Sort by…", can_sort_by, |this, _, cx| this.open_sort_dialog(cx)),
                ("Clear sort", sorted, |this, _, cx| this.sort_selected_column(None, cx)),
            ];
            entries.into_iter().fold(menu, |menu, (label, enabled, run)| {
                let owner = owner.clone();
                menu.item(
                    crate::menus::item(label, None, None, false)
                        .disabled(!enabled)
                        .on_click(move |_, window, cx| {
                            let _ = owner.update(cx, |this, cx| {
                                run(this, window, cx);
                                cx.notify();
                            });
                        }),
                )
            })
        });
        div().flex_none().child(funnel)
    }

    pub(crate) fn clear_all_filters(&mut self, cx: &mut Context<Self>) {
        if !self.table_where(self.grid_table(), cx).is_empty() {
            self.clear_where(cx);
        }
        self.clear_filter(cx);
        self.update_filters(cx, |filters| filters.filter_visible = false);
        self.update_server_filter(cx, |server| server.visible = false);
    }

    pub(crate) fn server_filter_row(&self, theme: Theme, cx: &mut Context<Self>) -> Option<Div> {
        if !self.shows_server_filter() || !self.server_filter(cx).visible {
            return None;
        }
        let input = self.server_filter(cx).input.clone()?;
        Some(
            div()
                .debug_selector(|| "server-filter-row".into())
                .flex_none()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .px_2()
                .py_1()
                .child(div().flex_none().font_family("monospace").child("WHERE"))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .max_w(px(size::FILTER_WIDTH))
                        .font_family("monospace")
                        .child(input),
                )
                .child(
                    compact_button(ButtonKind::Primary, "apply-where", "Apply", theme)
                        .on_click(cx.listener(|this, _, _, cx| this.apply_where(cx))),
                )
                .child(
                    compact_button(ButtonKind::Ghost, "clear-where", "Clear", theme)
                        .on_click(cx.listener(|this, _, _, cx| this.clear_where(cx))),
                ),
        )
    }

    pub(crate) fn sort_chip_view(&self, theme: Theme, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        self.sort_chip(cx).map(|(column, direction)| {
            div()
                .id("sort-chip")
                .debug_selector(|| "sort-chip".into())
                .flex_none()
                .flex()
                .items_center()
                .muted_text(theme)
                .child(truncated("sort-chip-column", column).max_w(px(size::FIND_WIDTH)))
                .child(
                    div()
                        .id("sort-chip-direction")
                        .debug_selector(|| "sort-chip-direction".into())
                        .flex_none()
                        .child(format!(" {direction}")),
                )
                .child(
                    compact_button(ButtonKind::Ghost, "sort-chip-clear", "Clear order", theme).on_click(cx.listener(
                        |this, _, _, cx| {
                            this.apply_sort_keys(bookie_app_services::sort_keys::SortKeys::default(), None, cx)
                        },
                    )),
                )
        })
    }
}

fn sort_chip_parts(sort: &bookie_app_services::sort_keys::SortKeys) -> Option<(String, String)> {
    let [first, rest @ ..] = sort.keys() else {
        return None;
    };
    let direction = |ascending: bool| if ascending { "ascending" } else { "descending" };
    if rest.is_empty() {
        return Some((
            format!("Sorted by {},", first.column),
            direction(first.ascending).to_owned(),
        ));
    }
    let mut parts = Vec::new();
    if !first.ascending {
        parts.push("descending".to_owned());
    }
    parts.extend(rest.iter().map(|key| {
        let suffix = if key.ascending { "" } else { " descending" };
        format!("then {}{suffix}", key.column)
    }));
    let comma = if first.ascending { "," } else { "" };
    Some((format!("Sorted by {}{comma}", first.column), parts.join(", ")))
}

#[cfg(test)]
mod sort_chip_tests {
    use bookie_app_services::read_session::TableSort;
    use bookie_app_services::sort_keys::SortKeys;

    use super::sort_chip_parts;

    fn text(sort: &SortKeys) -> String {
        let (column, direction) = sort_chip_parts(sort).unwrap();
        format!("{column} {direction}")
    }

    fn key(column: &str, ascending: bool) -> TableSort {
        TableSort {
            column: column.into(),
            ascending,
        }
    }

    #[test]
    fn the_chip_names_the_column_and_the_direction_in_words() {
        assert_eq!(text(&SortKeys::single("name", false)), "Sorted by name, descending");
        assert_eq!(text(&SortKeys::single("id", true)), "Sorted by id, ascending");
    }

    #[test]
    fn the_chip_lists_every_key_in_order() {
        let keys = SortKeys::new(vec![key("label", false), key("id", true)]).unwrap();
        assert_eq!(text(&keys), "Sorted by label descending, then id");
        let keys = SortKeys::new(vec![key("label", true), key("id", false), key("note", true)]).unwrap();
        assert_eq!(text(&keys), "Sorted by label, then id descending, then note");
    }

    #[test]
    fn an_empty_sort_has_no_chip() {
        assert!(sort_chip_parts(&SortKeys::default()).is_none());
    }
}
