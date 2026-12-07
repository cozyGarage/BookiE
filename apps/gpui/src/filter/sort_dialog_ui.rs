use bookie_app_services::read_session::TableSort;
use bookie_app_services::sort_keys::{MAX_SORT_KEYS, SortKeys};
use bookie_core::TableInfo;
use gpui_kit::component::Disableable as _;

use crate::surfaces::{ButtonKind, button, icon_button, task_bar, task_bar_frame, task_title};
use crate::*;

#[derive(Default)]
pub(crate) struct SortDialogState {
    pub open: bool,
    pub table: Option<TableInfo>,
    pub keys: Vec<TableSort>,
}

impl GridView {
    pub(crate) fn sort_dialog_actions(&self, cx: &App) -> Vec<Action> {
        vec![Action {
            id: "sort-by",
            label: "Sort this table or result by several columns…".to_string(),
            enabled: self.sort_state(cx).0,
        }]
    }

    fn sort_dialog_columns(&self, cx: &App) -> Vec<String> {
        let mut names: Vec<String> = Vec::new();
        for column in self.grid(cx).source.columns() {
            if !names.contains(&column.name) {
                names.push(column.name.clone());
            }
        }
        names
    }

    fn next_unused_sort_column(&self, keys: &[TableSort], cx: &App) -> Option<String> {
        self.sort_dialog_columns(cx)
            .into_iter()
            .find(|name| !keys.iter().any(|key| key.column == *name))
    }

    pub(crate) fn open_sort_dialog(&mut self, cx: &mut Context<Self>) {
        if !self.sort_state(cx).0 {
            self.status = "Sorting is not available for this view".into();
            cx.notify();
            return;
        }
        let mut keys = self
            .current_sort(cx)
            .map(|sort| sort.keys().to_vec())
            .unwrap_or_default();
        keys.retain(|key| {
            self.grid(cx)
                .source
                .columns()
                .iter()
                .any(|column| column.name == key.column)
        });
        if keys.is_empty()
            && let Some(column) = self.next_unused_sort_column(&keys, cx)
        {
            keys.push(TableSort {
                column,
                ascending: true,
            });
        }
        let table = self.catalog.grid_table.clone();
        self.update_filters(cx, |filters| {
            filters.sort.keys = keys;
            filters.sort.table = Some(table);
            filters.sort.open = true;
        });
        cx.notify();
    }

    pub(crate) fn add_sort_key(&mut self, cx: &mut Context<Self>) {
        let keys = self.filters(cx).sort.keys.clone();
        if keys.len() >= MAX_SORT_KEYS {
            self.status = bookie_app_services::sort_keys::SortKeysError::TooMany.to_string();
        } else if let Some(column) = self.next_unused_sort_column(&keys, cx) {
            self.update_filters(cx, |filters| {
                filters.sort.keys.push(TableSort {
                    column,
                    ascending: true,
                })
            });
        } else {
            self.status = "Every column is already a sort key".into();
        }
        cx.notify();
    }

    pub(crate) fn remove_sort_key(&mut self, index: usize, cx: &mut Context<Self>) {
        self.update_filters(cx, |filters| {
            if index < filters.sort.keys.len() {
                filters.sort.keys.remove(index);
            }
        });
        cx.notify();
    }

    pub(crate) fn move_sort_key(&mut self, index: usize, earlier: bool, cx: &mut Context<Self>) {
        self.update_filters(cx, |filters| {
            let keys = &mut filters.sort.keys;
            let other = if earlier { index.checked_sub(1) } else { Some(index + 1) };
            if let Some(other) = other.filter(|other| index < keys.len() && *other < keys.len()) {
                keys.swap(index, other);
            }
        });
        cx.notify();
    }

    pub(crate) fn set_sort_key_column(&mut self, index: usize, name: &str, cx: &mut Context<Self>) {
        let taken = self
            .filters(cx)
            .sort
            .keys
            .iter()
            .enumerate()
            .any(|(at, key)| at != index && key.column == name);
        if taken {
            self.status = format!("{name} is already a sort key");
        } else {
            self.update_filters(cx, |filters| {
                if let Some(key) = filters.sort.keys.get_mut(index) {
                    key.column = name.to_owned();
                }
            });
        }
        cx.notify();
    }

    pub(crate) fn flip_sort_key(&mut self, index: usize, cx: &mut Context<Self>) {
        self.update_filters(cx, |filters| {
            if let Some(key) = filters.sort.keys.get_mut(index) {
                key.ascending = !key.ascending;
            }
        });
        cx.notify();
    }

