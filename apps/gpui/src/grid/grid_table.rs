use bookie_gpui::theme::Tokens as _;
use std::{
    collections::{HashMap, HashSet},
    ops::Range,
    sync::Arc,
};

use gpui::{App, Context, IntoElement, WeakEntity, Window, div, prelude::*, px};
use gpui_kit::component::Sizable;
use gpui_kit::component::VirtualListScrollHandle;
use gpui_kit::component::scroll::{Scrollbar, ScrollbarHandle, ScrollbarMode};
use gpui_kit::component::table::{Column, DataTable, TableDelegate, TableState};
use sha2::{Digest, Sha256};

use crate::GridView;
use crate::column_projection::ColumnProjection;
use crate::grid_edit::Edits;
use crate::ui_theme::ThemeExt;
use bookie_gpui::model::{Cell, Diff};
use bookie_gpui::preview::cell_preview;
use bookie_gpui::source::{ResultSource, Source};
use bookie_gpui::theme::{Theme, size};

#[derive(Default)]
pub struct RowMap {
    base: u64,
    count: usize,
    kept: Option<Arc<Vec<u32>>>,
    compare: Option<Arc<Diff>>,
    selected: Option<(u64, u64)>,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct PinScope {
    connection: String,
    database: String,
    schema: Option<String>,
    table: String,
}

impl PinScope {
    fn width_key(&self) -> String {
        bookie_app_services::column_widths::table_scope_key(&self.database, self.schema.as_deref(), &self.table)
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
enum WidthScope {
    Table(PinScope),
    Query {
        connection: String,
        database: String,
        identity: String,
    },
}

const MAX_MANUAL_WIDTH_SCOPES: usize = 128;
const SCROLLBAR_END_SNAP_PX: f32 = 2.0;

#[derive(Clone)]
struct GridHorizontalScrollHandle(VirtualListScrollHandle);

impl ScrollbarHandle for GridHorizontalScrollHandle {
    fn viewport_bounds(&self) -> gpui::Bounds<gpui::Pixels> {
        self.0.bounds()
    }

    fn offset(&self) -> gpui::Point<gpui::Pixels> {
        self.0.offset()
    }

    fn set_offset(&self, mut offset: gpui::Point<gpui::Pixels>) {
        let max_offset = self.0.max_offset().x;
        if max_offset > px(0.0) && offset.x <= -max_offset + px(SCROLLBAR_END_SNAP_PX) {
            offset.x = -max_offset;
        }
        self.0.set_offset(offset);
    }

    fn content_size(&self) -> gpui::Size<gpui::Pixels> {
        <VirtualListScrollHandle as ScrollbarHandle>::content_size(&self.0)
    }
}

fn query_width_identity(sql: &str, columns: &[bookie_gpui::model::ColumnMeta]) -> String {
    let mut hasher = Sha256::new();
    hash_width_identity_part(&mut hasher, sql.as_bytes());
    hasher.update((columns.len() as u64).to_be_bytes());
    for column in columns {
        hash_width_identity_part(&mut hasher, column.name.as_bytes());
        hash_width_identity_part(&mut hasher, column.data_type.as_bytes());
    }
    let mut identity = String::with_capacity(70);
    identity.push_str("query:");
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for byte in hasher.finalize() {
        identity.push(HEX[(byte >> 4) as usize] as char);
        identity.push(HEX[(byte & 0x0f) as usize] as char);
    }
    identity
}

fn hash_width_identity_part(hasher: &mut Sha256, value: &[u8]) {
    hasher.update((value.len() as u64).to_be_bytes());
    hasher.update(value);
}

fn remember_width_scope(
    widths: &mut HashMap<WidthScope, HashMap<String, f32>>,
    scope: WidthScope,
    column: String,
    width: f32,
) {
    if !widths.contains_key(&scope)
        && widths.len() >= MAX_MANUAL_WIDTH_SCOPES
        && let Some(evicted) = widths.keys().next().cloned()
    {
        widths.remove(&evicted);
    }
    widths.entry(scope).or_default().insert(column, width);
}

fn unique_column_indices(columns: &[(String, f32)]) -> HashSet<usize> {
    let mut counts = HashMap::with_capacity(columns.len());
    for (name, _) in columns {
        *counts.entry(name.as_str()).or_insert(0) += 1;
    }
    columns
        .iter()
        .enumerate()
        .filter_map(|(index, (name, _))| (counts.get(name.as_str()) == Some(&1)).then_some(index))
        .collect()
}

impl PartialEq for RowMap {
    fn eq(&self, other: &Self) -> bool {
        self.base == other.base
            && self.count == other.count
            && same_arc(&self.kept, &other.kept)
            && same_arc(&self.compare, &other.compare)
            && self.selected == other.selected
    }
}

fn same_arc<T>(a: &Option<Arc<T>>, b: &Option<Arc<T>>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        _ => false,
    }
}

impl RowMap {
    fn source_row(&self, row: usize) -> Option<u64> {
        let dataset = self.base + row as u64;
        match &self.kept {
            None => Some(dataset),
            Some(kept) => kept.get(dataset as usize).map(|index| u64::from(*index)),
        }
    }
}

#[derive(Default)]
pub struct GridDelegate {
    pub(crate) display: bookie_app_services::value_display::DisplayPrefs,
    pub(crate) fk_labels: crate::grid::fk_labels::ForeignKeyLabels,
    pub(crate) synced_cell: Option<(usize, usize)>,
    owner: Option<WeakEntity<GridView>>,
    sortable: bool,
    sort: Option<bookie_app_services::sort_keys::SortKeys>,
    columns: Vec<(String, f32)>,
    projection: ColumnProjection,
    hidden_columns: HashSet<usize>,
    content_widths: Vec<f32>,
    visible_rows: Range<usize>,
    numeric: Vec<bool>,
    kinds: Vec<(String, bool)>,
    binary_modes: Vec<crate::binary_mode::BinaryMode>,
    cell_style: (Vec<bool>, bool),
    source: Option<Source>,
    map: RowMap,
    cached: Option<CachedCellLabels>,
    edits: Edits,
    editor: Option<(usize, usize, gpui::AnyView)>,
    pin_scope: Option<PinScope>,
    width_scope: Option<WidthScope>,
    pinned_columns: usize,
    pin_counts: HashMap<PinScope, usize>,
    manual_widths: HashMap<WidthScope, HashMap<String, f32>>,
}

pub(crate) type CellLabel = (String, bool, bool);
type CachedCellLabels = (usize, Vec<CellLabel>);

type GridColumns = (Vec<(String, f32)>, Vec<bool>, Vec<(String, bool)>);

struct GridInputs<'a> {
    source: &'a Source,
    columns: &'a [(String, f32)],
    numeric: &'a [bool],
    kinds: &'a [(String, bool)],
    map: &'a RowMap,
    edits: &'a Edits,
    editor: &'a Option<(usize, usize, gpui::AnyView)>,
    sortable: bool,
    sort: Option<&'a bookie_app_services::sort_keys::SortKeys>,
    binary_modes: &'a [crate::binary_mode::BinaryMode],
}

struct HeaderMenu {
    col_ix: usize,
    source_col: usize,
    column_name: String,
    owner: Option<WeakEntity<GridView>>,
    sort: Option<Option<bool>>,
    has_hidden: bool,
    binary: bool,
    copy_values: bool,
    pin_action: Option<(gpui::Entity<TableState<GridDelegate>>, PinScope, bool)>,
}

fn header_menu(menu: HeaderMenu, theme: Theme) -> impl IntoElement {
    let HeaderMenu {
        col_ix,
        source_col,
        column_name,
        owner,
        sort,
        has_hidden,
        binary,
        copy_values,
        pin_action,
    } = menu;
    use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};

    crate::surfaces::menu_button(
        format!("column-menu-{col_ix}"),
        crate::surfaces::MenuTrigger::new(format!("Actions for {column_name}"), crate::surfaces::Bar::Compact)
            .icon("ellipsis"),
        theme,
    )
    .dropdown_menu(move |menu, _, _| {
        let copy_name = column_name.clone();
        let mut menu = menu.item(
            PopupMenuItem::new("Copy column name")
                .on_click(move |_, _, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(copy_name.clone()))),
        );
        if copy_values && let Some(owner) = owner.clone() {
            menu = menu.item(PopupMenuItem::new("Copy column values").on_click(move |_, _, cx| {
                let _ = owner.update(cx, |view, cx| view.copy_column_values(source_col, cx));
            }));
        }
        if let Some(owner) = owner.clone() {
            let fit_owner = owner.clone();
            menu = menu.item(
                PopupMenuItem::new("Fit column to content").on_click(move |_, window, cx| {
                    let _ = fit_owner.update(cx, |view, cx| {
                        view.table(cx).update(cx, |table, cx| {
                            table.fit_col(col_ix, window, cx);
                        });
                    });
                }),
            );
            menu = menu.item(
                PopupMenuItem::new("Reset column widths").on_click(move |_, window, cx| {
                    let _ = owner.update(cx, |view, cx| view.reset_grid_widths(window, cx));
                }),
            );
        }
        if let Some(owner) = owner.clone() {
            let column = column_name.clone();
            let hide_owner = owner.clone();
            menu = menu.item(PopupMenuItem::new("Hide column").on_click(move |_, window, cx| {
                let _ = hide_owner.update(cx, |view, cx| view.hide_column(source_col, &column, window, cx));
            }));
            if has_hidden {
                menu = menu.item(
                    PopupMenuItem::new("Show all hidden columns").on_click(move |_, window, cx| {
                        let _ = owner.update(cx, |view, cx| view.show_all_hidden_columns(window, cx));
                    }),
                );
            }
        }
        if binary {
            for mode in [
                crate::binary_mode::BinaryMode::Hex,
                crate::binary_mode::BinaryMode::Utf8,
                crate::binary_mode::BinaryMode::Base64,
            ] {
                if let Some(owner) = owner.clone() {
                    menu = menu.item(PopupMenuItem::new(format!("Display as {}", mode.label())).on_click(
                        move |_, _, cx| {
                            let _ = owner.update(cx, |view, cx| view.set_binary_mode(source_col, mode, cx));
                        },
                    ));
                }
            }
        }
        if let Some((table, scope, pinned)) = pin_action
            .as_ref()
            .map(|(table, scope, pinned)| (table.clone(), scope.clone(), *pinned))
        {
            let label = if pinned {
                format!("Unpin from {column_name}")
            } else {
                format!("Pin through {column_name}")
            };
            menu = menu.item(PopupMenuItem::new(label).on_click(move |_, _, cx| {
                table.update(cx, |table, cx| {
                    let delegate = table.delegate_mut();
                    delegate.pinned_columns =
                        next_pinned_count(delegate.pinned_columns, col_ix, delegate.columns.len());
                    delegate.pin_counts.insert(scope.clone(), delegate.pinned_columns);
                    table.refresh(cx);
                });
            }));
        }
        let (Some(owner), Some(active_sort)) = (owner.clone(), sort) else {
            return menu;
        };
        for (label, order) in [
            ("Sort ascending", Some(true)),
            ("Sort descending", Some(false)),
            ("Clear sort", None),
        ] {
            if order.is_none() && active_sort.is_none() {
                continue;
            }
            let owner = owner.clone();
            let column = column_name.clone();
            menu = menu.item(
                PopupMenuItem::new(label)
                    .checked(order.is_some() && order == active_sort)
                    .on_click(move |_, _, cx| {
                        let _ = owner.update(cx, |view, cx| {
                            view.sort_current_column(source_col, &column, order, cx);
                        });
                    }),
            );
        }
        menu
    })
}

