use crate::query::{ForeignKeyInfo, IndexInfo};
use crate::sql_dialect::quote_ident;
use crate::sql_literal::string_literal;

use super::index_fk::{build_add_foreign_key, build_create_index, foreign_key_clause};
use super::types::{
    BuildDdlError, DraftColumn, column_comment_statement, mssql_set_comment, qualified_table, render_column_definition,
    sql_literal, validate_table, validated_comment,
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CreateTableOptions<'a> {
    pub default_collation: Option<&'a str>,
    pub table_comment: Option<&'a str>,
}

pub fn supports_table_comment(driver_id: &str) -> bool {
    matches!(driver_id, "postgres" | "mssql" | "mysql" | "duckdb" | "clickhouse")
}

pub fn mysql_table_comment_option(comment: Option<&str>) -> Result<String, BuildDdlError> {
    let comment = validated_comment(comment)?;
    if comment.is_some_and(|text| text.contains('\\')) {
        return Err(BuildDdlError::UnsafeComment(
            "MySQL table comments with backslashes cannot be represented safely for every SQL mode".into(),
        ));
    }
    Ok(format!("COMMENT = {}", string_literal("mysql", comment.unwrap_or(""))))
}

pub fn build_table_comment(
    driver_id: &str,
    schema: Option<&str>,
    table: &str,
    comment: Option<&str>,
) -> Result<String, BuildDdlError> {
    if !supports_table_comment(driver_id) {
        return Err(BuildDdlError::UnsupportedDriver(driver_id.to_string()));
    }
    validate_table(table)?;
    let comment = validated_comment(comment)?;
    if driver_id == "mysql" {
        return Ok(format!(
            "ALTER TABLE {} {}",
            qualified_table(driver_id, schema, table),
            mysql_table_comment_option(comment)?
        ));
    }
    if driver_id == "mssql" {
        return Ok(mssql_set_comment(driver_id, schema, table, None, comment));
    }
    if driver_id == "clickhouse" {
        return Ok(format!(
            "ALTER TABLE {} MODIFY COMMENT {}",
            qualified_table(driver_id, schema, table),
            string_literal(driver_id, comment.unwrap_or(""))
        ));
    }
    let table = qualified_table(driver_id, schema, table);
    let value = comment.map_or_else(|| "NULL".to_string(), |text| string_literal(driver_id, text));
    Ok(format!("COMMENT ON TABLE {table} IS {value}"))
}

/// Build CREATE TABLE plus secondary CREATE INDEX / ADD FOREIGN KEY
/// statements as a single ordered Vec ready for execution. The
/// table itself is created first; indexes and FKs follow because
/// some drivers require the table to exist before constraints can
/// reference it.
pub fn build_create_table(
    driver_id: &str,
    schema: Option<&str>,
    table: &str,
    columns: &[DraftColumn],
    indexes: &[IndexInfo],
    fks: &[ForeignKeyInfo],
) -> Result<Vec<String>, BuildDdlError> {
    build_create_table_with_default_collation(driver_id, schema, table, columns, indexes, fks, None)
}

pub fn build_create_table_with_default_collation(
    driver_id: &str,
    schema: Option<&str>,
    table: &str,
    columns: &[DraftColumn],
    indexes: &[IndexInfo],
    fks: &[ForeignKeyInfo],
    default_collation: Option<&str>,
) -> Result<Vec<String>, BuildDdlError> {
    validate_table(table)?;
    if columns.is_empty() {
        return Err(BuildDdlError::NoColumns);
    }
    let inline_fks = driver_id == "sqlite";
    let col_defs = table_definitions(driver_id, columns, if inline_fks { fks } else { &[] })?;

    let mut out = Vec::with_capacity(1 + indexes.len() + fks.len());

    let create_sql = format!(
        "CREATE TABLE {} (\n  {}\n){}",
        qualified_table(driver_id, schema, table),
        col_defs.join(",\n  "),
        default_collation_clause(driver_id, default_collation)?
    );
    out.push(create_sql);

    for column in columns {
        if column.comment.is_some()
            && let Some(comment_stmt) = column_comment_statement(driver_id, schema, table, column)?
        {
            out.push(comment_stmt);
        }
    }

    for index in indexes {
        if index.primary {
            // Primary index lives on the inline PK constraint above —
            // emitting it again would error.
            continue;
        }
        out.push(build_create_index(driver_id, schema, table, index)?);
    }

    if !fks.is_empty() && driver_id == "sqlite" {
        // SQLite enforces FK only when this PRAGMA is enabled per
        // connection. Emitting it as the first FK statement makes the
        // CREATE TABLE flow self-contained.
        out.push("PRAGMA foreign_keys = ON".into());
    }
    if !inline_fks {
        for fk in fks {
            out.push(build_add_foreign_key(driver_id, schema, table, fk)?);
        }
    }

    Ok(out)
}

