use thiserror::Error;

use crate::query::{ColumnInfo, ForeignKeyInfo, IndexInfo};
use crate::sql_dialect::quote_ident;
use crate::sql_literal::{quote_literal, string_literal};

#[derive(Debug, Error)]
pub enum BuildDdlError {
    #[error("table name is empty")]
    EmptyTableName,

    #[error("schema or database name is empty")]
    EmptyCatalogName,

    #[error("at least one column is required")]
    NoColumns,

    #[error("column name is empty")]
    EmptyColumnName,

    #[error("column type is empty")]
    EmptyColumnType,

    #[error("index name is empty")]
    EmptyIndexName,

    #[error("collation name is not safe to use: {0}")]
    UnsafeCollation(String),

    #[error("this engine has no table-level default collation")]
    TableCollationUnsupported,

    #[error("a partial index cannot be recreated from its catalog description")]
    PartialIndex,

    #[error("an index on an expression cannot be recreated from its catalog description")]
    ExpressionIndex,

    #[error("foreign key name is empty")]
    EmptyForeignKeyName,

    #[error("operation not supported by SQLite: {0}")]
    SqliteNotSupported(&'static str),

    #[error("operation not supported by Postgres: {0}")]
    PostgresNotSupported(&'static str),

    #[error("unsupported driver: {0}")]
    UnsupportedDriver(String),

    #[error("nothing changed — alter is a no-op")]
    NoChange,

    #[error("cannot alter this generated column because its expression cannot be reconstructed safely")]
    GeneratedExpressionUnavailable,

    #[error("generated column definitions cannot be changed through this editor")]
    GeneratedColumnDefinitionChanged,

    #[error("unsafe column type: {0}")]
    UnsafeType(String),

    #[error("the original PostgreSQL column type identity is unavailable; reload its metadata")]
    CatalogTypeIdentityUnavailable,

    #[error("unsafe default expression: {0}")]
    UnsafeDefault(String),

    #[error("invalid foreign key action: {0}")]
    InvalidFkAction(String),

    #[error("unsafe identifier: {0}")]
    UnsafeIdentifier(String),

    #[error("column comments are not supported by this driver: {0}")]
    CommentsNotSupported(String),

    #[error("unsafe column comment: {0}")]
    UnsafeComment(String),
}

const MAX_TYPE_LEN: usize = 200;
const MAX_DEFAULT_LEN: usize = 500;

/// MySQL rejects a column `COMMENT` over 1024 characters; the tightest engine limit applies to every dialect.
const MAX_COMMENT_LEN: usize = 1024;

/// Characters some drivers treat as statement terminators or line breaks: LF, CR, U+2028 and
/// U+2029, so a crafted type or default cannot smuggle a newline past the comment and `;` checks.
const FORBIDDEN_CONTROL_CHARS: &[char] = &['\0', '\n', '\r', '\u{2028}', '\u{2029}'];

fn contains_forbidden_control(s: &str) -> bool {
    s.chars().any(|c| FORBIDDEN_CONTROL_CHARS.contains(&c))
}

/// Reject sequences that leave the type-name context (`;`, comments, quote, backtick, NUL, line
/// terminators). Spaces, parens, commas, brackets, single quotes and dots stay valid in type names.
const MAX_COLLATION_LEN: usize = 128;

const COLLATABLE_TYPE_PREFIXES: &[&str] = &[
    "char",
    "varchar",
    "character",
    "national",
    "nchar",
    "nvarchar",
    "text",
    "ntext",
    "tinytext",
    "mediumtext",
    "longtext",
    "citext",
    "enum",
    "set",
];

fn is_collatable_type(data_type: &str) -> bool {
    let lower = data_type.trim().to_ascii_lowercase();
    COLLATABLE_TYPE_PREFIXES.iter().any(|prefix| lower.starts_with(prefix))
}

pub(crate) fn collation_clause(driver_id: &str, column: &DraftColumn) -> Result<Option<String>, BuildDdlError> {
    let Some(collation) = column.collation.as_deref() else {
        return Ok(None);
    };
    if !matches!(driver_id, "postgres" | "mysql" | "mssql") || !is_collatable_type(&column.data_type) {
        return Ok(None);
    }
    if collation.trim().is_empty() || contains_forbidden_control(collation) {
        return Err(BuildDdlError::UnsafeCollation(collation.into()));
    }
    if driver_id == "postgres"
        && let Some((schema, name)) = postgres_collation_parts(collation)
    {
        return Ok(Some(format!(
            "COLLATE {}.{}",
            quote_ident(driver_id, &schema),
            quote_ident(driver_id, &name)
        )));
    }
    if collation.len() > MAX_COLLATION_LEN {
        return Err(BuildDdlError::UnsafeCollation(collation.into()));
    }
    if driver_id == "mssql" {
        if !collation.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return Err(BuildDdlError::UnsafeCollation(collation.into()));
        }
        return Ok(Some(format!("COLLATE {collation}")));
    }
    Ok(Some(format!("COLLATE {}", quote_ident(driver_id, collation))))
}

fn postgres_collation_parts(collation: &str) -> Option<(String, String)> {
    let (schema, rest) = quoted_collation_identifier(collation)?;
    let (name, trailing) = quoted_collation_identifier(rest.strip_prefix('.')?)?;
    (trailing.is_empty()
        && crate::sql_dialect::validate_ident(&schema).is_ok()
        && crate::sql_dialect::validate_ident(&name).is_ok())
    .then_some((schema, name))
}

fn quoted_collation_identifier(input: &str) -> Option<(String, &str)> {
    let mut remaining = input.strip_prefix('"')?;
    let mut decoded = String::new();
    loop {
        let end = remaining.find('"')?;
        decoded.push_str(&remaining[..end]);
        let rest = &remaining[end + 1..];
        if let Some(after_escape) = rest.strip_prefix('"') {
            decoded.push('"');
            remaining = after_escape;
        } else {
            return Some((decoded, rest));
        }
    }
}

pub(crate) fn validate_safe_type(s: &str) -> Result<(), BuildDdlError> {
    if s.len() > MAX_TYPE_LEN {
        return Err(BuildDdlError::UnsafeType(s.into()));
    }
    if s.contains(';')
        || s.contains("--")
        || s.contains("/*")
        || s.contains("*/")
        || s.contains('"')
        || s.contains('`')
        || contains_forbidden_control(s)
        || !is_single_clause(s)
    {
        return Err(BuildDdlError::UnsafeType(s.into()));
    }
    Ok(())
}

pub(super) fn is_mysql_generated_type(s: &str) -> bool {
    s.to_ascii_lowercase().contains("generated always as")
}

fn mysql_generated_type_parts(s: &str) -> Option<(&str, &str)> {
    let lower = s.to_ascii_lowercase();
    let clause_start = lower.find(" generated always as (")?;
    Some((s[..clause_start].trim_end(), s[clause_start..].trim_start()))
}

fn validate_mysql_generated_type(s: &str) -> Result<(), BuildDdlError> {
    if s.len() > MAX_TYPE_LEN {
        return Err(BuildDdlError::UnsafeType(s.into()));
    }
    let lower = s.to_ascii_lowercase();
    let marker = " generated always as (";
    let mut markers = lower.match_indices(marker);
    let Some((marker_start, _)) = markers.next() else {
        return Err(BuildDdlError::UnsafeType(s.into()));
    };
    if markers.next().is_some() {
        return Err(BuildDdlError::UnsafeType(s.into()));
    }
    let base_type = s[..marker_start].trim_end();
    if base_type.is_empty() {
        return Err(BuildDdlError::UnsafeType(s.into()));
    }
    validate_safe_type(base_type)?;

    let expression_start = marker_start + marker.len() - 1;
    let expression = &s[expression_start..];
    let Some(expression_end) = mysql_generated_expression_end(expression) else {
        return Err(BuildDdlError::UnsafeType(s.into()));
    };
    if expression[1..expression_end - 1].trim().is_empty() {
        return Err(BuildDdlError::UnsafeType(s.into()));
    }
    if !matches!(
        s[expression_start + expression_end..]
            .trim()
            .to_ascii_uppercase()
            .as_str(),
        "STORED" | "VIRTUAL"
    ) {
        return Err(BuildDdlError::UnsafeType(s.into()));
    }
    Ok(())
}

fn mysql_generated_expression_end(expression: &str) -> Option<usize> {
    let characters: Vec<(usize, char)> = expression.char_indices().collect();
    if characters.first()?.1 != '(' {
        return None;
    }
    let mut index = 0;
    let mut depth = 0usize;
    let mut quote = None;
    while index < characters.len() {
        let (offset, character) = characters[index];
        if let Some(delimiter) = quote {
            if !consume_mysql_quoted_character(&characters, &mut index, delimiter)? {
                quote = None;
            }
            continue;
        }
        if ["--", "/*", "*/", "#"]
            .iter()
            .any(|marker| expression[offset..].starts_with(marker))
        {
            return None;
        }
        if character == '\\' || character == '"' || character == ';' || character.is_control() {
            return None;
        }
        match character {
            '\'' | '`' => quote = Some(character),
            '(' => depth += 1,
            ',' if depth == 1 => return None,
            ')' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(offset + character.len_utf8());
                }
            }
            _ => {}
        }
        index += 1;
    }
    None
}