impl TableDelegate for GridDelegate {
    fn fit_column(
        &mut self,
        col_ix: usize,
        window: &mut Window,
        _cx: &mut Context<TableState<Self>>,
    ) -> Option<gpui::Pixels> {
        let source_col = self.projection.source_index(col_ix)?;
        let source = self.source.as_ref()?;
        let measured = measure_visible_columns(
            source,
            &self.map,
            (&self.columns, source_col..source_col + 1),
            &self.kinds,
            &self.edits,
            MeasureSample {
                rows: viewport_sample(self.visible_rows.start, self.visible_rows.len()),
                max_cells: MAX_MEASURE_CELLS,
            },
            |text| measure_text(text, window),
        );
        measured.first().copied().map(px)
    }
    fn visible_rows_changed(&mut self, visible: Range<usize>, window: &mut Window, cx: &mut Context<TableState<Self>>) {
        self.visible_rows = visible.clone();
        if let Some(owner) = self.owner.clone() {
            let indices: Vec<_> = visible.clone().filter_map(|row| self.map.source_row(row)).collect();
            let rendered_source = self.source.clone();
            window.on_next_frame(move |_, cx| {
                let _ = owner.update(cx, |view, cx| {
                    if rendered_source
                        .as_ref()
                        .is_some_and(|source| Arc::ptr_eq(source, &view.grid(cx).source))
                    {
                        view.request_stream_rows(&indices, cx);
                    }
                    view.start_fk_labels_for(indices, cx);
                });
            });
        }
        let Some(source) = &self.source else { return };
        if self.map.compare.is_some() || self.content_widths.len() != self.columns.len() {
            return;
        }
        let manual = self
            .width_scope
            .as_ref()
            .and_then(|scope| self.manual_widths.get(scope));
        let selected: Vec<_> = (0..self.projection.len())
            .filter_map(|index| self.projection.source_index(index))
            .filter(|&index| {
                self.content_widths[index] < MAX_CONTENT_WIDTH
                    && manual.is_none_or(|widths| !widths.contains_key(&self.columns[index].0))
            })
            .collect();
        let grew = measure_scroll_growth(
            source,
            &self.map,
            &self.edits,
            &selected,
            &mut self.content_widths,
            viewport_sample(visible.start, visible.len()),
            |text| measure_text(text, window),
        );
        if !grew {
            return;
        }
        for index in selected {
            self.columns[index].1 = self.content_widths[index];
        }
        let table = cx.entity();
        window.on_next_frame(move |_, cx| {
            table.update(cx, |table, cx| table.refresh(cx));
        });
    }

    fn render_empty(&mut self, _window: &mut Window, cx: &mut Context<TableState<Self>>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .justify_center()
            .pt_6()
            .text_color(gpui::rgb(Theme::current(cx).muted_foreground))
            .child(empty_message(&self.map))
    }

    fn columns_count(&self, _cx: &App) -> usize {
        self.projection.len()
    }

    fn rows_count(&self, _cx: &App) -> usize {
        self.map.count
    }

    fn cell_label(&self, row_ix: usize, col_ix: usize, _cx: &App) -> Option<gpui::SharedString> {
        self.accessible_cell_label(row_ix, col_ix).map(Into::into)
    }

    fn column(&self, col_ix: usize, _cx: &App) -> Column {
        let source_col = self.projection.source_index(col_ix).unwrap_or(col_ix);
        let (name, width) = &self.columns[source_col];
        let mut column = Column::new(name.clone(), name.clone())
            .width(px(width.max(MIN_GRID_COLUMN_WIDTH)))
            .min_width(px(MIN_GRID_COLUMN_WIDTH))
            .resizable(true);
        if self.sortable {
            column = match self.sort.as_ref().and_then(|sort| sort.ascending_for(name)) {
                Some(true) => column.ascending(),
                Some(false) => column.descending(),
                None => column.sortable(),
            };
        }
        if col_ix < self.pinned_columns {
            column.fixed_left()
        } else {
            column
        }
    }

    fn render_th(
        &mut self,
        col_ix: usize,
        _window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let theme = Theme::current(cx);
        let source_col = self.projection.source_index(col_ix).unwrap_or(col_ix);
        let name = self
            .columns
            .get(source_col)
            .map(|(name, _)| name.clone())
            .unwrap_or_default();
        let (kind, key) = self
            .kinds
            .get(source_col)
            .map(|(kind, key)| (header_kind(kind), *key))
            .unwrap_or_default();
        let binary = self
            .kinds
            .get(source_col)
            .is_some_and(|(kind, _)| crate::binary_mode::is_binary_type(kind));
        let sort_owner = self.sortable.then(|| self.owner.clone()).flatten();
        let active_sort = self.sort.as_ref().and_then(|sort| sort.ascending_for(&name));
        let sort_rank = self
            .sort
            .as_ref()
            .filter(|sort| sort.len() > 1)
            .and_then(|sort| sort.position(&name))
            .map(|position| position + 1);
        let menu = header_menu(
            HeaderMenu {
                col_ix,
                source_col,
                column_name: name.clone(),
                owner: self.owner.clone(),
                sort: self.sortable.then_some(active_sort),
                has_hidden: !self.hidden_columns.is_empty(),
                binary,
                copy_values: self.map.compare.is_none(),
                pin_action: self
                    .pin_scope
                    .clone()
                    .map(|scope| (cx.entity(), scope, col_ix < self.pinned_columns)),
            },
            theme,
        );
        div()
            .debug_selector(move || format!("column-header-{col_ix}"))
            .size_full()
            .min_w_0()
            .flex()
            .items_center()
            .overflow_hidden()
            .child(
                div()
                    .id(("column-header-sort", col_ix))
                    .flex()
                    .flex_1()
                    .items_center()
                    .gap_1()
                    .min_w_0()
                    .when_some(sort_owner, |el, owner| {
                        let column = name.clone();
                        el.cursor_pointer()
                            .role(gpui::Role::Button)
                            .aria_label(format!("Sort by {name}"))
                            .on_click(move |event, _, cx| {
                                let add_key = event.modifiers().shift;
                                let _ = owner.update(cx, |view, cx| {
                                    view.click_sort_column(source_col, &column, add_key, cx);
                                });
                            })
                    })
                    .children(active_sort.map(|ascending| {
                        div()
                            .id(("column-sort-direction", col_ix))
                            .debug_selector(move || format!("column-sort-direction-{col_ix}"))
                            .flex_none()
                            .tooltip(crate::surfaces::tip(if ascending {
                                "Sorted ascending"
                            } else {
                                "Sorted descending"
                            }))
                            .child(crate::assets::icon(
                                if ascending { "chevron-up" } else { "chevron-down" },
                                theme.foreground,
                            ))
                    }))
                    .children(sort_rank.map(|rank| {
                        div()
                            .debug_selector(move || format!("column-sort-rank-{col_ix}"))
                            .flex_none()
                            .caption()
                            .text_color(gpui::rgb(theme.muted_foreground))
                            .child(rank.to_string())
                    }))
                    .children(key.then(|| crate::assets::icon("key-round", theme.warning)))
                    .child(
                        crate::surfaces::truncated(("column-header-name", col_ix), name)
                            .flex_none()
                            .max_w_full()
                            .text_color(gpui::rgb(theme.foreground)),
                    )
                    .when(!kind.is_empty(), |el| {
                        el.child(
                            div()
                                .debug_selector(move || format!("column-header-type-{col_ix}"))
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .caption()
                                .text_color(gpui::rgb(theme.muted_foreground))
                                .child(kind),
                        )
                    }),
            )
            .child(div().flex_none().child(menu))
    }

