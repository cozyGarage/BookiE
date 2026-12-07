use bookie_app_services::filter_catalog::{
    OPERATORS, ValueShape, operator, operator_allowed, operators_for_kind, rule_from_text,
};
use bookie_core::{
    ColumnInfo, FilterSet, TableInfo, Value, build_filter_where, filter::Combinator, filter_value_kind,
    sql_dialect::qualified_table,
};

use crate::surfaces::{ButtonKind, button, icon_button, segment, segmented, task_bar, task_bar_frame, task_title};
use crate::*;

#[cfg(test)]
pub(crate) fn filter_statement(
    driver_id: &str,
    table: &TableInfo,
    columns: &[ColumnInfo],
    rule: &bookie_core::FilterRule,
) -> Result<(String, Vec<Value>), String> {
    let set = FilterSet {
        rules: vec![rule.clone()],
        ..FilterSet::default()
    };
    filter_set_statement(driver_id, table, columns, &set)
}

pub(crate) fn filter_set_clause(
    driver_id: &str,
    columns: &[ColumnInfo],
    set: &FilterSet,
) -> Result<(String, Vec<Value>), String> {
    for rule in &set.rules {
        if columns.iter().filter(|column| column.name == rule.column).count() > 1 {
            return Err(format!(
                "Column {} appears more than once; use unique column aliases before filtering",
                rule.column
            ));
        }
        if let Some(column) = columns.iter().find(|column| column.name == rule.column)
            && !operator_allowed(filter_value_kind(column), rule.op)
        {
            return Err(format!(
                "\"{}\" does not apply to the {} column {}",
                operator(rule.op).label,
                column.data_type,
                column.name
            ));
        }
    }
    build_filter_where(driver_id, columns, set)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "The rule is empty".to_string())
}

pub(crate) fn filter_set_statement(
    driver_id: &str,
    table: &TableInfo,
    columns: &[ColumnInfo],
    set: &FilterSet,
) -> Result<(String, Vec<Value>), String> {
    let (clause, params) = filter_set_clause(driver_id, columns, set)?;
    let target = qualified_table(driver_id, table.schema.as_deref(), &table.name);
    Ok((format!("SELECT * FROM {target} WHERE {clause}"), params))
}

fn controlled_filter_statement(
    session: &bookie_gpui::live::LiveSession,
    table: &TableInfo,
    set: &FilterSet,
    cancellation: &tokio_util::sync::CancellationToken,
) -> Result<(String, Vec<Value>), String> {
    let columns = session.table_columns_controlled(table, cancellation)?;
    filter_set_statement(&session.driver_id, table, &columns, set)
}

#[derive(Default)]
pub(crate) struct FilterRuleState {
    pub open: bool,
    pub focus: bool,
    pub operator: usize,
    pub column: Option<Entity<TextInput>>,
    pub value: Option<Entity<TextInput>>,
    pub extra: Vec<ExtraCondition>,
    pub any: bool,
    pub table: Option<TableInfo>,
}

pub(crate) struct ExtraCondition {
    pub column: String,
    pub operator: usize,
    pub value: Entity<TextInput>,
}

pub(crate) fn column_kind(column: &bookie_gpui::model::ColumnMeta) -> bookie_core::FilterValueKind {
    filter_value_kind(&ColumnInfo {
        name: column.name.clone(),
        data_type: column.data_type.clone(),
        nullable: true,
        primary_key: column.primary_key,
        is_auto_increment: false,
        default_value: None,
        is_generated: false,
        comment: None,
        collation: None,
        ddl_data_type: None,
        enum_type: None,
        domain_type: None,
    })
}

fn operator_indices(kind: Option<bookie_core::FilterValueKind>) -> Vec<usize> {
    match kind {
        Some(kind) => operators_for_kind(kind)
            .iter()
            .filter_map(|entry| OPERATORS.iter().position(|all| all.op == entry.op))
            .collect(),
        None => (0..OPERATORS.len()).collect(),
    }
}

impl GridView {
    pub(crate) fn filter_rule_actions(&self, cx: &App) -> Vec<Action> {
        vec![Action {
            id: "filter-rule",
            label: "Filter this table or result by column conditions…".to_string(),
            enabled: self.can_filter_by_rule(cx),
        }]
    }

