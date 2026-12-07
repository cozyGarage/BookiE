use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex, Weak};

use bookie_app_services::completion::{SchemaIndex, referenced_tables};
use bookie_app_services::completion_proposals::{Candidate, CandidateKind, ranked_candidates};
use bookie_app_services::result_editability::grammar_for_driver;
use bookie_core::sql_dialect::qualified_table;
use gpui::{App, Context, Entity, SharedString, Task, WeakEntity, Window};
use gpui_kit::component::ActiveTheme;
use gpui_kit::component::input::{
    CompletionProvider, EditorState, InputContent, InputEdit, InputEditsEvent, InputEvent, RangeDecoration,
    RangeDecorationStyle, Rope, RopeExt,
};
use lsp_types::{
    CompletionContext, CompletionItem, CompletionItemKind, CompletionResponse, CompletionTextEdit, Range, TextEdit,
};

use bookie_gpui::live::LiveSession;

use crate::GridView;

const MAX_COMPLETION_BYTES: usize = 256 * 1024;
const MAX_COMPLETION_ITEMS: usize = 50;
const MAX_METADATA_TABLES: usize = 4;

pub(crate) fn retain_sql_selection(input: &Entity<EditorState>, window: &mut Window, cx: &mut Context<GridView>) {
    let mark = input.update(cx, |editor, cx| {
        editor.create_range_decorations_collection(Vec::new(), cx)
    });
    let applied = Rc::new(Cell::new(None));
    let refresh = move |input: &Entity<EditorState>, window: &Window, cx: &mut App, edited: bool| {
        let editor = input.read(cx);
        let range = editor.selected_range();
        let next = (!range.is_empty() && !editor.has_selection_focus(window, cx))
            .then(|| (range.start, range.end, cx.theme().selection));
        if applied.replace(next) == next && (!edited || next.is_none()) {
            return;
        }
        let decorations = next.map(|(start, end, color)| {
            RangeDecoration::new(start..end)
                .with_style(RangeDecorationStyle::Fill)
                .with_color(color)
        });
        mark.set(decorations.into_iter().collect(), cx);
    };
    let on_change = refresh.clone();
    cx.observe_in(input, window, move |_, input, window, cx| {
        on_change(&input, window, cx, false);
    })
    .detach();
    let on_focus = refresh.clone();
    cx.subscribe_in(input, window, move |_, input, event: &InputEvent, window, cx| {
        if matches!(event, InputEvent::Focus | InputEvent::Blur | InputEvent::Change) {
            on_focus(input, window, cx, matches!(event, InputEvent::Change));
        }
    })
    .detach();
    let input = input.downgrade();
    cx.observe_global_in::<crate::ui_theme::Active>(window, move |_, window, cx| {
        if let Some(input) = input.upgrade() {
            refresh(&input, window, cx, false);
        }
    })
    .detach();
}

pub(crate) struct SqlSnippetSession {
    tab_stops: Vec<bookie_app_services::snippets::TabStop>,
    active: usize,
    ignore_initial_edit: bool,
}

impl SqlSnippetSession {
    fn new(mut tab_stops: Vec<bookie_app_services::snippets::TabStop>, start: usize) -> Option<Self> {
        if tab_stops.first().is_none_or(|stop| stop.index == 0) {
            return None;
        }
        for stop in &mut tab_stops {
            for range in &mut stop.ranges {
                range.start += start;
                range.end += start;
            }
        }
        Some(Self {
            tab_stops,
            active: 0,
            ignore_initial_edit: true,
        })
    }

    fn active_ranges(&self) -> &[std::ops::Range<usize>] {
        &self.tab_stops[self.active].ranges
    }

    fn select_active(&self, editor: &mut EditorState, cx: &mut Context<EditorState>) {
        let ranges = self.active_ranges();
        let Some((last, previous)) = ranges.split_last() else {
            return;
        };
        editor.set_selected_range(last.clone(), cx);
        for range in previous.iter().rev() {
            editor.add_selection(range.clone(), cx);
        }
    }