fn consume_mysql_quoted_character(characters: &[(usize, char)], index: &mut usize, delimiter: char) -> Option<bool> {
    let character = characters.get(*index)?.1;
    if character == '\\' || character.is_control() {
        return None;
    }
    if character != delimiter {
        *index += 1;
        return Some(true);
    }
    if characters.get(*index + 1).is_some_and(|(_, next)| *next == delimiter) {
        *index += 2;
        return Some(true);
    }
    *index += 1;
    Some(false)
}

fn is_single_clause(text: &str) -> bool {
    let mut depth = 0usize;
    let mut quote = None;
    for character in text.chars() {
        if let Some(open) = quote {
            if character == open {
                quote = None;
            }
            continue;
        }
        match character {
            '\'' => quote = Some(character),
            '(' => depth += 1,
            ')' => match depth.checked_sub(1) {
                Some(next) => depth = next,
                None => return false,
            },
            ',' if depth == 0 => return false,
            _ => {}
        }
    }
    depth == 0 && quote.is_none()
}

/// DEFAULT expressions may hold literals, calls and escaped strings (`'O''Brien'`); statement
/// terminators and SQL comments are rejected.
pub(crate) fn validate_safe_default(s: &str) -> Result<(), BuildDdlError> {
    if s.len() > MAX_DEFAULT_LEN {
        return Err(BuildDdlError::UnsafeDefault(s.into()));
    }
    if s.contains(';')
        || s.contains("--")
        || s.contains("/*")
        || s.contains("*/")
        || contains_forbidden_control(s)
        || !is_single_clause(s)
    {
        return Err(BuildDdlError::UnsafeDefault(s.into()));
    }
    Ok(())
}

