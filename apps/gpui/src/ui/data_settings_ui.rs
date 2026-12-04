use bookie_app_services::preferences::{DateFormatPref, NullDisplayPref};
use bookie_gpui::display_prefs::date_text;
use bookie_gpui::model::{Cell, PAGE_SIZES};
use bookie_gpui::theme::Theme;
use chrono::{NaiveDate, NaiveTime};
use gpui::{Entity, SharedString, div, prelude::*};
use gpui_component::menu::DropdownMenu as _;
use gpui_kit::component::setting::{SettingField, SettingGroup, SettingItem, SettingPage};

use crate::surfaces::{Bar, segment, segmented, select_button};
use crate::*;

const RETENTION_CHOICES: [(&str, u32); 5] = [
    ("7 days", 7),
    ("30 days", 30),
    ("90 days", 90),
    ("1 year", 365),
    ("Forever", 0),
];

fn date_label(format: DateFormatPref) -> &'static str {
    match format {
        DateFormatPref::Iso => "ISO",
        DateFormatPref::IsoDate => "ISO date",
        DateFormatPref::UsLong => "US long",
        DateFormatPref::UsShort => "US short",
        DateFormatPref::EuLong => "EU long",
        DateFormatPref::EuShort => "EU short",
    }
}

fn null_label(pref: NullDisplayPref) -> &'static str {
    match pref {
        NullDisplayPref::Standard => "NULL",
        NullDisplayPref::Symbol => "\u{2205}",
        NullDisplayPref::Parenthesized => "(NULL)",
    }
}

pub(crate) fn date_example(format: DateFormatPref) -> String {
    let moment = NaiveDate::from_ymd_opt(2026, 12, 1)
        .and_then(|date| NaiveTime::from_hms_opt(16, 5, 9).map(|time| date.and_time(time)))
        .map(Cell::DateTime);
    match moment {
        Some(cell) => date_text(&cell, format).unwrap_or_else(|| "2026-12-01 16:05:09".to_string()),
        None => String::new(),
    }
}

fn choice_field<T: Copy + PartialEq + 'static>(
    view: Entity<GridView>,
    theme: Theme,
    id: &'static str,
    options: Vec<(SharedString, T)>,
    current: impl Fn(&GridView) -> T + 'static,
    apply: impl Fn(&mut GridView, T, &mut Context<GridView>) + Copy + 'static,
) -> SettingField<SharedString> {
    SettingField::render(move |_, _, cx| {
        let selected = current(view.read(cx));
        let segments: Vec<_> = options
            .iter()
            .enumerate()
            .map(|(index, (label, value))| {
                let (view, value) = (view.clone(), *value);
                segment((id, index), label.clone(), selected == value, theme).on_click(move |_, _, cx| {
                    view.update(cx, |this, cx| apply(this, value, cx));
                })
            })
            .collect();
        div().child(segmented(segments, theme))
    })
}

fn dropdown_field<T: Copy + PartialEq + 'static>(
    view: Entity<GridView>,
    theme: Theme,
    id: &'static str,
    options: Vec<(SharedString, T)>,
    current: impl Fn(&GridView) -> T + 'static,
    apply: impl Fn(&mut GridView, T, &mut Context<GridView>) + Copy + 'static,
) -> SettingField<SharedString> {
    SettingField::render(move |_, _, cx| {
        let selected = current(view.read(cx));
        let label = options
            .iter()
            .find(|(_, value)| *value == selected)
            .map_or_else(|| SharedString::from("Custom"), |(label, _)| label.clone());
        let (owner, choices) = (view.clone(), options.clone());
        select_button(id, Some(&label), "Choose a value", Bar::Compact, theme).dropdown_menu_with_anchor(
            gpui::Anchor::BottomRight,
            move |menu, _, _| {
                let owner = owner.clone();
                crate::menus::select(menu, &choices, Some(&selected), move |value, _, cx| {
                    owner.update(cx, |this, cx| apply(this, value, cx));
                })
            },
        )
    })
}

