use serde::{Deserialize, Serialize};
use sqlparser::ast::{
    CopySource, CopyTarget, Cte, Delete, FromTable, GrantObjects, Insert, ObjectName, Query, SetExpr, Statement,
    TableFactor, TableObject, TableWithJoins, Update, UpdateTableFromKind, UtilityOption,
};
use sqlparser::dialect::{
    ClickHouseDialect, Dialect, GenericDialect, MsSqlDialect, MySqlDialect, PostgreSqlDialect, SQLiteDialect,
};
use sqlparser::tokenizer::{Token, Tokenizer};

use crate::constant_predicate::is_constant_true;
use crate::effects::Effects;
use crate::effects_classification::{merge_script_class, sql_effects_from_tokens, statement_effects, truncate_facts};
use crate::explain_options::analyze_option_enabled;
use crate::parsed_sql::ParsedSql;
use crate::select_writes::{SelectFacts, select_facts};
use crate::{blast_radius, mask::SensitivePatterns, sensitive_projection};

/// Coarse statement class used by policy rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StatementClass {
    Select,
    Insert,
    Update,
    Delete,
    Ddl,
    Administrative,
    Transaction,
    Other,
    /// Parser rejected the SQL. Fail closed: treated as a write.
    Unparseable,
}

impl StatementClass {
    pub fn is_write(self) -> bool {
        !matches!(self, Self::Select | Self::Transaction)
    }
}

/// Policy metadata and effects extracted from one SQL string.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatementFacts {
    pub class: StatementClass,
    pub(crate) effects: Effects,
    pub tables: Vec<String>,
    pub has_where: bool,
    pub contains_unscoped_dml: bool,
    pub is_multi_statement: bool,
    pub parse_error: Option<String>,
}

pub(crate) struct StatementDetails {
    pub(crate) class: StatementClass,
    pub(crate) effects: Effects,
    pub(crate) tables: Vec<String>,
    pub(crate) has_where: bool,
    pub(crate) contains_unscoped_dml: bool,
}

pub(crate) struct StatementAnalysis {
    pub(crate) facts: StatementFacts,
    pub(crate) lexical_mode_ambiguous: bool,
    pub(crate) rolls_back_to_savepoint: bool,
    pub(crate) blast_radius: Option<blast_radius::BlastRadiusRewrite>,
    pub(crate) sensitive_positions: Option<Vec<bool>>,
    pub(crate) known_statement_rows: Vec<Option<u64>>,
}

impl StatementFacts {
    pub fn writes(&self) -> bool {
        self.class.is_write()
    }

    pub fn contains_ddl(&self) -> bool {
        self.effects.contains(Effects::WRITES_SCHEMA)
    }

    pub fn contains_mutating_dml(&self) -> bool {
        self.effects.contains(Effects::WRITES_ROWS)
    }

    pub fn contains_unknown_write(&self) -> bool {
        self.effects.contains(Effects::UNKNOWN)
    }

    pub fn unparseable(message: impl Into<String>) -> Self {
        Self {
            class: StatementClass::Unparseable,
            effects: Effects::UNKNOWN,
            tables: Vec::new(),
            has_where: false,
            contains_unscoped_dml: false,
            is_multi_statement: false,
            parse_error: Some(message.into()),
        }
    }
}

pub fn statement_requires_write_capability(sql: &str, driver_id: &str) -> bool {
    classify(sql, driver_id).writes()
}

pub fn classify(sql: &str, driver_id: &str) -> StatementFacts {
    classify_parsed(&ParsedSql::new(sql, driver_id), driver_id)
}

pub(crate) fn classify_parsed(parsed: &ParsedSql, driver_id: &str) -> StatementFacts {
    analyze_parsed(parsed, driver_id, None, false).facts
}

pub(crate) fn analyze_statement(sql: &str, driver_id: &str, masks: Option<&SensitivePatterns>) -> StatementAnalysis {
    analyze_parsed(&ParsedSql::new(sql, driver_id), driver_id, masks, true)
}