    fn render_td(
        &mut self,
        row_ix: usize,
        col_ix: usize,
        _window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let source_col = self.projection.source_index(col_ix).unwrap_or(col_ix);
        let theme = Theme::current(cx);
        let is_numeric = self.numeric.get(source_col).copied().unwrap_or(false);
        let edited_tint = self.is_edited(row_ix, source_col).then(|| gpui::rgb(theme.edited));
        let dataset_row = self.map.base + row_ix as u64;
        let range_tint = self
            .map
            .selected
            .filter(|(first, last)| (*first..=*last).contains(&dataset_row))
            .map(|_| gpui::rgb(theme.active_row));
        match &self.editor {
            Some((row, column, view)) if *row == row_ix && *column == source_col => {
                div().w_full().flex().when(is_numeric, |el| el.justify_end()).child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .when(is_numeric, |el| el.text_right())
                        .child(view.clone()),
                )
            }
            _ => {
                let (text, right, is_null) = self.label_of(row_ix, source_col);
                let fk_label = self
                    .map
                    .source_row(row_ix)
                    .and_then(|index| self.foreign_key_label(index, source_col))
                    .map(str::to_owned);
                let link = self.cell_style.0.get(source_col).copied().unwrap_or(false);
                let wrap = self.cell_style.1;
                let checked = self
                    .map
                    .compare
                    .is_none()
                    .then(|| self.boolean_at(row_ix, source_col))
                    .flatten();
                let editable = self
                    .source
                    .as_ref()
                    .is_some_and(|source| source.editable() && source.update_column_not_denied(source_col));
                let cell = div()
                    .debug_selector(move || format!("fk-display-cell-{row_ix}-{source_col}"))
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .when(link, |cell| {
                        cell.text_color(gpui::rgb(crate::surfaces::link_colour(Theme::current(cx))))
                    });
                let cell = match fk_label {
                    Some(label) => cell
                        .flex()
                        .items_center()
                        .when(right, |cell| cell.justify_end())
                        .child(
                            div()
                                .debug_selector(move || format!("fk-display-value-{row_ix}-{source_col}"))
                                .flex_none()
                                .max_w_full()
                                .overflow_hidden()
                                .when(!wrap, |value| value.whitespace_nowrap().text_ellipsis())
                                .when(wrap, |value| value.line_clamp(bookie_gpui::theme::size::WRAP_LINES))
                                .when(is_null, |value| {
                                    value.italic().text_color(gpui::rgb(theme.muted_foreground))
                                })
                                .child(text),
                        )
                        .child(
                            div()
                                .debug_selector(move || format!("fk-display-label-{row_ix}"))
                                .min_w_0()
                                .flex_shrink(1.0)
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .text_color(gpui::rgb(theme.muted_foreground))
                                .child(format!(" · {label}")),
                        ),
                    None => cell
                        .when(!wrap, |cell| cell.whitespace_nowrap().text_ellipsis())
                        .when(wrap, |cell| cell.line_clamp(bookie_gpui::theme::size::WRAP_LINES))
                        .when(is_null, |cell| {
                            cell.italic().text_color(gpui::rgb(theme.muted_foreground))
                        })
                        .when(right, |cell| cell.text_right())
                        .child(text),
                };
                div()
                    .w_full()
                    .flex()
                    .when_some(checked, |el, on| {
                        let theme = Theme::current(cx);
                        let (name, color) = if on {
                            (
                                "square-check",
                                if editable {
                                    theme.focus_ring
                                } else {
                                    theme.muted_foreground
                                },
                            )
                        } else {
                            ("square", theme.muted_foreground)
                        };
                        el.items_center().child(crate::assets::icon(name, color))
                    })
                    .when_some(range_tint, |el, tint| el.bg(tint))
                    .when_some(edited_tint, |el, tint| {
                        el.debug_selector(|| "edited-cell".into()).bg(tint)
                    })
                    .when(checked.is_none(), |el| el.child(cell))
            }
        }
    }
}

impl GridDelegate {
    fn sync_fk_label_source(&mut self, source: &Source) {
        if !self.fk_labels.matches_source(source) {
            self.fk_labels = crate::grid::fk_labels::ForeignKeyLabels::for_source(source.clone());
        }
    }

    #[cfg(test)]
    pub(crate) fn synced_source(&self) -> Option<&Source> {
        self.source.as_ref()
    }

    pub(crate) fn new(owner: WeakEntity<GridView>) -> Self {
        Self {
            owner: Some(owner),
            ..Default::default()
        }
    }

    pub(crate) fn source_column(&self, visible: usize) -> Option<usize> {
        self.projection.source_index(visible)
    }

    pub(crate) fn clone_projection(&self) -> ColumnProjection {
        self.projection.clone()
    }

    pub(crate) fn is_column_hidden(&self, source_col: usize) -> bool {
        self.hidden_columns.contains(&source_col)
    }

    pub(crate) fn hidden_column_count(&self) -> usize {
        self.hidden_columns.len()
    }

    #[cfg(test)]
    pub(crate) fn set_hidden_columns(&mut self, column_count: usize, hidden: HashSet<usize>) {
        self.projection = ColumnProjection::new(column_count, &hidden);
        self.hidden_columns = hidden;
    }

    fn is_edited(&self, row_ix: usize, col_ix: usize) -> bool {
        self.map.compare.is_none()
            && self
                .map
                .source_row(row_ix)
                .is_some_and(|index| self.edits.contains_key(&(index, col_ix)))
    }

    fn is_changed(&self, inputs: &GridInputs) -> bool {
        let GridInputs {
            source,
            columns,
            numeric,
            kinds,
            map,
            edits,
            editor,
            sortable,
            sort,
            binary_modes,
        } = inputs;
        let (columns, numeric, kinds, binary_modes, sortable) = (*columns, *numeric, *kinds, *binary_modes, *sortable);
        let sort = *sort;
        let same_source = self.source.as_ref().is_some_and(|current| Arc::ptr_eq(current, source));
        !same_source
            || self.columns != columns
            || self.numeric != numeric
            || self.kinds != kinds
            || self.binary_modes != binary_modes
            || self.sortable != sortable
            || self.sort.as_ref() != sort
            || self.map != **map
            || self.edits != **edits
            || self.editor.as_ref().map(|(row, column, _)| (*row, *column))
                != editor.as_ref().map(|(row, column, _)| (*row, *column))
    }

    fn accessible_cell_label(&self, row_ix: usize, col_ix: usize) -> Option<String> {
        if row_ix >= self.map.count {
            return None;
        }
        let col_ix = self.projection.source_index(col_ix)?;
        if let Some(diff) = &self.map.compare {
            let row = diff.rows.get(row_ix)?;
            if col_ix == 0 {
                return Some(row.change.to_string());
            }
            let cell = row.cells.get(col_ix - 1)?;
            if matches!(cell, Cell::Null) {
                return Some("SQL NULL".into());
            }
            return Some(crate::binary_mode::preview(
                cell,
                self.binary_modes.get(col_ix).copied().unwrap_or_default(),
                self.display,
            ));
        }
        let index = self.map.source_row(row_ix)?;
        let source = self.source.as_ref()?;
        if let Some(stream) = source.streamed() {
            let (label, _, is_null) = self.stream_cell(stream, index, col_ix);
            return Some(if is_null { "SQL NULL".into() } else { label });
        }
        let owned;
        let cells = match source.row_ref(index) {
            Some(cells) => cells,
            None => {
                owned = source.row(index);
                &owned
            }
        };
        let cell = self.edits.get(&(index, col_ix)).or_else(|| cells.get(col_ix))?;
        if matches!(cell, Cell::Null) {
            return Some("SQL NULL".into());
        }
        let value = crate::binary_mode::preview(
            cell,
            self.binary_modes.get(col_ix).copied().unwrap_or_default(),
            self.display,
        );
        Some(match self.foreign_key_label(index, col_ix) {
            Some(label) => format!("{value} · {label}"),
            None => value,
        })
    }

    fn foreign_key_label(&self, index: u64, column: usize) -> Option<&str> {
        let source = self.source.as_ref()?;
        if self.fk_labels.is_empty() || !self.fk_labels.matches_source(source) || self.map.compare.is_some() {
            return None;
        }
        let cell = |column| {
            self.edits
                .get(&(index, column))
                .cloned()
                .or_else(|| source.row_ref(index).and_then(|row| row.get(column)).cloned())
                .or_else(|| source.row(index).get(column).cloned())
        };
        self.fk_labels.get(index, column, &cell(column)?, cell)
    }

    fn boolean_at(&self, row_ix: usize, col_ix: usize) -> Option<bool> {
        let index = self.map.source_row(row_ix)?;
        let cells = self.source.as_ref()?.row_ref(index)?;
        match self.edits.get(&(index, col_ix)).or_else(|| cells.get(col_ix))? {
            Cell::Bool(value) => Some(*value),
            _ => None,
        }
    }

    fn stream_cell(
        &self,
        source: &bookie_gpui::streamed_source::StreamedSource,
        row: u64,
        column: usize,
    ) -> CellLabel {
        let mut label = (String::new(), false, false);
        let available = source.visit_row_bounded(row, &mut |cells| {
            if let Some(cell) = cells.get(column) {
                label.0 = crate::binary_mode::preview(
                    cell,
                    self.binary_modes.get(column).copied().unwrap_or_default(),
                    self.display,
                );
                label.1 = crate::right_aligned(self.numeric.get(column).copied().unwrap_or(false), cell);
                label.2 = matches!(cell, Cell::Null);
            }
        });
        if !available && self.projection.source_index(0) == Some(column) {
            label.0 = source.unavailable_row_label(row).into();
        }
        label
    }

    pub(crate) fn stream_visible_indices(&self) -> Vec<u64> {
        self.visible_rows
            .clone()
            .filter_map(|row| self.map.source_row(row))
            .collect()
    }

    pub(crate) fn label_of(&mut self, row_ix: usize, col_ix: usize) -> CellLabel {
        if let Some(stream) = self.source.as_ref().and_then(|source| source.streamed())
            && let Some(index) = self.map.source_row(row_ix)
        {
            return self.stream_cell(stream, index, col_ix);
        }

        if self.map.compare.is_none()
            && let Some(index) = self.map.source_row(row_ix)
            && let Some(cells) = self.source.as_ref().and_then(|source| source.row_ref(index))
        {
            return cells.get(col_ix).map_or_else(Default::default, |cell| {
                let cell = self.edits.get(&(index, col_ix)).unwrap_or(cell);
                let right = crate::right_aligned(self.numeric.get(col_ix).copied().unwrap_or(false), cell);
                (
                    crate::binary_mode::preview(
                        cell,
                        self.binary_modes.get(col_ix).copied().unwrap_or_default(),
                        self.display,
                    ),
                    right,
                    matches!(cell, Cell::Null),
                )
            });
        }
        if self.cached.as_ref().is_none_or(|(row, _)| *row != row_ix) {
            let numeric = &self.numeric;
            let labels = match (&self.map.compare, &self.source) {
                (Some(diff), _) => compare_labels(diff, row_ix, numeric, &self.binary_modes, self.display),
                (None, Some(source)) => match self.map.source_row(row_ix) {
                    Some(index) => source_labels(source, index, numeric, &self.edits, &self.binary_modes, self.display),
                    None => Vec::new(),
                },
                (None, None) => Vec::new(),
            };
            self.cached = Some((row_ix, labels));
        }
        self.cached
            .as_ref()
            .and_then(|(_, labels)| labels.get(col_ix))
            .cloned()
            .unwrap_or_default()
    }
}

impl GridView {
    fn load_remembered_widths(
        &self,
        columns: &mut [(String, f32)],
        scope: Option<&PinScope>,
        cx: &App,
    ) -> HashMap<String, f32> {
        let mut saved_widths = HashMap::new();
        if self.grid_is_query || self.grid(cx).compare.is_some() {
            return saved_widths;
        }
        let (Some(scope), Some((id, _)), Some(store)) = (scope, self.saved_connection(), self.column_widths.as_ref())
        else {
            return saved_widths;
        };
        let unique_columns = unique_column_indices(columns);
        let names = unique_columns.iter().map(|&index| columns[index].0.as_str());
        let mut remembered = store.load_table_widths(*id, &scope.width_key(), names);
        for (name, width) in columns {
            if let Some((name, saved)) = remembered.remove_entry(name.as_str()) {
                *width = saved as f32;
                saved_widths.insert(name, *width);
            }
        }
        saved_widths
    }