    fn move_to(&mut self, backwards: bool) -> bool {
        let next = if backwards {
            self.active.checked_sub(1)
        } else {
            (self.active + 1 < self.tab_stops.len()).then_some(self.active + 1)
        };
        if let Some(next) = next {
            self.active = next;
        }
        next.is_some()
    }

    fn active_contains(&self, range: &std::ops::Range<usize>) -> bool {
        self.active_ranges()
            .iter()
            .any(|stop| stop.start <= range.start && range.end <= stop.end)
    }

    fn apply_edit(&mut self, edit: InputEdit) -> bool {
        let active_range = self
            .active_ranges()
            .iter()
            .position(|range| range.start <= edit.start_byte && edit.old_end_byte <= range.end);
        let Some(active_range) = active_range else {
            return false;
        };
        let delta = edit.new_end_byte as isize - edit.old_end_byte as isize;
        let active = self.active;
        for (tab_stop_index, tab_stop) in self.tab_stops.iter_mut().enumerate() {
            for (range_index, range) in tab_stop.ranges.iter_mut().enumerate() {
                if tab_stop_index == active && range_index == active_range {
                    let Some(end) = range.end.checked_add_signed(delta) else {
                        return false;
                    };
                    range.end = end;
                } else if edit.old_end_byte <= range.start {
                    let (Some(start), Some(end)) = (
                        range.start.checked_add_signed(delta),
                        range.end.checked_add_signed(delta),
                    ) else {
                        return false;
                    };
                    range.start = start;
                    range.end = end;
                } else if edit.start_byte < range.end {
                    return false;
                }
            }
        }
        true
    }
}

#[derive(Default)]
struct CompletionIndex {
    session: Weak<LiveSession>,
    tables: Option<Arc<Vec<bookie_core::TableInfo>>>,
    index: SchemaIndex,
}

impl CompletionIndex {
    fn prepare(&mut self, session: &Arc<LiveSession>, grammar: bookie_core::sql_syntax::SqlGrammar) {
        let identity = Arc::downgrade(session);
        let tables = session.tables();
        if !self.session.ptr_eq(&identity) || self.tables.as_ref().is_none_or(|old| !Arc::ptr_eq(old, &tables)) {
            self.session = identity;
            self.index.grammar = Some(grammar);
            self.index.set_tables(
                tables
                    .iter()
                    .map(|table| qualified_table(&session.driver_id, table.schema.as_deref(), &table.name))
                    .collect(),
            );
            self.tables = Some(tables);
        }
        self.index.invalidate_columns();
    }
}

struct SqlCompletion(WeakEntity<GridView>, Arc<Mutex<CompletionIndex>>);

