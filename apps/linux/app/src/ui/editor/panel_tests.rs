use super::*;
use crate::ui::editor::bottom_panel::PanelAction;

#[test]
#[ignore = "requires an isolated GTK display"]
fn maximizing_and_hiding_restore_the_split_editor_and_divider() {
    let fixture = EditorFixture::new();
    let window = gtk::Window::builder()
        .default_width(1000)
        .default_height(800)
        .child(fixture.controller.widget())
        .build();
    fixture
        .controller
        .sender()
        .send(SqlEditorInput::SplitToggled(true))
        .unwrap();
    window.present();
    spin_until(|| fixture.controller.model().split_view.secondary_view().is_mapped());
    let secondary = fixture.controller.model().split_view.secondary_view().clone();
    assert!(secondary.grab_focus());
    let paned = descendants(fixture.controller.widget().upcast_ref())
        .into_iter()
        .filter_map(|widget| widget.downcast::<gtk::Paned>().ok())
        .find(|paned| paned.orientation() == gtk::Orientation::Vertical)
        .unwrap();
    paned.set_position(300);
    let before = paned.position();
    let maximize = descendants(fixture.controller.widget().upcast_ref())
        .into_iter()
        .filter_map(|widget| widget.downcast::<gtk::Button>().ok())
        .find(|button| button.tooltip_text().as_deref() == Some("Maximize results"))
        .unwrap();
    maximize.grab_focus();
    maximize.emit_clicked();
    spin_until(|| !secondary.is_mapped());
    fixture
        .controller
        .sender()
        .send(SqlEditorInput::Panel(PanelAction::Maximize))
        .unwrap();
    spin_until(|| secondary.is_mapped());
    assert_eq!(paned.position(), before);
    assert_eq!(
        gtk::prelude::RootExt::focus(&window).as_ref(),
        Some(secondary.upcast_ref())
    );
    fixture
        .controller
        .sender()
        .send(SqlEditorInput::Panel(PanelAction::Maximize))
        .unwrap();
    spin_until(|| !secondary.is_mapped());
    fixture
        .controller
        .sender()
        .send(SqlEditorInput::Panel(PanelAction::Toggle))
        .unwrap();
    spin_until(|| secondary.is_mapped());
    assert_eq!(
        gtk::prelude::RootExt::focus(&window).as_ref(),
        Some(secondary.upcast_ref())
    );
    assert_eq!(fixture.calls.load(Ordering::SeqCst), 0);
    window.destroy();
}

fn switcher_name(toggle: &gtk::ToggleButton) -> Option<&'static str> {
    let tooltip = toggle.tooltip_text()?;
    if tooltip.starts_with("Show or hide query results") {
        Some("Results")
    } else if tooltip.starts_with("Show the errors") {
        Some("Errors")
    } else {
        None
    }
}

fn error_count(toggle: &gtk::ToggleButton) -> String {
    let label = toggle
        .child()
        .and_downcast::<gtk::Box>()
        .and_then(|content| content.last_child())
        .and_downcast::<gtk::Label>()
        .expect("the errors toggle holds a count label");
    if label.is_visible() {
        label.label().to_string()
    } else {
        String::new()
    }
}

#[test]
#[ignore = "requires an isolated GTK display"]
fn the_result_switcher_groups_results_and_errors_in_one_linked_strip() {
    let fixture = EditorFixture::new();
    let widgets = descendants(fixture.controller.widget().upcast_ref());
    assert!(
        widgets
            .iter()
            .filter_map(|widget| widget.downcast_ref::<gtk::Button>())
            .all(|button| button.tooltip_text().as_deref() != Some("Show result sets"))
    );
    let switcher: Vec<gtk::ToggleButton> = widgets
        .iter()
        .filter_map(|widget| widget.clone().downcast::<gtk::ToggleButton>().ok())
        .filter(|toggle| matches!(switcher_name(toggle), Some("Results" | "Errors")))
        .collect();
    assert_eq!(switcher.len(), 2);
    let strip = switcher[0].parent().unwrap();
    assert_eq!(switcher[1].parent().as_ref(), Some(&strip));
    assert!(strip.has_css_class("linked"));
}