    pub(crate) fn fit_visible_grid_columns(&mut self, window: &Window, cx: &mut Context<Self>) {
        let table = self.table(cx).read(cx);
        let delegate = table.delegate();
        let Some(source) = &delegate.source else {
            return;
        };
        let start = delegate.visible_rows.start;
        let (columns, _, _) = self.grid_columns(cx);
        let widths = measure_visible_columns(
            source,
            &delegate.map,
            (&columns, 0..columns.len()),
            &delegate.kinds,
            &delegate.edits,
            MeasureSample {
                rows: start..start.saturating_add(FIT_VISIBLE_ROWS),
                max_cells: FIT_VISIBLE_CELLS,
            },
            |text| measure_text(text, window),
        );
        let visible_widths = (0..delegate.projection.len())
            .filter_map(|index| delegate.projection.source_index(index))
            .filter_map(|source| widths.get(source).map(|width| px(width.max(MIN_GRID_COLUMN_WIDTH))))
            .collect::<Vec<_>>();
        self.remember_grid_widths(&visible_widths, cx);
    }

    pub(crate) fn reset_grid_widths(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(scope) = self.table(cx).read(cx).delegate().width_scope.clone() else {
            return;
        };
        if let WidthScope::Table(scope) = &scope
            && let Some((id, _)) = self.saved_connection()
            && let Some(store) = &self.column_widths
            && let Err(error) = store.forget_widths(*id, &scope.width_key())
        {
            tracing::warn!(%error, "could not reset grid column widths");
        }
        self.table(cx).update(cx, |table, _| {
            table.delegate_mut().manual_widths.remove(&scope);
        });
        self.sync_table(window, cx);
        cx.notify();
    }
    pub(crate) fn remember_grid_widths(&mut self, widths: &[gpui::Pixels], cx: &mut Context<Self>) {
        let table = self.table(cx).read(cx);
        let delegate = table.delegate();
        let Some(scope) = delegate.width_scope.clone() else {
            return;
        };
        let unique_columns = unique_column_indices(&delegate.columns);
        let previous = (0..delegate.projection.len())
            .filter_map(|index| {
                delegate
                    .projection
                    .source_index(index)
                    .map(|source| delegate.columns[source].1)
            })
            .collect::<Vec<_>>();
        let current = widths.iter().map(|width| f32::from(*width)).collect::<Vec<_>>();
        let changes = crate::column_projection::changed_widths(&delegate.projection, &previous, &current)
            .into_iter()
            .filter_map(|(index, width)| {
                let name = &delegate.columns.get(index)?.0;
                unique_columns.contains(&index).then_some((name.clone(), width))
            })
            .collect::<Vec<_>>();
        if !self.grid_is_query
            && self.grid(cx).compare.is_none()
            && let WidthScope::Table(table_scope) = &scope
            && let Some((id, _)) = self.saved_connection()
            && let Some(store) = &self.column_widths
        {
            for (name, width) in &changes {
                if let Err(error) = store.save(*id, &table_scope.width_key(), name, width.round() as i32) {
                    tracing::warn!(%error, "could not persist grid column width");
                }
            }
        }
        self.table(cx).update(cx, |table, cx| {
            let delegate = table.delegate_mut();
            for (name, width) in changes {
                remember_width_scope(&mut delegate.manual_widths, scope.clone(), name.clone(), width);
                if let Some(column) = delegate.columns.iter_mut().find(|(column, _)| *column == name) {
                    column.1 = width;
                }
            }
            table.refresh(cx);
        });
    }

    pub(crate) fn binary_mode_for_column(&self, column: usize, cx: &App) -> crate::binary_mode::BinaryMode {
        let Some(meta) = self.grid(cx).source.columns().get(column) else {
            return crate::binary_mode::BinaryMode::Hex;
        };
        if !crate::binary_mode::is_binary_type(&meta.data_type) {
            return crate::binary_mode::BinaryMode::Hex;
        }
        let occurrence = self.grid(cx).source.columns()[..column]
            .iter()
            .filter(|item| item.name == meta.name)
            .count();
        self.binary_modes
            .get(&(self.binary_scope(), meta.name.clone(), occurrence))
            .copied()
            .unwrap_or_default()
    }

    pub(crate) fn set_binary_mode(
        &mut self,
        source_column: usize,
        mode: crate::binary_mode::BinaryMode,
        cx: &mut Context<Self>,
    ) {
        let column = source_column.saturating_sub(usize::from(self.grid(cx).compare.is_some()));
        let Some(meta) = self.grid(cx).source.columns().get(column) else {
            return;
        };
        if !crate::binary_mode::is_binary_type(&meta.data_type) {
            return;
        }
        let occurrence = self.grid(cx).source.columns()[..column]
            .iter()
            .filter(|item| item.name == meta.name)
            .count();
        let scope = self.binary_scope();
        self.binary_modes.insert((scope, meta.name.clone(), occurrence), mode);
        cx.notify();
    }

    fn binary_scope(&self) -> crate::binary_mode::Scope {
        if let Some(scope) = self.pin_scope() {
            return crate::binary_mode::Scope::Table {
                connection: scope.connection,
                database: scope.database,
                schema: scope.schema,
                table: scope.table,
            };
        }
        crate::binary_mode::Scope::Query {
            connection: self.connection_identity(),
            database: self.catalog.database.clone(),
        }
    }

    fn connection_identity(&self) -> String {
        self.live
            .as_ref()
            .map_or_else(|| self.catalog.connection.clone(), |session| session.cache_identity())
    }

    fn pin_scope(&self) -> Option<PinScope> {
        let bookie_gpui::shell::Tab::Table(table) = self.tabs.current() else {
            return None;
        };
        Some(PinScope {
            connection: self.connection_identity(),
            database: self.catalog.database.clone(),
            schema: table.schema.clone(),
            table: table.name.clone(),
        })
    }

    fn width_scope(&self, delegate: &GridDelegate, cx: &App) -> Option<WidthScope> {
        if self.grid(cx).compare.is_some() {
            return None;
        }
        if !self.grid_is_query {
            return self.pin_scope().map(WidthScope::Table);
        }
        let identity = match &delegate.width_scope {
            Some(WidthScope::Query { identity, .. })
                if delegate
                    .source
                    .as_ref()
                    .is_some_and(|source| Arc::ptr_eq(source, &self.grid(cx).source)) =>
            {
                identity.clone()
            }
            _ => query_width_identity(self.grid(cx).source.executed_sql()?, self.grid(cx).source.columns()),
        };
        Some(WidthScope::Query {
            connection: self.connection_identity(),
            database: self.catalog.database.clone(),
            identity,
        })
    }

    fn row_map(&self, cx: &App) -> RowMap {
        if let Some(diff) = &self.grid(cx).compare {
            return RowMap {
                base: 0,
                count: diff.rows.len(),
                kept: None,
                compare: Some(diff.clone()),
                selected: None,
            };
        }
        RowMap {
            base: self.base(cx),
            count: self.visible_count(cx),
            kept: match &self.grid(cx).mode {
                crate::Mode::All => self.grid(cx).local_order.clone(),
                crate::Mode::Filtered { kept, .. } => self.grid(cx).local_order.clone().or_else(|| Some(kept.clone())),
            },
            compare: None,
            selected: self
                .grid(cx)
                .selection
                .filter(|selection| selection.count() > 1)
                .map(|selection| (selection.first(), selection.last())),
        }
    }

    fn grid_columns(&self, cx: &App) -> GridColumns {
        let mut columns: Vec<_> = self
            .grid(cx)
            .source
            .columns()
            .iter()
            .map(|column| (column.name.clone(), column.width))
            .collect();
        let mut numeric: Vec<_> = self
            .grid(cx)
            .source
            .columns()
            .iter()
            .map(|column| column.numeric)
            .collect();
        let mut kinds: Vec<_> = self
            .grid(cx)
            .source
            .columns()
            .iter()
            .map(|column| (column.data_type.clone(), column.primary_key))
            .collect();
        if self.grid(cx).compare.is_some() {
            columns.insert(0, ("Change".into(), COMPARE_CHANGE_WIDTH));
            numeric.insert(0, false);
            kinds.insert(0, (String::new(), false));
        }
        (columns, numeric, kinds)
    }

    fn column_projection(
        &self,
        columns: &[(String, f32)],
        delegate: &GridDelegate,
        pin_scope: &Option<PinScope>,
        cx: &App,
    ) -> (HashSet<usize>, ColumnProjection) {
        let persisted = self
            .saved_connection_id()
            .filter(|_| !self.grid_is_query && self.grid(cx).compare.is_none())
            .and_then(|id| {
                let scope = pin_scope.as_ref()?.width_key();
                self.column_widths
                    .as_ref()
                    .map(|store| store.hidden_columns(id, &scope))
            });
        let scope_changed = delegate.pin_scope.as_ref() != pin_scope.as_ref()
            || delegate
                .source
                .as_ref()
                .is_none_or(|source| !Arc::ptr_eq(source, &self.grid(cx).source));
        let hidden: HashSet<usize> = persisted
            .map(|hidden_names| {
                let names = columns.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>();
                crate::column_projection::hidden_from_names(&names, &hidden_names)
            })
            .unwrap_or_else(|| {
                if scope_changed {
                    HashSet::new()
                } else {
                    delegate.hidden_columns.clone()
                }
            });
        let projection = ColumnProjection::new(columns.len(), &hidden);
        (hidden, projection)
    }

    pub(crate) fn sort_state(&self, cx: &App) -> (bool, Option<bookie_app_services::sort_keys::SortKeys>) {
        let server_sortable = !self.grid_is_query
            && self.grid(cx).compare.is_none()
            && self
                .live
                .as_ref()
                .is_some_and(|session| bookie_gpui::live::supports_server_table_sort(&session.driver_id));
        let local_sortable = (self.grid_is_query
            || self
                .live
                .as_ref()
                .is_some_and(|session| !bookie_gpui::live::supports_server_table_sort(&session.driver_id)))
            && self.grid(cx).compare.is_none()
            && self.dataset_count(cx) <= crate::local_sort::MAX_LOCAL_SORT_ROWS
            && !self.grid(cx).source.is_partial()
            && (self.dataset_count(cx) == 0 || self.grid(cx).source.row_ref(0).is_some());
        let sortable = server_sortable || local_sortable;
        let sort = if local_sortable {
            self.grid(cx).local_sort.clone()
        } else {
            server_sortable
                .then(|| self.table_sort(self.grid_table(), cx))
                .flatten()
                .cloned()
        };
        (sortable, sort)
    }

