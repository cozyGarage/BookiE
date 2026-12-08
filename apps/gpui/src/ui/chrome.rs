use bookie_core::Environment;
use bookie_gpui::font_settings;
use bookie_gpui::keymap::Command;
use bookie_gpui::shell::{SidebarFilter, Tab, TreeRow, tree_rows_grouped_hiding, tree_rows_in};
use bookie_gpui::theme::Tokens as _;
const FONT_SAVE_DELAY: std::time::Duration = std::time::Duration::from_millis(250);
pub(crate) const SQL: [&str; 3] = [
    "SELECT value, label, state, typed",
    "FROM synthetic_rows",
    "ORDER BY value;",
];
use gpui::{
    Context, Decorations, Div, MouseDownEvent, ScrollStrategy, Stateful, Window, WindowControls, div, prelude::*, px,
    rgb, uniform_list,
};
use gpui_kit::TestSupportExt as _;
use gpui_kit::component::scroll::ScrollableElement;

use crate::GridView;
use crate::assets::icon;
use crate::surfaces::{Bar, Button, badge, compact_icon_button, icon_button, tip, toggle_icon_button};
use crate::ui_theme::ThemeExt;
use bookie_gpui::theme::{Theme, size};

pub(crate) const TOOLBAR_HEIGHT: f32 = 36.0;
pub(crate) const TAB_HEIGHT: f32 = 28.0;
pub(crate) const STATUS_HEIGHT: f32 = 24.0;

fn expand_sidebar_button(tooltip: String, theme: Theme, cx: &mut Context<GridView>) -> Button {
    icon_button("sidebar-open-top-left", "chevrons-right", tooltip, theme).on_click(cx.listener(|this, _, _, cx| {
        this.toggle_sidebar(cx);
        cx.notify();
    }))
}

fn sidebar_toggle(
    id: &'static str,
    name: &'static str,
    tooltip: &'static str,
    on: bool,
    theme: Theme,
    cx: &mut Context<GridView>,
    on_click: impl Fn(&mut GridView, &mut Context<GridView>) + 'static,
) -> Button {
    toggle_icon_button(id, name, tooltip, on, Bar::Compact, theme).on_click(cx.listener(move |this, _, _, cx| {
        on_click(this, cx);
        cx.notify();
    }))
}

#[derive(Debug, Default, Eq, PartialEq)]
struct ToolbarWindowControls {
    minimize: bool,
    maximize: bool,
    close: bool,
}

fn toolbar_window_controls(decorations: Decorations, supported: WindowControls) -> ToolbarWindowControls {
    if decorations == Decorations::Server {
        return ToolbarWindowControls::default();
    }

    ToolbarWindowControls {
        minimize: supported.minimize,
        maximize: supported.maximize,
        close: true,
    }
}

pub(crate) use crate::surfaces::environment_color;

pub(crate) fn environment_tint(environment: Environment, theme: Theme) -> u32 {
    environment_color(environment, theme).map_or(theme.background, |color| {
        bookie_gpui::theme::mix(theme.background, color, 0.18)
    })
}

pub(crate) fn environment_chip(environment: Environment, theme: Theme) -> Option<Div> {
    environment_color(environment, theme).map(|color| {
        badge(environment.display_name().to_uppercase(), color).debug_selector(|| "environment-chip".into())
    })
}

impl GridView {
    pub(crate) fn live_color(&self) -> Option<u32> {
        let saved = self.saved_connection_id();
        self.connections
            .iter()
            .find(|connection| Some(connection.id) == saved)
            .and_then(|connection| connection.color.as_deref())
            .and_then(bookie_app_services::read_session::connection_color_rgb)
    }

    fn window_tint(&self, theme: Theme) -> u32 {
        match self.live_color() {
            Some(color) => bookie_gpui::theme::mix(theme.background, color, 0.18),
            None => environment_tint(self.live_environment(), theme),
        }
    }

    pub(crate) fn live_environment(&self) -> Environment {
        let saved = self.saved_connection_id();
        self.connections
            .iter()
            .find(|connection| Some(connection.id) == saved)
            .map_or(Environment::Local, |connection| connection.environment)
    }
}

#[cfg(test)]
mod environment_tests {
    use super::*;

    #[test]
    fn a_tint_moves_part_of_the_way_towards_the_environment_colour() {
        assert_eq!(bookie_gpui::theme::mix(0xffffff, 0x000000, 0.5), 0x808080);
        assert_eq!(bookie_gpui::theme::mix(0x102030, 0x102030, 0.7), 0x102030);
        let theme = Theme::light();
        assert_eq!(environment_tint(Environment::Local, theme), theme.background);
        assert_ne!(environment_tint(Environment::Prod, theme), theme.background);
        assert_eq!(environment_color(Environment::Prod, theme), Some(theme.destructive));
    }

    #[test]
    fn no_environment_uses_the_link_colour() {
        for theme in [Theme::light(), Theme::dark()] {
            for environment in [
                Environment::Local,
                Environment::Dev,
                Environment::Staging,
                Environment::Prod,
            ] {
                assert_ne!(
                    environment_color(environment, theme),
                    Some(theme.info),
                    "{environment:?}"
                );
            }
        }
    }
}