pub(crate) fn analyze_parsed(
    parsed: &ParsedSql,
    driver_id: &str,
    mask_patterns: Option<&SensitivePatterns>,
    include_execution_plans: bool,
) -> StatementAnalysis {
    if driver_id == "redis" {
        let args = match bookie_core::redis_command::split_redis_cli(parsed.trimmed()) {
            Ok(args) => args,
            Err(reason) => return failed_analysis(reason),
        };
        let read = args
            .first()
            .and_then(|arg| std::str::from_utf8(arg).ok())
            .is_some_and(|name| {
                [
                    "GET", "MGET", "TYPE", "TTL", "HGET", "HGETALL", "LRANGE", "SMEMBERS", "ZRANGE", "XRANGE", "SCAN",
                    "PING",
                ]
                .iter()
                .any(|allowed| name.eq_ignore_ascii_case(allowed))
            });
        if read {
            return plain_read_analysis();
        }
    }
    if driver_id == "mongodb" && bookie_core::mongo_shell::is_supported_find(parsed.trimmed()) {
        return plain_read_analysis();
    }
    if parsed.lexical_mode_ambiguous() {
        return lexical_mode_ambiguous_analysis();
    }
    let dialect = parsed.dialect();
    let dialect = dialect.as_ref();
    let trimmed = parsed.trimmed();
    if trimmed.is_empty() {
        return failed_analysis("empty SQL");
    }

    if let Some(reason) = crate::input_refusal::refusal(trimmed, driver_id, dialect) {
        return failed_analysis(reason);
    }

    let statements = match parsed.statements() {
        Ok(s) => s,
        Err(e) => {
            if driver_id == "mysql"
                && let Some(analysis) = mysql_table_comment_analysis(trimmed, dialect)
            {
                return analysis;
            }
            return (driver_id == "postgres")
                .then(|| postgres_alter_sequence_analysis(trimmed, dialect))
                .flatten()
                .or_else(|| {
                    clickhouse_scalar_with_analysis(trimmed, driver_id, dialect, mask_patterns, include_execution_plans)
                })
                .unwrap_or_else(|| failed_analysis(e.to_string()));
        }
    };

    if statements.is_empty() {
        return failed_analysis("no statements parsed");
    }

    let (effects, contains_administrative_call) = sql_effects_from_tokens(trimmed, dialect, driver_id, statements);
    let effects = if driver_id == "duckdb" && crate::duckdb_paths::touches_foreign_source(statements) {
        effects.union(Effects::HOST_OR_FILE_ACCESS)
    } else {
        effects
    };
    let effects = effects.union_if(
        Effects::LINKED_SERVER,
        crate::linked_server::names_a_linked_server_table(driver_id, statements),
    );
    let facts = crate::select_writes::with_locking_backstop(
        classify_statements(statements, effects, contains_administrative_call),
        trimmed,
        dialect,
    );
    let (blast_radius, sensitive_positions, known_statement_rows) = if include_execution_plans {
        let (blast_radius, known_statement_rows) = blast_radius::analyze_blast_radius(statements, driver_id);
        (
            blast_radius,
            mask_patterns.and_then(|patterns| sensitive_projection::projection_from_statements(statements, patterns)),
            known_statement_rows,
        )
    } else {
        (None, None, Vec::new())
    };
    StatementAnalysis {
        facts,
        lexical_mode_ambiguous: false,
        rolls_back_to_savepoint: statements
            .iter()
            .any(|statement| matches!(statement, Statement::Rollback { savepoint: Some(_), .. })),
        blast_radius,
        sensitive_positions,
        known_statement_rows,
    }
}