    fn grid_binary_modes(&self, capacity: usize, cx: &App) -> Vec<crate::binary_mode::BinaryMode> {
        let mut binary_modes = Vec::with_capacity(capacity);
        if self.grid(cx).compare.is_some() {
            binary_modes.push(crate::binary_mode::BinaryMode::Hex);
        }
        binary_modes
            .extend((0..self.grid(cx).source.columns().len()).map(|column| self.binary_mode_for_column(column, cx)));
        binary_modes
    }

    pub(crate) fn sync_table(&self, window: &mut Window, cx: &mut Context<Self>) {
        let (mut columns, numeric, kinds) = self.grid_columns(cx);
        let map = self.row_map(cx);
        let pin_scope = self.pin_scope();
        let table = self.table(cx).read(cx);
        let delegate = table.delegate();
        let width_scope = self.width_scope(delegate, cx);
        let (hidden_columns, projection) = self.column_projection(&columns, delegate, &pin_scope, cx);
        let widths_match = delegate
            .source
            .as_ref()
            .is_some_and(|source| Arc::ptr_eq(source, &self.grid(cx).source))
            && delegate.map == map
            && delegate.edits == self.cell_edit(cx).edits
            && delegate.content_widths.len() == columns.len();
        let content_widths = if widths_match {
            delegate.content_widths.clone()
        } else {
            let start = table.vertical_scroll_handle.0.borrow().base_handle.top_item();
            measure_visible_columns(
                &self.grid(cx).source,
                &map,
                (&columns, 0..columns.len()),
                &kinds,
                &self.cell_edit(cx).edits,
                MeasureSample {
                    rows: viewport_sample(start, self.viewport_rows),
                    max_cells: MAX_MEASURE_CELLS,
                },
                |text| measure_text(text, window),
            )
        };
        for ((_, width), measured) in columns.iter_mut().zip(&content_widths) {
            *width = *measured;
        }
        let saved_widths = self.load_remembered_widths(&mut columns, pin_scope.as_ref(), cx);
        if let Some(widths) = width_scope.as_ref().and_then(|scope| delegate.manual_widths.get(scope)) {
            for (name, width) in &mut columns {
                if let Some(manual) = widths.get(name) {
                    *width = *manual;
                }
            }
        }
        let (sortable, sort) = self.sort_state(cx);
        let cell_style = (self.link_columns(cx), self.wrap_text);
        let binary_modes = self.grid_binary_modes(kinds.len(), cx);
        let editor = self.cell_edit(cx).active.as_ref().and_then(|editing| {
            if editing.full_value {
                return None;
            }
            let dataset = self.dataset_index_of(editing.row, cx)?.checked_sub(map.base)?;
            (dataset < map.count as u64).then(|| {
                (
                    dataset as usize,
                    editing.column,
                    gpui::AnyView::from(self.cell_edit(cx).editor.clone()),
                )
            })
        });
        self.table(cx).update(cx, |table, cx| {
            let cell = table_cell(self.grid(cx).cell_cursor)
                .map(|(row, source_col)| (row, projection.visible_index(source_col).unwrap_or(0)))
                .or((map.count > 0).then_some((0, 0)));
            if table.selected_cell() != cell {
                match cell {
                    Some((row, column)) => {
                        select_and_reveal(table, row, column, cx);
                        table.delegate_mut().synced_cell = Some((row, column));
                    }
                    None => table.clear_selection(cx),
                }
            }
            let delegate = table.delegate_mut();
            delegate.sync_source_caches(&self.grid(cx).source);
            if let Some(scope) = &width_scope {
                for (name, width) in saved_widths {
                    remember_width_scope(&mut delegate.manual_widths, scope.clone(), name, width);
                }
            }
            delegate.content_widths = content_widths;
            let pinned_columns = pin_scope
                .as_ref()
                .and_then(|scope| delegate.pin_counts.get(scope))
                .copied()
                .unwrap_or(0)
                .min(columns.len());
            if !delegate.is_changed(&GridInputs {
                source: &self.grid(cx).source,
                columns: &columns,
                numeric: &numeric,
                kinds: &kinds,
                map: &map,
                edits: &self.cell_edit(cx).edits,
                editor: &editor,
                sortable,
                sort: sort.as_ref(),
                binary_modes: &binary_modes,
            }) && delegate.projection == projection
                && delegate.pin_scope == pin_scope
                && delegate.width_scope == width_scope
                && delegate.pinned_columns == pinned_columns
                && delegate.cell_style == cell_style
            {
                return;
            }
            delegate.cached = None;
            delegate.cell_style = cell_style;
            delegate.columns = columns;
            delegate.hidden_columns = hidden_columns;
            delegate.projection = projection;
            delegate.sortable = sortable;
            delegate.sort = sort;
            delegate.numeric = numeric;
            delegate.kinds = kinds;
            delegate.binary_modes = binary_modes;
            delegate.source = Some(self.grid(cx).source.clone());
            delegate.map = map;
            delegate.edits = self.cell_edit(cx).edits.clone();
            delegate.editor = editor;
            delegate.pin_scope = pin_scope;
            delegate.width_scope = width_scope;
            delegate.pinned_columns = pinned_columns;
            table.refresh(cx);
        });
    }

    pub(crate) fn data_table(&self, cx: &App) -> impl IntoElement {
        let (vertical_scroll, horizontal_scroll, pinned_width) = {
            let table = self.table(cx).read(cx);
            let pinned_width = (0..table.delegate().pinned_columns)
                .filter_map(|column| table.col_width(column))
                .fold(px(0.0), |width, column_width| width + column_width);
            (
                table.vertical_scroll_handle.clone(),
                table.horizontal_scroll_handle.clone(),
                pinned_width,
            )
        };
        let gutter = Scrollbar::width();
        let fonts = &self.fonts.settings;
        let size = bookie_gpui::theme::size::GRID_HEADER;
        let header_height = fonts
            .grid_size
            .map_or(size, |font| size.max(font * 1.5 + bookie_gpui::theme::size::TEXT_SMALL));
        let text_size = fonts.grid_size.unwrap_or(bookie_gpui::theme::size::GRID_TEXT);
        let cell_padding = 2.0 * size::XS + size::OPTICAL;
        let line_height = (text_size + 1.0)
            .ceil()
            .max(bookie_gpui::theme::size::GRID_ROW - cell_padding);
        let row_height = if self.wrap_text {
            bookie_gpui::theme::size::WRAPPED_ROW_HEIGHT
                .max(text_size * 1.5 * bookie_gpui::theme::size::WRAP_LINES as f32)
        } else {
            line_height + cell_padding
        };
        let row_size = gpui_kit::component::Size::Size(px(row_height));
        div()
            .size_full()
            .min_w_0()
            .min_h_0()
            .flex()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .id("grid-table-viewport")
                            .debug_selector(|| "grid-table-viewport".into())
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .when(!fonts.grid_family.is_empty(), |grid| {
                                grid.font_family(fonts.grid_family.clone())
                            })
                            .text_size(px(text_size))
                            .when(!self.wrap_text, |grid| grid.line_height(px(line_height)))
                            .when_some(fonts.grid_weight, |grid, weight| {
                                grid.font_weight(gpui::FontWeight(f32::from(weight)))
                            })
                            .child(
                                DataTable::new(&self.table(cx))
                                    .scrollbar_visible(false, false)
                                    .stripe(true)
                                    .with_size(row_size)
                                    .header_row_height(px(header_height)),
                            ),
                    )
                    .child(
                        div()
                            .id("grid-horizontal-scrollbar-gutter")
                            .debug_selector(|| "grid-horizontal-scrollbar-gutter".into())
                            .h(gutter)
                            .flex_none()
                            .pl(pinned_width)
                            .child(
                                div()
                                    .size_full()
                                    .debug_selector(|| "grid-horizontal-scrollbar-track".into())
                                    .child(
                                        Scrollbar::horizontal(&GridHorizontalScrollHandle(horizontal_scroll))
                                            .id("grid-horizontal-scrollbar")
                                            .mode(ScrollbarMode::Always)
                                            .viewport_from_layout(),
                                    ),
                            ),
                    ),
            )
            .child(
                div()
                    .w(gutter)
                    .flex_none()
                    .flex()
                    .flex_col()
                    .child(div().h(px(header_height)).flex_none())
                    .child(
                        div()
                            .id("grid-vertical-scrollbar-gutter")
                            .debug_selector(|| "grid-vertical-scrollbar-gutter".into())
                            .flex_1()
                            .min_h_0()
                            .child(
                                Scrollbar::vertical(&vertical_scroll)
                                    .id("grid-vertical-scrollbar")
                                    .viewport_from_layout(),
                            ),
                    ),
            )
    }

    pub(crate) fn hide_column(&mut self, source_col: usize, name: &str, _window: &mut Window, cx: &mut Context<Self>) {
        let (columns, scope_key) = {
            let delegate = self.table(cx).read(cx).delegate();
            (
                delegate.columns.clone(),
                delegate.pin_scope.as_ref().map(PinScope::width_key),
            )
        };
        if columns.get(source_col).is_none_or(|(column, _)| column != name) {
            return;
        }
        let mut hidden = self.table(cx).read(cx).delegate().hidden_columns.clone();
        if hidden.contains(&source_col) {
            return;
        }
        let projection = ColumnProjection::new(columns.len(), &hidden);
        if projection.len() <= 1 {
            self.status = "At least one column must remain visible".into();
            return;
        }
        hidden.insert(source_col);
        let unique_name = columns.iter().filter(|(column, _)| column == name).count() == 1;
        if !self.grid_is_query
            && self.grid(cx).compare.is_none()
            && let Some((id, _)) = self.saved_connection()
            && let Some(scope_key) = &scope_key
            && let Some(store) = &self.column_widths
            && unique_name
            && let Err(error) = store.set_hidden(*id, scope_key, name, true)
        {
            tracing::warn!(%error, "could not persist the hidden GPUI grid column");
        }
        let projection = ColumnProjection::new(columns.len(), &hidden);
        self.table(cx).update(cx, |table, cx| {
            let delegate = table.delegate_mut();
            delegate.hidden_columns = hidden;
            delegate.projection = projection;
            table.refresh(cx);
        });
        let compare_offset = usize::from(self.grid(cx).compare.is_some());
        if self
            .grid(cx)
            .cell_cursor
            .is_some_and(|cursor| cursor.column + compare_offset == source_col)
        {
            let next_col = self
                .table(cx)
                .read(cx)
                .delegate()
                .projection
                .source_index(0)
                .unwrap_or(compare_offset)
                .saturating_sub(compare_offset);
            self.update_grid(cx, |grid| {
                if let Some(cursor) = &mut grid.cell_cursor {
                    cursor.column = next_col;
                }
            });
        }
        self.status = format!("Hidden column {name}");
        cx.notify();
    }

    pub(crate) fn toggle_column(&mut self, source_col: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(name) = self
            .grid(cx)
            .source
            .columns()
            .get(source_col)
            .map(|column| column.name.clone())
        else {
            return;
        };
        let (hidden, columns, scope_key) = {
            let delegate = self.table(cx).read(cx).delegate();
            (
                delegate.hidden_columns.clone(),
                delegate.columns.clone(),
                delegate.pin_scope.as_ref().map(PinScope::width_key),
            )
        };
        if !hidden.contains(&source_col) {
            self.hide_column(source_col, &name, window, cx);
            return;
        }
        if !self.grid_is_query
            && self.grid(cx).compare.is_none()
            && let Some((id, _)) = self.saved_connection()
            && let Some(scope_key) = &scope_key
            && let Some(store) = &self.column_widths
            && columns.iter().filter(|(column, _)| *column == name).count() == 1
            && let Err(error) = store.set_hidden(*id, scope_key, &name, false)
        {
            tracing::warn!(%error, "could not restore a hidden GPUI grid column preference");
        }
        let mut shown = hidden;
        shown.remove(&source_col);
        let projection = ColumnProjection::new(columns.len(), &shown);
        self.table(cx).update(cx, |table, cx| {
            let delegate = table.delegate_mut();
            delegate.hidden_columns = shown;
            delegate.projection = projection;
            table.refresh(cx);
        });
        self.status = format!("Showing column {name}");
        cx.notify();
    }

    pub(crate) fn show_all_hidden_columns(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let (hidden, columns, scope_key) = {
            let table = self.table(cx).read(cx);
            let delegate = table.delegate();
            (
                delegate.hidden_columns.clone(),
                delegate.columns.clone(),
                delegate.pin_scope.as_ref().map(PinScope::width_key),
            )
        };
        if hidden.is_empty() {
            return;
        }
        if !self.grid_is_query
            && self.grid(cx).compare.is_none()
            && let Some((id, _)) = self.saved_connection()
            && let Some(scope_key) = &scope_key
            && let Some(store) = &self.column_widths
        {
            for source_col in &hidden {
                let Some((name, _)) = columns.get(*source_col) else {
                    continue;
                };
                if columns.iter().filter(|(column, _)| column == name).count() != 1 {
                    continue;
                }
                if let Err(error) = store.set_hidden(*id, scope_key, name, false) {
                    tracing::warn!(%error, column = %name, "could not restore a hidden GPUI grid column preference");
                }
            }
        }
        let projection = ColumnProjection::new(columns.len(), &HashSet::new());
        self.table(cx).update(cx, |table, cx| {
            let delegate = table.delegate_mut();
            delegate.hidden_columns.clear();
            delegate.projection = projection;
            table.refresh(cx);
        });
        cx.notify();
    }
}

