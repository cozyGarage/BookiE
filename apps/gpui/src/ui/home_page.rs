use gpui::{
    Bounds, Context, Div, FocusHandle, Pixels, ScrollHandle, Stateful, Subscription, Window, div, prelude::*, px, rgb,
};
use gpui_kit::base::ElementExt as _;
use std::{
    cell::Cell,
    collections::{HashMap, HashSet},
    rc::Rc,
};

use crate::GridView;
use crate::assets::icon;
use crate::chrome::STATUS_HEIGHT;
use crate::surfaces::{
    ButtonKind, ListState, button, card, compact_button, icon_button, list_state, section_header, tip, truncated,
};
use bookie_gpui::theme::{Theme, size};

#[derive(Default)]
pub(crate) struct HomeFocusState {
    pub scroll: ScrollHandle,
    rows: HashMap<uuid::Uuid, HomeRowFocus>,
    pub search: Option<gpui::Entity<crate::TextInput>>,
}

struct HomeRowFocus {
    connect: FocusHandle,
    edit: FocusHandle,
    bounds: Rc<Cell<Bounds<Pixels>>>,
    _subscriptions: [Subscription; 2],
}

fn reveal_home_row(scroll: &ScrollHandle, bounds: Bounds<Pixels>) {
    let viewport = scroll.bounds();
    let delta = if bounds.top() < viewport.top() {
        viewport.top() - bounds.top()
    } else if bounds.bottom() > viewport.bottom() {
        viewport.bottom() - bounds.bottom()
    } else {
        return;
    };
    let mut offset = scroll.offset();
    offset.y += delta;
    scroll.set_offset(offset);
}

impl GridView {
    pub(crate) fn sync_home_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.home_focus.search.is_none() {
            let input = cx.new(|cx| crate::TextInput::new("Search saved connections", cx));
            cx.subscribe(&input, |_, _, _: &crate::InputEvent, cx| cx.notify())
                .detach();
            self.home_focus.search = Some(input);
        }
        if self.home_focus.rows.len() == self.connections.len()
            && self
                .connections
                .iter()
                .all(|connection| self.home_focus.rows.contains_key(&connection.id))
        {
            return;
        }
        let ids: HashSet<_> = self.connections.iter().map(|connection| connection.id).collect();
        self.home_focus.rows.retain(|id, _| ids.contains(id));
        for id in ids {
            if self.home_focus.rows.contains_key(&id) {
                continue;
            }
            let connect = cx.focus_handle();
            let edit = cx.focus_handle();
            let bounds = Rc::new(Cell::new(Bounds::default()));
            let subscriptions = [&connect, &edit].map(|handle| {
                let bounds = bounds.clone();
                let scroll = self.home_focus.scroll.clone();
                window.on_focus_in(handle, cx, move |window, _| {
                    reveal_home_row(&scroll, bounds.get());
                    window.refresh();
                })
            });
            self.home_focus.rows.insert(
                id,
                HomeRowFocus {
                    connect,
                    edit,
                    bounds,
                    _subscriptions: subscriptions,
                },
            );
        }
    }
}

pub(crate) fn card_title(text: &str, theme: Theme) -> Div {
    section_header(text.to_string(), theme)
        .px_4()
        .py_3()
        .border_b_1()
        .border_color(rgb(theme.border))
}

pub(crate) fn home_stat_card(label: &str, icon_name: &'static str, value: &str, theme: Theme) -> Div {
    card(theme)
        .flex_1()
        .p_4()
        .gap_1()
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .text_color(rgb(theme.muted_foreground))
                .child(icon(icon_name, theme.muted_foreground))
                .child(label.to_string()),
        )
        .child(
            div()
                .text_size(px(size::STAT_TEXT))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child(value.to_string()),
        )
}

fn home_shortcut(
    id: &'static str,
    icon_name: &'static str,
    label: &'static str,
    theme: Theme,
) -> crate::surfaces::Button {
    crate::surfaces::shortcut_button(id, label, theme).child(
        div()
            .w_full()
            .flex()
            .items_center()
            .gap_2()
            .child(icon(icon_name, theme.muted_foreground))
            .child(label),
    )
}

