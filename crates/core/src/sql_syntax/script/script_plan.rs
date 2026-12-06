use std::num::NonZeroU32;
use std::ops::Range;
use std::sync::Arc;

use crate::sql_syntax::SqlGrammar;
use crate::sql_syntax::script::compound_tracker::CompoundTracker;
use crate::sql_syntax::script::copy_data::{CopyTracker, copy_data_end};
use crate::sql_syntax::script::directive_scan::{delimiter_line, go_line};
use crate::sql_syntax::script::lexer::{LexedToken, Lexer};
use crate::sql_syntax::script::script_rules::{Boundary, ScriptRules, rules_for};
use crate::sql_syntax::script::{
    BatchErrorPolicy, LexicalSettings, ScriptBatch, ScriptDiagnostic, ScriptStatement, ScriptToken, ScriptTokenKind,
};

const CHECKPOINT_INTERVAL_BYTES: usize = 512;

#[derive(Debug, Clone)]
pub struct ScriptPlan {
    tokens: Vec<ScriptToken>,
    statements: Vec<ScriptStatement>,
    batches: Vec<ScriptBatch>,
    diagnostics: Vec<ScriptDiagnostic>,
    batch_error: BatchErrorPolicy,
    grammar: SqlGrammar,
    settings: LexicalSettings,
    checkpoints: Vec<ParserCheckpoint>,
}

#[derive(Debug, Clone)]
struct ParserCheckpoint {
    offset: usize,
    token_count: usize,
    statement_count: usize,
    batch_count: usize,
    diagnostic_count: usize,
    open: Option<Range<usize>>,
    delimiter: Arc<str>,
    tracker: CompoundTracker,
    copy: CopyTracker,
    at_line_start: bool,
}

struct ParsedPrefix {
    tokens: Vec<ScriptToken>,
    statements: Vec<ScriptStatement>,
    batches: Vec<ScriptBatch>,
    diagnostics: Vec<ScriptDiagnostic>,
    checkpoints: Vec<ParserCheckpoint>,
}

impl PartialEq for ScriptPlan {
    fn eq(&self, other: &Self) -> bool {
        self.tokens == other.tokens
            && self.statements == other.statements
            && self.batches == other.batches
            && self.diagnostics == other.diagnostics
            && self.batch_error == other.batch_error
    }
}

impl Eq for ScriptPlan {}

impl ScriptPlan {
    pub fn build(text: &str, grammar: SqlGrammar, settings: LexicalSettings) -> ScriptPlan {
        Builder::new(text, grammar, settings, false).run()
    }

    pub fn build_incremental(text: &str, grammar: SqlGrammar, settings: LexicalSettings) -> ScriptPlan {
        Builder::new(text, grammar, settings, true).run()
    }

    pub fn restart_offset_before(&self, byte: usize) -> Option<usize> {
        if byte == 0 {
            return self
                .checkpoints
                .first()
                .filter(|checkpoint| checkpoint.offset == 0)
                .map(|checkpoint| checkpoint.offset);
        }
        let following = self.checkpoints.partition_point(|checkpoint| checkpoint.offset < byte);
        following.checked_sub(1).map(|index| self.checkpoints[index].offset)
    }

    pub fn reparse_suffix(&mut self, start: usize, suffix: &str) -> bool {
        let Ok(index) = self
            .checkpoints
            .binary_search_by_key(&start, |checkpoint| checkpoint.offset)
        else {
            return false;
        };
        let checkpoint = self.checkpoints[index].clone();
        let grammar = self.grammar;
        let settings = self.settings;
        self.tokens.truncate(checkpoint.token_count);
        self.statements.truncate(checkpoint.statement_count);
        self.batches.truncate(checkpoint.batch_count);
        self.diagnostics.truncate(checkpoint.diagnostic_count);
        self.checkpoints.truncate(index + 1);
        let prefix = ParsedPrefix {
            tokens: std::mem::take(&mut self.tokens),
            statements: std::mem::take(&mut self.statements),
            batches: std::mem::take(&mut self.batches),
            diagnostics: std::mem::take(&mut self.diagnostics),
            checkpoints: std::mem::take(&mut self.checkpoints),
        };
        let builder = Builder::resume(suffix, grammar, settings, checkpoint, prefix);
        *self = builder.run();
        true
    }

    pub fn batches(&self) -> &[ScriptBatch] {
        &self.batches
    }

    pub fn statements(&self) -> &[ScriptStatement] {
        &self.statements
    }

