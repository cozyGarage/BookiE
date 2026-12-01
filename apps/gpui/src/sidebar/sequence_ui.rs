use bookie_core::CatalogObject;
use bookie_core::sql_ddl::build_restart_sequence;
use gpui_component::menu::PopupMenu;

use crate::ui::palette_state::PaletteMode;
use crate::*;

pub(crate) fn restart_statement_text(
    driver_id: &str,
    schema: Option<&str>,
    sequence: &str,
    value: i64,
) -> Result<String, String> {
    build_restart_sequence(driver_id, schema, sequence, value)
        .map(|sql| format!("{sql};"))
        .map_err(|error| error.to_string())
}

impl GridView {
    pub(crate) fn sequence_value_supported(&self) -> bool {
        self.live
            .as_ref()
            .is_some_and(|live| build_restart_sequence(&live.driver_id, None, "s", 1).is_ok())
    }

    pub(crate) fn open_sequence_menu(&mut self, object: &CatalogObject, window: &mut Window, cx: &mut Context<Self>) {
        let enabled = self.sequence_value_supported();
        let owner = cx.entity().downgrade();
        let target = object.clone();
        let menu = PopupMenu::build(window, cx, move |menu, _, _| {
            let owner = owner.clone();
            let target = target.clone();
            menu.item(
                crate::menus::item("Set next value…", None, None, false)
                    .disabled(!enabled)
                    .on_click(move |_, window, cx| {
                        let _ = owner.update(cx, |view, cx| view.ask_sequence_value(target.clone(), window, cx));
                    }),
            )
        });
        self.show_row_menu(menu, window, cx);
    }

    fn ask_sequence_value(&mut self, sequence: CatalogObject, window: &mut Window, cx: &mut Context<Self>) {
        self.row_menu = None;
        self.pending_sequence = Some(sequence);
        self.open_picker(PaletteMode::SequenceValue, window, cx);
    }

    pub(crate) fn write_sequence_restart(&mut self, value: i64, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(sequence), Some(live)) = (self.pending_sequence.take(), self.live.as_ref()) else {
            return;
        };
        match restart_statement_text(&live.driver_id, sequence.schema.as_deref(), &sequence.name, value) {
            Ok(sql) => {
                self.tabs.open_query();
                self.sync_grid_owner();
                self.set_sql_text(sql, window, cx);
                self.focus_editor = true;
                self.status = "Review the statement, then run it. It changes the sequence".into();
            }
            Err(message) => self.status = message,
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_restart_statement_is_written_for_postgres_and_refused_elsewhere() {
        assert_eq!(
            restart_statement_text("postgres", Some("public"), "orders_id_seq", 100).as_deref(),
            Ok("ALTER SEQUENCE \"public\".\"orders_id_seq\" RESTART WITH 100;")
        );
        assert!(restart_statement_text("sqlite", None, "s", 1).is_err());
    }
}