impl CompletionProvider for SqlCompletion {
    fn completions(
        &self,
        text: &Rope,
        offset: usize,
        trigger: CompletionContext,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<CompletionResponse>> {
        if text.len() > MAX_COMPLETION_BYTES {
            return Task::ready(Ok(CompletionResponse::Array(Vec::new())));
        }
        if trigger.trigger_kind == lsp_types::CompletionTriggerKind::TRIGGER_CHARACTER && !auto_suggest(text, offset) {
            return Task::ready(Ok(CompletionResponse::Array(Vec::new())));
        }
        let text = text.clone();
        let view = self.0.clone();
        let cache = self.1.clone();
        cx.spawn(async move |cx| {
            let context = view
                .read_with(cx, |view, _| Some((view.live.clone()?, view.schema_context.clone())))
                .ok()
                .flatten();
            let Some((session, schema)) = context else {
                return Ok(CompletionResponse::Array(Vec::new()));
            };
            let current_session = session.clone();
            let current_schema = schema.clone();
            let items = cx
                .background_executor()
                .spawn(async move { completion_items(&text, offset, &session, schema.as_deref(), &cache) })
                .await;
            let still_current = view
                .read_with(cx, |view, _| {
                    view.live
                        .as_ref()
                        .is_some_and(|session| Arc::ptr_eq(session, &current_session))
                        && view.schema_context == current_schema
                })
                .unwrap_or(false);
            Ok(CompletionResponse::Array(if still_current {
                items
            } else {
                Vec::new()
            }))
        })
    }

    fn is_completion_trigger(&self, _: usize, inserted: &str, _: &mut App) -> bool {
        matches!(inserted, " " | ".")
    }
}

fn auto_suggest(text: &Rope, offset: usize) -> bool {
    let point = text.offset_to_position(offset);
    let start = text.position_to_offset(&lsp_types::Position::new(point.line, 0));
    let line = text.slice(start..offset).to_string();
    if line.ends_with('.') {
        return true;
    }
    line.split_whitespace().next_back().is_some_and(|word| {
        [
            "FROM", "JOIN", "INTO", "UPDATE", "SELECT", "WHERE", "ON", "AND", "OR", "BY",
        ]
        .iter()
        .any(|keyword| word.eq_ignore_ascii_case(keyword))
    })
}

fn completion_items(
    text: &Rope,
    offset: usize,
    session: &Arc<LiveSession>,
    schema: Option<&str>,
    cache: &Mutex<CompletionIndex>,
) -> Vec<CompletionItem> {
    let Some(grammar) = grammar_for_driver(&session.driver_id) else {
        return Vec::new();
    };
    let sql = text.to_string();
    let tables = session.tables();
    let columns = referenced_tables(&sql, offset, Some(grammar))
        .into_iter()
        .take(MAX_METADATA_TABLES)
        .filter_map(|reference| {
            let (explicit_schema, name) =
                bookie_app_services::completion_identifiers::split_table_reference(&reference, Some(grammar))?;
            let requested = explicit_schema.as_deref().or(schema);
            let mut matches = tables.iter().filter(|table| {
                table.name == name && requested.is_none_or(|schema| table.schema.as_deref() == Some(schema))
            });
            let table = matches.next()?;
            if matches.next().is_some() {
                return None;
            }
            Some((reference, session.completion_columns(table).ok()?))
        })
        .collect::<Vec<_>>();
    let types: HashMap<String, String> = columns
        .iter()
        .flat_map(|(_, columns)| columns.iter())
        .map(|column| (column.name.clone(), column.data_type.clone()))
        .collect();
    let Ok(mut cache) = cache.lock() else { return Vec::new() };
    cache.prepare(session, grammar);
    for (reference, columns) in columns {
        cache
            .index
            .set_columns(&reference, columns.into_iter().map(|column| column.name).collect());
    }
    let result = ranked_candidates(&sql, offset, &cache.index);
    drop(cache);
    let range = Range::new(
        text.offset_to_position(result.range.start),
        text.offset_to_position(result.range.end),
    );
    result
        .items
        .into_iter()
        .take(MAX_COMPLETION_ITEMS)
        .enumerate()
        .map(|(rank, candidate)| completion_item(rank, candidate, range, &types))
        .collect()
}

fn completion_item(rank: usize, candidate: Candidate, range: Range, types: &HashMap<String, String>) -> CompletionItem {
    let kind = match candidate.kind {
        CandidateKind::Column => CompletionItemKind::FIELD,
        CandidateKind::Local => CompletionItemKind::VARIABLE,
        CandidateKind::Function => CompletionItemKind::FUNCTION,
        CandidateKind::Table => CompletionItemKind::CLASS,
        CandidateKind::Keyword => CompletionItemKind::KEYWORD,
    };
    let data_type = (candidate.kind == CandidateKind::Column)
        .then(|| types.get(&candidate.label))
        .flatten();
    let detail = match (data_type, candidate.detail) {
        (Some(data_type), Some(table)) => Some(format!("{data_type} · {table}")),
        (_, table) => table,
    };
    CompletionItem {
        label: candidate.label,
        kind: Some(kind),
        detail,
        sort_text: Some(format!("{rank:04}")),
        text_edit: Some(CompletionTextEdit::Edit(TextEdit::new(range, candidate.insert))),
        ..CompletionItem::default()
    }
}

impl GridView {
    pub(crate) fn load_sql_snippets(cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let snippets = cx
                .background_executor()
                .spawn(async move { read_saved_snippets() })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.sql_snippets = Some(snippets);
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn open_external_sql(
        &mut self,
        text: impl Into<InputContent>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.can_open_external_sql(cx) {
            return false;
        }
        self.tabs.open_query();
        self.sync_grid_owner(cx);
        self.set_sql_text(text, window, cx);
        true
    }

    pub(crate) fn can_open_external_sql(&mut self, cx: &mut Context<Self>) -> bool {
        let current = self.sql_input(cx).read(cx).value();
        let unchanged_activity = self.search.sql_file.activity_sql.as_deref() == Some(current.as_ref());
        if self.tabs.items.contains(&bookie_gpui::shell::Tab::Query) && !current.is_empty() && !unchanged_activity {
            self.status = "The query editor is not empty; save it if needed, then close or clear it before opening another statement".into();
            cx.notify();
            return false;
        }
        true
    }

    pub(crate) fn set_sql_text(&mut self, text: impl Into<InputContent>, window: &mut Window, cx: &mut Context<Self>) {
        self.recovered_query_context = None;
        self.search.sql_file.activity_sql = None;
        self.sql_input(cx)
            .update(cx, |editor, cx| editor.set_value(text, window, cx));
        self.forget_bookmarks();
        self.sql_mark_revision(cx).advance();
    }

    pub(crate) fn install_sql_completion(editor: &mut EditorState, view: WeakEntity<Self>) {
        editor.lsp_mut().completion_provider = Some(Rc::new(SqlCompletion(view, Arc::default())));
    }

    pub(crate) fn clear_sql_diagnostics(editor: &mut EditorState, cx: &mut Context<EditorState>) {
        if let Some(diagnostics) = editor.diagnostics_mut() {
            diagnostics.clear();
        }
        cx.notify();
    }

    pub(crate) fn show_sql_diagnostic(&mut self, message: String, cx: &mut Context<Self>) {
        self.panel.diagnostic_message = Some(message);
        self.render_sql_diagnostic(cx);
    }

    pub(crate) fn refresh_sql_diagnostic(&self, cx: &mut Context<Self>) {
        if self
            .sql_input(cx)
            .read(cx)
            .diagnostics()
            .is_some_and(|diagnostics| !diagnostics.is_empty())
        {
            self.render_sql_diagnostic(cx);
        }
    }

    fn render_sql_diagnostic(&self, cx: &mut Context<Self>) {
        let Some(raw) = &self.panel.diagnostic_message else {
            return;
        };
        let message = self.privacy_text(raw, "Database error details hidden").to_owned();
        let Some((sql, position, _, source)) = &self.panel.error_location else {
            return;
        };
        self.sql_input(cx).update(cx, |editor, cx| {
            let Some((_, bytes)) =
                crate::run_cursor_ui::mapped_error_location(editor.value().as_ref(), sql, *position, source.as_ref())
            else {
                return;
            };
            let start = editor.text().offset_to_position(bytes.start);
            let end = editor.text().offset_to_position(bytes.end);
            if let Some(diagnostics) = editor.diagnostics_mut() {
                diagnostics.clear();
                diagnostics.push(lsp_types::Diagnostic {
                    range: Range::new(start, end),
                    severity: Some(lsp_types::DiagnosticSeverity::ERROR),
                    source: Some("Database".to_owned()),
                    message,
                    ..Default::default()
                });
                cx.notify();
            }
        });
    }

    pub(crate) fn insert_sql_snippet(&mut self, body: &str, window: &mut Window, cx: &mut Context<Self>) {
        let expansion = match bookie_app_services::snippets::expand(body) {
            Ok(expansion) => expansion,
            Err(error) => {
                self.report_error(format!("Cannot insert snippet: {error}"));
                cx.notify();
                return;
            }
        };
        let selection = self.sql_input(cx).read(cx).selected_range();
        let start = selection.start;
        let session = SqlSnippetSession::new(expansion.tab_stops, start);
        self.query_tab.update(cx, |tab, _| tab.snippet_session = None);
        self.sql_input(cx).update(cx, |editor, cx| {
            editor.set_selected_range(selection, cx);
            editor.replace(SharedString::from(expansion.text), window, cx);
            if let Some(session) = &session {
                session.select_active(editor, cx);
            } else {
                let cursor = start + expansion.cursor;
                editor.set_selected_range(cursor..cursor, cx);
            }
            editor.focus(window, cx);
        });
        self.query_tab.update(cx, |tab, _| tab.snippet_session = session);
    }

    pub(crate) fn update_sql_snippet_edits(&mut self, event: &InputEditsEvent, cx: &mut App) {
        self.query_tab.update(cx, |tab, _| {
            let Some(session) = &mut tab.snippet_session else {
                return;
            };
            if session.ignore_initial_edit {
                session.ignore_initial_edit = false;
                return;
            }
            if !event.edits().iter().all(|(edit, _)| session.apply_edit(*edit)) {
                tab.snippet_session = None;
            }
        });
    }

    pub(crate) fn move_sql_snippet_tab_stop(&mut self, backwards: bool, cx: &mut Context<Self>) -> bool {
        let Some(mut session) = self.query_tab.update(cx, |tab, _| tab.snippet_session.take()) else {
            return false;
        };
        let selection = self.sql_input(cx).read(cx).selected_range();
        if !session.active_contains(&selection) {
            return false;
        }
        let moved = session.move_to(backwards);
        if moved {
            self.sql_input(cx)
                .update(cx, |editor, cx| session.select_active(editor, cx));
            self.query_tab.update(cx, |tab, _| tab.snippet_session = Some(session));
        }
        true
    }
}

pub(crate) fn snippet_menu(
    mut menu: gpui_kit::component::menu::PopupMenu,
    owner: &WeakEntity<GridView>,
    snippets: Option<Vec<bookie_app_services::snippets::Snippet>>,
) -> gpui_kit::component::menu::PopupMenu {
    use bookie_app_services::snippets::Snippet;
    use gpui_kit::component::menu::PopupMenuItem;
    let loading = snippets.is_none();
    let snippets = snippets.unwrap_or_default();
    menu = menu.separator();
    if loading {
        menu = menu.item(PopupMenuItem::new("Loading saved snippets…").disabled(true));
    }
    let examples = [
        ("SELECT template", "SELECT $0\nFROM "),
        (
            "Common table expression",
            "WITH query AS (\n    $0\n)\nSELECT * FROM query;",
        ),
    ]
    .into_iter()
    .map(|(name, body)| Snippet {
        name: name.into(),
        body: body.into(),
    });
    for snippet in examples.chain(snippets) {
        let owner = owner.clone();
        menu = menu.item(PopupMenuItem::new(snippet.name).on_click(move |_, window, cx| {
            let _ = owner.update(cx, |view, cx| view.insert_sql_snippet(&snippet.body, window, cx));
        }));
    }
    menu
}

fn read_saved_snippets() -> Vec<bookie_app_services::snippets::Snippet> {
    bookie_app_services::snippets::SnippetStore::open().map_or_else(Vec::new, |store| store.list())
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    #[test]
    fn a_column_completion_carries_its_kind_type_owner_and_rank() {
        let range = Range::default();
        let types = HashMap::from([("total".to_string(), "REAL".to_string())]);
        let column = completion_item(
            0,
            Candidate {
                label: "total".into(),
                insert: "\"total\"".into(),
                kind: CandidateKind::Column,
                detail: Some("orders".into()),
            },
            range,
            &types,
        );
        assert_eq!(column.kind, Some(CompletionItemKind::FIELD));
        assert_eq!(column.detail.as_deref(), Some("REAL · orders"));
        let function = completion_item(
            1,
            Candidate {
                label: "COUNT".into(),
                insert: "COUNT".into(),
                kind: CandidateKind::Function,
                detail: None,
            },
            range,
            &types,
        );
        assert_eq!(function.kind, Some(CompletionItemKind::FUNCTION));
        let keyword = completion_item(
            2,
            Candidate {
                label: "SELECT".into(),
                insert: "SELECT".into(),
                kind: CandidateKind::Keyword,
                detail: None,
            },
            range,
            &types,
        );
        assert_eq!(keyword.kind, Some(CompletionItemKind::KEYWORD));
        assert!(column.sort_text < function.sort_text);
        assert!(function.sort_text < keyword.sort_text);
    }

    #[test]
    fn automatic_completion_is_limited_to_sql_boundaries() {
        for (sql, expected) in [
            ("SELECT 1 ", false),
            ("select x FROM ", true),
            ("o.", true),
            ("雪 JOIN ", true),
        ] {
            assert_eq!(auto_suggest(&Rope::from(sql), sql.len()), expected, "{sql}");
        }
    }

    #[gpui::test]
    fn saved_snippets_are_loaded_into_the_window(cx: &mut TestAppContext) {
        let (view, cx) = crate::ui_tests::open(cx);
        let store = bookie_app_services::snippets::SnippetStore::open();
        assert!(store.is_some(), "the isolated snippet path should exist");
        let Some(store) = store else { return };
        let name = format!("background-load-{}", std::process::id());
        assert!(store.save(&name, "SELECT $0").is_ok());
        assert!(store.flush().is_ok());

        cx.update(|_, cx| view.update(cx, |_, cx| GridView::load_sql_snippets(cx)));
        cx.run_until_parked();

        view.read_with(cx, |view, _| {
            assert!(
                view.sql_snippets
                    .as_ref()
                    .is_some_and(|snippets| snippets.iter().any(|snippet| snippet.name == name))
            );
        });
    }
}

#[cfg(test)]
mod interaction_tests {
    use gpui::TestAppContext;