    pub fn statement_at(&self, byte: usize) -> Option<&ScriptStatement> {
        let following = self
            .statements
            .partition_point(|statement| statement.range.start <= byte);
        following.checked_sub(1).and_then(|index| self.statements.get(index))
    }

    pub fn diagnostics(&self) -> &[ScriptDiagnostic] {
        &self.diagnostics
    }

    pub fn tokens(&self, range: Range<usize>) -> impl DoubleEndedIterator<Item = ScriptToken> + '_ {
        let first = self.tokens.partition_point(|token| token.range.end <= range.start);
        let last = self.tokens.partition_point(|token| token.range.start < range.end);
        self.tokens.get(first..last).unwrap_or_default().iter().cloned()
    }

    pub fn batch_error_policy(&self) -> BatchErrorPolicy {
        self.batch_error
    }
}

struct Builder<'a> {
    text: &'a str,
    rules: &'static ScriptRules,
    lexer: Lexer<'a>,
    base: usize,
    grammar: SqlGrammar,
    settings: LexicalSettings,
    tracker: CompoundTracker,
    copy: CopyTracker,
    delimiter: Arc<str>,
    open: Option<Range<usize>>,
    tokens: Vec<ScriptToken>,
    statements: Vec<ScriptStatement>,
    batches: Vec<ScriptBatch>,
    diagnostics: Vec<ScriptDiagnostic>,
    checkpoints: Vec<ParserCheckpoint>,
    incremental: bool,
    last_checkpoint: usize,
    first_new_statement: usize,
}

impl<'a> Builder<'a> {
    fn new(text: &'a str, grammar: SqlGrammar, settings: LexicalSettings, incremental: bool) -> Self {
        let rules = rules_for(grammar);
        let mut builder = Self {
            text,
            rules,
            lexer: Lexer::new(text, &rules.syntax, settings),
            base: 0,
            grammar,
            settings,
            tracker: CompoundTracker::new(rules.compound, rules.parens_hold_semicolons),
            copy: CopyTracker::default(),
            delimiter: Arc::from(";"),
            open: None,
            tokens: Vec::new(),
            statements: Vec::new(),
            batches: Vec::new(),
            diagnostics: Vec::new(),
            checkpoints: Vec::new(),
            incremental,
            last_checkpoint: 0,
            first_new_statement: 0,
        };
        if incremental {
            builder.record_checkpoint();
        }
        builder
    }

    fn resume(
        text: &'a str,
        grammar: SqlGrammar,
        settings: LexicalSettings,
        checkpoint: ParserCheckpoint,
        prefix: ParsedPrefix,
    ) -> Self {
        let rules = rules_for(grammar);
        let base = checkpoint.offset;
        let lexer = Lexer::new_at(text, &rules.syntax, settings, checkpoint.at_line_start);
        let first_new_statement = prefix.statements.len();
        Self {
            text,
            rules,
            lexer,
            base,
            grammar,
            settings,
            tracker: checkpoint.tracker,
            copy: checkpoint.copy,
            delimiter: checkpoint.delimiter,
            open: checkpoint.open,
            tokens: prefix.tokens,
            statements: prefix.statements,
            batches: prefix.batches,
            diagnostics: prefix.diagnostics,
            checkpoints: prefix.checkpoints,
            incremental: true,
            last_checkpoint: base,
            first_new_statement,
        }
    }

    fn run(mut self) -> ScriptPlan {
        while self.lexer.position() < self.text.len() {
            if self.lexer.at_line_start() && self.accept_directive() {
                self.maybe_record_checkpoint();
                continue;
            }
            let delimiter = (self.rules.boundary == Boundary::DelimiterDirectives).then_some(self.delimiter.as_ref());
            let Some(token) = self.lexer.next_token(delimiter) else {
                break;
            };
            self.accept(token);
            self.maybe_record_checkpoint();
        }
        self.finish_statement(None, NonZeroU32::MIN);
        self.extend_extents();
        ScriptPlan {
            tokens: self.tokens,
            statements: self.statements,
            batches: self.batches,
            diagnostics: self.diagnostics,
            batch_error: self.rules.batch_error,
            grammar: self.grammar,
            settings: self.settings,
            checkpoints: self.checkpoints,
        }
    }