/// A comment is a quoted literal, so `;`, `--` and `/*` are allowed; only characters that end the
/// literal's line or the statement are rejected.
pub(crate) fn validate_safe_comment(comment: &str) -> Result<(), BuildDdlError> {
    if comment.chars().count() > MAX_COMMENT_LEN {
        return Err(BuildDdlError::UnsafeComment(comment.into()));
    }
    if contains_forbidden_control(comment) {
        return Err(BuildDdlError::UnsafeComment(comment.into()));
    }
    Ok(())
}

/// Normalise and validate a drafted comment. An empty comment is no
/// comment: a driver that returned one would make the diff fire on
/// every load.
pub(crate) fn validated_comment(comment: Option<&str>) -> Result<Option<&str>, BuildDdlError> {
    let Some(comment) = comment.filter(|c| !c.is_empty()) else {
        return Ok(None);
    };
    validate_safe_comment(comment)?;
    Ok(Some(comment))
}

/// True when the drafted comment differs from the loaded one, with an
/// empty string and a missing comment treated as the same state.
pub(crate) fn comment_changed(column: &DraftColumn) -> bool {
    let original = column
        .original
        .as_ref()
        .and_then(|o| o.comment.as_deref())
        .filter(|c| !c.is_empty());
    let drafted = column.comment.as_deref().filter(|c| !c.is_empty());
    original != drafted
}

/// Where a dialect accepts a column comment.
///
/// `Inline` engines carry it inside the column definition, so it is
/// restated on every `MODIFY COLUMN`. `Separate` engines keep it in a
/// catalog written by its own statement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommentPlacement {
    Inline,
    Separate,
    Unsupported,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ColumnCommentCapability {
    #[default]
    Unsupported,
    NewColumnOnlyInline,
    ExistingAndNewInline,
    ExistingAndNewSeparate,
    NewInlineExistingSeparate,
}

impl ColumnCommentCapability {
    pub const fn is_supported(self) -> bool {
        !matches!(self, Self::Unsupported)
    }

    pub const fn allows_existing_column_edits(self) -> bool {
        matches!(
            self,
            Self::ExistingAndNewInline | Self::ExistingAndNewSeparate | Self::NewInlineExistingSeparate
        )
    }

    pub const fn edits_existing_separately(self) -> bool {
        matches!(self, Self::ExistingAndNewSeparate | Self::NewInlineExistingSeparate)
    }

    pub const fn placement(self) -> CommentPlacement {
        match self {
            Self::Unsupported => CommentPlacement::Unsupported,
            Self::NewColumnOnlyInline | Self::ExistingAndNewInline | Self::NewInlineExistingSeparate => {
                CommentPlacement::Inline
            }
            Self::ExistingAndNewSeparate => CommentPlacement::Separate,
        }
    }
}

pub fn column_comment_capability(driver_id: &str) -> ColumnCommentCapability {
    match driver_id {
        "mysql" => ColumnCommentCapability::ExistingAndNewInline,
        "clickhouse" => ColumnCommentCapability::NewInlineExistingSeparate,
        "postgres" | "mssql" | "duckdb" => ColumnCommentCapability::ExistingAndNewSeparate,
        _ => ColumnCommentCapability::Unsupported,
    }
}

