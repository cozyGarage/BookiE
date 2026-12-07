use gpui::TestAppContext;
use gpui_kit::test::TestWindowExt;

use crate::live_ui_tests::open_live;
use crate::ui_tests::test_kit::{NARROW, WIDE};

#[gpui::test]
fn privacy_hides_sidebar_field_failure_and_restores_it(cx: &mut TestAppContext) {
    use gpui_kit::test::TestQueryExt as _;

    let (view, cx, _orders) = open_live(cx);
    let error = "fixture-user@private-db.example:56789 field failure";
    view.update(cx, |view, cx| {
        view.catalog.tables = vec![
            bookie_core::TableInfo {
                schema: None,
                name: "orders".into(),
            },
            bookie_core::TableInfo {
                schema: None,
                name: "products".into(),
            },
        ];
        view.sidebar.fields.push((
            bookie_core::TableInfo {
                schema: None,
                name: "orders".into(),
            },
            crate::sidebar_state::FieldState::Failed(error.into()),
        ));
        view.sidebar.fields.push((
            bookie_core::TableInfo {
                schema: None,
                name: "products".into(),
            },
            crate::sidebar_state::FieldState::Failed("second private failure".into()),
        ));
        cx.notify();
    });
    for privacy in [false, true, false] {
        view.update(cx, |view, cx| {
            view.privacy_mode = privacy;
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.render_frame(cx);
            assert_eq!(window.try_find_by_label(error).is_some(), !privacy);
            assert_eq!(window.try_find_by_label("second private failure").is_some(), !privacy);
            assert_eq!(
                window.find_all_by_label("Could not load fields").len(),
                if privacy { 2 } else { 0 }
            );
        });
    }
}

#[gpui::test]
fn sidebar_header_only_shows_available_actions(cx: &mut TestAppContext) {
    let (_, cx, _orders) = open_live(cx);
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    assert!(cx.debug_bounds("header-collapse-all").is_some());
    assert!(cx.debug_bounds("collapse-sidebar").is_some());
    assert!(cx.debug_bounds("header-new-folder").is_none());
    assert!(cx.debug_bounds("header-refresh").is_none());
}

#[gpui::test]
fn sidebar_connection_menu_offers_saved_profiles_and_uses_the_switch_guard(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_live(cx);
    let id = uuid::Uuid::new_v4();
    view.update(cx, |view, cx| {
        view.connections = vec![bookie_app_services::read_session::ConnectionSummary {
            id,
            name: "/tmp/bookie-test/orders.sqlite".into(),
            driver_id: "sqlite".into(),
            read_only: false,
            environment: bookie_core::Environment::Dev,
            color: None,
            group: None,
            tags: Vec::new(),
            location: Default::default(),
            last_opened_at: None,
        }];
        view.save.busy = true;
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    let trigger = bounds(cx, "sidebar-connection-switcher");
    let name = view.read_with(cx, |view, _| {
        view.live
            .as_deref()
            .and_then(|live| live.saved.as_ref())
            .map_or("Connections".to_string(), |(_, name)| name.clone())
    });
    use gpui_kit::test::TestQueryExt as _;
    let switcher = cx.update(|window, _| window.find_by_label(&format!("{name}, Connected. Choose connection")));
    assert_eq!(switcher.description(), Some(format!("{name} · Connected").as_str()));
    let collapse = bounds(cx, "header-collapse-all");
    assert!(trigger.origin.x + trigger.size.width <= collapse.origin.x);
    assert!(cx.debug_bounds("connection-connected").is_some());
    cx.simulate_click(trigger.center(), Default::default());
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    let entry = cx
        .debug_bounds("sidebar-connection-entry")
        .expect("the menu shows the other saved profile");
    assert!(cx.debug_bounds("connection-disconnected").is_some());
    cx.update(|window, _| assert!(window.try_find_by_label("orders.sqlite · Disconnected").is_some()));
    cx.simulate_click(entry.center(), Default::default());
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert!(view.status.contains("A save is running"));
        assert!(view.live.is_some());
    });
}

fn bounds(cx: &mut gpui::VisualTestContext, selector: &'static str) -> gpui::Bounds<gpui::Pixels> {
    cx.debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} is rendered"))
}

