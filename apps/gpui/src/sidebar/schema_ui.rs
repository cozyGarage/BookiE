use bookie_core::sql_ddl::{build_create_schema, build_drop_schema};
use gpui::{ClipboardItem, Context, WeakEntity, Window};
use gpui_component::menu::{PopupMenu, PopupMenuItem};

use crate::GridView;

const NEW_SCHEMA_NAME: &str = "new_schema";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SchemaMenuItem {
    Hide,
    ShowHidden,
    CopyName,
    Create,
    Drop,
}

impl SchemaMenuItem {
    pub(crate) fn label(self) -> &'static str {
        match self {
            SchemaMenuItem::Hide => "Hide schema",
            SchemaMenuItem::ShowHidden => "Show hidden schemas",
            SchemaMenuItem::CopyName => "Copy name",
            SchemaMenuItem::Create => "New schema…",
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
        groups.push(vec![SchemaMenuItem::Create, SchemaMenuItem::Drop]);
    }
    groups
}

pub(crate) fn create_schema_text(driver_id: &str) -> Result<String, String> {
    build_create_schema(driver_id, NEW_SCHEMA_NAME)
        .map(|sql| format!("{sql};"))
        .map_err(|error| error.to_string())
}

pub(crate) fn drop_schema_text(driver_id: &str, schema: &str) -> Result<String, String> {
    build_drop_schema(driver_id, schema, false)
        .map(|sql| format!("{sql};"))
        .map_err(|error| error.to_string())
}

fn menu_item(item: SchemaMenuItem, owner: WeakEntity<GridView>, schema: String) -> PopupMenuItem {
    let entry = if item == SchemaMenuItem::Drop {
        crate::menus::destructive_item(item.label(), None, None)
    } else {
        crate::menus::item(item.label(), None, None, false)
    };
    entry.on_click(move |_, window, cx| {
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
        let menu = PopupMenu::build(window, cx, move |mut menu, _, _| {
            for (index, group) in groups.iter().enumerate() {
                if index > 0 {
                    menu = menu.separator();
                }
                for item in group {
                    menu = menu.item(menu_item(*item, owner.clone(), target.clone()));
                }
            }
            menu
        });
        self.show_row_menu(menu, window, cx);
    }

    pub(crate) fn show_hidden_schemas(&mut self) {
        let count = self.sidebar.hidden_schemas.len();
        self.sidebar.hidden_schemas.clear();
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
                self.status = format!("Hid schema {schema}. Show hidden schemas brings it back");
            }
            SchemaMenuItem::ShowHidden => self.show_hidden_schemas(),
            SchemaMenuItem::CopyName => {
                cx.write_to_clipboard(ClipboardItem::new_string(schema.to_string()));
                self.status = format!("Copied {schema}");
            }
            SchemaMenuItem::Create | SchemaMenuItem::Drop => {
                let Some(live) = &self.live else { return };
                let text = if item == SchemaMenuItem::Create {
                    create_schema_text(&live.driver_id)
                } else {
                    drop_schema_text(&live.driver_id, schema)
                };
                match text {
                    Ok(sql) => {
                        self.tabs.open_query();
                        self.sync_grid_owner();
                        self.set_sql_text(sql, window, cx);
                        self.focus_editor = true;
                        self.status = "Review the statement, then run it. It changes the database".into();
                    }
                    Err(message) => self.status = message,
                }
            }
        }
        cx.notify();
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
        assert_eq!(full[1], vec![SchemaMenuItem::Create, SchemaMenuItem::Drop]);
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
        assert!(create_schema_text("sqlite").is_err());
        assert!(drop_schema_text("sqlite", "main").is_err());
    }

    #[test]
    fn every_menu_label_is_at_most_three_words() {
        for item in [
            SchemaMenuItem::Hide,
            SchemaMenuItem::ShowHidden,
            SchemaMenuItem::CopyName,
            SchemaMenuItem::Create,
            SchemaMenuItem::Drop,
        ] {
            assert!(item.label().split_whitespace().count() <= 3, "{}", item.label());
        }
    }
}