pub fn column_comment_placement(driver_id: &str) -> CommentPlacement {
    column_comment_capability(driver_id).placement()
}

const FK_ACTIONS: &[&str] = &["NO ACTION", "RESTRICT", "CASCADE", "SET NULL", "SET DEFAULT"];

/// T-SQL has no `RESTRICT`; it spells that `NO ACTION`, and emitting `RESTRICT` is a syntax error.
const FK_ACTIONS_MSSQL: &[&str] = &["NO ACTION", "CASCADE", "SET NULL", "SET DEFAULT"];

/// Referential actions the engine accepts, in the order the UI should
/// present them. The first entry is the SQL default.
pub fn identifiers_fold_case(driver_id: &str) -> bool {
    !matches!(driver_id, "postgres" | "clickhouse")
}

pub fn supported_fk_actions(driver_id: &str) -> &'static [&'static str] {
    match driver_id {
        "mssql" => FK_ACTIONS_MSSQL,
        _ => FK_ACTIONS,
    }
}

/// Closed enum per dialect: allow-list, case-insensitive match, returned upper case for emission.
pub(crate) fn validate_fk_action(driver_id: &str, s: &str) -> Result<&'static str, BuildDdlError> {
    let upper = s.trim().to_ascii_uppercase();
    supported_fk_actions(driver_id)
        .iter()
        .copied()
        .find(|canon| *canon == upper.as_str())
        .ok_or_else(|| BuildDdlError::InvalidFkAction(s.into()))
}

/// User-edited column draft: the loaded `original` (`None` for new columns) and the in-flight edit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftColumn {
    pub original: Option<ColumnInfo>,
    pub name: String,
    pub data_type: String,
    pub nullable: bool,
    pub primary_key: bool,
    pub auto_increment: bool,
    pub default_value: Option<String>,
    pub comment: Option<String>,
    pub collation: Option<String>,
}

impl DraftColumn {
    /// Build a `DraftColumn` from a `ColumnInfo` returned by
    /// `fetch_columns` so the user starts with the live state and
    /// edits diff against `original`.
    pub fn from_info(info: ColumnInfo) -> Self {
        let data_type = info.data_type.clone();
        let nullable = info.nullable;
        let primary_key = info.primary_key;
        let auto_increment = info.is_auto_increment;
        let default_value = info.default_value.clone();
        let comment = info.comment.clone();
        let collation = info.collation.clone();
        let name = info.name.clone();
        Self {
            original: Some(info),
            name,
            data_type,
            nullable,
            primary_key,
            auto_increment,
            default_value,
            comment,
            collation,
        }
    }

    /// True when the column kept its identity and changed its name.
    pub fn renamed(&self) -> bool {
        match &self.original {
            None => false,
            Some(orig) => orig.name != self.name && !self.name.trim().is_empty(),
        }
    }

    /// True when something other than the name differs, which is what
    /// decides whether an `AlterColumn` has any work to do. A rename is
    /// its own op, so a column that only changed name must not raise an
    /// alter: SQLite refuses every alter and would fail the whole save.
    pub fn differs_beyond_name(&self) -> bool {
        match &self.original {
            None => true,
            Some(orig) => {
                orig.data_type != self.data_type
                    || orig.nullable != self.nullable
                    || orig.primary_key != self.primary_key
                    || orig.is_auto_increment != self.auto_increment
                    || orig.default_value != self.default_value
                    || orig.comment != self.comment
                    || orig.collation != self.collation
            }
        }
    }
}

/// Pending DDL operation, produced by the diff between the loaded
/// snapshot of a table's structure and the user's in-flight edits.
/// `materialize_ops` consumes these into ordered SQL statements.
///
/// Identity-bearing fields (`schema`, `table`, name fields) are
/// captured at op-build time; `materialize_ops` doesn't reach back
/// into the model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StructureOp {
    /// Whole-table create — emitted by `New` mode where the user is
    /// drafting a fresh table. `Edit` mode never produces this op.
    CreateTable {
        schema: Option<String>,
        table: String,
        columns: Vec<DraftColumn>,
        indexes: Vec<IndexInfo>,
        fks: Vec<ForeignKeyInfo>,
        default_collation: Option<String>,
    },
    RenameTable {
        schema: Option<String>,
        old_name: String,
        new_name: String,
    },
    RenameColumn {
        schema: Option<String>,
        table: String,
        old_name: String,
        new_name: String,
    },
    AddColumn {
        schema: Option<String>,
        table: String,
        column: DraftColumn,
    },
    DropColumn {
        schema: Option<String>,
        table: String,
        column_name: String,
        has_default: bool,
    },
    /// Single op for any combination of name / type / nullable /
    /// default / pk / auto-increment changes on one column. Driver
    /// dialect decides how it's split (MySQL: one MODIFY COLUMN;
    /// Postgres / SQLite: per-attribute statements).
    AlterColumn {
        schema: Option<String>,
        table: String,
        column: DraftColumn,
    },
    AddIndex {
        schema: Option<String>,
        table: String,
        index: IndexInfo,
    },
    DropIndex {
        schema: Option<String>,
        table: String,
        index_name: String,
        constraint: Option<String>,
    },
    AddForeignKey {
        schema: Option<String>,
        table: String,
        fk: ForeignKeyInfo,
    },
    DropForeignKey {
        schema: Option<String>,
        table: String,
        fk_name: String,
    },
}

