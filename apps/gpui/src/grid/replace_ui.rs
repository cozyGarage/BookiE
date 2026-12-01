use bookie_app_services::grid_replace::{ReplaceQuery, ReplaceRequest, plan_replacements};
use bookie_app_services::text_match::TextMatchOptions;
use bookie_gpui::edit::parse_edit;
use bookie_gpui::model::{Cell, CellText};
use bookie_results::value_exact::exact_equal;
use tokio_util::sync::CancellationToken;

use crate::surfaces::{ButtonKind, button, segment, segmented, task_bar, task_bar_frame, task_title};
use crate::*;
use bookie_gpui::theme::size;

#[derive(Default)]
pub(crate) struct ReplaceState {
    pub open: bool,
    pub focus: bool,
    pub find: Option<Entity<TextInput>>,
    pub with: Option<Entity<TextInput>>,
    pub options: TextMatchOptions,
    pub active_column_only: bool,
}

#[derive(Debug, Default, PartialEq)]
pub(crate) struct StagedReplacements {
    pub cells: Vec<(u64, usize, Cell)>,
    pub matches: usize,
    pub skipped: usize,
    pub rejected: usize,
}

pub(crate) fn stage_replacements(
    rows: &[(u64, Vec<Cell>)],
    editable: &[bool],
    query: &ReplaceQuery,
    replacement: &str,
) -> Result<StagedReplacements, String> {
    let cancel = CancellationToken::new();
    let report = plan_replacements(
        u32::try_from(rows.len()).map_err(|_| "Too many rows to replace in".to_string())?,
        |position, visit| {
            if let Some((_, cells)) = rows.get(position as usize) {
                for (column, cell) in cells.iter().enumerate() {
                    visit(column, cell);
                }
            }
        },
        |position| Some(vec![bookie_core::Value::Int(i64::from(position))]),
        ReplaceRequest {
            query,
            replacement,
            editable,
        },
        &cancel,
        |cell| cell.display(),
    )
    .map_err(|error| error.to_string())?;
    let mut staged = StagedReplacements {
        skipped: report.skipped,
        ..StagedReplacements::default()
    };
    for edit in &report.edits {
        let Some((source_row, cells)) = rows.get(edit.position as usize) else {
            continue;
        };
        let Some(current) = cells.get(edit.column) else {
            continue;
        };
        match parse_edit(current.kind(), &edit.new_value) {
            Ok(value) if !exact_equal(&value, current) => {
                staged.cells.push((*source_row, edit.column, value));
                staged.matches += edit.matches;
            }
            Ok(_) => {}
            Err(_) => staged.rejected += 1,
        }
    }
    Ok(staged)
}

impl GridView {
    pub(crate) fn replace_enabled(&self) -> bool {
        !self.replace.open
            && self.source.editable()
            && self.compare.is_none()
            && !self.grid_is_query
            && self.status_shows_grid()
    }