impl GridDelegate {
    fn sync_source_caches(&mut self, source: &Source) {
        if self.map.compare.is_none() && !source.rows_are_stable() {
            self.cached = None;
        }
        self.sync_fk_label_source(source);
    }
}

const COMPARE_CHANGE_WIDTH: f32 = 70.0;
const MIN_GRID_COLUMN_WIDTH: f32 = 72.0;

fn next_pinned_count(current: usize, clicked: usize, column_count: usize) -> usize {
    if clicked < current {
        clicked
    } else {
        clicked.saturating_add(1).min(column_count)
    }
}

#[cfg(test)]
mod pin_tests {
    use super::next_pinned_count;

    #[test]
    fn pin_actions_keep_a_contiguous_leading_prefix() {
        assert_eq!(next_pinned_count(0, 2, 60), 3);
        assert_eq!(next_pinned_count(3, 1, 60), 1);
        assert_eq!(next_pinned_count(3, 0, 60), 0);
        assert_eq!(next_pinned_count(3, 99, 60), 60);
    }
}

fn header_kind(data_type: &str) -> String {
    if data_type.eq_ignore_ascii_case("NULL") {
        "unknown".into()
    } else {
        data_type.to_lowercase()
    }
}

const MIN_CONTENT_WIDTH: f32 = 56.0;
const MAX_CONTENT_WIDTH: f32 = 360.0;
const MAX_MEASURE_CELLS: usize = 2048;
const FIT_VISIBLE_ROWS: usize = 128;
const FIT_VISIBLE_CELLS: usize = 8_192;

fn viewport_sample(start: usize, rows: usize) -> Range<usize> {
    start..start.saturating_add(rows.max(1).saturating_add(4).min(64))
}

fn measure_scroll_growth(
    source: &Source,
    map: &RowMap,
    edits: &Edits,
    selected: &[usize],
    widths: &mut [f32],
    sample: Range<usize>,
    mut measure: impl FnMut(&str) -> f32,
) -> bool {
    if selected.is_empty() {
        return false;
    }
    let rows = (MAX_MEASURE_CELLS / selected.len()).max(1);
    let end = sample.end.min(map.count).min(sample.start.saturating_add(rows));
    let mut grew = false;
    for row in sample.start..end {
        let Some(index) = map.source_row(row) else { continue };
        let Some(cells) = source.row_ref(index) else { continue };
        for &column in selected {
            if widths[column] >= MAX_CONTENT_WIDTH {
                continue;
            }
            let Some(cell) = cells.get(column) else { continue };
            let preview = cell_preview(edits.get(&(index, column)).unwrap_or(cell));
            let measured = measure(&preview).min(MAX_CONTENT_WIDTH);
            if measured > widths[column] {
                widths[column] = measured;
                grew = true;
            }
        }
    }
    grew
}

struct MeasureSample {
    rows: Range<usize>,
    max_cells: usize,
}

fn measure_visible_columns(
    source: &Source,
    map: &RowMap,
    (columns, selected): (&[(String, f32)], Range<usize>),
    kinds: &[(String, bool)],
    edits: &Edits,
    MeasureSample {
        rows: sample,
        max_cells,
    }: MeasureSample,
    mut measure: impl FnMut(&str) -> f32,
) -> Vec<f32> {
    let Some(columns) = columns.get(selected.clone()) else {
        return Vec::new();
    };
    let mut widths: Vec<f32> = columns
        .iter()
        .enumerate()
        .map(|(index, (name, _))| measure_header_width(name, kinds.get(selected.start + index), &mut measure))
        .collect();
    if columns.is_empty() || map.compare.is_some() {
        return widths;
    }
    let cell_limit_rows = (max_cells / columns.len()).max(1);
    let end = sample
        .end
        .min(sample.start.saturating_add(cell_limit_rows))
        .min(map.count);
    let mut borrowed_row = false;
    for row in sample.start.min(end)..end {
        let Some(source_row) = map.source_row(row) else {
            continue;
        };
        let Some(cells) = source.row_ref(source_row) else {
            continue;
        };
        borrowed_row = true;
        for (column, cell) in cells.iter().skip(selected.start).take(widths.len()).enumerate() {
            let preview = cell_preview(edits.get(&(source_row, selected.start + column)).unwrap_or(cell));
            widths[column] = widths[column].max(measure(&preview).min(MAX_CONTENT_WIDTH));
        }
    }
    if !borrowed_row {
        for (width, (_, fallback)) in widths.iter_mut().zip(columns) {
            *width = (*width).max((*fallback).min(MAX_CONTENT_WIDTH));
        }
    }
    widths
}

fn measure_header_width(name: &str, kind: Option<&(String, bool)>, measure: &mut impl FnMut(&str) -> f32) -> f32 {
    let mut width = measure(name) + size::COMPACT_CONTROL;
    if let Some((data_type, primary_key)) = kind {
        let kind = header_kind(data_type);
        if !kind.is_empty() {
            width += measure(&kind) - size::MD + size::XS;
        }
        if *primary_key {
            width += size::ICON + size::XS;
        }
    }
    width.clamp(MIN_CONTENT_WIDTH, MAX_CONTENT_WIDTH)
}

fn measure_text(text: &str, window: &Window) -> f32 {
    if text.is_empty() {
        return 0.0;
    }
    let style = window.text_style();
    let normalized;
    let text = if text.contains(['\n', '\r', '\t']) {
        normalized = text.replace(['\n', '\r', '\t'], " ");
        normalized.as_str()
    } else {
        text
    };
    let run = gpui::TextRun {
        len: text.len(),
        font: style.font(),
        color: style.color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    f32::from(
        window
            .text_system()
            .shape_line(text.into(), style.font_size.to_pixels(window.rem_size()), &[run], None)
            .width,
    ) + size::MD
}

fn labels(
    cells: &[Cell],
    numeric: &[bool],
    binary_modes: &[crate::binary_mode::BinaryMode],
    display: bookie_app_services::value_display::DisplayPrefs,
) -> Vec<CellLabel> {
    cells
        .iter()
        .enumerate()
        .map(|(column, cell)| {
            let right = crate::right_aligned(numeric.get(column).copied().unwrap_or(false), cell);
            (
                crate::binary_mode::preview(cell, binary_modes.get(column).copied().unwrap_or_default(), display),
                right,
                matches!(cell, Cell::Null),
            )
        })
        .collect()
}

fn source_labels(
    source: &Source,
    index: u64,
    numeric: &[bool],
    edits: &Edits,
    binary_modes: &[crate::binary_mode::BinaryMode],
    display: bookie_app_services::value_display::DisplayPrefs,
) -> Vec<CellLabel> {
    match source.row_ref(index) {
        Some(cells) => labels_with_edits(cells, numeric, index, edits, binary_modes, display),
        None => labels_with_edits(&source.row(index), numeric, index, edits, binary_modes, display),
    }
}

fn labels_with_edits(
    cells: &[Cell],
    numeric: &[bool],
    row: u64,
    edits: &Edits,
    binary_modes: &[crate::binary_mode::BinaryMode],
    display: bookie_app_services::value_display::DisplayPrefs,
) -> Vec<CellLabel> {
    cells
        .iter()
        .enumerate()
        .map(|(column, cell)| {
            let cell = edits.get(&(row, column)).unwrap_or(cell);
            let right = crate::right_aligned(numeric.get(column).copied().unwrap_or(false), cell);
            (
                crate::binary_mode::preview(cell, binary_modes.get(column).copied().unwrap_or_default(), display),
                right,
                matches!(cell, Cell::Null),
            )
        })
        .collect()
}

fn compare_labels(
    diff: &Diff,
    row: usize,
    numeric: &[bool],
    binary_modes: &[crate::binary_mode::BinaryMode],
    display: bookie_app_services::value_display::DisplayPrefs,
) -> Vec<CellLabel> {
    let Some(row) = diff.rows.get(row) else {
        return Vec::new();
    };
    std::iter::once((row.change.to_string(), false, false))
        .chain(labels(
            &row.cells,
            numeric.get(1..).unwrap_or(&[]),
            binary_modes.get(1..).unwrap_or(&[]),
            display,
        ))
        .collect()
}

fn empty_message(map: &RowMap) -> &'static str {
    if map.kept.is_some() {
        "No rows match the filter"
    } else {
        "No rows"
    }
}