    pub(crate) fn apply_sort_dialog(&mut self, cx: &mut Context<Self>) {
        if self.filters(cx).sort.table.as_ref() != Some(&self.catalog.grid_table) {
            self.update_filters(cx, |filters| filters.sort.open = false);
            self.status = "The table changed; open Sort by again".into();
            cx.notify();
            return;
        }
        let keys = match SortKeys::new(self.filters(cx).sort.keys.clone()) {
            Ok(keys) => keys,
            Err(error) => {
                self.status = error.to_string();
                cx.notify();
                return;
            }
        };
        self.update_filters(cx, |filters| filters.sort.open = false);
        self.apply_sort_keys(keys, None, cx);
        cx.notify();
    }

    fn sort_key_row(&self, index: usize, key: &TableSort, last: bool, theme: Theme, cx: &mut Context<Self>) -> Div {
        use gpui_kit::component::menu::DropdownMenu as _;
        let names: Vec<gpui::SharedString> = self.sort_dialog_columns(cx).into_iter().map(Into::into).collect();
        let selected: gpui::SharedString = key.column.clone().into();
        let owner = cx.entity().downgrade();
        let column_menu = crate::surfaces::select_button(
            ("sort-key-column", index),
            Some(&key.column),
            "Column to sort by",
            crate::surfaces::Bar::Small,
            theme,
        )
        .dropdown_menu(move |menu, _, _| {
            let options: Vec<(gpui::SharedString, gpui::SharedString)> =
                names.iter().map(|name| (name.clone(), name.clone())).collect();
            let owner = owner.clone();
            crate::menus::select(menu, &options, Some(&selected), move |name, _, cx| {
                let _ = owner.update(cx, |this, cx| this.set_sort_key_column(index, &name, cx));
            })
        });
        let direction = if key.ascending { "Ascending" } else { "Descending" };
        task_bar_frame(theme)
            .debug_selector(move || format!("sort-key-{index}"))
            .child(task_title(if index == 0 { "Sort by" } else { "then by" }))
            .child(column_menu)
            .child(
                button(ButtonKind::Ghost, ("sort-key-direction", index), direction, theme)
                    .debug_selector(move || format!("sort-key-direction-{index}"))
                    .on_click(cx.listener(move |this, _, _, cx| this.flip_sort_key(index, cx))),
            )
            .child(div().flex_1())
            .child(
                icon_button(("sort-key-up", index), "chevron-up", "Move up", theme)
                    .disabled(index == 0)
                    .on_click(cx.listener(move |this, _, _, cx| this.move_sort_key(index, true, cx))),
            )
            .child(
                icon_button(("sort-key-down", index), "chevron-down", "Move down", theme)
                    .disabled(last)
                    .on_click(cx.listener(move |this, _, _, cx| this.move_sort_key(index, false, cx))),
            )
            .child(
                icon_button(("sort-key-remove", index), "x", "Remove sort key", theme)
                    .on_click(cx.listener(move |this, _, _, cx| this.remove_sort_key(index, cx))),
            )
    }

    pub(crate) fn sort_dialog_bar(&self, theme: Theme, cx: &mut Context<Self>) -> Option<Div> {
        let sort = &self.filters(cx).sort;
        if !sort.open {
            return None;
        }
        let keys = sort.keys.clone();
        let title = format!(
            "Sort by · {} of {MAX_SORT_KEYS} keys",
            bookie_gpui::counts::count_noun(keys.len() as u64, "key", "keys")
        );
        let rows: Vec<Div> = keys
            .iter()
            .enumerate()
            .map(|(index, key)| self.sort_key_row(index, key, index + 1 == keys.len(), theme, cx))
            .collect();
        let footer = task_bar_frame(theme)
            .child(
                button(ButtonKind::Ghost, "add-sort-key", "+ Add key", theme)
                    .disabled(keys.len() >= MAX_SORT_KEYS)
                    .on_click(cx.listener(|this, _, _, cx| this.add_sort_key(cx))),
            )
            .child(div().flex_1())
            .child(
                button(ButtonKind::Ghost, "cancel-sort-by", "Cancel", theme).on_click(cx.listener(|this, _, _, cx| {
                    this.update_filters(cx, |filters| filters.sort.open = false);
                    cx.notify();
                })),
            )
            .child(
                button(ButtonKind::Primary, "apply-sort-by", "Sort", theme)
                    .on_click(cx.listener(|this, _, _, cx| this.apply_sort_dialog(cx))),
            );
        Some(
            div()
                .flex()
                .flex_col()
                .child(task_bar(title, theme))
                .children(rows)
                .child(footer),
        )
    }
}