impl GridView {
    pub fn toolbar(&self, theme: Theme, window: &Window, cx: &mut Context<Self>) -> Div {
        #[cfg(test)]
        crate::render_probe::hit("toolbar");
        div()
            .debug_selector(|| "main-toolbar".into())
            .flex()
            .items_center()
            .justify_between()
            .h(px(TOOLBAR_HEIGHT))
            .px_2()
            .flex_none()
            .bg(rgb(self.window_tint(theme)))
            .border_b_1()
            .hairline(theme)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(self.home_button(theme, cx))
                    .children((!self.sidebar_visible(cx)).then(|| {
                        expand_sidebar_button(self.labelled_tip("Show sidebar", Command::ToggleSidebar), theme, cx)
                    }))
                    .children(environment_chip(self.live_environment(), theme))
                    .child(self.toolbar_command_button("new-connection", "database", theme, cx))
                    .child(self.toolbar_command_button("query", "file-plus", theme, cx))
                    .children((!self.palette.open).then(|| self.toolbar_import_export_menu(theme, cx)))
                    .children(self.draft_queue_button(theme, cx)),
            )
            .child(self.toolbar_right(theme, window, cx))
    }

    pub(crate) fn labelled_tip(&self, label: &str, command: Command) -> String {
        bookie_gpui::keymap::with_shortcut(label, self.keymap.binding(command))
    }

    fn toolbar_command_button(
        &self,
        id: &'static str,
        name: &'static str,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Button {
        let label = bookie_gpui::palette::menu_label(id).unwrap_or(id);
        let tooltip =
            Command::for_action(id).map_or_else(|| label.to_string(), |command| self.labelled_tip(label, command));
        let control = if id == "query" { "new-query" } else { id };
        icon_button(control, name, tooltip, theme).on_click(cx.listener(move |this, _, window, cx| {
            this.run_palette_id(id, window, cx);
            cx.notify();
        }))
    }

    fn overflow_menu(&self, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement {
        use gpui_kit::component::menu::DropdownMenu;
        let groups = crate::menus::command_groups(self, crate::menus::OVERFLOW_GROUPS, cx);
        crate::surfaces::menu_button(
            "more",
            crate::surfaces::MenuTrigger::new("More", Bar::Small).icon("ellipsis"),
            theme,
        )
        .dropdown_menu(crate::menus::command_menu(cx.entity().downgrade(), groups))
    }

    fn toolbar_right(&self, theme: Theme, window: &Window, cx: &mut Context<Self>) -> Div {
        let controls = if cfg!(target_os = "macos") {
            ToolbarWindowControls::default()
        } else {
            toolbar_window_controls(window.window_decorations(), window.window_controls())
        };

        div()
            .flex()
            .items_center()
            .gap_1()
            .child(self.overflow_menu(theme, cx))
            .child(
                icon_button("palette", "command", self.command_tip(Command::Palette), theme)
                    .on_click(cx.listener(|this, _, window, cx| this.open_palette(window, cx))),
            )
            .child(
                icon_button(
                    "theme-toggle",
                    if theme.dark { "sun" } else { "moon" },
                    if theme.dark {
                        "Switch to light theme"
                    } else {
                        "Switch to dark theme"
                    },
                    theme,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.dark_mode = !this.dark_mode;
                    Theme::current(cx).toggled().install(cx);
                    window.refresh();
                })),
            )
            .when(controls.minimize, |this| {
                this.child(icon_button("win-min", "minus", "Minimize", theme).on_click(cx.listener(
                    |_, _, window, _| {
                        window.minimize_window();
                    },
                )))
            })
            .when(controls.maximize, |this| {
                this.child(
                    icon_button("win-max", "square", "Maximize", theme).on_click(cx.listener(|_, _, window, _| {
                        window.zoom_window();
                    })),
                )
            })
            .when(controls.close, |this| {
                this.child(icon_button("win-close", "x", "Close", theme).on_click(cx.listener(
                    |this, _, window, cx| {
                        this.request_window_close(window, cx);
                    },
                )))
            })
    }

    fn sidebar_tree_row(
        &self,
        index: usize,
        depth: usize,
        row: TreeRow,
        open_table: &Tab,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let fields_chevron = |table: &bookie_core::TableInfo| {
            self.live
                .is_some()
                .then(|| self.sidebar.fields.iter().any(|(open, _)| open == table))
        };
        let (label, chevron) = match &row {
            TreeRow::Connection { open } => (self.catalog_connection_for_display().into_owned(), Some(*open)),
            TreeRow::Database { open } => (
                self.database_for_display(&self.catalog.database).to_owned(),
                Some(*open),
            ),
            TreeRow::Schema { name, open, .. } => (name.clone(), Some(*open)),
            TreeRow::Table(table) if depth >= 3 => (table.name.clone(), fields_chevron(table)),
            TreeRow::Table(table) => (self.table_name_for_display(table), fields_chevron(table)),
        };
        let current = matches!(&row, TreeRow::Table(table) if open_table == &Tab::Table(table.clone()));
        let line = div()
            .id(("tree", index))
            .debug_selector(move || format!("sidebar-row-{index}"))
            .relative()
            .children(indent_guides(depth, theme))
            .flex()
            .w_full()
            .min_w_0()
            .items_center()
            .h(px(size::TREE_ROW))
            .pl(px(tree_indent(depth as f32)))
            .gap_1()
            .rounded(px(theme.radius))
            .tooltip(tip(label.clone()))
            .cursor_pointer()
            .child(div().w(px(size::CHEVRON)).flex_none().children(chevron.map(|open| {
                icon(
                    if open { "chevron-down" } else { "chevron-right" },
                    theme.muted_foreground,
                )
            })))
            .child(icon(
                match &row {
                    TreeRow::Connection { .. } => "database",
                    TreeRow::Database { .. } | TreeRow::Schema { .. } => "folder",
                    TreeRow::Table(_) => "table",
                },
                theme.muted_foreground,
            ))
            .children(
                matches!(row, TreeRow::Connection { .. })
                    .then(|| self.live_color())
                    .flatten()
                    .map(|color| connection_dot(color, "sidebar-connection-colour")),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(label),
            )
            .children(match &row {
                TreeRow::Table(table) => self
                    .table_sizes
                    .stats(table.schema.as_deref(), &table.name)
                    .map(|stats| {
                        let name = table.name.clone();
                        div()
                            .debug_selector(move || format!("sidebar-size-{name}"))
                            .flex_none()
                            .pr_1()
                            .caption()
                            .muted_text(theme)
                            .child(bookie_app_services::table_sizes::size_label(stats.bytes))
                            .children(stats.estimated_rows.map(|rows| {
                                let name = table.name.clone();
                                div()
                                    .debug_selector(move || format!("sidebar-estimate-{name}"))
                                    .child(format!(" · Est. rows: {rows}"))
                            }))
                    }),
                _ => None,
            });
        let line = if current {
            line.bg(rgb(theme.accent)).font_weight(gpui::FontWeight::MEDIUM)
        } else {
            line.hover(move |style| style.bg(rgb(theme.accent)))
        };
        let menu_schema = match &row {
            TreeRow::Schema { name, .. } if !name.is_empty() => Some(name.clone()),
            _ => None,
        };
        let line = line.when_some(menu_schema, |line, schema| {
            line.on_mouse_down(
                gpui::MouseButton::Right,
                cx.listener(move |this, _: &gpui::MouseDownEvent, window, cx| {
                    this.open_schema_menu(&schema, window, cx);
                }),
            )
        });
        let line = line.when(matches!(row, TreeRow::Database { .. }), |line| {
            line.on_mouse_down(
                gpui::MouseButton::Right,
                cx.listener(|this, _: &gpui::MouseDownEvent, window, cx| {
                    this.open_database_menu(window, cx);
                }),
            )
        });
        let menu_table = match &row {
            TreeRow::Table(table) => Some(table.clone()),
            _ => None,
        };
        line.when_some(menu_table, |line, table| {
            line.on_mouse_down(
                gpui::MouseButton::Right,
                cx.listener(move |this, _: &gpui::MouseDownEvent, window, cx| {
                    this.open_table_menu(&table, window, cx);
                }),
            )
        })
        .on_click(cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
            this.click_tree_row(&row, event.click_count(), window, cx);
            cx.notify();
        }))
    }

    fn click_tree_row(&mut self, row: &TreeRow, click_count: usize, window: &mut Window, cx: &mut Context<Self>) {
        let this = self;
        match row {
            TreeRow::Connection { .. } => this.sidebar.connection_open = !this.sidebar.connection_open,
            TreeRow::Database { .. } => this.sidebar.database_open = !this.sidebar.database_open,
            TreeRow::Schema { key, .. } => this.sidebar.collapsed_schemas.toggle(key),
            TreeRow::Table(table) if click_count >= 2 || this.live.is_none() => {
                this.open_table_named(table, window, cx)
            }
            TreeRow::Table(table) => this.toggle_fields(table, cx),
        }
    }

    fn sidebar_lines(&self, search: &str) -> Vec<SidebarLine> {
        let filter = SidebarFilter {
            regex: self.sidebar.regex,
            active_only: self.sidebar.active_only.then(|| self.grid_table()),
        };
        let rows = tree_rows_grouped_hiding(
            &self.catalog,
            search,
            self.sidebar.connection_open,
            self.sidebar.database_open,
            filter,
            &self.sidebar.collapsed_schemas,
            &self.sidebar.hidden_schemas,
        );
        let mut lines = Vec::with_capacity(rows.len());
        for (index, (depth, row)) in rows.into_iter().enumerate() {
            let table = match &row {
                TreeRow::Table(table) => Some(table.clone()),
                _ => None,
            };
            lines.push(SidebarLine::Tree { index, depth, row });
            if let Some(table) = table {
                let fields = self.field_count(&table);
                let table = std::rc::Rc::new(table);
                lines.extend((0..fields).map(|field| SidebarLine::Field {
                    table: table.clone(),
                    depth,
                    field,
                }));
            }
        }
        if search.trim().is_empty() {
            lines.extend(self.catalog_lines().into_iter().map(SidebarLine::Catalog));
        }
        lines
    }

    fn sidebar_tree_view(&self, theme: Theme, search: &str, cx: &mut Context<Self>) -> Div {
        let lines = std::rc::Rc::new(self.sidebar_lines(search));
        let pending = self.sidebar.reveal.borrow_mut().take();
        if let Some(pending) = pending {
            match lines.iter().position(
                |line| matches!(line, SidebarLine::Tree { row: TreeRow::Table(table), .. } if *table == pending),
            ) {
                Some(position) => self.sidebar.scroll.scroll_to_item(position, ScrollStrategy::Nearest),
                None => *self.sidebar.reveal.borrow_mut() = Some(pending),
            }
        }
        let shows_a_table = lines.iter().any(|line| {
            matches!(
                line,
                SidebarLine::Tree {
                    row: TreeRow::Table(_),
                    ..
                }
            )
        });
        let empty = (!search.trim().is_empty() && !shows_a_table && self.sidebar_matches(search) == 0).then(|| {
            div()
                .p_3()
                .muted_text(theme)
                .debug_selector(|| "sidebar-no-match".into())
                .child("No matching table")
        });
        let count = lines.len();
        let list = uniform_list(
            "sidebar-tree",
            count,
            cx.processor(move |this, range: std::ops::Range<usize>, _window, cx| {
                let open_table = this.tabs.current().clone();
                range
                    .filter_map(|position| match &lines[position] {
                        SidebarLine::Tree { index, depth, row } => Some(
                            this.sidebar_tree_row(*index, *depth, row.clone(), &open_table, theme, cx)
                                .into_any_element(),
                        ),
                        SidebarLine::Field { table, depth, field } => this
                            .field_row(table, *depth, *field, theme)
                            .map(IntoElement::into_any_element),
                        SidebarLine::Catalog(line) => Some(this.catalog_line(line, theme, cx)),
                    })
                    .collect()
            }),
        )
        .track_scroll(&self.sidebar.scroll)
        .flex_1()
        .min_h_0()
        .px_2();
        div().flex().flex_col().flex_1().min_h_0().child(list).children(empty)
    }

    fn toolbar_import_export_menu(&self, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement {
        use gpui_kit::component::menu::DropdownMenu as _;
        let owner = cx.entity().downgrade();
        let groups = crate::menus::command_groups(self, crate::menus::IMPORT_EXPORT_GROUPS, cx);
        crate::surfaces::menu_button(
            "import-export-menu",
            crate::surfaces::MenuTrigger::new("Import or export connections", Bar::Small).icon("arrow-down-up"),
            theme,
        )
        .dropdown_menu(crate::menus::command_menu(owner, groups))
    }

    fn sidebar_header_action_icons(&self, theme: Theme, cx: &mut Context<Self>) -> Div {
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap_1()
            .child(
                compact_icon_button("header-collapse-all", "chevrons-down-up", "Collapse all", theme).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.collapse_sidebar_sections();
                        cx.notify();
                    }),
                ),
            )
            .child(
                compact_icon_button(
                    "collapse-sidebar",
                    "chevrons-left",
                    self.labelled_tip("Hide sidebar", Command::ToggleSidebar),
                    theme,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.sidebar.open = false;
                    cx.notify();
                })),
            )
    }

    fn sidebar_connection_switcher(&self, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement {
        use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};

        let active = self.live.as_deref().and_then(|live| {
            live.saved
                .as_ref()
                .map(|(id, name)| (live.driver_id == "sqlite", *id, name.as_str()))
        });
        let active_id = active.map(|(_, id, _)| id);
        let full_name = active.map_or_else(
            || "Connections".into(),
            |(_, id, name)| self.connection_name_for_display(Some(id), name),
        );
        let name = connection_display_name(active.is_some_and(|(file, _, _)| file), &full_name);
        let connected = self.live.is_some();
        let status = connection_status(connected);
        let owner = cx.entity().downgrade();
        let entries: Vec<_> = self
            .connections
            .iter()
            .map(|saved| {
                (
                    saved.id,
                    saved.driver_id == "sqlite",
                    self.connection_name_for_display(Some(saved.id), &saved.name)
                        .into_owned(),
                )
            })
            .collect();
        let new_connection = bookie_gpui::palette::menu_label("new-connection").unwrap_or_default();

        self.connection_popup_scope("sidebar-connection-scope").w_full().child(
            crate::surfaces::menu_button(
                "sidebar-connection-switcher",
                crate::surfaces::MenuTrigger::new(format!("{full_name} · {status}"), Bar::Compact)
                    .leading(connection_status_dot(connected, theme))
                    .label(name)
                    .accessible_name(format!("{full_name}, {status}. Choose connection")),
                theme,
            )
            .w_full()
            .dropdown_menu(move |mut menu, _, _| {
                for (id, is_sqlite, full_name) in &entries {
                    let (id, owner) = (*id, owner.clone());
                    let name = connection_display_name(*is_sqlite, full_name);
                    let connected = active_id == Some(id);
                    let label = format!("{name} · {}", connection_status(connected));
                    let full_name = full_name.clone();
                    menu = menu.item(
                        PopupMenuItem::element(move |_, _| {
                            div()
                                .id(format!("sidebar-connection-entry-{id}"))
                                .debug_selector(|| "sidebar-connection-entry".into())
                                .test_support()
                                .aria_label(label.clone())
                                .tooltip(tip(full_name.clone()))
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(connection_status_dot(connected, theme))
                                .child(div().min_w_0().truncate().child(label.clone()))
                        })
                        .checked(connected)
                        .on_click(move |_, _, cx| {
                            if !connected {
                                let _ = owner.update(cx, |this, cx| {
                                    this.connect(bookie_gpui::live::Origin::Saved(id.to_string()), cx);
                                });
                            }
                        }),
                    );
                }
                if !entries.is_empty() {
                    menu = menu.separator();
                }
                let owner = owner.clone();
                menu.item(
                    crate::menus::item(new_connection, Some("database"), None, false).on_click(move |_, window, cx| {
                        let _ = owner.update(cx, |this, cx| this.run_palette_id("new-connection", window, cx));
                    }),
                )
            }),
        )
    }

    fn sidebar_header(&self, theme: Theme, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .items_center()
            .gap_1()
            .min_h(px(size::LIST_ROW))
            .py_1()
            .px_2()
            .border_b_1()
            .hairline(theme)
            .muted_text(theme)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(self.sidebar_connection_switcher(theme, cx)),
            )
            .child(self.sidebar_header_action_icons(theme, cx))
    }

    fn sidebar_search_bar(&self, theme: Theme, cx: &mut Context<Self>) -> Div {
        div()
            .p_2()
            .flex()
            .items_center()
            .gap_1()
            .child(div().flex_1().min_w_0().child(self.sidebar.search.clone()))
            .child(sidebar_toggle(
                "sidebar-locate",
                "crosshair",
                "Reveal the open table",
                false,
                theme,
                cx,
                |this, cx| this.locate_active_table(cx),
            ))
            .child(sidebar_toggle(
                "sidebar-filter",
                "regex",
                "Regular expression",
                self.sidebar.regex,
                theme,
                cx,
                |this, cx| this.toggle_sidebar_regex(cx),
            ))
            .child(sidebar_toggle(
                "sidebar-active-only",
                "list-filter",
                "Show only the active table",
                self.sidebar.active_only,
                theme,
                cx,
                |this, _| this.toggle_sidebar_active_only(),
            ))
    }

    pub(crate) fn toggle_sidebar_active_only(&mut self) {
        self.sidebar.active_only = !self.sidebar.active_only;
        self.status = if self.sidebar.active_only {
            "Showing only the active table".into()
        } else {
            "Showing every table".into()
        };
    }

    pub(crate) fn collapse_sidebar_sections(&mut self) {
        let collapse = self.sidebar.connection_open || self.sidebar.database_open;
        self.sidebar.connection_open = !collapse;
        self.sidebar.database_open = !collapse;
    }

    fn sidebar_resize_handle(&self, theme: Theme, cx: &mut Context<Self>) -> Stateful<Div> {
        div()
            .id("sidebar-resize")
            .debug_selector(|| "sidebar-resize".into())
            .absolute()
            .top_0()
            .right_0()
            .h_full()
            .w(px(size::SPLITTER))
            .cursor_col_resize()
            .hover(move |style| style.bg(rgb(theme.focus_ring)))
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, _, cx| {
                    this.sidebar.resizing = true;
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
    }

    pub(crate) fn displayed_sidebar_width(&self, window_width: f32, cx: &gpui::App) -> f32 {
        if !self.sidebar.open {
            return 0.0;
        }
        let showing_grid = match self.tabs.current() {
            Tab::Table(table) => self.table_pane_for(table).is_some(),
            Tab::Query => {
                self.panel.open
                    && self.panel.view == bookie_gpui::shell::ResultView::Table
                    && self
                        .runs(cx)
                        .slots
                        .get(self.runs(cx).active)
                        .is_some_and(|slot| slot.failure.is_none())
            }
            _ => false,
        };
        if showing_grid {
            let grid_min = size::GRID_PREFERRED_MIN_WIDTH;
            let room = if self.detail_open || self.row_detail_open || self.fk_peek.is_some() {
                window_width - size::DETAIL_SIDEBAR_MIN_WIDTH - grid_min
            } else {
                window_width - grid_min
            };
            return if room < size::CONNECTION_SIDEBAR_MIN_WIDTH {
                0.0
            } else {
                self.sidebar.width.min(room)
            };
        }
        self.sidebar.width
    }

    pub(crate) fn sidebar_visible(&self, cx: &gpui::App) -> bool {
        self.displayed_sidebar_width(self.sidebar.window_width, cx) > 0.0
    }

    pub(crate) fn toggle_sidebar(&mut self, cx: &gpui::App) {
        if self.sidebar_visible(cx) {
            self.sidebar.open = false;
        } else {
            self.show_sidebar(cx);
        }
    }

    pub(crate) fn show_sidebar(&mut self, cx: &gpui::App) {
        self.sidebar.open = true;
        if !self.sidebar_visible(cx) {
            self.detail_open = false;
            self.row_detail_open = false;
            self.fk_peek = None;
        }
    }

    pub fn sidebar(&self, width: f32, theme: Theme, cx: &mut Context<Self>) -> Div {
        #[cfg(test)]
        crate::render_probe::hit("sidebar");
        let search = self.sidebar.search.read(cx).content().to_string();
        let has_catalog = self.live.is_some() || !self.catalog.tables.is_empty();
        div()
            .relative()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(width))
            .h_full()
            .bg(rgb(theme.sidebar))
            .border_r_1()
            .hairline(theme)
            .child(self.sidebar_header(theme, cx))
            .children(self.disconnected_panel(theme, cx))
            .when(has_catalog, |sidebar| sidebar.child(self.sidebar_search_bar(theme, cx)))
            .when(
                self.live.as_ref().is_some_and(|session| session.catalog_truncated()),
                |sidebar| {
                    sidebar.child(
                        div()
                            .px_2()
                            .caption()
                            .muted_text(theme)
                            .debug_selector(|| "catalog-truncated".into())
                            .child(format!(
                                "Some tables or views are not shown; each listing is limited to {} objects. Hide schemas from their menu to narrow the list.",
                                bookie_core::CATALOG_OBJECT_LIMIT
                            )),
                    )
                },
            )
            .when(has_catalog, |sidebar| sidebar.child(self.sidebar_tree_view(theme, &search, cx)))
            .when(!has_catalog, |sidebar| sidebar.child(div().flex_1()))
            .child(self.sidebar_resize_handle(theme, cx))
    }

    fn sidebar_matches(&self, search: &str) -> usize {
        tree_rows_in(
            &self.catalog,
            search,
            true,
            true,
            SidebarFilter {
                regex: self.sidebar.regex,
                active_only: self.sidebar.active_only.then(|| self.grid_table()),
            },
        )
        .iter()
        .filter(|(_, row)| matches!(row, TreeRow::Table(_)))
        .count()
    }

    pub(crate) fn toggle_sidebar_regex(&mut self, cx: &mut Context<Self>) {
        let search = self.sidebar.search.read(cx).content().to_string();
        if !self.sidebar.regex && !bookie_gpui::shell::sidebar_regex_ok(&search) {
            self.status = "That search is not a valid regular expression".into();
            return;
        }
        self.sidebar.regex = !self.sidebar.regex;
        self.status = if self.sidebar.regex {
            "Sidebar search uses a regular expression".into()
        } else {
            "Sidebar search matches plain text".into()
        };
    }

    pub(crate) fn locate_active_table(&mut self, cx: &mut Context<Self>) {
        self.show_sidebar(cx);
        self.sidebar.active_only = false;
        self.sidebar.regex = false;
        self.reveal_in_sidebar(cx);
    }

    fn home_button(&self, theme: Theme, cx: &mut Context<Self>) -> Button {
        let on_home = self.tabs.current() == &Tab::Home;
        toggle_icon_button("home-button", "house", "Open home", on_home, Bar::Small, theme)
            .debug_selector(|| "home-button".into())
            .on_click(cx.listener(|this, _, window, cx| {
                this.select_tab(0, window, cx);
                cx.notify();
            }))
    }

    pub(crate) fn has_work_tabs(&self) -> bool {
        self.tabs.items.iter().any(|tab| *tab != Tab::Home)
    }

    pub fn tab_bar(&self, theme: Theme, cx: &mut Context<Self>) -> Stateful<Div> {
        #[cfg(test)]
        crate::render_probe::hit("tab_bar");
        let active = self.tabs.active;
        let tabs = self
            .tabs
            .items
            .iter()
            .enumerate()
            .filter(|(_, tab)| **tab != Tab::Home)
            .map(|(index, tab)| self.render_tab_item(index, tab, active, theme, cx));
        div()
            .id("workspace-tabs")
            .debug_selector(|| "workspace-tabs".into())
            .flex()
            .items_center()
            .flex_none()
            .w_full()
            .min_w_0()
            .h(px(TAB_HEIGHT))
            .overflow_x_scroll()
            .track_scroll(&self.tab_scroll)
            .bg(rgb(theme.chrome))
            .border_b_1()
            .hairline(theme)
            .children(tabs)
    }
}