fn select_and_reveal(
    table: &mut TableState<GridDelegate>,
    row: usize,
    column: usize,
    cx: &mut Context<TableState<GridDelegate>>,
) {
    table.set_selected_cell(row, column, cx);
    table
        .vertical_scroll_handle
        .scroll_to_item(row, gpui::ScrollStrategy::Center);
    table.scroll_to_col(column, cx);
}

pub fn table_cell(cursor: Option<bookie_results::grid_cursor::Cursor>) -> Option<(usize, usize)> {
    cursor.map(|cursor| (cursor.row, cursor.column))
}

#[cfg(test)]
pub fn cursor_at(cell: Option<(usize, usize)>) -> Option<bookie_results::grid_cursor::Cursor> {
    cell.map(|(row, column)| bookie_results::grid_cursor::Cursor { row, column })
}

#[cfg(test)]
mod header_kind_tests {
    use super::{header_kind, measure_header_width};

    #[test]
    fn a_header_type_reads_in_capitals_like_a_label() {
        assert_eq!(header_kind("INTEGER"), "integer");
        assert_eq!(header_kind("NUMERIC(10,2)"), "numeric(10,2)");
        assert_eq!(header_kind(""), "");
    }

    #[test]
    fn an_unknown_sqlite_expression_type_is_not_shown_as_null() {
        assert_eq!(header_kind("NULL"), "unknown");
    }