#[gpui::test]
fn the_filter_indicator_survives_status_changes_and_clears_with_the_filter(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_live(cx);
    view.update(cx, |view, cx| {
        view.tabs.open_table(&bookie_core::TableInfo {
            schema: None,
            name: "orders".into(),
        });
        view.set_mode(
            crate::Mode::Filtered {
                kept: std::sync::Arc::new(vec![0]),
            },
            cx,
        );
        view.status = "Row 1".into();
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    assert!(cx.debug_bounds("status-filter").is_some());
    view.update(cx, |view, cx| {
        view.set_mode(crate::Mode::All, cx);
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    assert!(cx.debug_bounds("status-filter").is_none());
}

#[gpui::test]
fn a_long_status_message_never_overlaps_the_status_chips(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_live(cx);
    view.update(cx, |view, cx| {
        view.tabs.open_table(&bookie_core::TableInfo {
            schema: None,
            name: "orders".into(),
        });
        view.set_mode(
            crate::Mode::Filtered {
                kept: std::sync::Arc::new(vec![0]),
            },
            cx,
        );
    });
    for width in [WIDE, NARROW] {
        cx.simulate_resize(gpui::size(gpui::px(width), gpui::px(800.0)));
        view.update(cx, |view, cx| {
            view.status = "The statement failed: ".to_string() + &"a very long database message ".repeat(40);
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.render_frame(cx));
        let bar = bounds(cx, "status-bar");
        let connection = bounds(cx, "status-connection");
        let filter = bounds(cx, "status-filter");
        let text = bounds(cx, "status-text");
        let rows = bounds(cx, "status-count");
        assert!(
            connection.origin.x + connection.size.width <= filter.origin.x,
            "{width}: {connection:?} {filter:?}"
        );
        assert!(
            filter.origin.x + filter.size.width <= text.origin.x,
            "{width}: {filter:?} {text:?}"
        );
        assert!(
            text.origin.x + text.size.width <= rows.origin.x,
            "{width}: {text:?} {rows:?}"
        );
        assert!(
            rows.origin.x + rows.size.width <= bar.origin.x + bar.size.width,
            "{width}: {rows:?} {bar:?}"
        );
    }
}

#[gpui::test]
fn the_connection_chip_shows_the_server_version_after_it_loads(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_live(cx);
    view.update(cx, |view, cx| view.request_connection_info(cx));
    cx.run_until_parked();
    let chip = view.read_with(cx, |view, cx| view.connection_chip_text(cx));
    assert!(
        chip.starts_with("SQLite 3."),
        "the version leads so truncation cannot hide it: {chip}"
    );
    assert!(!chip.contains("sqlite ·"), "{chip}");
    let tooltip = view.read_with(cx, |view, cx| view.connection_tooltip(cx));
    assert!(tooltip.contains("Round trip:"), "{tooltip}");
}

#[gpui::test]
fn an_empty_query_does_not_display_the_previous_table(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_live(cx);
    let table_origin = view.read_with(cx, |view, cx| view.grid(cx).source.origin());
    view.update(cx, |view, cx| {
        view.tabs.open_query();
        view.sync_grid_owner(cx);
        cx.notify();
    });
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert_eq!(view.grid(cx).source.origin(), "Query");
        assert!(view.status.is_empty());
        assert_eq!(view.dataset_count(cx), 0);
    });
    cx.update(|window, cx| window.render_frame(cx));
    assert!(cx.debug_bounds("status-page").is_none());
    view.update(cx, |view, cx| {
        view.add_run(None, cx);
        view.close_run(0, cx);
        cx.notify();
    });
    view.read_with(cx, |view, cx| {
        assert_eq!(view.grid(cx).source.origin(), "Query");
        assert_eq!(view.dataset_count(cx), 0);
    });
    view.update(cx, |view, cx| {
        let index = view
            .tabs
            .items
            .iter()
            .position(|tab| matches!(tab, bookie_gpui::shell::Tab::Table(_)))
            .unwrap();
        view.tabs.active = index;
        view.sync_grid_owner(cx);
        cx.notify();
    });
    view.read_with(cx, |view, cx| assert_eq!(view.grid(cx).source.origin(), table_origin));
}

#[gpui::test]
fn sidebar_tables_show_size_and_a_reported_zero_estimate(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_live(cx);
    cx.simulate_resize(gpui::size(gpui::px(1400.0), gpui::px(900.0)));
    view.update(cx, |view, cx| {
        view.table_sizes = bookie_app_services::table_sizes::SizeIndex::new(vec![bookie_core::TableSize {
            comment: None,
            estimated_rows: Some(0),
            schema: None,
            name: "orders".into(),
            bytes: 5 * 1024 * 1024,
        }]);
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    assert!(
        cx.debug_bounds("sidebar-size-orders").is_some(),
        "orders shows its size"
    );
    assert!(cx.debug_bounds("sidebar-estimate-orders").is_some());
}

#[gpui::test]
fn a_query_tab_without_results_shows_the_connection_not_the_table(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_live(cx);
    view.update(cx, |view, cx| {
        view.tabs.open_query();
        view.sync_grid_owner(cx);
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    assert!(cx.debug_bounds("status-page").is_none(), "no page size on a query tab");
    let (chip, connection) = view.read_with(cx, |view, cx| {
        (view.connection_chip_text(cx), view.catalog.connection.clone())
    });
    assert_eq!(
        chip, connection,
        "a query tab shows the connection, not the table's origin"
    );
    let rows = view.read_with(cx, |view, cx| view.status_count_text(false, cx));
    assert!(!rows.contains("rows"), "no row count before a query ran: {rows}");
}

#[gpui::test]
fn the_empty_results_keycaps_line_up_in_one_column(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_live(cx);
    cx.simulate_resize(gpui::size(gpui::px(1400.0), gpui::px(900.0)));
    view.update(cx, |view, cx| {
        view.tabs.open_query();
        view.sync_grid_owner(cx);
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    let caps: Vec<_> = ["Ctrl+Enter", "Ctrl+Shift+Enter", "Ctrl+Shift+P"]
        .into_iter()
        .map(|keys| bounds(cx, Box::leak(format!("shortcut-keycap-{keys}").into_boxed_str())))
        .collect();
    assert!(
        caps.windows(2)
            .all(|pair| pair[0].origin.x == pair[1].origin.x && pair[0].size.width == pair[1].size.width),
        "{caps:?}"
    );
}

#[gpui::test]
fn a_failed_filter_save_reaches_the_notification_centre_unread(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_live(cx);
    let before = view.read_with(cx, |view, _| view.notices.unread());
    view.update(cx, |view, _| view.report_failure("save the filter", "the disk is full"));
    view.read_with(cx, |view, _| {
        assert_eq!(view.notices.unread(), before + 1);
        let notice = &view.notices.items[0];
        assert_eq!(notice.kind, crate::notifications::NoticeKind::Error);
        assert!(!notice.read);
        assert_eq!(view.status, notice.text, "the status line shows the same failure");
    });
}

#[gpui::test]
fn privacy_masks_live_connection_details_without_losing_session_metadata(cx: &mut TestAppContext) {
    use bookie_app_services::connection_details::ConnectionDetails;
    use bookie_gpui::live::ServerInfo;

    let (view, cx, _orders) = open_live(cx);
    let name = "fixture-user@private-db.example";
    let database = "private_catalog";
    let endpoint = "private-db.example:56789";
    view.update(cx, |view, cx| {
        view.tabs.open_query();
        view.catalog.connection = name.into();
        view.catalog.database = database.into();
        view.connection_info = Some(ServerInfo {
            version: None,
            round_trip: None,
            details: Some(ConnectionDetails {
                endpoint: endpoint.into(),
                database: database.into(),
                ssh_hops: 2,
                tls: "Verify Full".into(),
            }),
        });
        cx.notify();
    });
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert_eq!(view.connection_chip_text(cx), name);
        let tooltip = view.connection_tooltip(cx);
        assert!(tooltip.contains(endpoint) && tooltip.contains(database), "{tooltip}");
    });

    view.update(cx, |view, cx| {
        view.privacy_mode = true;
        cx.notify();
    });
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert_eq!(view.connection_chip_text(cx), "Connection");
        let tooltip = view.connection_tooltip(cx);
        assert_eq!(tooltip, "Connection\nSSH: 2 hops\nTLS: Verify Full");
        assert_eq!(view.catalog.connection, name);
        assert_eq!(view.catalog.database, database);
        assert_eq!(
            view.connection_info
                .as_ref()
                .unwrap()
                .details
                .as_ref()
                .unwrap()
                .endpoint,
            endpoint
        );
    });
}

#[gpui::test]
fn privacy_replaces_a_saved_endpoint_in_an_open_connection_menu(cx: &mut TestAppContext) {
    use bookie_app_services::read_session::ConnectionSummary;
    use gpui_kit::test::TestQueryExt as _;

    let (view, cx, _orders) = open_live(cx);
    let name = "fixture-user@private-db.example";
    view.update(cx, |view, cx| {
        view.connections = vec![ConnectionSummary {
            id: uuid::Uuid::new_v4(),
            name: name.into(),
            driver_id: "postgres".into(),
            read_only: false,
            environment: bookie_core::Environment::Dev,
            color: None,
            group: None,
            tags: Vec::new(),
            location: Default::default(),
            last_opened_at: None,
        }];
        cx.notify();
    });
    cx.run_until_parked();
    let trigger = bounds(cx, "sidebar-connection-switcher").center();
    cx.simulate_click(trigger, Default::default());
    cx.run_until_parked();
    let raw = format!("{name} · Disconnected");
    cx.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find_by_label(&raw).is_some());
    });

    view.update(cx, |view, cx| {
        view.privacy_mode = true;
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find_by_label(&raw).is_none());
    });
    if cx.debug_bounds("sidebar-connection-entry").is_none() {
        let trigger = bounds(cx, "sidebar-connection-switcher").center();
        cx.simulate_click(trigger, Default::default());
        cx.run_until_parked();
    }
    cx.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find_by_label("Connection 1 · Disconnected").is_some());
    });
    view.read_with(cx, |view, _| assert_eq!(view.connections[0].name, name));
}