#[test]
#[ignore = "requires an isolated GTK display"]
fn the_switcher_shows_the_error_count_only_when_there_are_errors_and_marks_the_active_view() {
    let fixture = EditorFixture::new();
    let toggle = |label: &str| {
        descendants(fixture.controller.widget().upcast_ref())
            .into_iter()
            .filter_map(|widget| widget.downcast::<gtk::ToggleButton>().ok())
            .find(|toggle| switcher_name(toggle) == Some(label))
    };
    let errors = toggle("Errors").unwrap();
    let results = toggle("Results").unwrap();
    assert!(results.is_active());
    assert!(!errors.is_active());
    fixture.controller.model().run_button.emit_clicked();
    let query = fixture.next_query();
    fixture.finish(query, Err(DriverError::Unsupported("fixture failure".into())));
    assert_eq!(error_count(&errors), "1");
    errors.emit_clicked();
    fixture.process_inputs();
    assert!(errors.is_active());
    assert!(!results.is_active());
    results.emit_clicked();
    fixture.process_inputs();
    assert!(results.is_active());
    assert!(!errors.is_active());
}

#[test]
#[ignore = "requires an isolated GTK display"]
fn the_results_button_shows_results_after_hiding_errors() {
    let fixture = EditorFixture::new();
    let toggle = |label: &str| {
        descendants(fixture.controller.widget().upcast_ref())
            .into_iter()
            .filter_map(|widget| widget.downcast::<gtk::ToggleButton>().ok())
            .find(|toggle| switcher_name(toggle) == Some(label))
    };
    let errors = toggle("Errors").unwrap();
    let results = toggle("Results").unwrap();
    fixture.controller.model().run_button.emit_clicked();
    let query = fixture.next_query();
    fixture.finish(query, Err(DriverError::Unsupported("fixture failure".into())));
    errors.emit_clicked();
    fixture.process_inputs();
    assert!(errors.is_active());
    fixture
        .controller
        .sender()
        .send(SqlEditorInput::Panel(PanelAction::Toggle))
        .unwrap();
    fixture.process_inputs();
    results.emit_clicked();
    fixture.process_inputs();
    assert!(results.is_active());
    assert!(!errors.is_active());
}

#[test]
#[ignore = "requires an isolated GTK display"]
fn the_error_view_retains_results_and_clears_failures_after_success() {
    let fixture = EditorFixture::new();
    fixture.controller.model().run_button.emit_clicked();
    let query = fixture.next_query();
    fixture.finish(query, Err(DriverError::Unsupported("fixture failure".into())));
    let errors = descendants(fixture.controller.widget().upcast_ref())
        .into_iter()
        .filter_map(|widget| widget.downcast::<gtk::ToggleButton>().ok())
        .find(|button| switcher_name(button) == Some("Errors"))
        .unwrap();
    let original = fixture.controller.model().results_holder.first_child().unwrap();
    errors.emit_clicked();
    fixture.process_inputs();
    assert_eq!(fixture.controller.model().results_holder.first_child(), Some(original));
    fixture.controller.model().run_button.emit_clicked();
    let query = fixture.next_query();
    fixture.finish(query, success());
    assert_eq!(error_count(&errors), "");
    assert_eq!(fixture.calls.load(Ordering::SeqCst), 2);
}

#[test]
#[ignore = "requires an isolated GTK display"]
fn hiding_results_falls_back_when_the_remembered_sql_split_was_closed() {
    let fixture = EditorFixture::new();
    let window = gtk::Window::builder()
        .default_width(1000)
        .default_height(700)
        .child(fixture.controller.widget())
        .build();
    fixture
        .controller
        .sender()
        .send(SqlEditorInput::SplitToggled(true))
        .unwrap();
    window.present();
    spin_until(|| fixture.controller.model().split_view.secondary_view().is_mapped());
    fixture.controller.model().split_view.secondary_view().grab_focus();
    fixture
        .controller
        .sender()
        .send(SqlEditorInput::Panel(PanelAction::Errors))
        .unwrap();
    fixture
        .controller
        .sender()
        .send(SqlEditorInput::SplitToggled(false))
        .unwrap();
    spin_until(|| !fixture.controller.model().split_view.secondary_view().is_mapped());
    fixture
        .controller
        .sender()
        .send(SqlEditorInput::Panel(PanelAction::Toggle))
        .unwrap();
    spin_until(|| {
        gtk::prelude::RootExt::focus(&window).as_ref() == Some(fixture.controller.model().source_view.upcast_ref())
    });
    window.destroy();
}

#[test]
#[ignore = "requires an isolated GTK display"]
fn the_editor_toolbar_is_one_wrapping_bar_with_folding_in_a_menu() {
    let fixture = EditorFixture::new();
    let model = fixture.controller.model();
    let actions = model.run_button.parent().unwrap().parent().unwrap();
    assert!(actions.is::<adw::WrapBox>());
    assert_eq!(model.pin_button.parent().as_ref(), Some(&actions));
    let fold = descendants(fixture.controller.widget().upcast_ref())
        .into_iter()
        .filter_map(|widget| widget.downcast::<gtk::Button>().ok())
        .find(|button| button.label().as_deref() == Some("Fold block"))
        .unwrap();
    assert!(fold.ancestor(gtk::Popover::static_type()).is_some());
}