fn last_used(saved: &bookie_app_services::read_session::ConnectionSummary) -> Option<String> {
    let opened = saved.last_opened_at?;
    let seconds = chrono::Utc::now().signed_duration_since(opened).num_seconds().max(0);
    Some(format!(
        "Used {}",
        crate::editor::history_view::ago(seconds.unsigned_abs())
    ))
}

impl GridView {
    pub(crate) fn home_stats_row(&self, theme: Theme) -> Div {
        let (connections, connected, database_types) = home_stat_counts(
            &self.connections,
            self.live.as_ref().map(|live| live.driver_id.as_str()),
        );
        div()
            .flex()
            .gap_4()
            .child(home_stat_card(
                "Connections",
                "database",
                &connections.to_string(),
                theme,
            ))
            .child(home_stat_card("Connected", "plug", &connected.to_string(), theme))
            .child(home_stat_card(
                "Database types",
                "package",
                &database_types.to_string(),
                theme,
            ))
    }

    pub(crate) fn home_quick_start_card(&self, theme: Theme, cx: &mut Context<Self>) -> Div {
        let query = self
            .home_focus
            .search
            .as_ref()
            .map(|input| input.read(cx).content().trim().to_lowercase())
            .unwrap_or_default();
        let search = self
            .home_focus
            .search
            .clone()
            .filter(|_| self.connections.len() >= SEARCH_MIN_CONNECTIONS);
        let query = if search.is_some() { query } else { String::new() };
        card(theme).flex_1().child(card_title("Quick start", theme)).child(
            div()
                .p_2()
                .flex()
                .flex_col()
                .children(search.map(|input| div().pb_2().debug_selector(|| "home-search".into()).child(input)))
                .children(self.connections.iter().enumerate().filter_map(|(index, saved)| {
                    if !query.is_empty() {
                        let shown_name = self.connection_name_for_display(Some(saved.id), &saved.name);
                        if !connection_matches(saved, &shown_name, !self.privacy_mode, &query) {
                            return None;
                        }
                    }
                    let id = saved.id;
                    let focus = self.home_focus.rows.get(&id)?;
                    let bounds = focus.bounds.clone();
                    Some(
                        div()
                            .relative()
                            .on_prepaint(move |rect, _, _| bounds.set(rect))
                            .debug_selector(move || format!("home-connection-{index}"))
                            .flex()
                            .items_center()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .children(
                                        saved
                                            .color
                                            .as_deref()
                                            .and_then(bookie_app_services::read_session::connection_color_rgb)
                                            .map(|color| {
                                                crate::chrome::connection_dot(
                                                    color,
                                                    format!("home-connection-colour-{index}"),
                                                )
                                            }),
                                    )
                                    .child(
                                        button(
                                            ButtonKind::Ghost,
                                            ("saved-connection", index),
                                            if self.privacy_mode {
                                                format!(
                                                    "{} · {}",
                                                    self.connection_name_for_display(Some(id), &saved.name),
                                                    saved.driver_id
                                                )
                                            } else {
                                                connection_label(saved)
                                            },
                                            theme,
                                        )
                                        .track_focus(&focus.connect)
                                        .on_click(cx.listener(
                                            move |this, _, _, cx| {
                                                this.connect(bookie_gpui::live::Origin::Saved(id.to_string()), cx);
                                                cx.notify();
                                            },
                                        )),
                                    )
                                    .children(crate::chrome::environment_chip(saved.environment, theme))
                                    .when(!self.privacy_mode, |row| {
                                        row.child(
                                            crate::surfaces::truncated(
                                                ("saved-connection-place", index),
                                                connection_place(saved),
                                            )
                                            .text_size(px(size::TEXT_SMALL))
                                            .text_color(rgb(theme.muted_foreground)),
                                        )
                                    })
                                    .children(last_used(saved).map(|used| {
                                        div()
                                            .debug_selector(move || format!("home-connection-used-{index}"))
                                            .flex_none()
                                            .text_size(px(size::TEXT_SMALL))
                                            .text_color(rgb(theme.muted_foreground))
                                            .child(used)
                                    })),
                            )
                            .child(
                                icon_button(("edit-connection", index), "pencil", "Edit connection", theme)
                                    .track_focus(&focus.edit)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.edit_connection(id, cx);
                                    })),
                            ),
                    )
                }))
                .when(!self.catalog.tables.is_empty(), |section| {
                    section.child(
                        button(
                            ButtonKind::Ghost,
                            "quick-open",
                            format!(
                                "{} → {}",
                                self.catalog_connection_for_display(),
                                self.table_name_for_display(&self.catalog.grid_table)
                            ),
                            theme,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            let name = this.catalog.grid_table.clone();
                            this.open_table_named(&name, window, cx);
                            cx.notify();
                        })),
                    )
                }),
        )
    }

    pub(crate) fn home_shortcuts_card(&self, theme: Theme, cx: &mut Context<Self>) -> Div {
        card(theme)
            .w(px(size::SIDE_PANEL_WIDTH))
            .child(card_title("Shortcuts", theme))
            .child(
                div()
                    .p_2()
                    .flex()
                    .flex_col()
                    .child(home_shortcut("s-new", "plus", "New query", theme).on_click(cx.listener(
                        |this, _, window, cx| {
                            this.tabs.open_query();
                            this.sync_grid_owner();
                            if this.live.is_some() {
                                this.focus_editor = true;
                            } else {
                                window.focus(&this.focus, cx);
                            }
                            cx.notify();
                        },
                    )))
                    .child(
                        home_shortcut("s-status", "activity", "Connection status", theme).on_click(cx.listener(
                            |this, _, _, cx| {
                                this.show_status(cx);
                                cx.notify();
                            },
                        )),
                    )
                    .child(
                        home_shortcut("s-palette", "command", "Command palette", theme).on_click(cx.listener(
                            |this, _, window, cx| {
                                this.open_palette(window, cx);
                            },
                        )),
                    ),
            )
    }

    pub(crate) fn home_query_history_card(&self, theme: Theme) -> Div {
        let rows: Vec<(String, bool)> = self
            .history
            .iter()
            .map(|row| {
                (
                    format!(
                        "{} · {}",
                        self.privacy_text(&row.connection_name, "Connection"),
                        self.statement_preview_for_display(&row.query)
                    ),
                    row.succeeded,
                )
            })
            .collect();
        let content = if rows.is_empty() {
            list_state(ListState::Empty("No recent statements executed yet"), theme)
        } else {
            div()
                .p_2()
                .flex()
                .flex_col()
                .gap_1()
                .children(rows.into_iter().map(|(text, ok)| {
                    div()
                        .px_2()
                        .py_1()
                        .rounded(px(theme.radius))
                        .text_size(px(size::TEXT_SMALL))
                        .font_family("monospace")
                        .text_color(rgb(if ok { theme.foreground } else { theme.destructive }))
                        .child(text)
                }))
        };
        card(theme).child(card_title("Query history", theme)).child(content)
    }

    pub fn placeholder_page(&self, name: &str, theme: Theme) -> Div {
        div()
            .flex_1()
            .flex()
            .items_center()
            .justify_center()
            .text_color(rgb(theme.muted_foreground))
            .child(format!(
                "No data loaded for {name}. Select an active table or run a query."
            ))
    }

    pub(crate) fn status_shows_grid(&self) -> bool {
        self.on_table_tab()
            || (self.tabs.current() == &bookie_gpui::shell::Tab::Query
                && !self.run_tabs.slots.is_empty()
                && !self.private_activity_result())
    }

    pub(crate) fn status_count_text(&self, compact: bool) -> String {
        if compact || !self.status_shows_grid() {
            return String::new();
        }
        footer_columns(self.grid.source.columns().len())
    }

    pub fn status_bar(&mut self, theme: Theme, window_width: f32, cx: &mut Context<Self>) -> Stateful<Div> {
        #[cfg(test)]
        crate::render_probe::hit("status_bar");
        let compact = window_width < size::STATUS_COMPACT_WIDTH;
        let grid = self.status_shows_grid();
        let rows = self.status_count_text(compact);
        let sql = (grid && !compact)
            .then(|| self.grid.source.executed_sql())
            .flatten()
            .map(str::to_owned);
        let elapsed = grid
            .then(|| self.grid.source.load_elapsed())
            .flatten()
            .map(bookie_gpui::messages::format_elapsed);
        let count_rows = (grid && !self.grid_is_query && self.grid.source.is_partial()).then(|| {
            compact_button(ButtonKind::Ghost, "count-rows", "Count rows", theme)
                .tooltip("Count the rows of this table in the database")
                .on_click(cx.listener(|this, _, _, cx| this.count_table_rows(cx)))
        });
        let details = sql.map(|sql| {
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap_1()
                .child(
                    truncated(
                        "result-sql-preview",
                        self.privacy_text(&sql, "Statement hidden").to_owned(),
                    )
                    .max_w(px(size::STATUS_SQL_PREVIEW_WIDTH)),
                )
                .child(
                    compact_button(ButtonKind::Ghost, "copy-result-sql", "Copy SQL", theme)
                        .on_click(move |_, _, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(sql.clone()))),
                )
        });
        let connection_tooltip = self.connection_tooltip();
        let connection = div()
            .id("status-connection")
            .debug_selector(|| "status-connection".into())
            .min_w_0()
            .max_w(px(size::STATUS_CONNECTION_WIDTH))
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .tooltip(tip(connection_tooltip))
            .child(self.connection_chip_text());
        let filter = match (&self.grid.mode, grid) {
            (crate::Mode::Filtered { kept }, true) => Some(
                div()
                    .id("status-filter")
                    .debug_selector(|| "status-filter".into())
                    .flex_none()
                    .tooltip(tip(format!("{} matching rows", crate::thousands(kept.len() as u64))))
                    .child("Filter active"),
            ),
            _ => None,
        };
        let shown_status = footer_status(self.save.banner.as_ref(), &self.status);
        let status = truncated("status-text", self.status_for_display(&shown_status).to_owned())
            .flex_1()
            .text_color(rgb(theme.foreground));
        div()
            .id("status-bar")
            .debug_selector(|| "status-bar".into())
            .flex()
            .items_center()
            .gap_2()
            .flex_none()
            .h(px(STATUS_HEIGHT))
            .px_3()
            .overflow_hidden()
            .bg(rgb(theme.chrome))
            .border_t_1()
            .border_color(rgb(theme.border))
            .text_size(px(size::TEXT_SMALL))
            .text_color(rgb(theme.muted_foreground))
            .child(connection)
            .when(self.privacy_mode, |bar| bar.child("Privacy mode on"))
            .children(filter)
            .child(status)
            .children(details)
            .children(count_rows)
            .when(!compact && !self.private_activity_result(), |bar| {
                bar.children(self.selection_stats_segment(theme))
            })
            .children(elapsed.map(|time| div().flex_none().child(time)))
            .child(
                div()
                    .id("status-count")
                    .debug_selector(|| "status-count".into())
                    .flex_none()
                    .child(rows),
            )
            .child(self.notifications_indicator(theme, cx))
    }
}