fn mysql_table_comment_analysis(sql: &str, dialect: &dyn Dialect) -> Option<StatementAnalysis> {
    if sql.contains('\\') {
        return None;
    }
    let tokens = Tokenizer::new(dialect, sql).tokenize().ok()?;
    if tokens.iter().any(|token| {
        matches!(
            token,
            Token::Whitespace(
                sqlparser::tokenizer::Whitespace::SingleLineComment { .. }
                    | sqlparser::tokenizer::Whitespace::MultiLineComment(_)
            )
        )
    }) {
        return None;
    }
    let tokens = tokens
        .into_iter()
        .filter(|token| !matches!(token, Token::Whitespace(_) | Token::EOF))
        .collect::<Vec<_>>();
    let word_is = |index, expected: &str| matches!(tokens.get(index), Some(Token::Word(word)) if word.quote_style.is_none() && word.value.eq_ignore_ascii_case(expected));
    if !word_is(0, "ALTER") || !word_is(1, "TABLE") {
        return None;
    }
    let mut index = 2;
    let mut name = Vec::new();
    loop {
        let Some(Token::Word(word)) = tokens.get(index) else {
            return None;
        };
        if word.value.is_empty() || !matches!(word.quote_style, None | Some('`')) {
            return None;
        }
        name.push(word.value.as_str());
        index += 1;
        if !matches!(tokens.get(index), Some(Token::Period)) {
            break;
        }
        if name.len() >= 2 {
            return None;
        }
        index += 1;
    }
    if !word_is(index, "COMMENT") {
        return None;
    }
    index += 1;
    if matches!(tokens.get(index), Some(Token::Eq)) {
        index += 1;
    }
    if !matches!(tokens.get(index), Some(Token::SingleQuotedString(_))) {
        return None;
    }
    index += 1;
    if matches!(tokens.get(index), Some(Token::SemiColon)) {
        index += 1;
    }
    (index == tokens.len()).then(|| sequence_ddl_facts(name))
}

fn clickhouse_scalar_with_analysis(
    sql: &str,
    driver_id: &str,
    dialect: &dyn Dialect,
    mask_patterns: Option<&SensitivePatterns>,
    include_execution_plans: bool,
) -> Option<StatementAnalysis> {
    if driver_id != "clickhouse" {
        return None;
    }
    let rewritten = crate::clickhouse_scalar_with::as_standard_ctes(sql, dialect)?;
    let parsed = ParsedSql::new(&rewritten, driver_id);
    parsed.statements().ok()?;
    Some(analyze_parsed(
        &parsed,
        driver_id,
        mask_patterns,
        include_execution_plans,
    ))
}

fn postgres_alter_sequence_analysis(sql: &str, dialect: &dyn Dialect) -> Option<StatementAnalysis> {
    let mut tokens = Tokenizer::new(dialect, sql)
        .tokenize()
        .ok()?
        .into_iter()
        .filter(|token| !matches!(token, Token::Whitespace(_) | Token::EOF))
        .collect::<Vec<_>>();
    if matches!(tokens.last(), Some(Token::SemiColon)) {
        tokens.pop();
    }
    if !matches!(tokens.first(), Some(Token::Word(word)) if word.quote_style.is_none() && word.value.eq_ignore_ascii_case("ALTER"))
        || !matches!(tokens.get(1), Some(Token::Word(word)) if word.quote_style.is_none() && word.value.eq_ignore_ascii_case("SEQUENCE"))
    {
        return None;
    }
    let mut name = Vec::new();
    let mut index = 2;
    while let Some(Token::Word(word)) = tokens.get(index) {
        if word.quote_style.is_none() && word.value.eq_ignore_ascii_case("RESTART") {
            break;
        }
        name.push(word.value.as_str());
        index += 1;
        if matches!(tokens.get(index), Some(Token::Period)) {
            index += 1;
            continue;
        }
        break;
    }
    if name.is_empty()
        || !matches!(tokens.get(index), Some(Token::Word(word)) if word.quote_style.is_none() && word.value.eq_ignore_ascii_case("RESTART"))
    {
        return None;
    }
    index += 1;
    let has_with = matches!(tokens.get(index), Some(Token::Word(word)) if word.quote_style.is_none() && word.value.eq_ignore_ascii_case("WITH"));
    if has_with {
        index += 1;
    }
    if index == tokens.len() {
        return (!has_with).then(|| sequence_ddl_facts(name));
    }
    let number_index = match tokens.get(index) {
        Some(Token::Plus | Token::Minus) => index + 1,
        _ => index,
    };
    if !matches!(tokens.get(number_index), Some(Token::Number(value, false)) if value.bytes().all(|byte| byte.is_ascii_digit()))
        || number_index + 1 != tokens.len()
    {
        return None;
    }
    Some(sequence_ddl_facts(name))
}

fn sequence_ddl_facts(name: Vec<&str>) -> StatementAnalysis {
    StatementAnalysis {
        facts: StatementFacts {
            class: StatementClass::Ddl,
            effects: Effects::WRITES_SCHEMA,
            tables: vec![name.join(".")],
            has_where: false,
            contains_unscoped_dml: false,
            is_multi_statement: false,
            parse_error: None,
        },
        lexical_mode_ambiguous: false,
        rolls_back_to_savepoint: false,
        blast_radius: None,
        sensitive_positions: None,
        known_statement_rows: Vec::new(),
    }
}