    #[test]
    fn fitted_width_accounts_for_inline_type_and_primary_key_icon() {
        let kind = ("numeric(38,18)".to_owned(), true);
        let width = measure_header_width("id", Some(&kind), &mut |text| text.len() as f32 * 8.0 + 12.0);

        assert_eq!(width, ("id".len() + "NUMERIC(38,18)".len()) as f32 * 8.0 + 58.0);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use bookie_gpui::model::Cell;
    use bookie_gpui::source::{ResultSource, Synthetic};
    use bookie_results::grid_cursor::Cursor;

    #[test]
    fn query_width_identity_is_bounded_and_depends_on_executed_sql_and_result_shape() {
        let column = |name: &str, data_type: &str| bookie_gpui::model::ColumnMeta {
            name: name.into(),
            data_type: data_type.into(),
            width: 100.0,
            numeric: false,
            primary_key: false,
        };
        let columns = [column("id", "integer")];
        let original = query_width_identity("select id from a", &columns);
        assert!(original.len() <= 70);
        assert_eq!(original, query_width_identity("select id from a", &columns));
        assert_ne!(original, query_width_identity("select id from b", &columns));
        assert_ne!(
            original,
            query_width_identity("select id from a", &[column("id", "text")])
        );
        assert_ne!(
            original,
            query_width_identity("select id from a", &[column("name", "integer")])
        );
        assert!(query_width_identity(&"x".repeat(1_000_000), &columns).len() <= 70);
    }

    #[test]
    fn query_width_scope_never_aliases_a_table_scope() {
        let table = WidthScope::Table(PinScope {
            connection: "connection".into(),
            database: "database".into(),
            schema: None,
            table: "query:abc".into(),
        });
        let query = WidthScope::Query {
            connection: "connection".into(),
            database: "database".into(),
            identity: "abc".into(),
        };
        assert_ne!(table, query);
    }

    #[test]
    fn remembered_width_scopes_are_bounded() {
        let mut widths = HashMap::new();
        for index in 0..MAX_MANUAL_WIDTH_SCOPES + 4 {
            let scope = WidthScope::Query {
                connection: "connection".into(),
                database: "database".into(),
                identity: index.to_string(),
            };
            remember_width_scope(&mut widths, scope, "id".into(), 100.0);
        }
        assert_eq!(widths.len(), MAX_MANUAL_WIDTH_SCOPES);
    }

    #[test]
    fn width_keys_distinguish_database_schema_and_delimiters() {
        let scope = |database: &str, schema: Option<&str>, table: &str| PinScope {
            connection: "connection".into(),
            database: database.into(),
            schema: schema.map(str::to_owned),
            table: table.into(),
        };
        assert_ne!(
            scope("a.b", Some("c"), "d").width_key(),
            scope("a", Some("b.c"), "d").width_key()
        );
        assert_ne!(scope("a", None, "d").width_key(), scope("a", Some(""), "d").width_key());
    }

    #[test]
    fn hidden_preferences_do_not_cross_same_named_tables_in_different_schemas() {
        let scope = |schema: &str| PinScope {
            connection: "connection".into(),
            database: "sales".into(),
            schema: Some(schema.into()),
            table: "users".into(),
        };
        let public_users = scope("public");
        let audit_users = scope("audit");
        let public_key = public_users.width_key();
        let audit_key = audit_users.width_key();
        let hidden_by_scope = HashMap::from([(public_key, HashSet::from(["email"]))]);

        assert!(
            hidden_by_scope
                .get(&audit_key)
                .is_none_or(|hidden| !hidden.contains("email"))
        );
    }

    #[test]
    fn saved_widths_skip_ambiguous_duplicate_names() {
        let columns = vec![("id".into(), 80.0), ("id".into(), 100.0), ("name".into(), 120.0)];
        assert_eq!(unique_column_indices(&columns), HashSet::from([2]));
    }

    #[gpui::test]
    fn header_sort_indicator_matches_the_applied_sort(cx: &mut gpui::TestAppContext) {
        use gpui_kit::component::table::ColumnSort;

        let (_, cx) = crate::ui_tests::open(cx);
        cx.update(|_, cx| {
            let mut delegate = GridDelegate {
                sortable: true,
                columns: vec![("name".into(), 100.0), ("id".into(), 100.0)],
                sort: Some(bookie_app_services::sort_keys::SortKeys::single("name", false)),
                ..Default::default()
            };
            assert_eq!(delegate.column(0, cx).sort, Some(ColumnSort::Descending));
            assert_eq!(delegate.column(1, cx).sort, Some(ColumnSort::Default));
            delegate.sort = None;
            assert_eq!(delegate.column(0, cx).sort, Some(ColumnSort::Default));
        });
    }

    #[test]
    fn an_empty_grid_says_whether_a_filter_or_the_table_is_empty() {
        assert_eq!(empty_message(&RowMap::default()), "No rows");
        let filtered = RowMap {
            kept: Some(Arc::new(Vec::new())),
            ..RowMap::default()
        };
        assert_eq!(empty_message(&filtered), "No rows match the filter");
    }

    #[test]
    fn a_cell_reads_the_source_row_it_maps_to_and_keeps_that_row_cached() {
        let source: Source = Arc::new(Synthetic::new(10));
        let mut delegate = GridDelegate {
            source: Some(source),
            map: RowMap {
                base: 0,
                count: 2,
                kept: Some(Arc::new(vec![3, 7])),
                compare: None,
                selected: None,
            },
            ..Default::default()
        };
        let expected = cell_preview(&Synthetic::new(10).row(7)[1]);
        assert_eq!(delegate.label_of(1, 1).0, expected);
        assert_eq!(delegate.cached.as_ref().map(|(row, _)| *row), Some(1));
        assert_eq!(delegate.label_of(1, 1).0, expected);
        assert_eq!(delegate.label_of(9, 0).0, "");
    }

    struct BorrowedRowSource {
        cells: Vec<Cell>,
        rows: u64,
        row_copies: AtomicUsize,
    }

    #[test]
    fn accessible_cell_labels_follow_visible_columns_and_pending_edits() {
        let source = Arc::new(BorrowedRowSource {
            cells: vec![Cell::Text("hidden".into()), Cell::Text("original".into())],
            rows: 4,
            row_copies: AtomicUsize::new(0),
        });
        let mut delegate = GridDelegate {
            projection: ColumnProjection::new(2, &HashSet::from([0])),
            source: Some(source.clone()),
            map: RowMap {
                count: 1,
                kept: Some(Arc::new(vec![3])),
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(delegate.accessible_cell_label(0, 0).as_deref(), Some("original"));
        delegate.edits.insert((3, 1), Cell::Text("pending".into()));
        assert_eq!(delegate.accessible_cell_label(0, 0).as_deref(), Some("pending"));
        assert_eq!(delegate.accessible_cell_label(1, 0), None);
        assert_eq!(delegate.accessible_cell_label(0, 1), None);
        assert_eq!(source.row_copies.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn accessible_grid_labels_distinguish_sql_null_from_literal_null() {
        let source: Source = Arc::new(BorrowedRowSource {
            cells: vec![Cell::Null, Cell::Text("NULL".into())],
            rows: 1,
            row_copies: AtomicUsize::new(0),
        });
        let mut delegate = GridDelegate {
            projection: ColumnProjection::new(2, &HashSet::new()),
            source: Some(source),
            map: RowMap {
                count: 1,
                ..Default::default()
            },
            ..Default::default()
        };

        assert_eq!(delegate.accessible_cell_label(0, 0).as_deref(), Some("SQL NULL"));
        assert_eq!(delegate.accessible_cell_label(0, 1).as_deref(), Some("NULL"));
        assert_eq!(delegate.label_of(0, 0), ("NULL".into(), false, true));
        assert_eq!(delegate.label_of(0, 1), ("NULL".into(), false, false));
    }

    #[test]
    fn accessible_foreign_key_label_tracks_composite_key_edits() {
        let source: Source = Arc::new(BorrowedRowSource {
            cells: vec![Cell::Int(12), Cell::Int(7)],
            rows: 1,
            row_copies: AtomicUsize::new(0),
        });
        let mut labels = crate::grid::fk_labels::ForeignKeyLabels::for_source(source.clone());
        labels.insert(0, 1, &[0, 1], &[Cell::Int(12), Cell::Int(7)], "Ada".into());
        let mut delegate = GridDelegate {
            projection: ColumnProjection::new(2, &HashSet::new()),
            source: Some(source),
            fk_labels: labels,
            map: RowMap {
                count: 1,
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(delegate.accessible_cell_label(0, 1).as_deref(), Some("7 · Ada"));
        delegate.edits.insert((0, 0), Cell::Int(13));
        assert_eq!(delegate.accessible_cell_label(0, 1).as_deref(), Some("7"));
    }

    impl ResultSource for BorrowedRowSource {
        fn columns(&self) -> &[bookie_gpui::model::ColumnMeta] {
            &[]
        }

        fn total(&self) -> u64 {
            self.rows
        }

        fn row(&self, _index: u64) -> Vec<Cell> {
            self.row_copies.fetch_add(1, Ordering::Relaxed);
            self.cells.clone()
        }

        fn row_ref(&self, index: u64) -> Option<&[Cell]> {
            (index < self.rows).then_some(&self.cells)
        }

        fn find(
            &self,
            _query: &str,
            _cap: usize,
            _cancel: &tokio_util::sync::CancellationToken,
        ) -> Result<bookie_gpui::model::FindResult, &'static str> {
            Err("not available")
        }

        fn filter(
            &self,
            _predicate: &bookie_gpui::model::Predicate,
            _cancel: &tokio_util::sync::CancellationToken,
        ) -> Result<Vec<u32>, &'static str> {
            Err("not available")
        }

        fn compare(
            &self,
            _keyed: bool,
            _cancel: &tokio_util::sync::CancellationToken,
        ) -> Result<bookie_gpui::model::Diff, &'static str> {
            Err("not available")
        }
    }

    #[test]
    fn live_grid_previews_borrow_large_cells_instead_of_cloning_the_row() {
        let source = Arc::new(BorrowedRowSource {
            cells: vec![Cell::Text("x".repeat(1024 * 1024))],
            rows: 1,
            row_copies: AtomicUsize::new(0),
        });
        let source_dyn: Source = source.clone();
        let mut delegate = GridDelegate {
            columns: vec![("value".into(), 100.0)],
            numeric: vec![false],
            source: Some(source_dyn),
            map: RowMap {
                count: 1,
                ..Default::default()
            },
            ..Default::default()
        };

        let preview = delegate.label_of(0, 0).0;

        assert!(preview.starts_with(&"x".repeat(512)));
        assert!(preview.len() < 600);
        assert_eq!(source.row_copies.load(Ordering::Relaxed), 0);
        assert!(matches!(&source.cells[0], Cell::Text(value) if value.len() == 1024 * 1024));
    }

    #[test]
    fn visible_values_size_columns_without_cloning_rows_or_using_type_guesses() {
        let source = Arc::new(BorrowedRowSource {
            cells: vec![Cell::Int(7), Cell::Text("2026-11-20T16:44:22.133000+01:00".into())],
            rows: 1,
            row_copies: AtomicUsize::new(0),
        });
        let source_dyn: Source = source.clone();
        let columns = vec![("id".into(), 120.0), ("created_at".into(), 272.0)];
        let widths = measure_visible_columns(
            &source_dyn,
            &RowMap {
                count: 1,
                ..Default::default()
            },
            (&columns, 0..columns.len()),
            &[],
            &Edits::default(),
            MeasureSample {
                rows: viewport_sample(0, 20),
                max_cells: MAX_MEASURE_CELLS,
            },
            |text| text.chars().count() as f32 * 8.5 + 12.0,
        );

        assert_eq!(widths[0], MIN_CONTENT_WIDTH);
        assert!(widths[1] > columns[1].1);
        assert_eq!(source.row_copies.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn scroll_width_growth_measures_only_selected_unsaturated_columns() {
        let source: Source = Arc::new(BorrowedRowSource {
            cells: (0..5).map(Cell::Int).collect(),
            rows: 2,
            row_copies: AtomicUsize::new(0),
        });
        let map = RowMap {
            count: 2,
            ..Default::default()
        };
        let mut widths = [56.0, 75.0, 100.0, MAX_CONTENT_WIDTH, 56.0];
        let mut measured = Vec::new();
        assert!(measure_scroll_growth(
            &source,
            &map,
            &Edits::default(),
            &[1, 3, 4],
            &mut widths,
            0..2,
            |text| {
                measured.push(text.to_owned());
                MAX_CONTENT_WIDTH
            }
        ));
        assert_eq!(measured, ["1", "4"]);
        assert_eq!(
            widths,
            [56.0, MAX_CONTENT_WIDTH, 100.0, MAX_CONTENT_WIDTH, MAX_CONTENT_WIDTH]
        );
    }

    #[test]
    fn fitting_one_column_uses_the_sample_budget_for_that_column_only() {
        let source: Source = Arc::new(BorrowedRowSource {
            cells: vec![Cell::Int(7); 512],
            rows: 64,
            row_copies: AtomicUsize::new(0),
        });
        let columns = vec![("name".into(), 100.0); 512];
        let map = RowMap {
            count: 64,
            ..Default::default()
        };
        let mut edits = Edits::default();
        edits.insert((63, 511), Cell::Text("wide pending value".into()));

        let measure = |selected| {
            let mut calls = 0;
            let widths = measure_visible_columns(
                &source,
                &map,
                (&columns, selected),
                &[],
                &edits,
                MeasureSample {
                    rows: 0..64,
                    max_cells: MAX_MEASURE_CELLS,
                },
                |text| {
                    calls += 1;
                    text.len() as f32 * 10.0
                },
            );
            (widths, calls)
        };
        let (all, old_fit_calls) = measure(0..512);
        let (one, fit_calls) = measure(511..512);
        assert_eq!(old_fit_calls, 2_560);
        assert_eq!(fit_calls, 65);
        assert_eq!(one, vec![180.0]);
        assert!(one[0] > all[511]);
    }

    #[test]
    fn borrowed_wide_rows_format_only_requested_cells_and_keep_pending_edits() {
        let source = Arc::new(BorrowedRowSource {
            cells: vec![Cell::Int(7); 512],
            rows: 1,
            row_copies: AtomicUsize::new(0),
        });
        let source_dyn: Source = source.clone();
        let mut delegate = GridDelegate {
            source: Some(source_dyn),
            numeric: vec![true; 512],
            map: RowMap {
                count: 1,
                ..Default::default()
            },
            ..Default::default()
        };
        delegate.edits.insert((0, 511), Cell::Int(9));
        assert_eq!(delegate.label_of(0, 0), ("7".into(), true, false));
        assert_eq!(delegate.label_of(0, 511), ("9".into(), true, false));
        assert_eq!(delegate.label_of(0, 512), (String::new(), false, false));
        assert!(delegate.cached.is_none());
        assert_eq!(source.row_copies.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn a_changed_range_selection_makes_the_row_map_unequal() {
        let plain = RowMap::default();
        let ranged = RowMap {
            selected: Some((2, 4)),
            ..RowMap::default()
        };
        assert!(plain != ranged);
        assert!(
            ranged
                == RowMap {
                    selected: Some((2, 4)),
                    ..RowMap::default()
                }
        );
    }

    #[test]
    fn a_map_covers_only_its_own_page() {
        let plain = RowMap {
            base: 5_000,
            count: 2,
            kept: None,
            compare: None,
            selected: None,
        };
        assert_eq!(plain.source_row(1), Some(5_001));
        let filtered = RowMap {
            base: 0,
            count: 2,
            kept: Some(Arc::new(vec![9, 4])),
            compare: None,
            selected: None,
        };
        assert_eq!(filtered.source_row(1), Some(4));
        assert_eq!(filtered.source_row(2), None);
    }

    #[test]
    fn a_cursor_survives_the_trip_through_the_table_cell() {
        let cursor = Some(Cursor { row: 3, column: 2 });
        assert_eq!(cursor_at(table_cell(cursor)), cursor);
        assert_eq!(cursor_at(table_cell(None)), None);
    }

    #[test]
    fn a_table_cell_survives_the_trip_through_the_cursor() {
        assert_eq!(table_cell(cursor_at(Some((0, 5)))), Some((0, 5)));
        assert_eq!(table_cell(cursor_at(None)), None);
    }

    #[test]
    fn a_compare_row_shows_its_change_then_its_cells() {
        use bookie_gpui::model::{Diff, DiffRow, DiffSummary};
        let diff = Diff {
            summary: DiffSummary {
                keyed: false,
                equal: 0,
                added: 0,
                removed: 0,
                changed: 1,
                unknown: 0,
            },
            rows: vec![DiffRow {
                change: "changed",
                cells: vec![Cell::Text("a".into()), Cell::Int(7), Cell::Bytes(vec![0, 255, 65])],
            }],
            capped: false,
        };
        let mut delegate = GridDelegate {
            projection: ColumnProjection::new(4, &HashSet::new()),
            map: RowMap {
                base: 0,
                count: 1,
                kept: None,
                compare: Some(Arc::new(diff)),
                selected: None,
            },
            binary_modes: vec![
                crate::binary_mode::BinaryMode::Hex,
                crate::binary_mode::BinaryMode::Hex,
                crate::binary_mode::BinaryMode::Hex,
                crate::binary_mode::BinaryMode::Base64,
            ],
            ..Default::default()
        };
        assert_eq!(delegate.label_of(0, 0).0, "changed");
        assert_eq!(delegate.label_of(0, 2).0, "7");
        assert_eq!(delegate.label_of(0, 3).0, "AP9B");
        assert_eq!(delegate.accessible_cell_label(0, 0).as_deref(), Some("changed"));
        assert_eq!(delegate.accessible_cell_label(0, 3).as_deref(), Some("AP9B"));
    }

    #[test]
    fn numbers_and_nulls_in_numeric_columns_are_right_aligned() {
        let flags: Vec<bool> = labels(
            &[Cell::Int(7), Cell::Null, Cell::Text("x".into())],
            &[true, true, false],
            &[],
            Default::default(),
        )
        .into_iter()
        .map(|(_, right, _)| right)
        .collect();
        assert_eq!(flags, vec![true, true, false]);
    }
}