fn home_stat_counts(
    connections: &[bookie_app_services::read_session::ConnectionSummary],
    live_driver: Option<&str>,
) -> (usize, usize, usize) {
    let database_types = connections
        .iter()
        .map(|connection| connection.driver_id.as_str())
        .chain(live_driver)
        .collect::<std::collections::HashSet<_>>()
        .len();
    (connections.len(), usize::from(live_driver.is_some()), database_types)
}

fn footer_status(banner: Option<&(String, bool)>, status: &str) -> String {
    match banner {
        Some((text, false)) => text.clone(),
        _ => status.to_owned(),
    }
}

const SEARCH_MIN_CONNECTIONS: usize = 4;

fn connection_matches(
    saved: &bookie_app_services::read_session::ConnectionSummary,
    shown_name: &str,
    include_place: bool,
    query: &str,
) -> bool {
    let place = if include_place {
        connection_place(saved)
    } else {
        String::new()
    };
    [shown_name, saved.driver_id.as_str(), place.as_str()]
        .iter()
        .any(|field| field.to_lowercase().contains(query))
}

pub(crate) fn connection_label(saved: &bookie_app_services::read_session::ConnectionSummary) -> String {
    format!("{} · {}", saved.name, saved.driver_id)
}

pub(crate) fn connection_place(saved: &bookie_app_services::read_session::ConnectionSummary) -> String {
    let place = connection_location(saved);
    let tags: Vec<String> = saved.tags.iter().map(|tag| format!("#{tag}")).collect();
    [place]
        .into_iter()
        .chain(saved.group.clone())
        .chain((!tags.is_empty()).then(|| tags.join(" ")))
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}

