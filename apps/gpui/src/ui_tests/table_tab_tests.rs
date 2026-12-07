use gpui::{TestAppContext, VisualTestContext};

use crate::GridView;
use crate::ui_tests::live_ui_tests::sqlite_fixture;
use crate::ui_tests::open;
use bookie_gpui::model::Cell;
use bookie_gpui::shell::{Tab, table_info};

fn settle(cx: &mut VisualTestContext) {
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
}

fn tab_index(view: &gpui::Entity<GridView>, cx: &mut VisualTestContext, name: &str) -> usize {
    view.read_with(cx, |view, _| {
        view.tabs
            .items
            .iter()
            .position(|tab| *tab == Tab::Table(table_info(name)))
            .expect("table tab")
    })
}

fn select(view: &gpui::Entity<GridView>, cx: &mut VisualTestContext, name: &str) {
    let index = tab_index(view, cx, name);
    cx.update(|window, cx| view.update(cx, |view, cx| view.select_tab(index, window, cx)));
    settle(cx);
}

fn open_table(view: &gpui::Entity<GridView>, cx: &mut VisualTestContext, name: &str) {
    let table = table_info(name);
    cx.update(|window, cx| view.update(cx, |view, cx| view.open_table_named(&table, window, cx)));
    settle(cx);
}

fn connected(
    cx: &mut TestAppContext,
) -> (
    crate::ui_tests::live_ui_tests::SqliteFixture,
    gpui::Entity<GridView>,
    &mut VisualTestContext,
) {
    let fixture = sqlite_fixture(&[
        "CREATE TABLE alpha (id INTEGER, name TEXT)",
        "INSERT INTO alpha VALUES (1, 'Ada'), (2, 'Grace'), (3, 'Linus')",
        "CREATE TABLE beta (id INTEGER, name TEXT)",
        "INSERT INTO beta VALUES (10, 'x'), (20, 'y'), (30, 'z')",
        "CREATE TABLE gamma (id INTEGER)",
        "INSERT INTO gamma VALUES (7)",
    ]);
    let (view, cx) = open(cx);
    let origin = bookie_gpui::live::Origin::File(fixture.0.clone());
    cx.update(|_, cx| view.update(cx, |view, cx| view.connect(origin, cx)));
    settle(cx);
    view.read_with(cx, |view, _| {
        assert_eq!(*view.grid_table(), table_info("alpha"), "{}", view.status)
    });
    (fixture, view, cx)
}

#[gpui::test]
fn two_table_tabs_keep_their_own_page_selection_filter_and_edits_without_reloading(cx: &mut TestAppContext) {
    let (_fixture, view, cx) = connected(cx);
    open_table(&view, cx, "beta");
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.update_grid(cx, |grid| {
                grid.pager = grid.pager.resized(1);
                grid.pager.next();
                grid.selection = Some(crate::Selection::after_click(None, 1, false));
                grid.cell_cursor = Some(bookie_results::grid_cursor::Cursor { row: 0, column: 1 });
            });
            view.update_filters(cx, |filters| filters.filter_visible = true);
            view.update_cell_edit(cx, |edit| edit.edits.insert((1, 1), Cell::Text("beta draft".into())));
        })
    });
    let loads = view.read_with(cx, |view, _| view.loads.generation);
    select(&view, cx, "alpha");
    view.read_with(cx, |view, cx| {
        assert_eq!(*view.grid_table(), table_info("alpha"));
        assert_eq!(
            view.loads.generation, loads,
            "switching to a loaded tab does not reload it"
        );
        assert_eq!(view.grid(cx).source.row(0)[1], Cell::Text("Ada".into()));
        assert!(view.grid(cx).selection.is_none());
        assert!(!view.filters(cx).filter_visible);
        assert!(view.cell_edit(cx).edits.is_empty());
    });
    select(&view, cx, "beta");
    view.read_with(cx, |view, cx| {
        assert_eq!(*view.grid_table(), table_info("beta"));
        assert_eq!(view.loads.generation, loads, "switching back does not reload either");
        let grid = view.grid(cx);
        assert_eq!(grid.pager.rows(), 1);
        assert_eq!(grid.pager.page(), 1);
        assert_eq!(grid.selection, Some(crate::Selection::after_click(None, 1, false)));
        assert_eq!(
            grid.cell_cursor,
            Some(bookie_results::grid_cursor::Cursor { row: 0, column: 1 })
        );
        assert!(view.filters(cx).filter_visible);
        assert_eq!(
            view.cell_edit(cx).edits.get(&(1, 1)),
            Some(&Cell::Text("beta draft".into()))
        );
    });
}