#[test]
#[ignore = "requires isolated GTK display"]
fn the_editor_content_fits_the_narrowest_window_with_every_toolbar_button() {
    let fixture = EditorFixture::new();
    let widest = descendants(fixture.controller.widget().upcast_ref())
        .into_iter()
        .filter(|widget| !widget.is::<adw::BreakpointBin>())
        .map(|widget| widget.measure(gtk::Orientation::Horizontal, -1).0)
        .max()
        .unwrap_or(0);
    assert!(widest <= 480, "an editor widget needs {widest}px at minimum");
}

#[test]
#[ignore = "requires an isolated GTK display"]
fn keyboard_shortcuts_move_focus_between_editor_and_result_grid() {
    let fixture = EditorFixture::new();
    let window = gtk::Window::builder()
        .default_width(1000)
        .default_height(700)
        .child(fixture.controller.widget())
        .build();
    window.present();
    spin_until(|| fixture.controller.model().source_view.is_mapped());
    fixture.controller.model().run_button.emit_clicked();
    let query = fixture.next_query();
    let column = ColumnInfo {
        name: "id".into(),
        data_type: "integer".into(),
        nullable: false,
        primary_key: false,
        is_auto_increment: false,
        default_value: None,
        is_generated: false,
        comment: None,
        collation: None,
        ddl_data_type: None,
        enum_type: None,
        domain_type: None,
    };
    let result = QueryResult {
        columns: vec![column],
        rows: vec![vec![Value::Int(1)]].into(),
        truncated: false,
    };
    fixture.finish(
        query,
        Ok(QueryResultBatch {
            result_sets: vec![result.clone(), result],
            truncated: false,
            messages: Default::default(),
            rows_affected: None,
        }),
    );
    let dropdown = descendants(fixture.controller.widget().upcast_ref())
        .into_iter()
        .filter_map(|w| w.downcast::<gtk::DropDown>().ok())
        .find(|d| d.model().is_some_and(|model| model.n_items() == 2))
        .unwrap();
    dropdown.set_selected(1);
    spin_until(|| {
        descendants(fixture.controller.widget().upcast_ref())
            .into_iter()
            .filter_map(|widget| widget.downcast::<adw::ViewStack>().ok())
            .any(|stack| stack.visible_child_name().as_deref() == Some("set1"))
    });
    let result_set_stack = descendants(fixture.controller.widget().upcast_ref())
        .into_iter()
        .filter_map(|widget| widget.downcast::<adw::ViewStack>().ok())
        .find(|stack| stack.visible_child_name().as_deref() == Some("set1"))
        .unwrap();
    spin_until(|| {
        result_set_stack.visible_child().is_some_and(|page| {
            descendants(&page)
                .iter()
                .any(|widget| widget.is::<gtk::ColumnView>() && widget.is_mapped())
        })
    });
    let selected_page = result_set_stack.visible_child().unwrap();
    let visible_grid = descendants(&selected_page)
        .into_iter()
        .filter_map(|widget| widget.downcast::<gtk::ColumnView>().ok())
        .find(|widget| widget.is_mapped())
        .unwrap();
    fixture
        .controller
        .sender()
        .send(SqlEditorInput::Panel(PanelAction::Toggle))
        .unwrap();
    spin_until(|| !visible_grid.is_mapped());
    fixture
        .controller
        .sender()
        .send(SqlEditorInput::FocusResultGrid)
        .unwrap();
    spin_until(|| visible_grid.is_mapped());
    spin_until(|| {
        gtk::prelude::RootExt::focus(&window)
            .is_some_and(|w| w.is::<gtk::ColumnView>() || w.ancestor(gtk::ColumnView::static_type()).is_some())
    });
    assert!(
        gtk::prelude::RootExt::focus(&window)
            .is_some_and(|w| w == *visible_grid.upcast_ref::<gtk::Widget>() || w.is_ancestor(&visible_grid))
    );
    fixture.controller.sender().send(SqlEditorInput::FocusEditor).unwrap();
    spin_until(|| {
        gtk::prelude::RootExt::focus(&window).as_ref() == Some(fixture.controller.model().source_view.upcast_ref())
    });
    window.destroy();
}

#[test]
#[ignore = "requires an isolated GTK display"]
fn run_and_its_options_arrow_are_one_linked_group() {
    let fixture = EditorFixture::new();
    let model = fixture.controller.model();
    let group = model.run_button.parent().unwrap();
    assert!(group.has_css_class("linked"));
    assert_eq!(model.run_options.parent().as_ref(), Some(&group));
}