fn connection_location(saved: &bookie_app_services::read_session::ConnectionSummary) -> String {
    let location = &saved.location;
    let file_based = drivers_registry::default_registry()
        .get(&saved.driver_id)
        .is_some_and(|driver| driver.capabilities().is_file_based);
    let file_name = |path: &std::path::Path| {
        path.file_name().map_or_else(
            || path.display().to_string(),
            |name| name.to_string_lossy().into_owned(),
        )
    };
    if file_based {
        return file_name(std::path::Path::new(&location.database));
    }
    if let Some(socket) = &location.socket {
        return file_name(socket);
    }
    match (location.host.trim(), location.port) {
        ("", _) => String::new(),
        (host, 0) => host.to_string(),
        (host, port) => format!("{host}:{port}"),
    }
}

#[cfg(test)]
mod footer_status_tests {
    use super::footer_status;

    #[test]
    fn a_success_message_takes_the_footer_and_an_error_leaves_it_to_its_banner() {
        let saved = ("Saved 2 change(s)".to_string(), false);
        let failed = ("Could not save".to_string(), true);
        assert_eq!(footer_status(Some(&saved), "Row 1, Id"), "Saved 2 change(s)");
        assert_eq!(footer_status(Some(&failed), "Row 1, Id"), "Row 1, Id");
        assert_eq!(footer_status(None, "Row 1, Id"), "Row 1, Id");
    }
}

