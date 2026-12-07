use bookie_core::sql_ddl::{build_create_database, build_create_schema, build_drop_schema};
use gpui::{ClipboardItem, Context, WeakEntity, Window};
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};

use crate::GridView;

const NEW_SCHEMA_NAME: &str = "new_schema";
const NEW_TABLE_NAME: &str = "new_table";
const NEW_DATABASE_NAME: &str = "new_database";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SchemaMenuItem {
    Hide,
    ShowHidden,
    CopyName,
    Create,
    NewTable,
    Drop,
}

impl SchemaMenuItem {
    pub(crate) fn label(self) -> &'static str {
        match self {
            SchemaMenuItem::Hide => "Hide schema",
            SchemaMenuItem::ShowHidden => "Show hidden schemas",
            SchemaMenuItem::CopyName => "Copy name",
            SchemaMenuItem::Create => "New schema…",
            SchemaMenuItem::NewTable => "New table…",
            SchemaMenuItem::Drop => "Drop schema…",
        }
    }
}

pub(crate) fn schema_menu_groups(hidden_any: bool, writable: bool) -> Vec<Vec<SchemaMenuItem>> {
    let mut first = vec![SchemaMenuItem::Hide];
    if hidden_any {
        first.push(SchemaMenuItem::ShowHidden);
    }
    first.push(SchemaMenuItem::CopyName);
    let mut groups = vec![first];
    if writable {
        groups.push(vec![
            SchemaMenuItem::Create,
            SchemaMenuItem::NewTable,
            SchemaMenuItem::Drop,
        ]);
    }
    groups
}

pub(crate) fn create_schema_text(driver_id: &str) -> Result<String, String> {
    build_create_schema(driver_id, NEW_SCHEMA_NAME)
        .map(|sql| format!("{sql};"))
        .map_err(|error| error.to_string())
}

pub(crate) fn new_table_text(driver_id: &str, schema: &str) -> Result<String, String> {
    let id = bookie_core::sql_ddl::DraftColumn {
        original: None,
        name: "id".into(),
        data_type: "INTEGER".into(),
        nullable: false,
        primary_key: true,
        auto_increment: false,
        default_value: None,
        comment: None,
        collation: None,
    };
    bookie_app_services::structure_change_plan::plan_create_table(
        driver_id,
        Some(schema),
        NEW_TABLE_NAME,
        vec![id],
        None,
    )
    .map(|plan| format!("{};", plan.preview.trim_end_matches(';')))
    .map_err(|error| error.to_string())
}

fn available(driver_id: &str, item: SchemaMenuItem, schema: &str) -> bool {
    match item {
        SchemaMenuItem::Create => create_schema_text(driver_id).is_ok(),
        SchemaMenuItem::NewTable => new_table_text(driver_id, schema).is_ok(),
        SchemaMenuItem::Drop => drop_schema_text(driver_id, schema).is_ok(),
        SchemaMenuItem::Hide | SchemaMenuItem::ShowHidden | SchemaMenuItem::CopyName => true,
    }
}

pub(crate) fn create_database_text(driver_id: &str) -> Result<String, String> {
    build_create_database(driver_id, NEW_DATABASE_NAME)
        .map(|sql| format!("{sql};"))
        .map_err(|error| error.to_string())
}

pub(crate) fn drop_schema_text(driver_id: &str, schema: &str) -> Result<String, String> {
    build_drop_schema(driver_id, schema, false)
        .map(|sql| format!("{sql};"))
        .map_err(|error| error.to_string())
}

fn menu_item(item: SchemaMenuItem, enabled: bool, owner: WeakEntity<GridView>, schema: String) -> PopupMenuItem {
    let entry = if item == SchemaMenuItem::Drop {
        crate::menus::destructive_item(item.label(), None, None)
    } else {
        crate::menus::item(item.label(), None, None, false)
    };
    entry.disabled(!enabled).on_click(move |_, window, cx| {
        let _ = owner.update(cx, |view, cx| {
            view.run_schema_menu_item(item, &schema, window, cx);
            cx.notify();
        });
    })
}

impl GridView {
    pub(crate) fn open_schema_menu(&mut self, schema: &str, window: &mut Window, cx: &mut Context<Self>) {
        let groups = schema_menu_groups(!self.sidebar.hidden_schemas.is_empty(), self.is_writable());
        let owner = cx.entity().downgrade();
        let target = schema.to_string();
        let driver_id = self
            .live
            .as_ref()
            .map(|live| live.driver_id.clone())
            .unwrap_or_default();
        let menu = PopupMenu::build(window, cx, move |mut menu, _, _| {
            for (index, group) in groups.iter().enumerate() {
                if index > 0 {
                    menu = menu.separator();
                }
                for item in group {
                    let enabled = available(&driver_id, *item, &target);
                    menu = menu.item(menu_item(*item, enabled, owner.clone(), target.clone()));
                }
            }
            menu
        });
        self.show_row_menu(menu, window, cx);
    }