    fn accept_directive(&mut self) -> bool {
        let line_start = self.lexer.position();
        match self.rules.boundary {
            Boundary::GoBatch => {
                let Some(line) = go_line(self.text, line_start) else {
                    return false;
                };
                self.push_directive(line_start, line.start, line.end);
                self.finish_statement(None, line.repeat);
                true
            }
            Boundary::DelimiterDirectives if self.open.is_none() => {
                let Some(line) = delimiter_line(self.text, line_start) else {
                    return false;
                };
                self.push_directive(line_start, line.start, line.end);
                if let Some(delimiter) = line.delimiter {
                    self.delimiter = Arc::from(delimiter);
                }
                true
            }
            Boundary::DelimiterDirectives | Boundary::Semicolon => false,
        }
    }

    fn push_directive(&mut self, line_start: usize, start: usize, end: usize) {
        if start > line_start {
            self.push_token(ScriptTokenKind::Whitespace, self.absolute(line_start..start));
        }
        self.push_token(ScriptTokenKind::Directive, self.absolute(start..end));
        self.lexer.skip_to(end);
    }

    fn accept(&mut self, token: LexedToken) {
        let LexedToken {
            kind,
            range: local,
            open,
        } = token;
        let range = self.absolute(local.clone());
        if let Some(construct) = open {
            self.diagnostics.push(ScriptDiagnostic::Unterminated {
                construct,
                start: range.start,
            });
        }
        if !kind.is_trivia() {
            let terminates = kind == ScriptTokenKind::Semicolon
                && self.rules.boundary != Boundary::GoBatch
                && (self.delimiter.as_ref() != ";" || self.tracker.semicolon_ends_statement());
            if terminates && self.rules.copy_from_stdin && self.settings.copy_from_stdin && self.copy.reads_stdin() {
                self.accept_copy_data(range, local.end);
                return;
            }
            if terminates {
                self.finish_statement(Some(range.end), NonZeroU32::MIN);
            } else {
                if kind != ScriptTokenKind::Semicolon {
                    self.tracker.observe(kind, &self.text[local.clone()]);
                    self.copy.observe(kind, &self.text[local]);
                }
                self.open = Some(match self.open.take() {
                    Some(open) => open.start..range.end,
                    None => range.clone(),
                });
            }
        }
        self.push_token(kind, range);
    }

    fn accept_copy_data(&mut self, semicolon: Range<usize>, data_start: usize) {
        self.push_token(ScriptTokenKind::Semicolon, semicolon.clone());
        let data_end = copy_data_end(self.text, data_start);
        let data = self.absolute(data_start..data_end);
        if !data.is_empty() {
            self.push_token(ScriptTokenKind::CopyData, data.clone());
        }
        self.lexer.skip_to(data_end);
        let start = self.open.take().map_or(semicolon.start, |open| open.start);
        self.open = Some(start..data.end);
        self.finish_statement(Some(data.end), NonZeroU32::MIN);
    }

    fn push_token(&mut self, kind: ScriptTokenKind, range: Range<usize>) {
        self.tokens.push(ScriptToken { kind, range });
    }

    fn absolute(&self, range: Range<usize>) -> Range<usize> {
        self.base + range.start..self.base + range.end
    }

    fn finish_statement(&mut self, terminator_end: Option<usize>, repeat: NonZeroU32) {
        self.tracker.reset();
        self.copy = CopyTracker::default();
        let Some(range) = self.open.take() else {
            return;
        };
        let index = self.statements.len();
        self.statements.push(ScriptStatement {
            range: range.clone(),
            extent: range.start..terminator_end.unwrap_or(range.end),
        });
        self.batches.push(ScriptBatch {
            range,
            repeat,
            statements: index..index + 1,
        });
    }

    fn extend_extents(&mut self) {
        let first_statement = if self.first_new_statement > 0 {
            let previous = self.first_new_statement - 1;
            if self.statements[previous].extent.end >= self.base {
                self.statements[previous].extent.end = self.base;
                previous
            } else {
                self.first_new_statement
            }
        } else {
            0
        };
        for statement in &mut self.statements[first_statement..] {
            let mut end = statement.extent.end;
            let first = self.tokens.partition_point(|token| token.range.start < end);
            for token in self.tokens.get(first..).unwrap_or_default() {
                if !token.kind.is_trivia() {
                    break;
                }
                let local = token.range.start - self.base..token.range.end - self.base;
                match self.text[local].find('\n') {
                    Some(offset) => {
                        if token.kind == ScriptTokenKind::Whitespace {
                            end = token.range.start + offset;
                        }
                        break;
                    }
                    None => end = token.range.end,
                }
            }
            statement.extent.end = end;
        }
    }