fn classify_statements(
    statements: &[Statement],
    mut effects: Effects,
    contains_administrative_call: bool,
) -> StatementFacts {
    let is_multi = statements.len() > 1;
    let mut class = StatementClass::Select;
    let mut writes = false;
    let mut tables = Vec::new();
    let mut has_where = true;
    let mut contains_unscoped_dml = false;
    for stmt in statements {
        let facts = classify_statement(stmt);
        effects = effects.union(facts.effects);
        writes |= facts.class.is_write();
        contains_unscoped_dml |= facts.contains_unscoped_dml;
        class = merge_script_class(class, facts.class);
        for t in facts.tables {
            if !tables.iter().any(|x| x == &t) {
                tables.push(t);
            }
        }
        if facts.class == StatementClass::Update || facts.class == StatementClass::Delete {
            has_where &= facts.has_where;
        }
    }

    if contains_administrative_call {
        class = StatementClass::Administrative;
        writes = true;
    }

    if writes && class == StatementClass::Select {
        class = StatementClass::Other;
    }

    StatementFacts {
        class,
        effects,
        tables,
        has_where,
        contains_unscoped_dml,
        is_multi_statement: is_multi,
        parse_error: None,
    }
}

fn plain_read_analysis() -> StatementAnalysis {
    StatementAnalysis {
        facts: StatementFacts {
            class: StatementClass::Select,
            effects: Effects::READS,
            tables: Vec::new(),
            has_where: false,
            contains_unscoped_dml: false,
            is_multi_statement: false,
            parse_error: None,
        },
        lexical_mode_ambiguous: false,
        rolls_back_to_savepoint: false,
        blast_radius: None,
        sensitive_positions: None,
        known_statement_rows: Vec::new(),
    }
}

fn failed_analysis(message: impl Into<String>) -> StatementAnalysis {
    StatementAnalysis {
        facts: StatementFacts::unparseable(message),
        lexical_mode_ambiguous: false,
        rolls_back_to_savepoint: false,
        blast_radius: None,
        sensitive_positions: None,
        known_statement_rows: Vec::new(),
    }
}

fn lexical_mode_ambiguous_analysis() -> StatementAnalysis {
    let mut analysis = failed_analysis("SQL token boundaries differ across supported session lexical modes");
    analysis.lexical_mode_ambiguous = true;
    analysis
}

/// Detect administrative calls anywhere in a successfully parsed statement.
/// Token inspection complements the AST walk so calls hidden in predicates,
/// ordering expressions, or less-common expression wrappers still fail closed,
/// while names inside literals and comments remain harmless. Function names
/// must be followed by an opening parenthesis; stored procedures are invoked
/// without one and are matched on the name alone.
pub(crate) fn dialect_for(driver_id: &str) -> Box<dyn Dialect> {
    match driver_id {
        "postgres" => Box::new(PostgreSqlDialect {}),
        "mysql" => Box::new(MySqlDialect {}),
        "clickhouse" => Box::new(ClickHouseDialect {}),
        "sqlite" => Box::new(SQLiteDialect {}),
        "mssql" => Box::new(MsSqlDialect {}),
        _ => Box::new(GenericDialect {}),
    }
}

fn classify_statement(stmt: &Statement) -> StatementDetails {
    let mut facts = crate::show_statements::details(stmt);
    facts.effects = facts.effects.union(statement_effects(stmt, &facts));
    facts
}