    #[gpui::test]
    fn alias_completion_accepts_a_quoted_column_and_escape_dismisses(cx: &mut TestAppContext) {
        let (view, cx, _orders) = crate::ui_tests::live_ui_tests::open_live(cx);
        cx.simulate_keystrokes("ctrl-t");
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.sql_input(cx).update(cx, |editor, cx| {
                    editor.set_value("SELECT o.c FROM orders o", window, cx);
                    editor.set_cursor_position(lsp_types::Position::new(0, 10), window, cx);
                    editor.focus(window, cx);
                    editor.show_completions(window, cx);
                });
            });
        });
        let editor = view.read_with(cx, |view, cx| view.sql_input(cx));
        crate::ui_tests::test_kit::until_entity(&editor, cx, "completion menu", |editor| {
            editor.completion_menu_state().open
        });
        view.read_with(cx, |view, cx| {
            let editor = view.sql_input(cx).read(cx);
            let menu = editor.completion_menu_state();
            assert!(
                menu.items
                    .iter()
                    .any(|item| item.label == "customer" && item.kind == Some(lsp_types::CompletionItemKind::FIELD))
            );
        });
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        view.read_with(cx, |view, cx| {
            assert!(!view.sql_input(cx).read(cx).completion_menu_state().open)
        });
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.sql_input(cx)
                    .update(cx, |editor, cx| editor.show_completions(window, cx))
            })
        });
        crate::ui_tests::test_kit::until_entity(&editor, cx, "completion menu to reopen", |editor| {
            editor.completion_menu_state().open
        });
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        view.read_with(cx, |view, cx| {
            assert!(view.sql_input(cx).read(cx).value().contains("o.\"customer\""))
        });
    }
}