pub(crate) fn qualified_table(driver_id: &str, schema: Option<&str>, table: &str) -> String {
    crate::sql_dialect::qualified_table(driver_id, schema.map(str::trim), table.trim())
}

/// Escape a value for inclusion in a SQL string literal. Bracket
/// quoting escapes `]`, not `'`, so any identifier that travels as a
/// literal (`sp_rename`'s arguments, an `OBJECT_ID()` lookup) needs
/// this on top of, or instead of, `quote_ident`.
pub(crate) fn sql_literal(value: &str) -> String {
    value.replace('\'', "''")
}

/// Drop the default constraint bound to `column`, if any. SQL Server
/// generates the constraint name, and `DROP CONSTRAINT` does not accept
/// a variable, so the name is resolved from `sys.default_constraints`
/// and applied through `EXEC`. Emitted as one batch because the
/// variable does not outlive it.
pub(crate) fn mssql_drop_default_constraint(
    driver_id: &str,
    schema: Option<&str>,
    table: &str,
    column: &str,
) -> String {
    let qualified = qualified_table(driver_id, schema, table);
    let table_literal = sql_literal(&qualified);
    let column_literal = sql_literal(column.trim());
    format!(
        "DECLARE @default_constraint sysname = (\
SELECT dc.name FROM sys.default_constraints dc \
JOIN sys.columns c ON c.object_id = dc.parent_object_id AND c.column_id = dc.parent_column_id \
WHERE dc.parent_object_id = OBJECT_ID(N'{table_literal}') AND c.name = N'{column_literal}'); \
IF @default_constraint IS NOT NULL \
BEGIN \
DECLARE @drop_default_sql nvarchar(max) = N'ALTER TABLE {table_literal} DROP CONSTRAINT ' + QUOTENAME(@default_constraint); \
EXEC(@drop_default_sql); \
END"
    )
}

pub(crate) fn mssql_alter_column_keeping_mask(
    driver_id: &str,
    schema: Option<&str>,
    table: &str,
    column: &str,
    alter: &str,
) -> String {
    let qualified = qualified_table(driver_id, schema, table);
    let table_literal = sql_literal(&qualified);
    let column_literal = sql_literal(column.trim());
    let quoted_column = sql_literal(&quote_ident(driver_id, column.trim()));
    format!(
        "DECLARE @bookie_mask nvarchar(4000) = (\
SELECT masking_function FROM sys.masked_columns \
WHERE object_id = OBJECT_ID(N'{table_literal}') AND name = N'{column_literal}'); \
{alter}; \
IF @bookie_mask IS NOT NULL BEGIN \
DECLARE @bookie_restore nvarchar(max) = N'ALTER TABLE {table_literal} ALTER COLUMN {quoted_column} ADD MASKED WITH (FUNCTION = ''' + REPLACE(@bookie_mask, '''', '''''') + ''')'; \
EXEC(@bookie_restore); \
END"
    )
}

/// Statement that writes or clears a column comment on a dialect that
/// keeps it outside the column definition.
pub(crate) fn column_comment_statement(
    driver_id: &str,
    schema: Option<&str>,
    table: &str,
    column: &DraftColumn,
) -> Result<Option<String>, BuildDdlError> {
    if column_comment_placement(driver_id) != CommentPlacement::Separate {
        return Ok(None);
    }
    let comment = validated_comment(column.comment.as_deref())?;
    if driver_id == "mssql" {
        return Ok(Some(mssql_set_comment(
            driver_id,
            schema,
            table,
            Some(&column.name),
            comment,
        )));
    }
    let target = format!(
        "{}.{}",
        qualified_table(driver_id, schema, table),
        quote_ident(driver_id, &column.name)
    );
    // Postgres deletes the pg_description row for `IS NULL`; `IS ''`
    // would store an empty comment instead of removing it.
    let value = match comment {
        Some(comment) => string_literal(driver_id, comment),
        None => "NULL".to_string(),
    };
    Ok(Some(format!("COMMENT ON COLUMN {target} IS {value}")))
}