pub(crate) fn classify_statement_details(stmt: &Statement) -> StatementDetails {
    match stmt {
        Statement::Query(q) => classify_query(q),
        Statement::Insert(insert) => classify_insert(insert),
        Statement::Update(update) => StatementDetails {
            effects: Effects::EMPTY,
            class: StatementClass::Update,
            tables: update_table_names(update),
            has_where: update.selection.is_some(),
            contains_unscoped_dml: update.selection.as_ref().is_none_or(is_constant_true),
        },
        Statement::Delete(delete) => classify_delete(delete),
        Statement::CreateTable(c) => ddl_on(object_name_strings(&c.name)),
        Statement::CreateView(view) => ddl_on(object_name_strings(&view.name)),
        Statement::CreateIndex(c) => ddl_on(match &c.name {
            Some(n) => object_name_strings(n),
            None => object_name_strings(&c.table_name),
        }),
        Statement::AlterTable(alter) => ddl_on(object_name_strings(&alter.name)),
        Statement::RenameTable(renames) => ddl_on(
            renames
                .iter()
                .flat_map(|rename| object_name_strings(&rename.old_name))
                .collect(),
        ),
        Statement::Drop { names, .. } => ddl_on(names.iter().flat_map(object_name_strings).collect()),
        Statement::Truncate(truncate) => truncate_facts(truncate.table_names.iter().map(|table| &table.name)),
        Statement::CreateVirtualTable { .. }
        | Statement::CreateRole { .. }
        | Statement::CreateSecret { .. }
        | Statement::CreateServer(_)
        | Statement::CreatePolicy { .. }
        | Statement::CreateConnector(_)
        | Statement::AlterIndex { .. }
        | Statement::AlterView { .. }
        | Statement::AlterType(_)
        | Statement::AlterRole { .. }
        | Statement::AlterPolicy { .. }
        | Statement::AlterConnector { .. }
        | Statement::DropFunction { .. }
        | Statement::DropDomain(_)
        | Statement::DropProcedure { .. }
        | Statement::DropSecret { .. }
        | Statement::DropPolicy { .. }
        | Statement::DropConnector { .. }
        | Statement::CreateExtension { .. }
        | Statement::DropExtension { .. }
        | Statement::Comment { .. }
        | Statement::CreateSchema { .. }
        | Statement::CreateDatabase { .. }
        | Statement::CreateTrigger { .. }
        | Statement::DropTrigger { .. }
        | Statement::CreateProcedure { .. }
        | Statement::CreateMacro { .. }
        | Statement::CreateStage { .. }
        | Statement::Deny(_)
        | Statement::CreateSequence { .. }
        | Statement::CreateDomain(_)
        | Statement::CreateType { .. } => ddl_facts(Vec::new()),
        Statement::CreateFunction(f) => ddl_facts(object_name_strings(&f.name)),
        Statement::Grant(grant) => ddl_facts(grant.objects.as_ref().map(grant_object_names).unwrap_or_default()),
        Statement::Revoke(revoke) => ddl_facts(revoke.objects.as_ref().map(grant_object_names).unwrap_or_default()),
        Statement::Merge(merge) => StatementDetails {
            effects: Effects::EMPTY,
            class: StatementClass::Other,
            tables: table_factor_names(&merge.table),
            has_where: true,
            contains_unscoped_dml: false,
        },
        Statement::Kill { .. } => StatementDetails {
            effects: Effects::EMPTY,
            class: StatementClass::Administrative,
            tables: Vec::new(),
            has_where: true,
            contains_unscoped_dml: false,
        },
        Statement::StartTransaction { statements, .. } if !statements.is_empty() => StatementDetails {
            effects: Effects::UNKNOWN,
            class: StatementClass::Other,
            tables: Vec::new(),
            has_where: true,
            contains_unscoped_dml: false,
        },
        Statement::StartTransaction { .. } | Statement::Commit { .. } | Statement::Rollback { .. } => {
            StatementDetails {
                effects: Effects::EMPTY,
                class: StatementClass::Transaction,
                tables: Vec::new(),
                has_where: true,
                contains_unscoped_dml: false,
            }
        }
        Statement::Explain {
            analyze,
            statement,
            options,
            ..
        } => classify_explain(*analyze, statement, options.as_deref()),
        Statement::ExplainTable { table_name, .. } => StatementDetails {
            effects: Effects::EMPTY,
            class: StatementClass::Select,
            tables: object_name_strings(table_name),
            has_where: true,
            contains_unscoped_dml: false,
        },
        Statement::Copy { target, source, .. } => {
            let reaches_the_host = matches!(target, CopyTarget::File { .. } | CopyTarget::Program { .. });
            let tables = match source {
                CopySource::Table { table_name, .. } => object_name_strings(table_name),
                CopySource::Query(query) => classify_query(query).tables,
            };
            StatementDetails {
                effects: Effects::EMPTY,
                class: if reaches_the_host {
                    StatementClass::Administrative
                } else {
                    StatementClass::Other
                },
                tables,
                has_where: true,
                contains_unscoped_dml: false,
            }
        }
        _ => StatementDetails {
            effects: Effects::EMPTY,
            class: StatementClass::Other,
            tables: Vec::new(),
            has_where: true,
            contains_unscoped_dml: false,
        },
    }
}