    fn maybe_record_checkpoint(&mut self) {
        let offset = self.base + self.lexer.position();
        if self.incremental && offset.saturating_sub(self.last_checkpoint) >= CHECKPOINT_INTERVAL_BYTES {
            self.record_checkpoint();
        }
    }

    fn record_checkpoint(&mut self) {
        if !self.incremental {
            return;
        }
        let offset = self.base + self.lexer.position();
        if self
            .checkpoints
            .last()
            .is_some_and(|checkpoint| checkpoint.offset == offset)
        {
            return;
        }
        self.checkpoints.push(ParserCheckpoint {
            offset,
            token_count: self.tokens.len(),
            statement_count: self.statements.len(),
            batch_count: self.batches.len(),
            diagnostic_count: self.diagnostics.len(),
            open: self.open.clone(),
            delimiter: self.delimiter.clone(),
            tracker: self.tracker.clone(),
            copy: self.copy,
            at_line_start: self.lexer.at_line_start(),
        });
        self.last_checkpoint = offset;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_ranges_can_be_iterated_backwards_without_reordering_the_source() {
        let sql = "SELECT alpha FROM beta";
        let plan = ScriptPlan::build(
            sql,
            SqlGrammar::PostgreSql,
            LexicalSettings::default_for(SqlGrammar::PostgreSql),
        );
        let forward: Vec<_> = plan.tokens(0..sql.len()).map(|token| token.range).collect();
        let reverse: Vec<_> = plan.tokens(0..sql.len()).rev().map(|token| token.range).collect();

        assert_eq!(reverse, forward.into_iter().rev().collect::<Vec<_>>());
    }

    #[test]
    fn token_range_slices_match_overlap_semantics_at_every_byte_boundary() {
        let sql = "SELECT '💾; text', \"odd.name\" FROM public.表 -- comment\nWHERE id = 1;";
        let plan = ScriptPlan::build(
            sql,
            SqlGrammar::PostgreSql,
            LexicalSettings::default_for(SqlGrammar::PostgreSql),
        );

        for start in 0..=sql.len() {
            for end in 0..=sql.len() {
                let expected: Vec<_> = plan
                    .tokens
                    .iter()
                    .filter(|token| token.range.end > start && token.range.start < end)
                    .cloned()
                    .collect();
                assert_eq!(plan.tokens(start..end).collect::<Vec<_>>(), expected, "{start}..{end}");
            }
        }
    }

    #[test]
    fn a_cursor_before_the_first_statement_finds_no_statement() {
        let plan = ScriptPlan::build(
            "   SELECT 1;",
            SqlGrammar::PostgreSql,
            LexicalSettings::default_for(SqlGrammar::PostgreSql),
        );
        assert!(plan.statement_at(0).is_none());
        assert!(plan.statement_at(plan.statements()[0].range.start).is_some());
    }

    fn statement_texts(sql: &str, grammar: SqlGrammar, settings: LexicalSettings) -> Vec<&str> {
        let plan = ScriptPlan::build(sql, grammar, settings);
        assert!(plan.diagnostics().is_empty(), "{sql}: {:?}", plan.diagnostics());
        plan.statements()
            .iter()
            .map(|statement| statement.text(sql).trim())
            .collect()
    }

    #[test]
    fn session_string_modes_decide_where_a_backslash_quote_ends() {
        let mysql = LexicalSettings::default_for(SqlGrammar::MySql);
        let sql = r"SELECT 'path\'; SELECT 2;";
        assert_eq!(
            statement_texts(
                sql,
                SqlGrammar::MySql,
                LexicalSettings::from_mysql_sql_mode("NO_BACKSLASH_ESCAPES")
            ),
            [r"SELECT 'path\'", "SELECT 2"]
        );
        assert!(
            !ScriptPlan::build(sql, SqlGrammar::MySql, mysql)
                .diagnostics()
                .is_empty()
        );

        let sql = r#"SELECT "path\"; SELECT 2;"#;
        assert_eq!(
            statement_texts(
                sql,
                SqlGrammar::MySql,
                LexicalSettings::from_mysql_sql_mode("ANSI_QUOTES")
            ),
            [r#"SELECT "path\""#, "SELECT 2"]
        );
        assert!(
            !ScriptPlan::build(sql, SqlGrammar::MySql, mysql)
                .diagnostics()
                .is_empty()
        );

        let sql = r"SELECT 'it\'s'; SELECT 2;";
        let postgres_off = LexicalSettings::from_postgres_standard_conforming_strings("off").unwrap();
        assert_eq!(
            statement_texts(sql, SqlGrammar::PostgreSql, postgres_off),
            [r"SELECT 'it\'s'", "SELECT 2"]
        );
        let postgres_on = LexicalSettings::default_for(SqlGrammar::PostgreSql);
        assert!(
            !ScriptPlan::build(sql, SqlGrammar::PostgreSql, postgres_on)
                .diagnostics()
                .is_empty()
        );
    }

    #[test]
    fn ansi_quotes_leaves_grammars_whose_double_quote_is_already_an_identifier_alone() {
        let sql = r#"SELECT "a\"" FROM t; SELECT 2;"#;
        for grammar in [SqlGrammar::PostgreSql, SqlGrammar::Sqlite, SqlGrammar::MsSql] {
            let ansi = LexicalSettings {
                ansi_quotes: true,
                ..LexicalSettings::default_for(grammar)
            };
            assert_eq!(
                ScriptPlan::build(sql, grammar, ansi),
                ScriptPlan::build(sql, grammar, LexicalSettings::default_for(grammar)),
                "{grammar:?}"
            );
        }
    }

    #[test]
    fn an_unterminated_clickhouse_heredoc_is_reported_as_a_diagnostic() {
        let plan = ScriptPlan::build(
            "SELECT $$abc",
            SqlGrammar::ClickHouse,
            LexicalSettings::default_for(SqlGrammar::ClickHouse),
        );
        assert!(
            plan.diagnostics()
                .iter()
                .any(|diagnostic| matches!(diagnostic, ScriptDiagnostic::Unterminated { .. }))
        );
    }

    fn apply_incremental_edit(
        source: &mut String,
        plan: &mut ScriptPlan,
        before: &str,
        after: &str,
        grammar: SqlGrammar,
        settings: LexicalSettings,
    ) {
        let start = source.find(before).expect("edit source exists");
        let end = start + before.len();
        let restart = plan.restart_offset_before(start).expect("checkpoint exists");
        source.replace_range(start..end, after);
        assert!(plan.reparse_suffix(restart, &source[restart..]));
        assert_eq!(*plan, ScriptPlan::build(source, grammar, settings));
    }

    #[test]
    fn incremental_reparse_matches_full_build_across_lexical_contexts() {
        let scenarios = [
            (
                SqlGrammar::PostgreSql,
                "-- 💾 header\nSELECT ('x;') AS value; /* outer /* inner; */ end */\nSELECT $$a;β$$;\n",
                vec![
                    ("", "/* prefix 💾 */\n"),
                    ("prefix ", ""),
                    ("value", "renamed"),
                    ("inner;", "inner; updated"),
                    ("β", "γ"),
                ],
            ),
            (
                SqlGrammar::MySql,
                "DELIMITER //\nCREATE PROCEDURE p()\nBEGIN\nSELECT 'x;';\nEND//\nDELIMITER ;\nSELECT 2;\n",
                vec![
                    ("DELIMITER //", "DELIMITER $$"),
                    ("END//", "END$$"),
                    ("SELECT 2", "SELECT 3"),
                ],
            ),
            (
                SqlGrammar::MsSql,
                "SELECT 1\nGO 2\nSELECT (2);\n",
                vec![("GO 2", "GO 3"), ("SELECT (2)", "SELECT (3)")],
            ),
            (
                SqlGrammar::PostgreSql,
                "CREATE FUNCTION f() RETURNS int LANGUAGE SQL BEGIN ATOMIC\nSELECT 1;\nSELECT 2;\nEND;\nSELECT 3;",
                vec![("SELECT 1", "SELECT 10"), ("BEGIN ATOMIC", "BEGIN ATOMIC")],
            ),
        ];

        for (grammar, initial, edits) in scenarios {
            let settings = LexicalSettings::default_for(grammar);
            let mut source = initial.to_owned();
            let mut plan = ScriptPlan::build_incremental(&source, grammar, settings);
            assert_eq!(plan, ScriptPlan::build(&source, grammar, settings));
            for (before, after) in edits {
                apply_incremental_edit(&mut source, &mut plan, before, after, grammar, settings);
            }
        }
    }

    #[test]
    fn postgres_copy_from_stdin_keeps_its_data_rows_out_of_the_sql() {
        let sql = "COPY t (id, note) FROM STDIN;\n1\tit's; DROP TABLE t\n\\.\nSELECT 1;";
        let grammar = SqlGrammar::PostgreSql;
        let plan = ScriptPlan::build(
            sql,
            grammar,
            LexicalSettings::default_for(grammar).for_driver("postgres"),
        );
        let statements: Vec<_> = plan.statements().iter().map(|statement| statement.text(sql)).collect();

        assert_eq!(
            statements,
            ["COPY t (id, note) FROM STDIN;\n1\tit's; DROP TABLE t\n\\.", "SELECT 1"]
        );
        assert!(plan.diagnostics().is_empty(), "{:?}", plan.diagnostics());
        let data: Vec<_> = plan
            .tokens(0..sql.len())
            .filter(|token| token.kind == ScriptTokenKind::CopyData)
            .map(|token| &sql[token.range])
            .collect();
        assert_eq!(data, ["\n1\tit's; DROP TABLE t\n\\."]);
        for other in [
            SqlGrammar::MySql,
            SqlGrammar::Sqlite,
            SqlGrammar::MsSql,
            SqlGrammar::ClickHouse,
        ] {
            let plan = ScriptPlan::build(sql, other, LexicalSettings::default_for(other));
            assert!(
                plan.tokens(0..sql.len())
                    .all(|token| token.kind != ScriptTokenKind::CopyData),
                "{other:?}"
            );
        }
    }

    #[test]
    fn incremental_reparse_inside_copy_data_matches_a_full_build() {
        let grammar = SqlGrammar::PostgreSql;
        let settings = LexicalSettings::default_for(grammar);
        let rows = "1\tvalue\n".repeat(200);
        let mut source = format!("SELECT 1;\nCOPY t FROM STDIN;\n{rows}\\.\nSELECT 2;");
        let mut plan = ScriptPlan::build_incremental(&source, grammar, settings);
        apply_incremental_edit(
            &mut source,
            &mut plan,
            "1\tvalue\n\\.",
            "1\t'open\n\\.",
            grammar,
            settings,
        );
        apply_incremental_edit(&mut source, &mut plan, "STDIN", "STDOUT", grammar, settings);
        apply_incremental_edit(&mut source, &mut plan, "STDOUT", "STDIN", grammar, settings);
    }

    #[test]
    fn incremental_checkpoints_remain_bounded_for_newline_heavy_sql() {
        let source = "\n".repeat(32 * 1024);
        let plan = ScriptPlan::build_incremental(
            &source,
            SqlGrammar::PostgreSql,
            LexicalSettings::default_for(SqlGrammar::PostgreSql),
        );

        assert!(plan.checkpoints.len() <= source.len() / CHECKPOINT_INTERVAL_BYTES + 1);
    }

    #[test]
    fn incremental_reparse_restarts_before_a_token_at_the_edit_boundary() {
        let grammar = SqlGrammar::PostgreSql;
        let settings = LexicalSettings::default_for(grammar);
        let scenarios = [
            (format!("{}SELECT {}", " ".repeat(600), "a".repeat(600)), 'b'),
            (format!("{}SELECT '{}", " ".repeat(600), "x".repeat(600)), '\''),
        ];

        for (mut source, inserted) in scenarios {
            let mut plan = ScriptPlan::build_incremental(&source, grammar, settings);
            let edit_at = source.len();
            let restart = plan.restart_offset_before(edit_at).expect("initial checkpoint exists");
            source.push(inserted);
            assert!(plan.reparse_suffix(restart, &source[restart..]));
            assert_eq!(plan, ScriptPlan::build(&source, grammar, settings));
        }
    }

    #[test]
    fn incremental_reparse_recomputes_the_previous_statement_extent() {
        let grammar = SqlGrammar::PostgreSql;
        let settings = LexicalSettings::default_for(grammar);
        let mut source = format!("SELECT 1; /*{}*/ \nSELECT 2;", "x".repeat(600));
        let mut plan = ScriptPlan::build_incremental(&source, grammar, settings);
        let checkpoint = plan
            .checkpoints
            .iter()
            .find(|checkpoint| {
                plan.statements[0].extent.end > checkpoint.offset && source[checkpoint.offset..].starts_with(' ')
            })
            .expect("checkpoint before trailing statement whitespace");
        let edit_at = checkpoint.offset + 1;
        let restart = plan.restart_offset_before(edit_at).expect("checkpoint exists");
        source.insert(edit_at, ' ');

        assert!(plan.reparse_suffix(restart, &source[restart..]));
        assert_eq!(plan, ScriptPlan::build(&source, grammar, settings));
    }
}