    pub(crate) fn focus_filter_rule_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.update_filters(cx, |filters| std::mem::take(&mut filters.rule.focus)) {
            return;
        }
        if let Some(input) = self.filters(cx).rule.value.clone() {
            window.focus(&input.read(cx).focus_handle(cx), cx);
        }
    }

    fn rule_input(&mut self, hint: &str, cx: &mut Context<Self>) -> Entity<TextInput> {
        let input = cx.new(|cx| TextInput::new(hint, cx));
        cx.subscribe(&input, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Submit) {
                this.run_filter_rule(cx);
            }
        })
        .detach();
        input
    }

    pub(crate) fn can_filter_by_rule(&self, cx: &App) -> bool {
        self.shows_live_table() || (self.grid_is_query && !self.grid(cx).source.columns().is_empty())
    }

    pub(crate) fn open_filter_rule_bar(&mut self, cx: &mut Context<Self>) {
        if !self.can_filter_by_rule(cx) {
            self.status = "Open a table or a result to filter it by a rule".into();
            return;
        }
        if self.filters(cx).rule.column.is_none() {
            let column = self.rule_input("Column", cx);
            let value = self.rule_input("Value (commas separate values for between and in)", cx);
            self.update_filters(cx, |filters| {
                filters.rule.column = Some(column);
                filters.rule.value = Some(value);
            });
        }
        let active = self
            .grid(cx)
            .cell_cursor
            .and_then(|cursor| self.grid(cx).source.columns().get(cursor.column))
            .map(|column| column.name.clone())
            .unwrap_or_default();
        if let Some(value) = self.filters(cx).rule.value.clone() {
            value.update(cx, |input, cx| input.set_content("", cx));
        }
        self.set_filter_column(&active, cx);
        let table = self.catalog.grid_table.clone();
        self.update_filters(cx, |filters| {
            filters.rule.extra.clear();
            filters.rule.any = false;
            filters.rule.table = Some(table);
            filters.rule.open = true;
            filters.rule.focus = true;
        });
        self.status = "Choose the operator, type a value and press Enter".into();
        cx.notify();
    }

    pub(crate) fn rule_set_from_dialog(&self, cx: &Context<Self>) -> Result<FilterSet, String> {
        let state = &self.filters(cx).rule;
        let (Some(column), Some(value)) = (state.column.clone(), state.value.clone()) else {
            return Err("Choose a column first".to_string());
        };
        let op = OPERATORS[state.operator % OPERATORS.len()].op;
        let rule = rule_from_text(column.read(cx).content().trim(), op, value.read(cx).content())?;
        let mut rules = vec![rule];
        for extra in &state.extra {
            let op = OPERATORS[extra.operator % OPERATORS.len()].op;
            rules.push(rule_from_text(extra.column.trim(), op, extra.value.read(cx).content())?);
        }
        let set = FilterSet {
            combinator: if state.any { Combinator::Or } else { Combinator::And },
            rules,
            extra_sql: None,
        };
        Ok(set)
    }

    pub(crate) fn run_filter_rule(&mut self, cx: &mut Context<Self>) {
        let rule = &self.filters(cx).rule;
        if rule.open && rule.table.as_ref() != Some(&self.catalog.grid_table) {
            self.update_filters(cx, |filters| filters.rule.open = false);
            self.status = "The table changed; open the filter again".into();
            cx.notify();
            return;
        }
        let set = match self.rule_set_from_dialog(cx) {
            Ok(set) => set,
            Err(message) => {
                self.status = message;
                cx.notify();
                return;
            }
        };
        self.apply_filter_set(set, cx);
    }

    pub(crate) fn apply_filter_set(&mut self, set: FilterSet, cx: &mut Context<Self>) {
        if self.grid_is_query {
            self.apply_rule_to_loaded_rows(&set, cx);
            return;
        }
        let Some(session) = self.live.clone() else {
            return;
        };
        if self.shows_server_filter() {
            self.apply_rule_in_place(session, set, cx);
        } else {
            self.run_rule_as_query(session, set, cx);
        }
    }

    fn apply_rule_to_loaded_rows(&mut self, set: &FilterSet, cx: &mut Context<Self>) {
        let columns: Vec<String> = self
            .grid(cx)
            .source
            .columns()
            .iter()
            .map(|column| column.name.clone())
            .collect();
        let mut rules = Vec::with_capacity(set.rules.len());
        for rule in &set.rules {
            let Some(column) = columns.iter().position(|name| *name == rule.column) else {
                self.status = format!("This result has no column {}", rule.column);
                cx.notify();
                return;
            };
            if columns.iter().filter(|name| **name == rule.column).count() > 1 {
                self.status = format!(
                    "Column {} appears more than once; use unique column aliases before filtering",
                    rule.column
                );
                cx.notify();
                return;
            }
            rules.push(bookie_results::rule_match::ColumnRule {
                column,
                op: rule.op,
                value: rule.value.clone(),
            });
        }
        self.update_filters(cx, |filters| filters.rule.open = false);
        let predicate = bookie_gpui::model::Predicate {
            column: 0,
            op: bookie_gpui::model::Op::Contains,
            text: String::new(),
            rules: Some(bookie_gpui::model::RuleFilter {
                rules,
                any: set.combinator == Combinator::Or,
            }),
        };
        self.apply_predicate(predicate, cx);
    }

    fn apply_rule_in_place(
        &mut self,
        session: std::sync::Arc<bookie_gpui::live::LiveSession>,
        set: FilterSet,
        cx: &mut Context<Self>,
    ) {
        let table = self.catalog.grid_table.clone();
        self.status = "Filtering…".into();
        let fallback = set.clone();
        let fallback_session = session.clone();
        let (expected_session, expected_table) = (session.clone(), table.clone());
        let active_tab = self.tabs.current().clone();
        let pane = self.active_pane().clone();
        self.begin_background_with_context(
            Work::Tool(crate::ToolKind::Filter),
            cx,
            move |cancel| {
                let columns = session.table_columns_controlled(&table, &cancel)?;
                let (clause, params) = filter_set_clause(&session.driver_id, &columns, &set)?;
                Ok::<_, String>(bookie_core::sql_dialect::inline_simple_params(
                    &session.driver_id,
                    &clause,
                    &params,
                ))
            },
            move |this, result, cx| {
                if !this.is_current_session(&expected_session)
                    || this.catalog.grid_table != expected_table
                    || this.tabs.current() != &active_tab
                    || this.active_pane() != &pane
                {
                    if this.status == "Filtering…" {
                        this.status.clear();
                    }
                    return;
                }
                match result {
                    Ok(Some(where_sql)) => {
                        pane.update(cx, |pane, _| pane.filters.rule.open = false);
                        if let Some(input) = this.server_filter(cx).input.clone() {
                            input.update(cx, |input, cx| input.set_content_quiet(&where_sql, cx));
                        }
                        this.load_where_with_rules(where_sql, Some(fallback), cx);
                    }
                    Ok(None) => this.run_rule_as_query(fallback_session, fallback, cx),
                    Err(message) => this.report_failure("filter", &message),
                }
            },
        );
    }

    fn run_rule_as_query(
        &mut self,
        session: std::sync::Arc<bookie_gpui::live::LiveSession>,
        set: FilterSet,
        cx: &mut Context<Self>,
    ) {
        let table = self.catalog.grid_table.clone();
        let origin = self.active_pane().clone();
        self.tabs.open_query();
        self.sync_grid_owner(cx);
        if !self.grid_is_query {
            return;
        }
        origin.update(cx, |pane, _| pane.filters.rule.open = false);
        self.status = "Filtering…".into();
        self.begin_background_with_context(
            Work::Tool(crate::ToolKind::Filter),
            cx,
            move |cancel| {
                let started = Instant::now();
                let (sql, params) = controlled_filter_statement(&session, &table, &set, &cancel)?;
                let result = session.run_query_bound(&sql, &params, bookie_gpui::live::ROW_CAP, &cancel);
                result.map(|loaded| (started.elapsed(), loaded))
            },
            move |this, result, cx| match result {
                Ok((elapsed, table)) => {
                    if !this.add_run(Some(std::sync::Arc::new(table)), cx) {
                        return;
                    }
                    if let Some(slot) = this.run_tabs.slots.last_mut() {
                        slot.run.elapsed_ms = Some(u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX));
                    }
                    this.status = "Filtered rows are shown as a result".into();
                }
                Err(message) => this.report_failure("filter", &message),
            },
        );
    }

    pub(crate) fn add_filter_condition(&mut self, cx: &mut Context<Self>) {
        let column = self
            .grid(cx)
            .source
            .columns()
            .first()
            .map(|column| column.name.clone())
            .unwrap_or_default();
        let value = self.rule_input("Value", cx);
        let index = self.update_filters(cx, |filters| {
            filters.rule.extra.push(ExtraCondition {
                column,
                operator: 0,
                value,
            });
            filters.rule.extra.len() - 1
        });
        self.fit_condition_operator(index, cx);
        cx.notify();
    }

    pub(crate) fn remove_filter_condition(&mut self, index: usize, cx: &mut Context<Self>) {
        self.update_filters(cx, |filters| {
            if index < filters.rule.extra.len() {
                filters.rule.extra.remove(index);
            }
        });
        cx.notify();
    }

    fn condition_kind(&self, index: usize, cx: &App) -> Option<bookie_core::FilterValueKind> {
        let name = &self.filters(cx).rule.extra.get(index)?.column;
        self.grid(cx)
            .source
            .columns()
            .iter()
            .find(|column| &column.name == name)
            .map(column_kind)
    }

    fn fit_condition_operator(&mut self, index: usize, cx: &mut App) {
        let allowed = operator_indices(self.condition_kind(index, cx));
        self.update_filters(cx, |filters| {
            if let Some(extra) = filters.rule.extra.get_mut(index)
                && !allowed.contains(&(extra.operator % OPERATORS.len()))
            {
                extra.operator = allowed.first().copied().unwrap_or(0);
            }
        });
    }

    pub(crate) fn set_condition_column(&mut self, index: usize, name: &str, cx: &mut App) {
        self.update_filters(cx, |filters| {
            if let Some(extra) = filters.rule.extra.get_mut(index) {
                extra.column = name.to_string();
            }
        });
        self.fit_condition_operator(index, cx);
    }

    pub(crate) fn set_condition_operator(&mut self, index: usize, operator: usize, cx: &mut App) {
        self.update_filters(cx, |filters| {
            if let Some(extra) = filters.rule.extra.get_mut(index) {
                extra.operator = operator % OPERATORS.len();
            }
        });
    }

    fn condition_row(&self, index: usize, theme: Theme, cx: &mut Context<Self>) -> Div {
        use gpui_kit::component::menu::DropdownMenu as _;
        let rule = &self.filters(cx).rule;
        let any = rule.any;
        let extra = &rule.extra[index];
        let (extra_column, extra_operator, extra_value) = (extra.column.clone(), extra.operator, extra.value.clone());
        let entry = operator(OPERATORS[extra_operator % OPERATORS.len()].op);
        let owner = cx.entity().downgrade();
        let names: Vec<gpui::SharedString> = self
            .grid(cx)
            .source
            .columns()
            .iter()
            .map(|column| column.name.clone().into())
            .collect();
        let current: gpui::SharedString = extra_column.clone().into();
        let selected_column = current.clone();
        let column_owner = owner.clone();
        let column_menu = crate::surfaces::select_button(
            ("filter-condition-column", index),
            Some(&extra_column),
            "Column to filter on",
            crate::surfaces::Bar::Small,
            theme,
        )
        .dropdown_menu(move |menu, _, _| {
            let options: Vec<(gpui::SharedString, gpui::SharedString)> =
                names.iter().map(|name| (name.clone(), name.clone())).collect();
            let owner = column_owner.clone();
            crate::menus::select(menu, &options, Some(&selected_column), move |name, _, cx| {
                let _ = owner.update(cx, |this, cx| {
                    this.set_condition_column(index, &name, cx);
                    cx.notify();
                });
            })
        });
        let allowed = operator_indices(self.condition_kind(index, cx));
        let selected_operator = extra_operator % OPERATORS.len();
        let operator_owner = owner.clone();
        let operator_menu = crate::surfaces::select_button(
            ("filter-condition-operator", index),
            Some(entry.label),
            "Operator",
            crate::surfaces::Bar::Small,
            theme,
        )
        .dropdown_menu(move |menu, _, _| {
            let options: Vec<(gpui::SharedString, usize)> =
                allowed.iter().map(|at| (OPERATORS[*at].label.into(), *at)).collect();
            let owner = operator_owner.clone();
            crate::menus::select(menu, &options, Some(&selected_operator), move |at, _, cx| {
                let _ = owner.update(cx, |this, cx| {
                    this.set_condition_operator(index, at, cx);
                    cx.notify();
                });
            })
        });
        let row = task_bar_frame(theme)
            .debug_selector(move || format!("filter-condition-{index}"))
            .child(task_title(if any { "or" } else { "and" }))
            .child(column_menu)
            .child(operator_menu);
        let row = if entry.shape == ValueShape::None {
            row.child(div().flex_1())
        } else {
            row.child(div().flex_1().min_w_0().child(extra_value))
        };
        row.child(
            icon_button(("remove-condition", index), "x", "Remove condition", theme)
                .on_click(cx.listener(move |this, _, _, cx| this.remove_filter_condition(index, cx))),
        )
    }

    fn match_switch(&self, theme: Theme, cx: &mut Context<Self>) -> Div {
        let any = self.filters(cx).rule.any;
        let choices = [
            ("rule-match-all", "All conditions", false),
            ("rule-match-any", "Any condition", true),
        ];
        let switch: Vec<_> = choices
            .into_iter()
            .map(|(id, label, value)| {
                segment(id, label, any == value, theme).on_click(cx.listener(move |this, _, _, cx| {
                    this.update_filters(cx, |filters| filters.rule.any = value);
                    cx.notify();
                }))
            })
            .collect();
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(task_title("Match"))
            .child(segmented(switch, theme))
    }

    pub(crate) fn rule_header(&self, cx: &App) -> String {
        let count = 1 + self.filters(cx).rule.extra.len();
        format!(
            "Filter by rule · {}",
            bookie_gpui::counts::count_noun(count as u64, "condition", "conditions")
        )
    }

    fn condition_footer(&self, theme: Theme, cx: &mut Context<Self>) -> Div {
        let mut footer = task_bar_frame(theme).child(
            button(ButtonKind::Ghost, "add-filter-condition", "+ Add condition", theme)
                .on_click(cx.listener(|this, _, _, cx| this.add_filter_condition(cx))),
        );
        footer = footer.child(div().flex_1());
        if self.shows_server_filter() {
            footer = footer.child(
                button(ButtonKind::Ghost, "rule-use-sql", "Write SQL instead", theme).on_click(cx.listener(
                    |this, _, window, cx| {
                        this.update_filters(cx, |filters| filters.rule.open = false);
                        this.focus_where(window, cx);
                    },
                )),
            );
        }
        if self.can_open_rule_in_editor(cx) {
            footer = footer.child(
                button(ButtonKind::Ghost, "rule-open-in-editor", "Open in SQL editor", theme)
                    .on_click(cx.listener(|this, _, window, cx| this.open_rule_in_editor(window, cx))),
            );
        }
        footer
            .child(
                button(ButtonKind::Ghost, "cancel-filter-rule", "Cancel", theme).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.update_filters(cx, |filters| filters.rule.open = false);
                        cx.notify();
                    },
                )),
            )
            .child(
                button(ButtonKind::Primary, "run-filter-rule", "Filter", theme)
                    .on_click(cx.listener(|this, _, _, cx| this.run_filter_rule(cx))),
            )
    }

    pub(crate) fn set_filter_operator(&mut self, index: usize, cx: &mut App) {
        self.update_filters(cx, |filters| filters.rule.operator = index % OPERATORS.len());
    }

    fn operator_menu(&self, label: &str, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement {
        use gpui_kit::component::menu::DropdownMenu as _;
        let selected = self.filters(cx).rule.operator % OPERATORS.len();
        let allowed = operator_indices(self.rule_column_kind(cx));
        let owner = cx.entity().downgrade();
        crate::surfaces::select_button(
            "filter-rule-operator",
            Some(label),
            "Operator",
            crate::surfaces::Bar::Small,
            theme,
        )
        .dropdown_menu(move |menu, _, _| {
            let options: Vec<(gpui::SharedString, usize)> = allowed
                .iter()
                .map(|index| (OPERATORS[*index].label.into(), *index))
                .collect();
            let owner = owner.clone();
            crate::menus::select(menu, &options, Some(&selected), move |index, _, cx| {
                let _ = owner.update(cx, |this, cx| {
                    this.set_filter_operator(index, cx);
                    cx.notify();
                });
            })
        })
    }

    fn rule_column_name(&self, cx: &gpui::App) -> String {
        self.filters(cx)
            .rule
            .column
            .as_ref()
            .map(|input| input.read(cx).content().trim().to_string())
            .unwrap_or_default()
    }

    fn rule_column_kind(&self, cx: &gpui::App) -> Option<bookie_core::FilterValueKind> {
        let name = self.rule_column_name(cx);
        self.grid(cx)
            .source
            .columns()
            .iter()
            .find(|column| column.name == name)
            .map(column_kind)
    }

    pub(crate) fn set_filter_column(&mut self, name: &str, cx: &mut Context<Self>) {
        if let Some(input) = self.filters(cx).rule.column.clone() {
            input.update(cx, |input, cx| input.set_content(name, cx));
        }
        let allowed = operator_indices(self.rule_column_kind(cx));
        self.update_filters(cx, |filters| {
            if !allowed.contains(&(filters.rule.operator % OPERATORS.len())) {
                filters.rule.operator = allowed.first().copied().unwrap_or(0);
            }
        });
    }

    fn column_menu(&self, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement {
        use gpui_kit::component::menu::DropdownMenu as _;
        let current = self.rule_column_name(cx);
        let names: Vec<gpui::SharedString> = self
            .grid(cx)
            .source
            .columns()
            .iter()
            .map(|column| column.name.clone().into())
            .collect();
        let owner = cx.entity().downgrade();
        let label = if current.is_empty() {
            "Column".to_string()
        } else {
            current.clone()
        };
        crate::surfaces::select_button(
            "filter-rule-column",
            Some(&label),
            "Column to filter on",
            crate::surfaces::Bar::Small,
            theme,
        )
        .dropdown_menu(move |menu, _, _| {
            let options: Vec<(gpui::SharedString, gpui::SharedString)> =
                names.iter().map(|name| (name.clone(), name.clone())).collect();
            let owner = owner.clone();
            crate::menus::select(menu, &options, Some(&current.clone().into()), move |name, _, cx| {
                let _ = owner.update(cx, |this, cx| {
                    this.set_filter_column(&name, cx);
                    cx.notify();
                });
            })
        })
    }

    pub(crate) fn filter_rule_bar(&self, theme: Theme, cx: &mut Context<Self>) -> Option<Div> {
        let rule = &self.filters(cx).rule;
        let (_, value) = (rule.column.clone()?, rule.value.clone()?);
        if !rule.open {
            return None;
        }
        let entry = operator(OPERATORS[rule.operator % OPERATORS.len()].op);
        let extras = rule.extra.len();
        let needs_value = entry.shape != ValueShape::None;
        let mut header = task_bar(self.rule_header(cx), theme);
        if extras > 0 {
            header = header.child(div().flex_1()).child(self.match_switch(theme, cx));
        }
        let mut bar = task_bar_frame(theme)
            .debug_selector(|| "filter-condition-first".into())
            .child(task_title("where"))
            .child(self.column_menu(theme, cx))
            .child(self.operator_menu(entry.label, theme, cx));
        if needs_value {
            bar = bar.child(div().flex_1().min_w_0().child(value));
        } else {
            bar = bar.child(div().flex_1());
        }
        let rows: Vec<Div> = (0..extras).map(|index| self.condition_row(index, theme, cx)).collect();
        Some(
            div()
                .flex()
                .flex_col()
                .child(header)
                .child(bar)
                .children(rows)
                .child(self.condition_footer(theme, cx)),
        )
    }
}

#[cfg(test)]
#[path = "filter_rule_ui_tests.rs"]
mod tests;