impl GridView {
    pub(crate) fn data_settings_page(&self, theme: Theme, cx: &mut Context<Self>) -> SettingPage {
        let view = cx.entity();
        let nulls = NullDisplayPref::ALL
            .into_iter()
            .map(|pref| (SharedString::from(null_label(pref)), pref))
            .collect();
        let dates = DateFormatPref::ALL
            .into_iter()
            .map(|format| (SharedString::from(date_label(format)), format))
            .collect();
        let pages = PAGE_SIZES
            .into_iter()
            .map(|rows| (SharedString::from(crate::thousands(rows)), rows))
            .collect();
        let retention = RETENTION_CHOICES
            .into_iter()
            .map(|(label, days)| (SharedString::from(label), days))
            .collect();
        let example = date_example(self.fonts.settings.display.date);
        SettingPage::new("Data").group(
            SettingGroup::new()
                .title("Showing data")
                .item(
                    SettingItem::new(
                        "Show NULL as",
                        choice_field(
                            view.clone(),
                            theme,
                            "pref-null",
                            nulls,
                            |this| this.fonts.settings.display.null,
                            |this, value, cx| this.edit_fonts(|fonts| fonts.display.null = value, cx),
                        ),
                    )
                    .description("Only changes how NULL looks in the grid. Copy, export and editing keep NULL"),
                )
                .item(
                    SettingItem::new(
                        "Date and time format",
                        dropdown_field(
                            view.clone(),
                            theme,
                            "pref-date",
                            dates,
                            |this| this.fonts.settings.display.date,
                            |this, value, cx| this.edit_fonts(|fonts| fonts.display.date = value, cx),
                        ),
                    )
                    .description(format!(
                        "Only changes the grid. Copy, export and editing keep ISO. Example: {example}"
                    )),
                )
                .item(
                    SettingItem::new(
                        "Rows per page",
                        choice_field(
                            view.clone(),
                            theme,
                            "pref-page",
                            pages,
                            |this| this.fonts.settings.page_size,
                            |this, value, cx| this.edit_fonts(|fonts| fonts.page_size = value, cx),
                        ),
                    )
                    .description(
                        "The page size for tables you open; the pager menu still changes it for the current table",
                    ),
                )
                .item(
                    SettingItem::new(
                        "Keep query history",
                        dropdown_field(
                            view,
                            theme,
                            "pref-retention",
                            retention,
                            |this| this.fonts.settings.history_retention_days,
                            |this, value, cx| this.edit_fonts(|fonts| fonts.history_retention_days = value, cx),
                        ),
                    )
                    .description("Older statements are removed when BookiE starts; pinned ones are kept"),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bookie_gpui::display_prefs::null_text;

    #[test]
    fn every_choice_has_a_distinct_label_and_the_date_example_follows_the_format() {
        let labels: std::collections::HashSet<_> = DateFormatPref::ALL.into_iter().map(date_label).collect();
        assert_eq!(labels.len(), DateFormatPref::ALL.len());
        assert_eq!(date_example(DateFormatPref::Iso), "2026-12-01 16:05:09");
        assert_eq!(date_example(DateFormatPref::UsLong), "12/01/2026 04:05:09 PM");
        assert_eq!(date_example(DateFormatPref::EuShort), "01/12/2026");
        for pref in NullDisplayPref::ALL {
            assert_eq!(null_label(pref), null_text(pref));
        }
        assert!(
            RETENTION_CHOICES.iter().any(|(_, days)| *days == 30),
            "the default is offered"
        );
    }

    #[gpui::test]
    fn changing_a_data_preference_reaches_the_grid_and_the_pager(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::ui_tests::open(cx);
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.open_settings_page(crate::keyboard_settings_ui::SettingsPage::Data);
                view.edit_fonts(
                    |settings| {
                        settings.display.null = NullDisplayPref::Symbol;
                        settings.display.date = DateFormatPref::UsShort;
                        settings.page_size = 500;
                    },
                    cx,
                );
                let display = view.table.read(cx).delegate().display;
                assert_eq!(display.null, NullDisplayPref::Symbol);
                assert_eq!(display.date, DateFormatPref::UsShort);
                assert_eq!(view.grid.pager.rows(), 500);
            })
        });
    }
    #[gpui::test]
    fn unrelated_settings_do_not_reset_the_current_page_size(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::ui_tests::open(cx);
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.grid.pager = view.grid.pager.resized(37);
                view.edit_fonts(|settings| settings.display.null = NullDisplayPref::Symbol, cx);
                assert_eq!(view.grid.pager.rows(), 37);
                let new_default = view.fonts.settings.page_size + 1;
                view.edit_fonts(|settings| settings.page_size = new_default, cx);
                assert_eq!(view.grid.pager.rows(), new_default);
            });
        });
    }
}