fn footer_columns(columns: usize) -> String {
    bookie_gpui::messages::plural(columns, "column", "columns")
}

#[cfg(test)]
mod footer_tests {
    use super::{footer_columns, home_stat_counts};

    #[test]
    fn the_footer_counts_columns_without_repeating_the_row_count() {
        assert_eq!(footer_columns(8), "8 columns");
        assert_eq!(footer_columns(1), "1 column");
    }

    #[test]
    fn home_stats_count_saved_connections_live_connections_and_database_types() {
        let saved = ["postgres", "postgres"].map(|driver_id| bookie_app_services::read_session::ConnectionSummary {
            id: uuid::Uuid::default(),
            name: String::new(),
            driver_id: driver_id.into(),
            read_only: false,
            environment: bookie_core::Environment::Local,
            color: None,
            group: None,
            tags: Vec::new(),
            location: Default::default(),
            last_opened_at: None,
        });

        assert_eq!(home_stat_counts(&[], None), (0, 0, 0));
        assert_eq!(home_stat_counts(&[], Some("sqlite")), (0, 1, 1));
        assert_eq!(home_stat_counts(&saved, None), (2, 0, 1));
        assert_eq!(home_stat_counts(&saved, Some("postgres")), (2, 1, 1));
    }
}

#[cfg(test)]
mod connection_label_tests {
    use bookie_app_services::read_session::{ConnectionLocation, ConnectionSummary};

    use super::{connection_label, connection_place, last_used};

    #[test]
    fn last_use_reads_as_a_short_relative_time() {
        let mut saved = summary("postgres", ConnectionLocation::default());
        assert_eq!(last_used(&saved), None);
        saved.last_opened_at = Some(chrono::Utc::now() - chrono::Duration::hours(2));
        assert_eq!(last_used(&saved).as_deref(), Some("Used 2 h ago"));
        saved.last_opened_at = Some(chrono::Utc::now() + chrono::Duration::hours(1));
        assert_eq!(
            last_used(&saved).as_deref(),
            Some("Used just now"),
            "a clock skew does not go negative"
        );
    }