pub(crate) fn existing_column_comment_statement(
    driver_id: &str,
    schema: Option<&str>,
    table: &str,
    column: &DraftColumn,
) -> Result<Option<String>, BuildDdlError> {
    if driver_id != "clickhouse" {
        return column_comment_statement(driver_id, schema, table, column);
    }
    let comment = validated_comment(column.comment.as_deref())?;
    Ok(Some(format!(
        "ALTER TABLE {} COMMENT COLUMN {} {}",
        qualified_table(driver_id, schema, table),
        quote_ident(driver_id, &column.name),
        string_literal(driver_id, comment.unwrap_or(""))
    )))
}

/// Write, update or drop the `MS_Description` extended property that
/// SQL Server uses for table and column comments. `sp_addextendedproperty`
/// fails when the property exists and `sp_updateextendedproperty`
/// fails when it does not, so the branch is resolved in the batch.
/// `@level0name` must be a bare schema name, hence the `sysname`
/// variable with a `SCHEMA_NAME()` fallback, and `@value` is passed as
/// `N'...'` so a non-ASCII comment survives a non-Unicode collation.
pub(crate) fn mssql_set_comment(
    driver_id: &str,
    schema: Option<&str>,
    table: &str,
    column: Option<&str>,
    comment: Option<&str>,
) -> String {
    let qualified = qualified_table(driver_id, schema, table);
    let object_literal = sql_literal(&qualified);
    let table_literal = sql_literal(table.trim());
    let schema_literal = match schema.map(str::trim).filter(|s| !s.is_empty()) {
        Some(schema) => format!("N'{}'", sql_literal(schema)),
        None => "NULL".to_string(),
    };
    let mut levels = format!(
        "@level0type = N'SCHEMA', @level0name = @schema, \
@level1type = N'TABLE', @level1name = N'{table_literal}'"
    );
    let minor_id = match column {
        Some(column) => {
            let column_literal = sql_literal(column.trim());
            levels.push_str(&format!(", @level2type = N'COLUMN', @level2name = N'{column_literal}'"));
            format!("COLUMNPROPERTY(OBJECT_ID(N'{object_literal}'), N'{column_literal}', 'ColumnId')")
        }
        None => "0".into(),
    };
    let exists = format!(
        "EXISTS (SELECT 1 FROM sys.extended_properties \
WHERE class = 1 AND major_id = OBJECT_ID(N'{object_literal}') \
AND minor_id = {minor_id} AND name = 'MS_Description')"
    );
    let declare = format!("DECLARE @schema sysname = COALESCE({schema_literal}, SCHEMA_NAME())\n");
    let Some(comment) = comment else {
        return format!("{declare}IF {exists} EXEC sp_dropextendedproperty @name = N'MS_Description', {levels}");
    };
    let value = quote_literal(driver_id, comment);
    format!(
        "{declare}IF {exists} \
EXEC sp_updateextendedproperty @name = N'MS_Description', @value = {value}, {levels} \
ELSE EXEC sp_addextendedproperty @name = N'MS_Description', @value = {value}, {levels}"
    )
}

pub(crate) fn validate_table(table: &str) -> Result<(), BuildDdlError> {
    match crate::sql_dialect::validate_ident(table) {
        Ok(()) => Ok(()),
        Err(crate::sql_dialect::IdentError::Empty) => Err(BuildDdlError::EmptyTableName),
        Err(_) => Err(BuildDdlError::UnsafeIdentifier(table.into())),
    }
}

pub(crate) fn validate_catalog_name(name: &str) -> Result<&str, BuildDdlError> {
    let name = name.trim();
    match crate::sql_dialect::validate_ident(name) {
        Ok(()) => Ok(name),
        Err(crate::sql_dialect::IdentError::Empty) => Err(BuildDdlError::EmptyCatalogName),
        Err(_) => Err(BuildDdlError::UnsafeIdentifier(name.into())),
    }
}

pub(crate) fn validate_column_name(name: &str) -> Result<(), BuildDdlError> {
    match crate::sql_dialect::validate_ident(name) {
        Ok(()) => Ok(()),
        Err(crate::sql_dialect::IdentError::Empty) => Err(BuildDdlError::EmptyColumnName),
        Err(_) => Err(BuildDdlError::UnsafeIdentifier(name.into())),
    }
}

pub(crate) fn validate_column_type(driver_id: &str, data_type: &str) -> Result<(), BuildDdlError> {
    if data_type.trim().is_empty() {
        return Err(BuildDdlError::EmptyColumnType);
    }
    if driver_id == "mysql" && is_mysql_generated_type(data_type) {
        return validate_mysql_generated_type(data_type);
    }
    validate_safe_type(data_type)?;
    Ok(())
}