    pub(crate) fn focus_replace_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !std::mem::take(&mut self.replace.focus) {
            return;
        }
        if let Some(input) = &self.replace.find {
            window.focus(&input.read(cx).focus_handle(cx), cx);
        }
    }

    pub(crate) fn close_replace_bar(&mut self) {
        self.replace.open = false;
    }

    pub(crate) fn open_replace_bar(&mut self, cx: &mut Context<Self>) {
        if !self.replace_enabled() || self.form_open() || self.save.pending.is_some() || self.save.busy {
            return;
        }
        let find = self.replace.find.get_or_insert_with(|| {
            let input = cx.new(|cx| TextInput::new("Find in text columns", cx));
            cx.subscribe(&input, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Submit) {
                    this.apply_replace(cx);
                }
            })
            .detach();
            input
        });
        find.update(cx, |input, cx| input.set_content("", cx));
        let with = self.replace.with.get_or_insert_with(|| {
            let input = cx.new(|cx| TextInput::new("Replace with", cx));
            cx.subscribe(&input, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Submit) {
                    this.apply_replace(cx);
                }
            })
            .detach();
            input
        });
        with.update(cx, |input, cx| input.set_content("", cx));
        self.replace.open = true;
        self.replace.focus = true;
        self.status = "Type the text to find and what to replace it with".into();
        cx.notify();
    }

    pub(crate) fn apply_replace(&mut self, cx: &mut Context<Self>) {
        let (Some(find), Some(with)) = (self.replace.find.clone(), self.replace.with.clone()) else {
            return;
        };
        if !self.replace.open || self.save.pending.is_some() || self.save.busy {
            return;
        }
        if find.read(cx).content().is_empty() {
            self.status = "Type the text to find".into();
            cx.notify();
            return;
        }
        let count = self.dataset_count();
        if count > bookie_app_services::grid_replace::MAX_REPLACE_SNAPSHOT_ROWS as u64 {
            self.status = "Too many loaded rows to replace in at once".into();
            cx.notify();
            return;
        }
        let rows: Vec<(u64, Vec<Cell>)> = (0..count)
            .map(|position| {
                let source = self.source_row(position);
                let cells = (0..self.source.columns().len())
                    .map(|column| self.cell_at(source, column))
                    .collect();
                (source, cells)
            })
            .collect();
        let column = self
            .replace
            .active_column_only
            .then(|| self.cell_cursor.map(|cursor| cursor.column))
            .flatten();
        let editable: Vec<bool> = self.source.columns().iter().map(|meta| !meta.primary_key).collect();
        let query = ReplaceQuery {
            needle: find.read(cx).content().to_string(),
            options: self.replace.options,
            column,
        };
        let replacement = with.read(cx).content().to_string();
        match stage_replacements(&rows, &editable, &query, &replacement) {
            Ok(staged) if staged.cells.is_empty() => {
                self.status = match (staged.rejected, staged.skipped) {
                    (0, 0) => "Nothing matched, so no cells were changed".into(),
                    (0, skipped) => format!("Nothing was replaced; {skipped} matching cells cannot be edited"),
                    (rejected, _) => format!("Nothing was replaced; {rejected} results did not fit their column type"),
                };
            }
            Ok(staged) => {
                let cells = staged.cells.len();
                for (row, column, value) in staged.cells {
                    self.record_edit((row, column), value);
                }
                self.edits_changed();
                self.close_replace_bar();
                self.status = format!(
                    "Replaced {} in {}; review and save to apply",
                    bookie_gpui::messages::plural(staged.matches, "match", "matches"),
                    bookie_gpui::messages::plural(cells, "cell", "cells"),
                );
            }
            Err(message) => self.status = format!("No cells were changed: {message}"),
        }
        cx.notify();
    }

    pub(crate) fn replace_bar(&self, theme: Theme, cx: &mut Context<Self>) -> Option<Div> {
        let (find, with) = (self.replace.find.clone()?, self.replace.with.clone()?);
        if !self.replace.open {
            return None;
        }
        let options = self.replace.options;
        let toggle = |id: &'static str, label: &'static str, on: bool, flip: fn(&mut TextMatchOptions)| {
            segment(id, label, on, theme).on_click(cx.listener(move |this, _, _, cx| {
                flip(&mut this.replace.options);
                cx.notify();
            }))
        };
        let toggles = segmented(
            vec![
                toggle("replace-case", "Match case", options.match_case, |o| {
                    o.match_case = !o.match_case
                }),
                toggle("replace-word", "Whole word", options.whole_words, |o| {
                    o.whole_words = !o.whole_words
                }),
                toggle("replace-regex", "Regex", options.regex, |o| o.regex = !o.regex),
            ],
            theme,
        );
        let scope = segmented(
            vec![
                segment(
                    "replace-all-columns",
                    "All columns",
                    !self.replace.active_column_only,
                    theme,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.replace.active_column_only = false;
                    cx.notify();
                })),
                segment(
                    "replace-this-column",
                    "Active column",
                    self.replace.active_column_only,
                    theme,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.replace.active_column_only = true;
                    cx.notify();
                })),
            ],
            theme,
        );
        let field = |label: &'static str, input: Entity<TextInput>| {
            task_bar_frame(theme)
                .child(div().w(px(size::FORM_LABEL_WIDTH)).flex_none().child(task_title(label)))
                .child(div().flex_1().min_w_0().child(input))
        };
        Some(
            div()
                .flex()
                .flex_col()
                .child(task_bar("Replace in loaded rows", theme))
                .child(field("Find", find))
                .child(field("Replace with", with))
                .child(task_bar_frame(theme).child(toggles).child(scope))
                .child(
                    task_bar_frame(theme)
                        .child(div().flex_1())
                        .child(
                            button(ButtonKind::Ghost, "cancel-replace", "Cancel", theme).on_click(cx.listener(
                                |this, _, _, cx| {
                                    this.close_replace_bar();
                                    cx.notify();
                                },
                            )),
                        )
                        .child(
                            button(ButtonKind::Primary, "apply-replace", "Replace all", theme)
                                .on_click(cx.listener(|this, _, _, cx| this.apply_replace(cx))),
                        ),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(value: &str) -> Cell {
        Cell::Text(value.to_string())
    }

    fn query(needle: &str, options: TextMatchOptions, column: Option<usize>) -> ReplaceQuery {
        ReplaceQuery {
            needle: needle.to_string(),
            options,
            column,
        }
    }

    fn rows() -> Vec<(u64, Vec<Cell>)> {
        vec![
            (10, vec![Cell::Int(1), text("Ada Lovelace"), text("ada")]),
            (11, vec![Cell::Int(2), text("Bob"), text("ADA!")]),
        ]
    }

    #[test]
    fn replacing_stages_each_changed_text_cell_with_its_source_row() {
        let staged = stage_replacements(
            &rows(),
            &[false, true, true],
            &query("ada", TextMatchOptions::default(), None),
            "Zed",
        )
        .expect("staged");
        assert_eq!(
            staged.cells,
            vec![
                (10, 1, text("Zed Lovelace")),
                (10, 2, text("Zed")),
                (11, 2, text("Zed!")),
            ]
        );
        assert_eq!(staged.matches, 3);
    }

    #[test]
    fn match_case_a_column_scope_and_non_editable_columns_narrow_the_replacement() {
        let case = TextMatchOptions {
            match_case: true,
            ..TextMatchOptions::default()
        };
        let staged =
            stage_replacements(&rows(), &[false, true, true], &query("ada", case, None), "Zed").expect("staged");
        assert_eq!(
            staged.cells,
            vec![(10, 2, text("Zed"))],
            "only the lower-case cell matches"
        );

        let scoped = stage_replacements(
            &rows(),
            &[false, true, true],
            &query("ada", TextMatchOptions::default(), Some(1)),
            "Zed",
        )
        .expect("staged");
        assert_eq!(scoped.cells, vec![(10, 1, text("Zed Lovelace"))]);

        let locked = stage_replacements(
            &rows(),
            &[false, false, false],
            &query("ada", TextMatchOptions::default(), None),
            "Zed",
        )
        .expect("staged");
        assert!(locked.cells.is_empty());
        assert_eq!(
            locked.skipped, 3,
            "matching cells that cannot be edited are counted, not changed"
        );
    }

    #[test]
    fn a_number_is_never_rewritten_and_an_empty_or_bad_pattern_is_refused() {
        let numbers = vec![(1, vec![Cell::Int(12345)])];
        let staged = stage_replacements(&numbers, &[true], &query("23", TextMatchOptions::default(), None), "9")
            .expect("staged");
        assert!(staged.cells.is_empty());
        assert_eq!(staged.skipped, 1);

        let empty = stage_replacements(
            &rows(),
            &[true, true, true],
            &query("", TextMatchOptions::default(), None),
            "x",
        )
        .expect("an empty search matches nothing");
        assert!(empty.cells.is_empty());
        let regex = TextMatchOptions {
            regex: true,
            ..TextMatchOptions::default()
        };
        assert!(stage_replacements(&rows(), &[true, true, true], &query("(", regex, None), "x").is_err());
    }
}