#[gpui::test]
fn privacy_hides_retained_failure_text_until_disabled(cx: &mut TestAppContext) {
    use gpui_kit::test::TestQueryExt as _;

    let (view, cx) = crate::ui_tests::open(cx);
    let error = "fixture-user@private-db.example:56789 rejected private_catalog";
    let raw = format!("Could not connect: {error}");
    view.update(cx, |view, cx| {
        view.report_failure("connect", error);
        cx.notify();
    });
    cx.run_until_parked();
    let bell = bounds(cx, "notifications").center();
    cx.simulate_click(bell, Default::default());
    cx.run_until_parked();
    for privacy in [false, true, false] {
        view.update(cx, |view, cx| {
            view.privacy_mode = privacy;
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.render_frame(cx);
            assert_eq!(window.try_find_by_label(&raw).is_some(), !privacy);
            assert_eq!(
                window.try_find_by_label("Action failed. Details hidden").is_some(),
                privacy
            );
        });
        view.read_with(cx, |view, _| assert_eq!(view.notices.items[0].text, raw));
    }
}

#[gpui::test]
fn privacy_hides_the_export_dialog_schema_without_changing_the_target(cx: &mut TestAppContext) {
    use gpui_kit::test::TestQueryExt as _;

    let (view, cx) = crate::ui_tests::open(cx);
    let table = bookie_core::TableInfo {
        name: "items".into(),
        schema: Some("private_export_schema".into()),
    };
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.tabs.open_table(&table);
            view.catalog.grid_table = table.clone();
            view.grid_is_query = false;
            view.open_export_file_bar(cx);
        });
    });
    view.read_with(cx, |view, _| assert!(view.export.file.open));
    for privacy in [false, true, false] {
        view.update(cx, |view, cx| {
            view.privacy_mode = privacy;
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.render_frame(cx);
            let elements = window.elements();
            let has_title = |title| {
                elements
                    .iter()
                    .any(|element| element.role() == Some(gpui::Role::Label) && element.value() == Some(title))
            };
            assert!(has_title(if privacy {
                "Export table items"
            } else {
                "Export table private_export_schema.items"
            }));
            assert!(!has_title(if privacy {
                "Export table private_export_schema.items"
            } else {
                "Export table items"
            }));
        });
        view.read_with(cx, |view, _| assert_eq!(view.catalog.grid_table, table));
    }
}