fn tab_icon_name(tab: &Tab) -> &'static str {
    match tab {
        Tab::Home => "house",
        Tab::Settings => "settings",
        Tab::History => "clock",
        Tab::AuditLog => "shield",
        Tab::Diagram => "database",
        Tab::Snapshots => "archive-restore",
        Tab::Query => "terminal",
        Tab::Table(_) => "table",
    }
}

fn tab_close_button(index: usize, theme: Theme, cx: &mut Context<GridView>) -> Button {
    compact_icon_button(("close", index), "x", "Close tab", theme).on_click(cx.listener(move |this, _, window, cx| {
        this.request_close_tab(index, window, cx);
        this.show_current_table(window, cx);
        cx.stop_propagation();
        cx.notify();
    }))
}

impl GridView {
    fn render_tab_item(
        &self,
        index: usize,
        tab: &Tab,
        active: usize,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let selected = index == active;
        let dirty = self.table_tab_has_view_edits(tab, cx);
        let mut item = div()
            .id(("tab", index))
            .debug_selector(move || format!("tab-{index}"))
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .h_full()
            .px_3()
            .border_r_1()
            .hairline(theme)
            .cursor_pointer()
            .child(icon(
                tab_icon_name(tab),
                if selected {
                    theme.foreground
                } else {
                    theme.muted_foreground
                },
            ))
            .children(
                matches!(tab, Tab::Table(_) | Tab::Query)
                    .then(|| self.live_color())
                    .flatten()
                    .map(|color| connection_dot(color, "tab-connection-colour")),
            )
            .child(self.tab_title_for_display(tab))
            .when(dirty, |el| el.child(div().text_color(rgb(theme.warning)).child("•")));
        item = if selected {
            item.relative()
                .bg(rgb(theme.background))
                .text_color(rgb(theme.foreground))
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .h(px(bookie_gpui::theme::size::OPTICAL))
                        .bg(rgb(theme.foreground)),
                )
        } else {
            item.muted_text(theme).hover(move |style| style.bg(rgb(theme.accent)))
        };
        if index > 0 {
            item = item.child(tab_close_button(index, theme, cx)).on_mouse_down(
                gpui::MouseButton::Middle,
                cx.listener(move |this, _, window, cx| {
                    this.request_close_tab(index, window, cx);
                    this.show_current_table(window, cx);
                    cx.stop_propagation();
                    cx.notify();
                }),
            );
        }
        self.with_tab_menu(item, index, cx)
            .on_click(cx.listener(move |this, _, window, cx| {
                this.select_tab(index, window, cx);
                cx.notify();
            }))
    }

    pub(crate) fn select_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index != self.tabs.active && self.review_before_leaving_table_row(None, window, cx) {
            return;
        }
        if let Some(Tab::Table(name)) = self.tabs.items.get(index).cloned()
            && self.live.is_some()
            && self.table_pane_for(&name).is_none()
        {
            self.open_table_named(&name, window, cx);
            return;
        }
        self.tabs.active = index;
        if index == 0 {
            self.reload_history(cx);
        }
        self.sync_grid_owner(cx);
        self.start_fk_labels(cx);
        if self.shows_grid() {
            self.focus_grid(window, cx);
        }
    }

    fn appearance_settings_page(
        &self,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> gpui_kit::component::setting::SettingPage {
        let view = cx.entity();
        let dark_mode = gpui_kit::component::setting::SettingField::switch(
            |cx| Theme::current(cx).dark,
            move |on, cx| {
                if Theme::current(cx).dark != on {
                    Theme::current(cx).toggled().install(cx);
                }
                view.update(cx, |this, _| this.dark_mode = on);
            },
        );
        let attention_read = cx.entity();
        let attention_write = cx.entity();
        let approval_attention = gpui_kit::component::setting::SettingField::switch(
            move |cx| attention_read.read(cx).fonts.settings.approval_attention,
            move |on, cx| {
                attention_write.update(cx, |this, cx| {
                    this.edit_fonts(|fonts| fonts.approval_attention = on, cx);
                });
            },
        );
        let labels_read = cx.entity();
        let labels_write = cx.entity();
        let fk_labels = gpui_kit::component::setting::SettingField::switch(
            move |cx| labels_read.read(cx).fonts.settings.foreign_key_labels,
            move |on, cx| {
                labels_write.update(cx, |this, cx| {
                    this.edit_fonts(|fonts| fonts.foreign_key_labels = on, cx);
                    this.start_fk_labels(cx);
                    if !on {
                        this.table(cx).update(cx, |table, cx| {
                            table.delegate_mut().fk_labels = Default::default();
                            table.refresh(cx);
                        });
                    }
                });
            },
        );
        let themes = self.theme_group(cx.entity(), theme, cx);
        gpui_kit::component::setting::SettingPage::new("Appearance")
            .default_open(true)
            .group(
                gpui_kit::component::setting::SettingGroup::new()
                    .item(gpui_kit::component::setting::SettingItem::new("Dark theme", dark_mode))
                    .item(gpui_kit::component::setting::SettingItem::new("Show foreign-key labels", fk_labels)
                        .description("Show a referenced name beside supported foreign-key values"))
                    .item(
                        gpui_kit::component::setting::SettingItem::new(
                            "Alert when a write needs approval",
                            approval_attention,
                        )
                        .description(
                            "Ask the desktop to mark this window when approval arrives while BookiE is in the background",
                        ),
                    ),
            )
            .group(themes)
    }

    pub fn settings_page(&self, theme: Theme, cx: &mut Context<Self>) -> Div {
        let view = cx.entity();
        let fonts = self.font_group(view.clone(), cx);
        let mcp = self.mcp.group(view.clone());
        let keyboard = self.keyboard_group(cx.entity(), theme);
        let pages = [
            self.appearance_settings_page(theme, cx),
            self.data_settings_page(theme, cx),
            gpui_kit::component::setting::SettingPage::new("Fonts").group(fonts),
            gpui_kit::component::setting::SettingPage::new("Keyboard").group(keyboard),
            gpui_kit::component::setting::SettingPage::new("MCP").group(mcp),
        ];
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .flex()
            .justify_center()
            .items_start()
            .p_6()
            .bg(rgb(theme.background))
            .child(
                crate::surfaces::card(theme)
                    .relative()
                    .debug_selector(|| "settings-card".into())
                    .w_full()
                    .max_w(px(size::HOME_WIDTH))
                    .h_full()
                    .min_h_0()
                    .bg(rgb(theme.popover))
                    .child(
                        div()
                            .px_4()
                            .pt_4()
                            .pb_2()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child("Settings"),
                    )
                    .child(
                        div().flex_1().min_h_0().child(
                            gpui_kit::component::setting::Settings::new((
                                "bookie-settings",
                                self.settings_page.1 as usize,
                            ))
                            .sidebar_width(px(size::SETTINGS_SIDEBAR_WIDTH))
                            .default_selected_index(gpui_kit::component::setting::SelectIndex {
                                page_ix: self.settings_page.0 as usize,
                                group_ix: None,
                            })
                            .header_style(&gpui::StyleRefinement {
                                display: Some(gpui::Display::None),
                                ..Default::default()
                            })
                            .pages(pages),
                        ),
                    ),
            )
    }

    fn font_group(&self, view: gpui::Entity<Self>, cx: &gpui::App) -> gpui_kit::component::setting::SettingGroup {
        use gpui_kit::component::setting::{NumberFieldOptions, SettingField, SettingGroup, SettingItem};
        let size_options = || NumberFieldOptions {
            min: f64::from(font_settings::MIN_SIZE),
            max: f64::from(font_settings::MAX_SIZE),
            step: 1.0,
        };
        let ui_default = if self.fonts.current.is_empty() {
            gpui_kit::component::theme::Theme::global(cx).font_family.clone()
        } else {
            self.fonts.current.clone()
        };
        let editor_default = gpui_kit::component::theme::Theme::global(cx).mono_font_family.clone();
        let family = |index: usize, placeholder: gpui::SharedString| {
            let input = self.font_inputs[index].clone();
            SettingField::render(move |_, _, cx| {
                input.update(cx, |input, cx| input.set_placeholder(&placeholder, cx));
                div().w_64().child(input.clone())
            })
        };
        let size = |get: fn(&font_settings::FontSettings) -> f32, set: fn(&mut font_settings::FontSettings, f32)| {
            let (read, write) = (view.clone(), view.clone());
            SettingField::number_input(
                size_options(),
                move |cx| f64::from(get(&read.read(cx).fonts.settings)),
                move |value: f64, cx| {
                    write.update(cx, |this, cx| {
                        this.edit_fonts(|fonts| set(fonts, font_settings::clamp_size(value)), cx)
                    });
                },
            )
        };
        let optional_size = |get: fn(&font_settings::FontSettings) -> Option<f32>,
                             set: fn(&mut font_settings::FontSettings, Option<f32>)| {
            let write = view.clone();
            SettingField::number_input(
                NumberFieldOptions {
                    min: 0.0,
                    ..size_options()
                },
                {
                    let view = view.clone();
                    move |cx| f64::from(get(&view.read(cx).fonts.settings).unwrap_or_default())
                },
                move |value: f64, cx| {
                    write.update(cx, |this, cx| {
                        this.edit_fonts(
                            |fonts| {
                                set(fonts, (value > 0.0).then(|| font_settings::clamp_size(value)));
                            },
                            cx,
                        );
                    });
                },
            )
        };
        let optional_weight = |default_label: &'static str,
                               get: fn(&font_settings::FontSettings) -> Option<u16>,
                               set: fn(&mut font_settings::FontSettings, Option<u16>)| {
            SettingField::dropdown(
                [
                    ("0", default_label),
                    ("400", "Regular"),
                    ("500", "Medium"),
                    ("600", "Semibold"),
                    ("700", "Bold"),
                ]
                .into_iter()
                .map(|(key, label)| (key.into(), label.into()))
                .collect(),
                {
                    let view = view.clone();
                    move |cx| {
                        get(&view.read(cx).fonts.settings)
                            .unwrap_or_default()
                            .to_string()
                            .into()
                    }
                },
                {
                    let view = view.clone();
                    move |value, cx| {
                        view.update(cx, |this, cx| {
                            this.edit_fonts(
                                |fonts| {
                                    set(
                                        fonts,
                                        value
                                            .parse()
                                            .ok()
                                            .filter(|weight| matches!(weight, 400 | 500 | 600 | 700)),
                                    );
                                },
                                cx,
                            );
                        });
                    }
                },
            )
        };
        SettingGroup::new()
            .item(
                SettingItem::new("UI font", family(0, ui_default.clone()))
                    .description(format!("Default: {ui_default}")),
            )
            .item(SettingItem::new(
                "UI font size",
                size(|f| f.ui_size, |f, v| f.ui_size = v),
            ))
            .item(SettingItem::new(
                "UI font weight",
                optional_weight("Default", |f| f.ui_weight, |f, v| f.ui_weight = v),
            ))
            .item(
                SettingItem::new("Editor font", family(1, editor_default.clone()))
                    .description(format!("Default: {editor_default}")),
            )
            .item(SettingItem::new(
                "Editor font size",
                size(|f| f.editor_size, |f, v| f.editor_size = v),
            ))
            .item(SettingItem::new(
                "Editor font weight",
                optional_weight("Default", |f| f.editor_weight, |f, v| f.editor_weight = v),
            ))
            .item(SettingItem::new("Messages font", family(2, "Follow UI font".into())))
            .item(
                SettingItem::new(
                    "Messages font size",
                    optional_size(|f| f.messages_size, |f, v| f.messages_size = v),
                )
                .description("Use 0 to follow the UI font size"),
            )
            .item(SettingItem::new(
                "Messages font weight",
                optional_weight("Follow UI", |f| f.messages_weight, |f, v| f.messages_weight = v),
            ))
            .item(SettingItem::new("Result grid font", family(3, "Follow UI font".into())))
            .item(
                SettingItem::new(
                    "Result grid font size",
                    optional_size(|f| f.grid_size, |f, v| f.grid_size = v),
                )
                .description("Use 0 to follow the UI font size"),
            )
            .item(SettingItem::new(
                "Result grid font weight",
                optional_weight("Follow UI", |f| f.grid_weight, |f, v| f.grid_weight = v),
            ))
    }

    pub(crate) fn sync_data_preferences(&mut self, cx: &mut Context<Self>) {
        let display = self.fonts.settings.display;
        let tables = self
            .panes(cx)
            .map(|pane| pane.read(cx).table.clone())
            .collect::<Vec<_>>();
        for table in tables {
            table.update(cx, |table, cx| {
                if table.delegate().display != display {
                    table.delegate_mut().display = display;
                    table.refresh(cx);
                }
            });
        }
    }

    pub fn edit_fonts(&mut self, edit: impl FnOnce(&mut font_settings::FontSettings), cx: &mut Context<Self>) {
        let previous_page_size = self.fonts.settings.page_size;
        edit(&mut self.fonts.settings);
        self.sync_data_preferences(cx);
        if previous_page_size != self.fonts.settings.page_size {
            self.resize_pages(self.fonts.settings.page_size, cx);
        }
        for (input, value) in self.font_inputs.iter().zip([
            &self.fonts.settings.ui_family,
            &self.fonts.settings.editor_family,
            &self.fonts.settings.messages_family,
            &self.fonts.settings.grid_family,
        ]) {
            if input.read(cx).content() != value {
                input.update(cx, |input, cx| input.set_content_quiet(value, cx));
            }
        }
        self.save_font_settings(cx);
        crate::ui_theme::apply_editor_size(self.fonts.settings.editor_size, cx);
        cx.notify();
    }

    pub(crate) fn save_font_settings(&mut self, cx: &mut Context<Self>) {
        let settings = self.fonts.settings.clone();
        let generation = self.fonts.save_generation.clone();
        let revision = generation.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        let lock = self.fonts.save_lock.clone();
        self.fonts.save = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(FONT_SAVE_DELAY).await;
            let saved = cx
                .background_executor()
                .spawn(async move {
                    crate::ui::panel_state::save_if_current(&lock, &generation, revision, || {
                        font_settings::save(&settings)
                    })
                })
                .await;
            this.update(cx, |this, cx| {
                if !crate::ui::panel_state::save_revision_is_current(&this.fonts.save_generation, revision) {
                    return;
                }
                if let Err(error) = saved {
                    this.report_failure("save font settings", &error.to_string());
                    cx.notify();
                }
                this.fonts.save = None;
            })
            .ok();
        }));
    }

    pub fn home_page(&self, theme: Theme, cx: &mut Context<Self>) -> Div {
        let content = div()
            .relative()
            .flex_none()
            .pt(px(size::HOME_TOP))
            .w(px(size::HOME_WIDTH))
            .max_w_full()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_4()
                    .child(self.home_quick_start_card(theme, cx))
                    .child(self.home_shortcuts_card(theme, cx)),
            )
            .child(self.home_query_history_card(theme));
        let scroll = div()
            .id("home-page-scroll")
            .debug_selector(|| "home-page-scroll".into())
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.home_focus.scroll)
            .flex()
            .items_start()
            .justify_center()
            .child(content);
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .flex()
            .justify_center()
            .p_6()
            .bg(rgb(theme.background))
            .child(
                div()
                    .size_full()
                    .relative()
                    .vertical_scrollbar(&self.home_focus.scroll)
                    .child(scroll),
            )
    }
}

