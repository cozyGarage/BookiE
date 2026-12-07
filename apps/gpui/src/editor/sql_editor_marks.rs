use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use bookie_app_services::result_editability::grammar_for_driver;
use bookie_core::sql_syntax::script::ScriptTokenKind;
use bookie_core::sql_syntax::script::{LexicalSettings, ScriptPlan};
use bookie_gpui::theme::size::GUTTER_MARKER_WIDTH;
use gpui::{App, AsyncApp, Context, Entity, WeakEntity, px};
use gpui_kit::component::input::{
    EditorState, GutterDecoration, GutterDecorationCollection, InputEditsEvent, InputEvent, RangeDecoration,
    RangeDecorationCollection, Rope,
};

use crate::GridView;
use crate::ui_theme::ThemeExt;

const MARK_DOCUMENT_BYTES: usize = 256 * 1024;
const MAX_OCCURRENCES: usize = 100;
const MAX_CARET_WORD_BYTES: usize = 200;
const EDIT_DEBOUNCE: Duration = Duration::from_millis(80);
const CURSOR_DEBOUNCE: Duration = Duration::from_millis(16);

#[derive(Default)]
pub(crate) struct SqlMarkRevision {
    value: Cell<u64>,
    edits: RefCell<Vec<(u64, Option<usize>)>>,
    statement_ranges: RefCell<Arc<[Range<usize>]>>,
    gutter: RefCell<Option<GutterDecorationCollection>>,
    #[cfg(test)]
    plan_builds: Cell<usize>,
    #[cfg(test)]
    bar: Cell<Option<gpui::Hsla>>,
    #[cfg(test)]
    full_materialized_bytes: Cell<usize>,
    #[cfg(test)]
    suffix_materialized_bytes: Cell<usize>,
}

impl SqlMarkRevision {
    fn get(&self) -> u64 {
        self.value.get()
    }

    pub(crate) fn revision(&self) -> u64 {
        self.get()
    }

    pub(crate) fn statement_ranges(&self) -> Arc<[Range<usize>]> {
        self.statement_ranges.borrow().clone()
    }

    pub(crate) fn advance(&self) {
        self.advance_from(None);
    }

    fn advance_from(&self, start: Option<usize>) {
        let revision = self.get().wrapping_add(1);
        self.value.set(revision);
        let mut edits = self.edits.borrow_mut();
        edits.push((revision, start));
        if edits.len() > 256 {
            edits.clear();
            edits.push((revision, None));
        }
    }

    fn restart_byte_since(&self, revision: u64) -> Option<usize> {
        let edits = self.edits.borrow();
        let relevant = edits.iter().filter(|(edit_revision, _)| *edit_revision > revision);
        let mut earliest = None;
        for (_, start) in relevant {
            let start = (*start)?;
            earliest = Some(earliest.map_or(start, |current: usize| current.min(start)));
        }
        earliest
    }

    fn prune_edits_through(&self, revision: u64) {
        self.edits
            .borrow_mut()
            .retain(|(edit_revision, _)| *edit_revision > revision);
    }

    #[cfg(test)]
    pub(crate) fn plan_builds(&self) -> usize {
        self.plan_builds.get()
    }

    #[cfg(test)]
    pub(crate) fn recoloured_bar(&self) -> Option<gpui::Hsla> {
        self.bar.get()
    }

    #[cfg(test)]
    fn note_plan_build(&self, bytes: usize) {
        self.plan_builds.set(self.plan_builds.get() + 1);
        self.full_materialized_bytes
            .set(self.full_materialized_bytes.get() + bytes);
    }

    #[cfg(test)]
    fn note_suffix_materialized(&self, bytes: usize) {
        self.suffix_materialized_bytes
            .set(self.suffix_materialized_bytes.get() + bytes);
    }

    #[cfg(test)]
    pub(crate) fn full_materialized_bytes(&self) -> usize {
        self.full_materialized_bytes.get()
    }