#[gpui::test]
fn a_table_load_that_lands_after_switching_tabs_fills_only_its_own_tab(cx: &mut TestAppContext) {
    let (_fixture, view, cx) = connected(cx);
    open_table(&view, cx, "beta");
    let alpha_source = view.read_with(cx, |view, cx| {
        view.table_pane_for(&table_info("alpha"))
            .unwrap()
            .read(cx)
            .view
            .source
            .clone()
    });
    let gamma = table_info("gamma");
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.open_table_named(&gamma, window, cx);
            let alpha = view
                .tabs
                .items
                .iter()
                .position(|tab| *tab == Tab::Table(table_info("alpha")))
                .unwrap();
            view.select_tab(alpha, window, cx);
        })
    });
    settle(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(*view.grid_table(), table_info("alpha"));
        assert!(std::sync::Arc::ptr_eq(&view.grid(cx).source, &alpha_source));
        let gamma = view
            .table_pane_for(&table_info("gamma"))
            .expect("gamma got its own grid");
        assert_eq!(gamma.read(cx).view.source.row(0)[0], Cell::Int(7));
        let beta = view.table_pane_for(&table_info("beta")).unwrap();
        assert_eq!(beta.read(cx).view.source.total(), 3);
        assert!(view.tabs.items.contains(&Tab::Table(table_info("gamma"))));
    });
}

#[gpui::test]
fn a_restored_tab_loads_when_first_shown_and_again_after_its_load_was_cancelled(cx: &mut TestAppContext) {
    let (_fixture, view, cx) = connected(cx);
    view.update(cx, |view, _| view.tabs.items.push(Tab::Table(table_info("beta"))));
    view.read_with(cx, |view, _| {
        assert!(view.table_pane_for(&table_info("beta")).is_none())
    });
    let index = tab_index(&view, cx, "beta");
    let gamma = table_info("gamma");
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.select_tab(index, window, cx);
            view.open_table_named(&gamma, window, cx);
        })
    });
    settle(cx);
    view.read_with(cx, |view, _| {
        assert_eq!(*view.grid_table(), table_info("gamma"));
        assert!(
            view.table_pane_for(&table_info("beta")).is_none(),
            "the cancelled load leaves no half-filled grid"
        );
    });
    select(&view, cx, "beta");
    view.read_with(cx, |view, cx| {
        assert_eq!(*view.grid_table(), table_info("beta"));
        assert_eq!(view.tabs.current(), &Tab::Table(table_info("beta")));
        assert_eq!(view.grid(cx).source.total(), 3);
    });
}

#[gpui::test]
fn closing_a_table_tab_with_edits_is_refused_while_other_tabs_close(cx: &mut TestAppContext) {
    let (_fixture, view, cx) = connected(cx);
    open_table(&view, cx, "beta");
    open_table(&view, cx, "gamma");
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.table_pane_for(&table_info("alpha"))
                .unwrap()
                .update(cx, |pane, _| {
                    pane.cell_edit.edits.insert((0, 1), Cell::Text("kept".into()));
                });
        })
    });
    let alpha = tab_index(&view, cx, "alpha");
    view.update(cx, |view, cx| view.close_tab(alpha, cx));
    view.read_with(cx, |view, _| {
        assert!(view.tabs.items.contains(&Tab::Table(table_info("alpha"))));
        assert!(view.table_pane_for(&table_info("alpha")).is_some());
        assert!(view.status.contains("before closing the tab"), "{}", view.status);
    });
    let beta = tab_index(&view, cx, "beta");
    view.update(cx, |view, cx| view.close_tab(beta, cx));
    view.read_with(cx, |view, cx| {
        assert!(view.table_pane_for(&table_info("beta")).is_none());
        assert_eq!(view.panes(cx).count(), 3);
        assert!(view.needs_close_confirmation(cx));
        assert_eq!(*view.grid_table(), table_info("gamma"));
    });
}