fn catalog_identifier(input: &str) -> Option<(String, &str)> {
    if input.starts_with('"') {
        return quoted_collation_identifier(input);
    }
    let end = input
        .find(|c: char| !c.is_ascii_lowercase() && !c.is_ascii_digit() && c != '_' && c != '$')
        .unwrap_or(input.len());
    let (name, rest) = input.split_at(end);
    let first = name.as_bytes().first()?;
    (first.is_ascii_lowercase() || *first == b'_').then(|| (name.to_owned(), rest))
}

fn safe_catalog_modifier(value: &str) -> bool {
    value.split(',').all(|part| {
        let part = part.trim();
        if part.is_empty() {
            return false;
        }
        if part
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'+' | b'-' | b'.'))
        {
            return part.bytes().any(|b| b.is_ascii_digit());
        }
        let mut bytes = part.bytes();
        matches!(bytes.next(), Some(b) if b.is_ascii_alphabetic() || b == b'_')
            && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'$'))
    })
}

fn is_postgres_interval_type(input: &str) -> bool {
    const FIELDS: &[&str] = &["year", "month", "day", "hour", "minute", "second"];
    let rest = input.strip_suffix("[]").unwrap_or(input);
    let rest = match rest.strip_suffix(')') {
        Some(head) => match head.rsplit_once('(') {
            Some((base, digits)) if (1..=2).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit()) => {
                base
            }
            _ => return false,
        },
        None => rest,
    };
    let Some(fields) = rest.strip_prefix("interval") else {
        return false;
    };
    match fields.split(' ').collect::<Vec<_>>().as_slice() {
        [""] => true,
        ["", from] => FIELDS.contains(from),
        ["", from, "to", to] => FIELDS.contains(from) && FIELDS.contains(to),
        _ => false,
    }
}

fn render_catalog_ddl_type(input: &str) -> Result<String, BuildDdlError> {
    let parsed = || -> Option<String> {
        if input.len() > MAX_TYPE_LEN {
            return None;
        }
        let (schema, rest) = catalog_identifier(input)?;
        let (name, mut rest) = catalog_identifier(rest.strip_prefix('.')?)?;
        crate::sql_dialect::validate_ident(&schema).ok()?;
        crate::sql_dialect::validate_ident(&name).ok()?;
        let mut modifier = "";
        if rest.starts_with('(') {
            let end = rest.find(')')?;
            modifier = &rest[..=end];
            if modifier.len() <= 2 || !safe_catalog_modifier(&modifier[1..end]) {
                return None;
            }
            rest = &rest[end + 1..];
        }
        if !matches!(rest, "" | "[]") {
            return None;
        }
        Some(format!(
            "{}.{}{modifier}{rest}",
            quote_ident("postgres", &schema),
            quote_ident("postgres", &name)
        ))
    };
    parsed().ok_or_else(|| BuildDdlError::UnsafeType(input.into()))
}

pub(crate) fn validated_default(default: Option<&str>) -> Result<Option<&str>, BuildDdlError> {
    let Some(d) = default.filter(|d| !d.is_empty()) else {
        return Ok(None);
    };
    validate_safe_default(d)?;
    Ok(Some(d))
}