#[cfg(test)]
mod window_control_tests {
    use super::*;

    #[test]
    fn server_decorations_use_native_window_controls() {
        let controls = toolbar_window_controls(Decorations::Server, WindowControls::default());

        assert_eq!(controls, ToolbarWindowControls::default());
    }

    #[test]
    fn client_decorations_only_show_controls_supported_by_the_window_manager() {
        let controls = toolbar_window_controls(
            Decorations::Client {
                tiling: gpui::Tiling::default(),
            },
            WindowControls {
                minimize: false,
                maximize: true,
                fullscreen: false,
                window_menu: false,
            },
        );

        assert_eq!(
            controls,
            ToolbarWindowControls {
                minimize: false,
                maximize: true,
                close: true,
            }
        );
    }
}

fn connection_status(connected: bool) -> &'static str {
    if connected { "Connected" } else { "Disconnected" }
}

fn connection_display_name(is_sqlite: bool, name: &str) -> &str {
    if !is_sqlite {
        return name;
    }
    name.rsplit(['/', '\\'])
        .next()
        .filter(|file_name| !file_name.is_empty())
        .unwrap_or(name)
}

fn connection_status_dot(connected: bool, theme: Theme) -> Div {
    let color = if connected {
        theme.success
    } else {
        theme.muted_foreground
    };
    connection_dot(
        color,
        if connected {
            "connection-connected"
        } else {
            "connection-disconnected"
        },
    )
}