    pub(crate) fn open_database_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let writable = self.is_writable()
            && self
                .live
                .as_ref()
                .is_some_and(|live| create_database_text(&live.driver_id).is_ok());
        let owner = cx.entity().downgrade();
        let menu = PopupMenu::build(window, cx, move |menu, _, _| {
            let owner = owner.clone();
            menu.item(
                crate::menus::item("New database…", None, None, false)
                    .disabled(!writable)
                    .on_click(move |_, window, cx| {
                        let _ = owner.update(cx, |view, cx| view.write_new_database(window, cx));
                    }),
            )
        });
        self.show_row_menu(menu, window, cx);
    }

    fn write_new_database(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.row_menu = None;
        let Some(live) = &self.live else { return };
        let text = create_database_text(&live.driver_id);
        self.show_template(text, "It changes the server", window, cx);
    }

    pub(crate) fn show_template(
        &mut self,
        text: Result<String, String>,
        effect: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match text {
            Ok(sql) => {
                if self.open_external_sql(sql, window, cx) {
                    self.focus_editor = true;
                    self.status = format!("Review the statement, then run it. {effect}");
                }
            }
            Err(message) => self.status = message,
        }
        cx.notify();
    }

    pub(crate) fn show_hidden_schemas(&mut self, cx: &mut Context<Self>) {
        let count = self.sidebar.hidden_schemas.len();
        self.clear_workspace_hidden_schemas(cx);
        if count > 0 {
            self.refresh_catalog_after_schema_visibility_change(cx);
        }
        self.status = match count {
            0 => "No schemas are hidden".into(),
            1 => "Showing the hidden schema".into(),
            count => format!("Showing {count} hidden schemas"),
        };
    }

    pub(crate) fn run_schema_menu_item(
        &mut self,
        item: SchemaMenuItem,
        schema: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.row_menu = None;
        match item {
            SchemaMenuItem::Hide => {
                self.sidebar.hidden_schemas.insert(schema.to_string());
                self.queue_workspace_save(cx);
                self.refresh_catalog_after_schema_visibility_change(cx);
                self.status = format!("Hid schema {schema}. Show hidden schemas brings it back");
            }
            SchemaMenuItem::ShowHidden => self.show_hidden_schemas(cx),
            SchemaMenuItem::CopyName => {
                cx.write_to_clipboard(ClipboardItem::new_string(schema.to_string()));
                self.status = format!("Copied {schema}");
            }
            SchemaMenuItem::Create | SchemaMenuItem::NewTable | SchemaMenuItem::Drop => {
                let Some(live) = &self.live else { return };
                let text = match item {
                    SchemaMenuItem::Create => create_schema_text(&live.driver_id),
                    SchemaMenuItem::NewTable => new_table_text(&live.driver_id, schema),
                    _ => drop_schema_text(&live.driver_id, schema),
                };
                self.show_template(text, "It changes the database", window, cx);
            }
        }
        cx.notify();
    }

    fn refresh_catalog_after_schema_visibility_change(&mut self, cx: &mut Context<Self>) {
        if let Some(live) = self.live.clone() {
            self.refresh_editor_catalog(live, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_menu_offers_unhide_only_when_something_is_hidden_and_ddl_only_when_writable() {
        let plain = schema_menu_groups(false, false);
        assert_eq!(plain.len(), 1);
        assert!(!plain[0].contains(&SchemaMenuItem::ShowHidden));
        let full = schema_menu_groups(true, true);
        assert!(full[0].contains(&SchemaMenuItem::ShowHidden));
        assert_eq!(
            full[1],
            vec![SchemaMenuItem::Create, SchemaMenuItem::NewTable, SchemaMenuItem::Drop]
        );
    }

    #[test]
    fn schema_statements_are_written_for_postgres_and_refused_for_sqlite() {
        assert_eq!(
            create_schema_text("postgres").as_deref(),
            Ok("CREATE SCHEMA \"new_schema\";")
        );
        assert_eq!(
            drop_schema_text("postgres", "old").as_deref(),
            Ok("DROP SCHEMA \"old\";")
        );
        let table = new_table_text("postgres", "sales").unwrap();
        assert!(table.starts_with("CREATE TABLE \"sales\".\"new_table\""), "{table}");
        assert!(table.contains("\"id\"") && table.ends_with(';'), "{table}");
        assert!(
            new_table_text("sqlite", "main")
                .unwrap()
                .contains("\"main\".\"new_table\"")
        );
        assert_eq!(
            create_database_text("postgres").as_deref(),
            Ok("CREATE DATABASE \"new_database\";")
        );
        assert!(create_database_text("sqlite").is_err());
        assert!(create_schema_text("sqlite").is_err());
        assert!(drop_schema_text("sqlite", "main").is_err());
    }

    #[test]
    fn an_entry_the_driver_cannot_do_is_unavailable() {
        assert!(available("postgres", SchemaMenuItem::Drop, "sales"));
        assert!(!available("sqlite", SchemaMenuItem::Create, "main"));
        assert!(!available("sqlite", SchemaMenuItem::Drop, "main"));
        assert!(available("sqlite", SchemaMenuItem::Hide, "main"));
    }

    #[test]
    fn every_menu_label_is_at_most_three_words() {
        for item in [
            SchemaMenuItem::Hide,
            SchemaMenuItem::ShowHidden,
            SchemaMenuItem::CopyName,
            SchemaMenuItem::Create,
            SchemaMenuItem::NewTable,
            SchemaMenuItem::Drop,
        ] {
            assert!(item.label().split_whitespace().count() <= 3, "{}", item.label());
        }
    }

    #[gpui::test]
    fn a_template_does_not_replace_an_open_query(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::ui_tests::open(cx);
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.tabs.open_query();
                view.sync_grid_owner(cx);
                view.set_sql_text("SELECT 'unsaved'", window, cx);
                view.show_template(
                    Ok("CREATE DATABASE \"new_database\";".into()),
                    "It changes the server",
                    window,
                    cx,
                );
                assert_eq!(view.sql_input(cx).read(cx).value(), "SELECT 'unsaved'");
                assert!(view.status.contains("not empty"), "{}", view.status);
                view.set_sql_text("", window, cx);
                view.show_template(
                    Ok("CREATE DATABASE \"new_database\";".into()),
                    "It changes the server",
                    window,
                    cx,
                );
                assert_eq!(view.sql_input(cx).read(cx).value(), "CREATE DATABASE \"new_database\";");
            });
        });
    }
}