pub fn build_create_table_with_table_comment(
    driver_id: &str,
    schema: Option<&str>,
    table: &str,
    columns: &[DraftColumn],
    indexes: &[IndexInfo],
    fks: &[ForeignKeyInfo],
    options: CreateTableOptions<'_>,
) -> Result<Vec<String>, BuildDdlError> {
    let mut statements = build_create_table_with_default_collation(
        driver_id,
        schema,
        table,
        columns,
        indexes,
        fks,
        options.default_collation,
    )?;
    if let Some(comment) = options.table_comment.filter(|comment| !comment.is_empty()) {
        if driver_id == "mysql" {
            let option = mysql_table_comment_option(Some(comment))?;
            let Some(create_statement) = statements.first_mut() else {
                return Err(BuildDdlError::NoColumns);
            };
            create_statement.push(' ');
            create_statement.push_str(&option);
        } else {
            statements.push(build_table_comment(driver_id, schema, table, Some(comment))?);
        }
    }
    Ok(statements)
}

fn table_definitions(
    driver_id: &str,
    columns: &[DraftColumn],
    inline_fks: &[ForeignKeyInfo],
) -> Result<Vec<String>, BuildDdlError> {
    let pk_count = columns.iter().filter(|c| c.primary_key).count();
    let inline_pk = pk_count == 1;
    let mut col_defs: Vec<String> = Vec::with_capacity(columns.len() + 1 + inline_fks.len());
    for col in columns {
        col_defs.push(render_column_definition(driver_id, col, inline_pk)?);
    }
    if pk_count > 1 {
        let pk_cols: Vec<String> = columns
            .iter()
            .filter(|c| c.primary_key)
            .map(|c| quote_ident(driver_id, &c.name))
            .collect();
        col_defs.push(format!("PRIMARY KEY ({})", pk_cols.join(", ")));
    }
    for fk in inline_fks {
        col_defs.push(foreign_key_clause(driver_id, fk)?);
    }
    Ok(col_defs)
}

pub fn build_drop_table(
    driver_id: &str,
    schema: Option<&str>,
    table: &str,
    if_exists: bool,
    cascade: bool,
) -> Result<String, BuildDdlError> {
    validate_table(table)?;
    let mut parts = vec!["DROP TABLE".to_string()];
    if if_exists {
        parts.push("IF EXISTS".into());
    }
    parts.push(qualified_table(driver_id, schema, table));
    if cascade && driver_id == "postgres" {
        parts.push("CASCADE".into());
    }
    // MySQL / SQLite ignore CASCADE (their FK enforcement is driver-
    // side); we don't emit it to keep the generated SQL portable.
    Ok(parts.join(" "))
}

pub fn build_truncate_table(driver_id: &str, schema: Option<&str>, table: &str) -> Result<String, BuildDdlError> {
    validate_table(table)?;
    let qualified = qualified_table(driver_id, schema, table);
    match driver_id {
        "sqlite" => Err(BuildDdlError::SqliteNotSupported(
            "TRUNCATE; emulating it would run child ON DELETE actions",
        )),
        "postgres" | "mysql" | "mssql" | "clickhouse" | "duckdb" => Ok(format!("TRUNCATE TABLE {qualified}")),
        other => Err(BuildDdlError::UnsupportedDriver(other.to_string())),
    }
}

pub fn build_rename_table(
    driver_id: &str,
    schema: Option<&str>,
    old_name: &str,
    new_name: &str,
) -> Result<String, BuildDdlError> {
    validate_table(old_name)?;
    validate_table(new_name)?;
    if driver_id == "mssql" {
        // sp_rename's arguments are SQL string literals, not
        // identifiers, and the bare @newname isn't quoted at all.
        let old_qualified = sql_literal(&qualified_table(driver_id, schema, old_name));
        let new_bare = sql_literal(new_name.trim());
        return Ok(format!("EXEC sp_rename N'{}', N'{}'", old_qualified, new_bare));
    }
    let old_qualified = qualified_table(driver_id, schema, old_name);
    match driver_id {
        "clickhouse" => Ok(format!(
            "RENAME TABLE {} TO {}",
            old_qualified,
            qualified_table(driver_id, schema, new_name)
        )),
        "mysql" => Ok(format!(
            "ALTER TABLE {} RENAME TO {}",
            old_qualified,
            qualified_table(driver_id, schema, new_name)
        )),
        _ => Ok(format!(
            "ALTER TABLE {} RENAME TO {}",
            old_qualified,
            quote_ident(driver_id, new_name)
        )),
    }
}

fn default_collation_clause(driver_id: &str, collation: Option<&str>) -> Result<String, BuildDdlError> {
    let Some(collation) = collation else {
        return Ok(String::new());
    };
    if driver_id != "mysql" {
        return Err(BuildDdlError::TableCollationUnsupported);
    }
    if collation.is_empty() || !collation.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return Err(BuildDdlError::UnsafeCollation(collation.into()));
    }
    Ok(format!("\nDEFAULT COLLATE {collation}"))
}