pub(crate) fn connection_dot(color: u32, selector: impl Into<String>) -> Div {
    let selector = selector.into();
    div()
        .debug_selector(move || selector.clone())
        .flex_none()
        .size(px(size::SM))
        .rounded_full()
        .bg(rgb(color))
}

#[cfg(test)]
mod connection_display_name_tests {
    use super::connection_display_name;

    #[test]
    fn only_sqlite_paths_are_reduced_to_a_nonempty_file_name() {
        assert_eq!(connection_display_name(true, "/tmp/orders.sqlite"), "orders.sqlite");
        assert_eq!(connection_display_name(true, r"C:\data\orders.sqlite"), "orders.sqlite");
        assert_eq!(connection_display_name(true, "orders.sqlite"), "orders.sqlite");
        assert_eq!(connection_display_name(true, "/tmp/"), "/tmp/");
        assert_eq!(connection_display_name(false, "/db/orders"), "/db/orders");
    }
}

enum SidebarLine {
    Tree {
        index: usize,
        depth: usize,
        row: TreeRow,
    },
    Field {
        table: std::rc::Rc<bookie_core::TableInfo>,
        depth: usize,
        field: usize,
    },
    Catalog(crate::sidebar_catalog::CatalogLine),
}

pub(crate) fn tree_indent(depth: f32) -> f32 {
    size::SM + size::TREE_INDENT * depth
}

pub(crate) fn guide_left(level: usize) -> f32 {
    tree_indent(level as f32) + size::ICON / 2.0
}

pub(crate) fn indent_guides(depth: usize, theme: Theme) -> impl Iterator<Item = Div> {
    (0..depth).map(move |level| {
        div()
            .debug_selector(move || format!("sidebar-guide-{level}"))
            .absolute()
            .top_0()
            .bottom_0()
            .left(px(guide_left(level)))
            .w(px(size::HAIRLINE))
            .bg(rgb(theme.border))
    })
}

#[cfg(test)]
mod guide_tests {
    #[test]
    fn a_guide_runs_under_the_centre_of_its_parent_chevron() {
        assert_eq!(super::guide_left(0), 15.0);
        assert_eq!(super::guide_left(2), 43.0);
    }
}