#[gpui::test]
fn a_post_save_reload_fills_the_saved_tab_even_when_another_tab_is_shown(cx: &mut TestAppContext) {
    let path = crate::ui_tests::test_kit::orders();
    let (view, cx) = crate::save_ui_tests::saving_view(cx, &path);
    let orders = table_info("orders");
    let customers = table_info("customers");
    let before = view.read_with(cx, |view, cx| view.grid(cx).source.clone());
    cx.update(|window, cx| view.update(cx, |view, cx| view.open_table_named(&customers, window, cx)));
    crate::save_ui_tests::settle_saving(cx);
    let shown = view.read_with(cx, |view, cx| {
        assert_eq!(view.grid_table(), &customers);
        view.grid(cx).source.clone()
    });
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.table_pane_for(&orders).unwrap().update(cx, |pane, _| {
                pane.cell_edit.edits.insert((0, 1), Cell::Text("saved".into()));
            });
            view.reload_after_save(orders.clone(), "Saved 1 change".into(), cx);
        })
    });
    crate::save_ui_tests::settle_saving(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(view.grid_table(), &customers, "the shown tab stays");
        assert!(std::sync::Arc::ptr_eq(&view.grid(cx).source, &shown));
        let saved = view.table_pane_for(&orders).unwrap().read(cx);
        assert!(
            !std::sync::Arc::ptr_eq(&saved.view.source, &before),
            "the saved tab was reloaded"
        );
        assert!(saved.cell_edit.edits.is_empty());
        assert_eq!(saved.view.source.total(), 6);
        assert!(!view.save.busy);
    });
}

#[gpui::test]
fn a_save_whose_tab_was_closed_drops_its_checks_instead_of_blaming_another_table(cx: &mut TestAppContext) {
    let path = crate::ui_tests::test_kit::orders();
    let (view, cx) = crate::save_ui_tests::saving_view(cx, &path);
    let orders = table_info("orders");
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.save.checks.push(bookie_gpui::save_check::CellCheck {
                key: vec![("id".into(), Cell::Int(1))],
                column: "customer".into(),
                value: Cell::Text("Expected customer".into()),
            });
            view.tabs.open_home();
            view.tabs
                .items
                .retain(|tab| !matches!(tab, crate::Tab::Table(table) if *table == orders));
            view.drop_closed_table_panes();
            assert!(view.table_pane_for(&orders).is_none());
            view.reload_after_save(orders.clone(), "Saved 1 change".into(), cx);
        })
    });
    crate::save_ui_tests::settle_saving(cx);
    view.read_with(cx, |view, _| {
        assert!(view.save.checks.is_empty(), "the checks do not wait for another table");
        assert!(!view.save.busy);
        assert!(
            view.status.contains("was closed before its rows could be read back"),
            "{}",
            view.status
        );
    });
}

fn run_query_text(view: &gpui::Entity<GridView>, cx: &mut VisualTestContext, sql: &str, runs: usize) {
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.sql_input(cx)
                .update(cx, |input, cx| input.set_value(sql, window, cx));
            view.run_query(cx);
        })
    });
    crate::ui_tests::test_kit::until_with_context(view, cx, "the query result", move |view, cx| {
        !view.query_running() && view.runs(cx).slots.len() == runs
    });
}