fn classify_explain(analyze: bool, statement: &Statement, options: Option<&[UtilityOption]>) -> StatementDetails {
    if analyze || options.is_some_and(analyze_option_enabled) {
        return classify_statement(statement);
    }
    let inner = classify_statement(statement);
    StatementDetails {
        effects: Effects::EMPTY,
        class: StatementClass::Select,
        tables: inner.tables,
        has_where: true,
        contains_unscoped_dml: false,
    }
}

fn ddl_facts(tables: Vec<String>) -> StatementDetails {
    StatementDetails {
        effects: Effects::EMPTY,
        class: StatementClass::Ddl,
        tables,
        has_where: true,
        contains_unscoped_dml: false,
    }
}

fn classify_insert(insert: &Insert) -> StatementDetails {
    let tables = match &insert.table {
        TableObject::TableName(name) => object_name_strings(name),
        TableObject::TableFunction(f) => vec![f.name.to_string()],
        TableObject::TableQuery(query) => classify_query(query).tables,
    };
    StatementDetails {
        effects: Effects::EMPTY,
        class: StatementClass::Insert,
        tables,
        has_where: true,
        contains_unscoped_dml: false,
    }
}

fn classify_delete(delete: &Delete) -> StatementDetails {
    let mut tables = Vec::new();
    for t in &delete.tables {
        tables.extend(object_name_strings(t));
    }
    tables.extend(from_table_names(&delete.from));
    for using in delete.using.iter().flatten() {
        tables.extend(table_with_joins_names(using));
    }
    StatementDetails {
        effects: Effects::EMPTY,
        class: StatementClass::Delete,
        tables,
        has_where: delete.selection.is_some(),
        contains_unscoped_dml: delete.selection.as_ref().is_none_or(is_constant_true),
    }
}

fn from_table_names(from: &FromTable) -> Vec<String> {
    let list = match from {
        FromTable::WithFromKeyword(t) | FromTable::WithoutKeyword(t) => t,
    };
    list.iter().flat_map(table_with_joins_names).collect()
}

fn table_with_joins_names(table: &TableWithJoins) -> Vec<String> {
    let mut names = table_factor_names(&table.relation);
    for join in &table.joins {
        names.extend(table_factor_names(&join.relation));
    }
    names
}

fn update_table_names(update: &Update) -> Vec<String> {
    let mut names = table_with_joins_names(&update.table);
    let from = match &update.from {
        Some(UpdateTableFromKind::BeforeSet(from) | UpdateTableFromKind::AfterSet(from)) => from.as_slice(),
        None => &[],
    };
    for table in from {
        names.extend(table_with_joins_names(table));
    }
    names
}

pub(crate) fn classify_query(query: &Query) -> StatementDetails {
    #[cfg(test)]
    query_walks::record();
    let mut writes = false;
    let mut administrative = false;
    let mut contains_unscoped_dml = false;
    let mut effects = Effects::EMPTY;
    let mut tables = Vec::new();

    if let Some(with) = &query.with {
        for Cte { query: cte_q, .. } in &with.cte_tables {
            let inner = classify_query(cte_q);
            writes |= inner.class.is_write();
            administrative |= inner.class == StatementClass::Administrative;
            effects = effects.union(inner.effects);
            contains_unscoped_dml |= inner.contains_unscoped_dml;
            tables.extend(inner.tables);
        }
    }

    let body_facts = classify_set_expr(query.body.as_ref());
    writes |= body_facts.class.is_write() || !query.locks.is_empty();
    administrative |= body_facts.class == StatementClass::Administrative;
    effects = effects.union(body_facts.effects);
    contains_unscoped_dml |= body_facts.contains_unscoped_dml;
    effects = effects.union_if(Effects::WRITES_ROWS, !query.locks.is_empty());
    tables.extend(body_facts.tables);

    StatementDetails {
        effects,
        class: if administrative {
            StatementClass::Administrative
        } else if writes {
            StatementClass::Other
        } else {
            StatementClass::Select
        },
        tables,
        has_where: !contains_unscoped_dml,
        contains_unscoped_dml,
    }
}