    #[cfg(test)]
    pub(crate) fn suffix_materialized_bytes(&self) -> usize {
        self.suffix_materialized_bytes.get()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct MarkKey {
    revision: u64,
    length: usize,
    cursor: usize,
    selected: Range<usize>,
    driver: String,
}

struct MarkSnapshot {
    revision: u64,
    length: usize,
    driver: String,
    rope: Rope,
    plan: Option<ScriptPlan>,
    statement_ranges: Arc<[Range<usize>]>,
}

impl MarkSnapshot {
    fn new(revision: u64, driver: String, rope: Rope) -> Self {
        let text = rope.to_string();
        let plan = grammar_for_driver(&driver)
            .map(|grammar| ScriptPlan::build_incremental(&text, grammar, LexicalSettings::default_for(grammar)));
        let statement_ranges = statement_ranges(&rope, plan.as_ref());
        Self {
            revision,
            length: rope.len(),
            driver,
            rope,
            plan,
            statement_ranges,
        }
    }

    fn matches(&self, key: &MarkKey) -> bool {
        self.revision == key.revision && self.length == key.length && self.driver == key.driver
    }
}

#[derive(Clone)]
struct MarkState {
    revision: Rc<SqlMarkRevision>,
    snapshot: Rc<RefCell<Option<MarkSnapshot>>>,
    last_applied: Rc<RefCell<Option<MarkKey>>>,
    pending: Rc<Cell<bool>>,
    decorations_cleared: Rc<Cell<bool>>,
    gutter: GutterDecorationCollection,
    ranges: RangeDecorationCollection,
}

fn mark_key(view: &GridView, cx: &App, revision: u64) -> MarkKey {
    let editor = view.sql_input(cx).read(cx);
    MarkKey {
        revision,
        length: editor.text().len(),
        cursor: editor.cursor(),
        selected: editor.selected_range(),
        driver: view
            .live
            .as_ref()
            .map_or("postgres", |session| &session.driver_id)
            .to_owned(),
    }
}

type MarkRanges = (Arc<[Range<usize>]>, Vec<Range<usize>>);

fn mark_ranges(snapshot: &MarkSnapshot, key: &MarkKey) -> MarkRanges {
    let ranges = snapshot
        .plan
        .as_ref()
        .map(|plan| matching_ranges(&snapshot.rope, key.cursor, &key.selected, plan))
        .unwrap_or_default();
    (Arc::clone(&snapshot.statement_ranges), ranges)
}

fn statement_ranges(rope: &Rope, plan: Option<&ScriptPlan>) -> Arc<[Range<usize>]> {
    plan.into_iter()
        .flat_map(ScriptPlan::statements)
        .filter_map(|statement| trimmed_rope_range(rope, statement.range.clone()))
        .collect()
}

fn statement_ranges_after_reparse(
    plan: &ScriptPlan,
    restart: usize,
    previous: &[Range<usize>],
    mut trim: impl FnMut(Range<usize>) -> Option<Range<usize>>,
) -> Arc<[Range<usize>]> {
    let prefix_count = previous.partition_point(|range| range.end <= restart);
    let statements = plan.statements();
    let suffix_start = statements.partition_point(|statement| statement.range.end <= restart);
    let mut ranges = Vec::with_capacity(prefix_count + statements.len() - suffix_start);
    ranges.extend_from_slice(&previous[..prefix_count]);
    ranges.extend(
        statements[suffix_start..]
            .iter()
            .filter_map(|statement| trim(statement.range.clone())),
    );
    Arc::from(ranges)
}

fn trimmed_rope_range(rope: &Rope, range: Range<usize>) -> Option<Range<usize>> {
    let slice = rope.slice(range.clone());
    let mut start = range.start;
    for character in slice.chars() {
        if !character.is_whitespace() {
            break;
        }
        start += character.len_utf8();
    }
    if start == range.end {
        return None;
    }
    let mut end = range.end;
    for character in slice.chars_at(slice.len()).reversed() {
        if !character.is_whitespace() {
            break;
        }
        end -= character.len_utf8();
    }
    Some(start..end)
}

fn bar_colour(cx: &App) -> gpui::Hsla {
    gpui::Hsla::from(gpui::rgb(bookie_gpui::theme::Theme::current(cx).success))
}

fn statement_bars(statements: &[Range<usize>], bar: gpui::Hsla) -> Vec<GutterDecoration> {
    statements
        .iter()
        .cloned()
        .map(|range| GutterDecoration::new(range).with_color(bar))
        .collect()
}

impl GridView {
    pub(crate) fn recolour_statement_bars(&self, cx: &mut App) {
        let revision = self.query_tab.read(cx).mark_revision.clone();
        if let Some(gutter) = revision.gutter.borrow().as_ref() {
            let bar = bar_colour(cx);
            gutter.set(statement_bars(&revision.statement_ranges(), bar), cx);
            #[cfg(test)]
            revision.bar.set(Some(bar));
        }
    }

    pub(crate) fn observe_sql_marks(input: &Entity<EditorState>, cx: &mut Context<Self>) -> Rc<SqlMarkRevision> {
        let (gutter, ranges) = input.update(cx, |editor, cx| {
            editor.set_gutter_decorations_width(px(GUTTER_MARKER_WIDTH), cx);
            (
                editor.create_gutter_decorations_collection(Vec::new(), cx),
                editor.create_range_decorations_collection(Vec::new(), cx),
            )
        });
        let revision = Rc::new(SqlMarkRevision::default());
        cx.observe_global::<crate::ui_theme::Active>(|this, cx| this.recolour_statement_bars(cx))
            .detach();
        *revision.gutter.borrow_mut() = Some(gutter.clone());
        let edited_revision = revision.clone();
        let edit_event_seen = Rc::new(Cell::new(false));
        let edit_event_revision = edited_revision.clone();
        let edit_event_seen_by_change = edit_event_seen.clone();
        cx.subscribe(input, move |_, _, event: &InputEditsEvent, _| {
            edit_event_seen.set(true);
            let start = event.edits().iter().map(|(edit, _)| edit.start_byte).min();
            edit_event_revision.advance_from(start);
        })
        .detach();
        cx.subscribe(input, move |_, _, event: &InputEvent, _| {
            if matches!(event, InputEvent::Change) && !edit_event_seen_by_change.replace(false) {
                edited_revision.advance();
            }
        })
        .detach();
        let state = MarkState {
            revision,
            snapshot: Rc::new(RefCell::new(None)),
            last_applied: Rc::new(RefCell::new(None)),
            pending: Rc::new(Cell::new(false)),
            decorations_cleared: Rc::new(Cell::new(false)),
            gutter,
            ranges,
        };
        let mark_revision = state.revision.clone();
        cx.observe(input, move |view, _, cx| observe_marks(view, cx, state.clone()))
            .detach();
        mark_revision
    }
}

fn observe_marks(view: &GridView, cx: &mut Context<GridView>, state: MarkState) {
    let key = mark_key(view, cx, state.revision.get());
    if key.length == 0 || key.length > MARK_DOCUMENT_BYTES {
        invalidate_marks(&state, key, cx);
        return;
    }
    if state.last_applied.borrow().as_ref() == Some(&key) {
        return;
    }
    let has_snapshot = state
        .snapshot
        .borrow()
        .as_ref()
        .is_some_and(|cached| cached.matches(&key));
    if !has_snapshot {
        clear_decorations(&state, cx);
    }
    if !state.pending.replace(true) {
        let worker_state = state.clone();
        cx.spawn(async move |this, cx| run_mark_worker(this, cx.clone(), worker_state).await)
            .detach();
    }
}

fn clear_decorations(state: &MarkState, cx: &mut Context<GridView>) {
    *state.revision.statement_ranges.borrow_mut() = Arc::default();
    if !state.decorations_cleared.replace(true) {
        state.gutter.set(Vec::new(), cx);
        state.ranges.set(Vec::new(), cx);
        cx.notify();
    }
}

fn invalidate_marks(state: &MarkState, key: MarkKey, cx: &mut Context<GridView>) {
    state.snapshot.borrow_mut().take();
    *state.last_applied.borrow_mut() = Some(key);
    clear_decorations(state, cx);
}

async fn run_mark_worker(this: WeakEntity<GridView>, mut cx: AsyncApp, state: MarkState) {
    let mut baseline = state.snapshot.borrow_mut().take();
    loop {
        let Some(before) = this
            .update(&mut cx, |view, cx| mark_key(view, cx, state.revision.get()))
            .ok()
        else {
            state.pending.set(false);
            return;
        };
        let delay = if baseline.as_ref().is_some_and(|snapshot| snapshot.matches(&before)) {
            CURSOR_DEBOUNCE
        } else {
            EDIT_DEBOUNCE
        };
        cx.background_executor().timer(delay).await;

        let Some(key) = this
            .update(&mut cx, |view, cx| mark_key(view, cx, state.revision.get()))
            .ok()
        else {
            state.pending.set(false);
            return;
        };
        if key != before {
            continue;
        }
        if key.length == 0 || key.length > MARK_DOCUMENT_BYTES {
            let _ = this.update(&mut cx, |_, cx| invalidate_marks(&state, key, cx));
            state.pending.set(false);
            return;
        }

        let reuses_snapshot = baseline.as_ref().is_some_and(|snapshot| snapshot.matches(&key));
        let incremental_start = baseline.as_ref().and_then(|snapshot| {
            if snapshot.driver != key.driver {
                return None;
            }
            let changed_at = state.revision.restart_byte_since(snapshot.revision)?;
            snapshot.plan.as_ref()?.restart_offset_before(changed_at)
        });
        #[cfg(test)]
        let full_build = !reuses_snapshot && incremental_start.is_none();
        let rope = if reuses_snapshot {
            None
        } else {
            let Some(rope) = this
                .update(&mut cx, |view, cx| view.sql_input(cx).read(cx).text().clone())
                .ok()
            else {
                state.pending.set(false);
                return;
            };
            Some(rope)
        };
        #[cfg(test)]
        if full_build {
            state.revision.note_plan_build(key.length);
        }
        #[cfg(test)]
        if let Some(start) = incremental_start {
            state.revision.note_suffix_materialized(key.length - start);
        }
        let built = build_marks(&mut cx, baseline.take(), key.clone(), incremental_start, rope).await;

        let Some((snapshot, (statements, matches))) = built else {
            state.pending.set(false);
            return;
        };
        let mut unapplied_snapshot = Some(snapshot);
        let applied = this.update(&mut cx, |view, cx| {
            if mark_key(view, cx, state.revision.get()) != key {
                return false;
            }
            let Some(snapshot) = unapplied_snapshot.take() else {
                return false;
            };
            *state.snapshot.borrow_mut() = Some(snapshot);
            *state.last_applied.borrow_mut() = Some(key);
            state.decorations_cleared.set(false);
            if !Arc::ptr_eq(&state.revision.statement_ranges.borrow(), &statements) {
                *state.revision.statement_ranges.borrow_mut() = Arc::clone(&statements);
                state.gutter.set(statement_bars(&statements, bar_colour(cx)), cx);
            }
            state
                .ranges
                .set(matches.into_iter().map(RangeDecoration::new).collect(), cx);
            cx.notify();
            true
        });
        match applied {
            Ok(true) => {
                let revision = state.last_applied.borrow().as_ref().map_or(0, |key| key.revision);
                state.revision.prune_edits_through(revision);
                state.pending.set(false);
                return;
            }
            Ok(false) => {
                let Some(snapshot) = unapplied_snapshot.take() else {
                    state.pending.set(false);
                    return;
                };
                state.revision.prune_edits_through(snapshot.revision);
                baseline = Some(snapshot);
            }
            Err(_) => {
                state.pending.set(false);
                return;
            }
        }
    }
}

async fn build_marks(
    cx: &mut AsyncApp,
    previous: Option<MarkSnapshot>,
    target: MarkKey,
    incremental_start: Option<usize>,
    rope: Option<Rope>,
) -> Option<(MarkSnapshot, MarkRanges)> {
    cx.background_executor()
        .spawn(async move {
            let snapshot = if rope.is_none() {
                previous?
            } else {
                let rope = rope?;
                match (previous, incremental_start) {
                    (Some(mut snapshot), Some(start)) => {
                        let suffix = rope.slice(start..).to_string();
                        let previous_ranges = Arc::clone(&snapshot.statement_ranges);
                        if snapshot
                            .plan
                            .as_mut()
                            .is_some_and(|plan| plan.reparse_suffix(start, &suffix))
                        {
                            snapshot.revision = target.revision;
                            snapshot.length = target.length;
                            snapshot.driver = target.driver.clone();
                            snapshot.rope = rope;
                            snapshot.statement_ranges = statement_ranges_after_reparse(
                                snapshot.plan.as_ref()?,
                                start,
                                &previous_ranges,
                                |range| trimmed_rope_range(&snapshot.rope, range),
                            );
                            snapshot
                        } else {
                            MarkSnapshot::new(target.revision, target.driver.clone(), rope)
                        }
                    }
                    _ => MarkSnapshot::new(target.revision, target.driver.clone(), rope),
                }
            };
            let marks = mark_ranges(&snapshot, &target);
            Some((snapshot, marks))
        })
        .await
}

fn matching_ranges(rope: &Rope, cursor: usize, selected: &Range<usize>, plan: &ScriptPlan) -> Vec<Range<usize>> {
    let tokens = || plan.tokens(0..rope.len());
    if !selected.is_empty() {
        let Some(word) = plan
            .tokens(selected.clone())
            .next()
            .filter(|token| token.range == *selected && token.kind == ScriptTokenKind::Word)
            .map(|token| rope.slice(token.range).to_string())
        else {
            return Vec::new();
        };
        return tokens()
            .filter(|token| {
                token.kind == ScriptTokenKind::Word
                    && token.range != *selected
                    && rope_word_matches(rope, token.range.clone(), &word)
            })
            .take(MAX_OCCURRENCES)
            .map(|token| token.range)
            .collect();
    }
    if !plan
        .tokens(cursor.saturating_sub(1)..cursor.saturating_add(1))
        .any(|token| {
            matches!(token.kind, ScriptTokenKind::OpenParen | ScriptTokenKind::CloseParen)
                && [token.range.start, token.range.end].contains(&cursor)
        })
    {
        return caret_word_occurrences(rope, cursor, plan);
    }
    let mut open = Vec::new();
    for token in tokens() {
        match token.kind {
            ScriptTokenKind::OpenParen => open.push(token.range),
            ScriptTokenKind::CloseParen => {
                if let Some(start) = open.pop()
                    && [start.start, start.end, token.range.start, token.range.end].contains(&cursor)
                {
                    return vec![start, token.range];
                }
            }
            _ => {}
        }
    }
    Vec::new()
}

fn caret_word_occurrences(rope: &Rope, cursor: usize, plan: &ScriptPlan) -> Vec<Range<usize>> {
    let Some(word) = plan
        .tokens(cursor.saturating_sub(1)..cursor.saturating_add(1).min(rope.len()))
        .find(|token| token.kind == ScriptTokenKind::Word && token.range.start <= cursor && cursor <= token.range.end)
        .map(|token| token.range)
    else {
        return Vec::new();
    };
    if word.len() > MAX_CARET_WORD_BYTES {
        return Vec::new();
    }
    let text = rope.slice(word.clone()).to_string();
    plan.tokens(0..rope.len())
        .filter(|token| {
            token.kind == ScriptTokenKind::Word
                && token.range != word
                && token.range.len() == text.len()
                && rope.slice(token.range.clone()).chars().eq(text.chars())
        })
        .take(MAX_OCCURRENCES)
        .map(|token| token.range)
        .collect()
}

fn rope_word_matches(rope: &Rope, range: Range<usize>, word: &str) -> bool {
    if range.end - range.start != word.len() {
        return false;
    }
    let mut candidate = rope.slice(range).chars();
    let mut expected = word.chars();
    loop {
        match (candidate.next(), expected.next()) {
            (Some(left), Some(right)) if left.eq_ignore_ascii_case(&right) => {}
            (None, None) => return true,
            _ => return false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bookie_core::sql_syntax::SqlGrammar;
    use gpui::TestAppContext;

    #[test]
    fn caret_marks_only_exact_case_word_occurrences_outside_literals_and_comments() {
        let sql = "select id, ID, id, order_id, 'id' -- id";
        let rope = Rope::from(sql);
        let plan = ScriptPlan::build_incremental(
            sql,
            SqlGrammar::PostgreSql,
            LexicalSettings::default_for(SqlGrammar::PostgreSql),
        );
        for cursor in [7, 8, 9] {
            assert_eq!(matching_ranges(&rope, cursor, &(cursor..cursor), &plan), vec![15..17]);
        }
        let literal = sql.find("'id'").unwrap() + 2;
        assert!(matching_ranges(&rope, literal, &(literal..literal), &plan).is_empty());
    }

    #[test]
    fn sql_marks_skip_matches_inside_literals_and_comments() {
        let sql = "select id, ID, 'id' -- id\nfrom items";
        let rope = Rope::from(sql);
        let plan = ScriptPlan::build_incremental(
            sql,
            SqlGrammar::PostgreSql,
            LexicalSettings::default_for(SqlGrammar::PostgreSql),
        );
        assert_eq!(matching_ranges(&rope, 9, &(7..9), &plan), vec![11..13]);
        assert!(matching_ranges(&rope, 1, &(1..1), &plan).is_empty());
        let sql = "select ('(' /* ) */)";
        let rope = Rope::from(sql);
        let plan = ScriptPlan::build_incremental(
            sql,
            SqlGrammar::PostgreSql,
            LexicalSettings::default_for(SqlGrammar::PostgreSql),
        );
        assert_eq!(
            matching_ranges(&rope, sql.len(), &(sql.len()..sql.len()), &plan),
            vec![7..8, sql.len() - 1..sql.len()]
        );
    }

    #[test]
    fn selected_word_near_the_end_matches_complete_words_only() {
        let mut sql = "select ID, 'id', order_id; -- id\n".to_owned();
        sql.push_str(&"select other;\n".repeat(10_000));
        sql.push_str("select id");
        let rope = Rope::from(sql.as_str());
        let plan = ScriptPlan::build_incremental(
            &sql,
            SqlGrammar::PostgreSql,
            LexicalSettings::default_for(SqlGrammar::PostgreSql),
        );
        let end = sql.len();
        assert_eq!(matching_ranges(&rope, end, &(end - 2..end), &plan), vec![7..9]);
        assert!(matching_ranges(&rope, end, &(end - 1..end), &plan).is_empty());
        assert!(matching_ranges(&rope, end, &(0..end), &plan).is_empty());
    }

    fn key(revision: u64, length: usize, driver: &str) -> MarkKey {
        MarkKey {
            revision,
            length,
            cursor: 0,
            selected: 0..0,
            driver: driver.into(),
        }
    }

    #[test]
    fn mark_snapshot_is_reused_by_document_revision_length_and_driver() {
        let snapshot = MarkSnapshot::new(4, "postgres".into(), Rope::from("SELECT 1"));

        assert!(snapshot.matches(&key(4, 8, "postgres")));
        assert!(!snapshot.matches(&key(5, 8, "postgres")));
        assert!(!snapshot.matches(&key(4, 8, "mysql")));
        assert!(!snapshot.matches(&key(4, 9, "postgres")));
    }

    #[gpui::test]
    async fn moving_the_caret_reuses_the_statement_ranges(cx: &mut gpui::TestAppContext) {
        let mut app = cx.to_async();
        let rope = Rope::from("SELECT 1; SELECT 2;");
        let key = MarkKey {
            revision: 1,
            length: rope.len(),
            cursor: 0,
            selected: 0..0,
            driver: "postgres".into(),
        };
        let (snapshot, (first, _)) = build_marks(&mut app, None, key.clone(), None, Some(rope))
            .await
            .expect("initial statement ranges");
        let (_, (second, _)) = build_marks(&mut app, Some(snapshot), MarkKey { cursor: 10, ..key }, None, None)
            .await
            .expect("caret-only update");
        assert_eq!(first.len(), 2);
        assert!(std::ptr::eq(first.as_ptr(), second.as_ptr()));
    }

    #[test]
    fn trimming_statement_ranges_preserves_utf8_byte_boundaries() {
        let text = "prefix  \u{2003}SELECT '💾';\n\t suffix";
        let rope = Rope::from(text);
        let range = 6..text.len() - 7;
        let trimmed = trimmed_rope_range(&rope, range).unwrap();
        assert_eq!(&text[trimmed], "SELECT '💾';");
        assert_eq!(trimmed_rope_range(&Rope::from(" \u{2003}\n"), 0..5), None);
    }

    #[test]
    fn trimming_a_chunked_statement_preserves_its_interior_and_empty_ranges() {
        let sql = format!(
            "{}SELECT '{}';{}",
            " ".repeat(9000),
            "💾".repeat(9000),
            "\n".repeat(9000)
        );
        let rope = Rope::from(sql.as_str());
        let range = trimmed_rope_range(&rope, 0..sql.len()).unwrap();
        assert_eq!(&sql[range], sql.trim());
        assert_eq!(trimmed_rope_range(&rope, 0..0), None);
        assert_eq!(trimmed_rope_range(&rope, 0..9000), None);
    }

    #[test]
    fn suffix_reparse_rebuilds_only_changed_statement_markers() {
        let scenarios = [
            (
                SqlGrammar::PostgreSql,
                "SELECT 1;\nSELECT 2;\nSELECT 3;".to_string(),
                "SELECT 1",
                "SELECT 10",
            ),
            (
                SqlGrammar::PostgreSql,
                format!("SELECT 1;\n--{}\nSELECT 2;\nSELECT 3;", "p".repeat(700)),
                "SELECT 3",
                "SELECT\u{2003}3",
            ),
            (
                SqlGrammar::MySql,
                format!(
                    "SELECT 1;\n--{}\nDELIMITER //\nCREATE PROCEDURE p() BEGIN SELECT 2; END//\nSELECT 3;",
                    "p".repeat(700)
                ),
                "DELIMITER //",
                "DELIMITER $$",
            ),
        ];

        let mut reused_prefix = false;
        for (grammar, mut source, before, after) in scenarios {
            let settings = LexicalSettings::default_for(grammar);
            let mut plan = ScriptPlan::build_incremental(&source, grammar, settings);
            let old_rope = Rope::from(source.as_str());
            let previous = statement_ranges(&old_rope, Some(&plan));
            let edit_at = source.find(before).expect("edit location exists");
            let restart = plan.restart_offset_before(edit_at).expect("parser checkpoint exists");
            assert!(restart == 0 || previous.iter().any(|range| range.end <= restart));

            source.replace_range(edit_at..edit_at + before.len(), after);
            assert!(plan.reparse_suffix(restart, &source[restart..]));
            let rope = Rope::from(source.as_str());
            let mut trimmed_count = 0;
            let actual = statement_ranges_after_reparse(&plan, restart, &previous, |range| {
                trimmed_count += 1;
                trimmed_rope_range(&rope, range)
            });
            let full = ScriptPlan::build_incremental(&source, grammar, settings);

            assert_eq!(actual, statement_ranges(&rope, Some(&full)));
            if restart > 0 {
                assert!(trimmed_count < plan.statements().len());
                reused_prefix = true;
            }
        }
        assert!(reused_prefix);
    }

    #[test]
    fn statement_markers_cover_each_non_blank_statement_and_ignore_blank_segments() {
        let sql = "-- heading\nSELECT 1;\n\nSELECT 'two; still one';\nSELECT 3";
        let rope = Rope::from(sql);
        let plan = ScriptPlan::build_incremental(
            sql,
            SqlGrammar::PostgreSql,
            LexicalSettings::default_for(SqlGrammar::PostgreSql),
        );
        let snapshot = MarkSnapshot {
            revision: 1,
            length: rope.len(),
            driver: "postgres".into(),
            statement_ranges: statement_ranges(&rope, Some(&plan)),
            rope,
            plan: Some(plan),
        };
        let (markers, _) = mark_ranges(&snapshot, &key(1, sql.len(), "postgres"));

        assert_eq!(markers.len(), 3);
        assert_eq!(&sql[markers[0].clone()], "SELECT 1");
        assert_eq!(&sql[markers[1].clone()], "SELECT 'two; still one'");
        assert_eq!(&sql[markers[2].clone()], "SELECT 3");
    }

    #[test]
    fn edit_history_forces_a_full_rebuild_after_unknown_changes_or_overflow() {
        let revision = SqlMarkRevision::default();
        revision.advance_from(Some(10));
        assert_eq!(revision.restart_byte_since(0), Some(10));
        revision.advance();
        assert_eq!(revision.restart_byte_since(0), None);

        let revision = SqlMarkRevision::default();
        for _ in 0..256 {
            revision.advance_from(Some(10));
        }
        assert_eq!(revision.restart_byte_since(0), Some(10));
        revision.advance_from(Some(20));
        assert_eq!(revision.restart_byte_since(0), None);
        assert_eq!(revision.restart_byte_since(257), None);
        revision.advance_from(Some(30));
        assert_eq!(revision.restart_byte_since(257), Some(30));
    }

    #[gpui::test]
    fn rapid_large_sql_replacements_build_one_mark_plan_and_cursor_moves_reuse_it(cx: &mut TestAppContext) {
        let (view, cx) = crate::ui_tests::open(cx);
        let comment = "x".repeat(200 * 1024);
        for (index, statement) in ["SELECT 1", "SELECT 2", "SELECT 3"].into_iter().enumerate() {
            cx.update(|window, cx| {
                view.update(cx, |view, cx| {
                    view.set_sql_text(format!("{statement}; -- {comment}\n"), window, cx);
                });
            });
            cx.run_until_parked();
            if index < 2 {
                cx.executor().advance_clock(Duration::from_millis(25));
                cx.run_until_parked();
            }
        }
        cx.executor().advance_clock(EDIT_DEBOUNCE);
        cx.run_until_parked();
        view.read_with(cx, |view, cx| {
            assert_eq!(
                view.sql_mark_revision(cx).plan_builds(),
                0,
                "stale edits restart the debounce"
            );
        });
        cx.executor().advance_clock(EDIT_DEBOUNCE);
        cx.run_until_parked();
        view.read_with(cx, |view, cx| {
            assert_eq!(view.sql_mark_revision(cx).plan_builds(), 1);
        });

        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.sql_input(cx).update(cx, |editor, cx| {
                    editor.set_cursor_position(lsp_types::Position::new(0, 4), window, cx)
                });
            });
        });
        cx.executor().advance_clock(CURSOR_DEBOUNCE);
        cx.run_until_parked();
        view.read_with(cx, |view, cx| {
            assert_eq!(
                view.sql_mark_revision(cx).plan_builds(),
                1,
                "cursor movement reuses the text plan"
            );
        });
    }
}