    fn summary(driver_id: &str, location: ConnectionLocation) -> ConnectionSummary {
        ConnectionSummary {
            id: uuid::Uuid::nil(),
            name: "orders".into(),
            driver_id: driver_id.into(),
            read_only: false,
            environment: bookie_core::Environment::Local,
            color: None,
            group: None,
            tags: Vec::new(),
            location,
            last_opened_at: None,
        }
    }

    fn network(host: &str, port: u16) -> ConnectionLocation {
        ConnectionLocation {
            host: host.into(),
            port,
            ..Default::default()
        }
    }

    #[test]
    fn identical_names_are_told_apart_by_their_host_port_or_file() {
        assert_eq!(
            connection_place(&summary("postgres", network("db1.example.com", 5432))),
            "db1.example.com:5432"
        );
        assert_eq!(
            connection_place(&summary("postgres", network("db2.example.com", 5432))),
            "db2.example.com:5432"
        );
        assert_eq!(connection_place(&summary("redis", network("cache", 0))), "cache");
        let file = ConnectionLocation {
            database: "/home/user/data/shop.sqlite".into(),
            ..Default::default()
        };
        assert_eq!(connection_place(&summary("sqlite", file)), "shop.sqlite");
    }

    #[test]
    fn a_socket_shows_its_file_and_an_unknown_location_shows_nothing() {
        let socket = ConnectionLocation {
            socket: Some("/var/run/postgresql/.s.PGSQL.5432".into()),
            ..Default::default()
        };
        assert_eq!(connection_place(&summary("postgres", socket)), ".s.PGSQL.5432");
        assert_eq!(
            connection_place(&summary("postgres", ConnectionLocation::default())),
            ""
        );
    }

    #[test]
    fn the_button_label_stays_short_so_it_is_not_cut_off() {
        assert_eq!(
            connection_label(&summary("postgres", network("db1.example.com", 5432))),
            "orders · postgres"
        );
    }

    #[test]
    fn a_connection_shows_its_group_and_tags_after_its_place() {
        let mut saved = summary(
            "postgres",
            ConnectionLocation {
                host: "db".into(),
                port: 5432,
                ..ConnectionLocation::default()
            },
        );
        assert_eq!(connection_place(&saved), "db:5432");
        saved.group = Some("work/prod".into());
        saved.tags = vec!["billing".into(), "eu".into()];
        assert_eq!(connection_place(&saved), "db:5432 · work/prod · #billing #eu");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    #[gpui::test]
    fn home_activates_the_selected_id_when_connection_names_match(cx: &mut TestAppContext) {
        let (view, cx) = crate::ui_tests::open(cx);
        let paths = [crate::ui_tests::test_kit::orders(), crate::ui_tests::test_kit::orders()];
        let saved = paths.each_ref().map(|path| {
            let mut connection = bookie_app_services::scripted_driver::saved_connection();
            connection.name = "Orders".into();
            connection.driver_id = "sqlite".into();
            connection.database = path.to_string_lossy().into_owned();
            connection
        });
        let requested = saved[1].id;
        let config = bookie_app_services::config_io::xdg_config_path("connections.json").unwrap();
        std::fs::create_dir_all(config.parent().unwrap()).unwrap();
        std::fs::write(
            config,
            serde_json::to_vec(&serde_json::json!({"version": 2, "connections": saved})).unwrap(),
        )
        .unwrap();
        let connections =
            bookie_app_services::service_runtime::block_on(bookie_app_services::read_session::list_saved_connections())
                .unwrap();
        view.update(cx, |view, cx| {
            view.tabs.open_home();
            view.connections = connections;
            cx.notify();
        });
        use gpui_kit::test::TestWindowExt as _;
        cx.run_until_parked();
        cx.update(|window, cx| window.render_frame(cx));
        let row = cx.debug_bounds("home-connection-1").expect("second saved row");
        cx.simulate_click(gpui::point(row.origin.x + px(24.0), row.center().y), Default::default());
        crate::ui_tests::test_kit::until(&view, cx, "the selected SQLite connection opens", |view| {
            view.saved_connection_id() == Some(requested)
        });
    }
}