fn classify_set_expr(body: &SetExpr) -> StatementDetails {
    match body {
        SetExpr::Insert(statement) | SetExpr::Update(statement) | SetExpr::Delete(statement) => {
            classify_statement(statement)
        }
        SetExpr::Query(query) => classify_query(query),
        SetExpr::SetOperation { left, right, .. } => {
            let left = classify_set_expr(left);
            let right = classify_set_expr(right);
            StatementDetails {
                class: if left.class == StatementClass::Administrative || right.class == StatementClass::Administrative
                {
                    StatementClass::Administrative
                } else if left.class.is_write() || right.class.is_write() {
                    StatementClass::Other
                } else {
                    StatementClass::Select
                },
                tables: left.tables.into_iter().chain(right.tables).collect(),
                has_where: left.has_where && right.has_where,
                effects: left.effects.union(right.effects),
                contains_unscoped_dml: left.contains_unscoped_dml || right.contains_unscoped_dml,
            }
        }
        SetExpr::Select(select) => select_body_details(select_facts(select)),
        SetExpr::Merge(statement) => select_body_details(SelectFacts {
            administrative: false,
            writes: true,
            tables: classify_statement(statement).tables,
        }),
        SetExpr::Values(_) | SetExpr::Table(_) => select_body_details(SelectFacts {
            administrative: false,
            writes: false,
            tables: Vec::new(),
        }),
    }
}

fn select_body_details(
    SelectFacts {
        administrative,
        writes,
        tables,
    }: SelectFacts,
) -> StatementDetails {
    let writes = writes || administrative;
    StatementDetails {
        effects: if administrative {
            Effects::ADMIN
        } else if writes {
            Effects::UNKNOWN
        } else {
            Effects::READS
        },
        class: if administrative {
            StatementClass::Administrative
        } else if writes {
            StatementClass::Other
        } else {
            StatementClass::Select
        },
        tables,
        has_where: true,
        contains_unscoped_dml: false,
    }
}

fn ddl_on(tables: Vec<String>) -> StatementDetails {
    StatementDetails {
        effects: Effects::EMPTY,
        class: StatementClass::Ddl,
        tables,
        has_where: true,
        contains_unscoped_dml: false,
    }
}

fn object_name_strings(name: &ObjectName) -> Vec<String> {
    vec![name.to_string()]
}

/// Named targets of a GRANT/REVOKE, for the approval dialog's object list.
/// Only the object kinds this project's engines actually have (tables,
/// views, schemas, databases) are named; a broader grant (all tables in a
/// schema, a warehouse, a compute pool, and so on) reports no targets here,
/// same as before this function existed -- the statement is still DDL,
/// still requires approval, and is still denied to agents either way.
fn grant_object_names(objects: &GrantObjects) -> Vec<String> {
    match objects {
        GrantObjects::Tables(names) | GrantObjects::Views(names) | GrantObjects::Schemas(names) => {
            names.iter().flat_map(object_name_strings).collect()
        }
        GrantObjects::Databases(names) => names.iter().flat_map(object_name_strings).collect(),
        _ => Vec::new(),
    }
}

pub(crate) fn table_factor_names(factor: &TableFactor) -> Vec<String> {
    match factor {
        TableFactor::Table { name, .. } => object_name_strings(name),
        TableFactor::Derived { subquery, .. } => classify_query(subquery).tables,
        TableFactor::NestedJoin { table_with_joins, .. } => {
            let mut out = table_factor_names(&table_with_joins.relation);
            for j in &table_with_joins.joins {
                out.extend(table_factor_names(&j.relation));
            }
            out
        }
        _ => Vec::new(),
    }
}

#[cfg(test)]
pub(crate) mod query_walks {
    use std::cell::Cell;

    thread_local! {
        static WALKS: Cell<usize> = const { Cell::new(0) };
    }

    pub(crate) fn record() {
        WALKS.with(|walks| walks.set(walks.get() + 1));
    }

    pub(crate) fn count() -> usize {
        WALKS.with(Cell::get)
    }

    pub(crate) fn reset() {
        WALKS.with(|walks| walks.set(0));
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod legacy_oracle_tests;

#[cfg(test)]
mod differential_tests;