#[gpui::test]
fn the_query_tab_keeps_its_editor_runs_and_result_across_a_table_tab_switch(cx: &mut TestAppContext) {
    let (_fixture, view, cx) = connected(cx);
    cx.update(|window, cx| view.update(cx, |view, cx| view.open_query_tab(window, cx)));
    run_query_text(&view, cx, "SELECT id FROM alpha ORDER BY id", 1);
    let sql = "SELECT name FROM beta ORDER BY id";
    run_query_text(&view, cx, sql, 2);
    let shown = view.read_with(cx, |view, cx| {
        assert_eq!(view.runs(cx).active, 1);
        view.query_pane(cx).read(cx).view.source.clone()
    });
    select(&view, cx, "alpha");
    view.read_with(cx, |view, cx| {
        assert_eq!(*view.grid_table(), table_info("alpha"));
        assert_eq!(view.grid(cx).source.row(0)[1], Cell::Text("Ada".into()));
    });
    let query = view.read_with(cx, |view, _| view.tabs.items.iter().position(|tab| *tab == Tab::Query));
    let query = query.expect("query tab");
    cx.update(|window, cx| view.update(cx, |view, cx| view.select_tab(query, window, cx)));
    settle(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(view.sql_input(cx).read(cx).value().as_ref(), sql);
        let runs = view.runs(cx);
        assert_eq!(runs.slots.len(), 2);
        assert_eq!(runs.active, 1);
        assert!(std::sync::Arc::ptr_eq(&view.grid(cx).source, &shown));
        assert!(
            runs.slots[1]
                .source
                .as_ref()
                .is_some_and(|source| std::sync::Arc::ptr_eq(source, &shown))
        );
        assert_eq!(view.grid(cx).source.row(0), vec![Cell::Text("x".into())]);
    });
}

#[gpui::test]
fn closing_an_active_table_tab_with_an_open_form_is_refused_without_closing_other_tabs(cx: &mut TestAppContext) {
    let path = crate::ui_tests::test_kit::orders();
    let (view, cx) = crate::save_ui_tests::saving_view(cx, &path);
    open_table(&view, cx, "customers");
    select(&view, cx, "orders");
    cx.update(|_, cx| view.update(cx, |view, cx| view.open_insert_form(cx)));
    crate::save_ui_tests::settle_saving(cx);

    let orders = tab_index(&view, cx, "orders");
    let customers = tab_index(&view, cx, "customers");
    view.read_with(cx, |view, _| {
        assert!(view.insert.open);
        assert_eq!(*view.grid_table(), table_info("orders"));
    });

    view.update(cx, |view, cx| view.close_tab(orders, cx));
    view.read_with(cx, |view, _| {
        assert_eq!(view.tabs.current(), &Tab::Table(table_info("orders")));
        assert_eq!(*view.grid_table(), table_info("orders"));
        assert!(view.insert.open);
        assert!(view.table_pane_for(&table_info("orders")).is_some());
        assert_eq!(view.status, "Finish or cancel the active form before closing the tab");
    });

    view.update(cx, |view, cx| view.close_tab(customers, cx));
    view.read_with(cx, |view, _| {
        assert!(!view.tabs.items.contains(&Tab::Table(table_info("customers"))));
        assert_eq!(view.tabs.current(), &Tab::Table(table_info("orders")));
        assert!(view.insert.open);
    });
}

#[gpui::test]
fn closing_an_active_table_tab_with_an_in_flight_save_is_refused_until_finished(cx: &mut TestAppContext) {
    let (_fixture, view, cx) = connected(cx);
    open_table(&view, cx, "beta");
    view.update(cx, |view, _| view.save.busy = true);

    let beta = tab_index(&view, cx, "beta");
    view.update(cx, |view, cx| view.close_tab(beta, cx));
    view.read_with(cx, |view, _| {
        assert_eq!(view.tabs.current(), &Tab::Table(table_info("beta")));
        assert!(view.table_pane_for(&table_info("beta")).is_some());
        assert_eq!(view.status, "Finish or cancel the save before closing the tab");
    });

    view.update(cx, |view, cx| {
        view.save.busy = false;
        view.close_tab(beta, cx);
    });
    view.read_with(cx, |view, _| {
        assert!(!view.tabs.items.contains(&Tab::Table(table_info("beta"))));
        assert_eq!(view.tabs.current(), &Tab::Table(table_info("alpha")));
        assert_eq!(*view.grid_table(), table_info("alpha"));
    });
}