/// Render one inline column definition for a CREATE TABLE statement.
/// PK is rendered inline only for single-column PK; composite PKs are
/// emitted as a table-level constraint by the caller.
pub(crate) fn render_column_definition(
    driver_id: &str,
    column: &DraftColumn,
    inline_pk: bool,
) -> Result<String, BuildDdlError> {
    validate_column_name(&column.name)?;
    if driver_id == "postgres"
        && let Some(original) = &column.original
        && original.data_type == column.data_type
        && original.ddl_data_type.is_none()
    {
        return Err(BuildDdlError::CatalogTypeIdentityUnavailable);
    }
    let ddl_type = column
        .original
        .as_ref()
        .filter(|original| driver_id == "postgres" && original.data_type == column.data_type)
        .and_then(|original| original.ddl_data_type.as_deref())
        .unwrap_or(&column.data_type);
    let catalog_type_from_original = driver_id == "postgres"
        && column
            .original
            .as_ref()
            .is_some_and(|original| original.data_type == column.data_type && original.ddl_data_type.is_some());
    let rendered_type = if catalog_type_from_original
        && column.data_type.starts_with("interval")
        && is_postgres_interval_type(ddl_type)
    {
        ddl_type.to_owned()
    } else if catalog_type_from_original && (ddl_type != column.data_type || ddl_type.contains('.')) {
        render_catalog_ddl_type(ddl_type)?
    } else {
        validate_column_type(driver_id, ddl_type)?;
        ddl_type.to_owned()
    };
    let comment_clause = inline_comment_clause(driver_id, column)?;
    let mut parts = vec![quote_ident(driver_id, &column.name)];
    let collation = collation_clause(driver_id, column)?;
    if driver_id == "mysql"
        && let Some((base_type, generated_clause)) = mysql_generated_type_parts(&column.data_type)
    {
        parts.push(base_type.into());
        if let Some(collation) = collation {
            parts.push(collation);
        }
        parts.push(generated_clause.into());
    } else {
        parts.push(rendered_type);
        if let Some(collation) = collation {
            parts.push(collation);
        }
    }

    // SQLite: INTEGER PRIMARY KEY (with optional AUTOINCREMENT) is
    // the canonical rowid alias and is its own paragraph in the
    // grammar. Render that pattern when the user asked for inline PK
    // on a single integer column. AUTOINCREMENT is opt-in (it adds
    // monotonic-id guarantees + sqlite_sequence overhead).
    if driver_id == "sqlite" && inline_pk && column.primary_key {
        parts.push("PRIMARY KEY".into());
        if column.auto_increment {
            parts.push("AUTOINCREMENT".into());
        }
        if !column.nullable {
            parts.push("NOT NULL".into());
        }
        if let Some(default) = validated_default(column.default_value.as_deref())? {
            parts.push(format!("DEFAULT {default}"));
        }
        return Ok(parts.join(" "));
    }

    // Postgres SERIAL / BIGSERIAL when auto_increment is requested on
    // an integer column. SERIAL implies NOT NULL + a sequence default,
    // so don't emit those redundantly. The user-typed type is
    // overridden because `serial` IS the type for that pseudo-pattern.
    if driver_id == "postgres" && column.auto_increment {
        let lower = column.data_type.to_ascii_lowercase();
        let serial_type = if lower.contains("bigint") || lower.contains("int8") {
            "BIGSERIAL"
        } else if lower.contains("smallint") || lower.contains("int2") {
            "SMALLSERIAL"
        } else {
            "SERIAL"
        };
        parts = vec![quote_ident(driver_id, &column.name), serial_type.into()];
        if inline_pk && column.primary_key {
            parts.push("PRIMARY KEY".into());
        }
        return Ok(parts.join(" "));
    }

    // MSSQL IDENTITY(1,1) auto-increment. An identity column cannot
    // carry a DEFAULT, so this bypasses the generic tail entirely —
    // unlike Postgres SERIAL, MSSQL identity still honors the user's
    // NOT NULL choice instead of forcing one implicitly.
    if driver_id == "mssql" && column.auto_increment {
        parts.push("IDENTITY(1,1)".into());
        if !column.nullable {
            parts.push("NOT NULL".into());
        }
        if inline_pk && column.primary_key {
            parts.push("PRIMARY KEY".into());
        }
        return Ok(parts.join(" "));
    }

    if !column.nullable {
        parts.push("NOT NULL".into());
    }
    if let Some(default) = validated_default(column.default_value.as_deref())? {
        parts.push(format!("DEFAULT {default}"));
    }

    if driver_id == "mysql" && column.auto_increment {
        parts.push("AUTO_INCREMENT".into());
    }

    if inline_pk && column.primary_key {
        parts.push("PRIMARY KEY".into());
    }

    // MySQL's grammar puts COMMENT last in a column definition.
    if let Some(clause) = comment_clause {
        parts.push(clause);
    }

    Ok(parts.join(" "))
}

/// Comment clause for a dialect that carries the comment inside the
/// column definition, and the rejection for a dialect that has no
/// column comment at all.
///
/// MySQL has no syntax for removing a comment, so a cleared one is
/// restated as the empty string. A column that never had one emits
/// nothing, which keeps `CREATE TABLE` free of a stray `COMMENT ''`.
fn inline_comment_clause(driver_id: &str, column: &DraftColumn) -> Result<Option<String>, BuildDdlError> {
    let comment = validated_comment(column.comment.as_deref())?;
    let placement = column_comment_placement(driver_id);
    if placement == CommentPlacement::Unsupported {
        if comment.is_some() {
            return Err(BuildDdlError::CommentsNotSupported(driver_id.into()));
        }
        return Ok(None);
    }
    if placement != CommentPlacement::Inline {
        return Ok(None);
    }
    if let Some(comment) = comment {
        if driver_id == "mysql" && comment.contains('\\') {
            return Err(BuildDdlError::UnsafeComment(
                "MySQL column comments with backslashes cannot be represented safely for every SQL mode".into(),
            ));
        }
        return Ok(Some(format!("COMMENT {}", quote_literal(driver_id, comment))));
    }
    let had_comment = column
        .original
        .as_ref()
        .and_then(|original| original.comment.as_deref())
        .is_some_and(|comment| !comment.is_empty());
    if had_comment {
        return Ok(Some(format!("COMMENT {}", quote_literal(driver_id, ""))));
    }
    Ok(None)
}
