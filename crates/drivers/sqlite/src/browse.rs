use bookie_core::{DriverError, QueryResult};
use sqlx::Row;

use crate::{SqlxSqliteConnection, map_sqlx_error, quote_ident, stream_into_result};

const ROWID_ALIASES: [&str; 3] = ["rowid", "_rowid_", "oid"];

pub(crate) async fn fetch_offset_page(
    connection: &mut SqlxSqliteConnection,
    schema: Option<&str>,
    table: &str,
    offset: u64,
    limit: u64,
    decode_limit: usize,
) -> Result<QueryResult, DriverError> {
    let schema = schema.filter(|name| !name.is_empty());
    let relation = rowid_order(connection, schema, table).await?;
    let sql = match relation {
        Some((schema, alias)) => {
            let from = bookie_core::sql_dialect::qualified_table("sqlite", Some(&schema), table);
            format!("SELECT * FROM {from} ORDER BY {alias} ASC LIMIT {limit} OFFSET {offset}")
        }
        None => bookie_core::sql_dialect::rows_page_sql("sqlite", schema, table, offset, limit),
    };
    stream_into_result(connection, &sql, decode_limit).await
}

async fn rowid_order(
    connection: &mut SqlxSqliteConnection,
    schema: Option<&str>,
    table: &str,
) -> Result<Option<(String, &'static str)>, DriverError> {
    let scope = schema.map_or_else(String::new, |name| format!("{}.", quote_ident(name)));
    let sql = format!("PRAGMA {scope}table_list({})", quote_ident(table));
    let relations = sqlx::query(sqlx::AssertSqlSafe(sql))
        .fetch_all(&mut *connection)
        .await
        .map_err(map_sqlx_error)?;
    let relation = if schema.is_some() {
        relations.first()
    } else {
        ["temp", "main"]
            .iter()
            .find_map(|schema| {
                relations
                    .iter()
                    .find(|row| row.try_get::<&str, _>(0).ok() == Some(*schema))
            })
            .or_else(|| relations.first())
    };
    let Some(relation) = relation else {
        return Ok(None);
    };
    let kind: &str = relation.try_get(2).map_err(map_sqlx_error)?;
    let without_rowid: i64 = relation.try_get(4).map_err(map_sqlx_error)?;
    if kind != "table" || without_rowid != 0 {
        return Ok(None);
    }
    let schema: String = relation.try_get(0).map_err(map_sqlx_error)?;
    let sql = format!("PRAGMA {}.table_xinfo({})", quote_ident(&schema), quote_ident(table));
    let columns = sqlx::query(sqlx::AssertSqlSafe(sql))
        .fetch_all(connection)
        .await
        .map_err(map_sqlx_error)?;
    let mut available = ROWID_ALIASES.map(Some);
    for column in columns {
        let name: &str = column.try_get(1).map_err(map_sqlx_error)?;
        for alias in &mut available {
            if alias.is_some_and(|alias| name.eq_ignore_ascii_case(alias)) {
                *alias = None;
            }
        }
    }
    Ok(available.into_iter().flatten().next().map(|alias| (schema, alias)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::Connection;

    #[tokio::test]
    async fn rowid_requires_an_ordinary_relation_and_an_unshadowed_alias() {
        let connection = &mut SqlxSqliteConnection::connect("sqlite::memory:").await.unwrap();
        for sql in [
            "CREATE TABLE items (note TEXT)",
            "CREATE TEMP VIEW items AS SELECT 1 AS note",
            "CREATE TABLE key_only (id TEXT PRIMARY KEY) WITHOUT ROWID",
            "CREATE TABLE all_shadowed (ROWID INTEGER, _rowid_ INTEGER, OID INTEGER)",
            "CREATE TEMP TABLE pragma_table_list (name TEXT)",
            "CREATE TEMP TABLE pragma_table_xinfo (name TEXT)",
            "ATTACH DATABASE ':memory:' AS aux",
            "CREATE TABLE aux.\"quoted table\" (RoWiD INTEGER, _RoWiD_ INTEGER, note TEXT)",
        ] {
            sqlx::query(sql).execute(&mut *connection).await.unwrap();
        }
        assert_eq!(rowid_order(connection, None, "items").await.unwrap(), None);
        assert_eq!(
            rowid_order(connection, Some("main"), "items").await.unwrap(),
            Some(("main".into(), "rowid"))
        );
        assert_eq!(rowid_order(connection, None, "key_only").await.unwrap(), None);
        assert_eq!(rowid_order(connection, None, "all_shadowed").await.unwrap(), None);
        assert_eq!(
            rowid_order(connection, Some("aux"), "quoted table").await.unwrap(),
            Some(("aux".into(), "oid"))
        );
        assert_eq!(
            rowid_order(connection, None, "quoted table").await.unwrap(),
            Some(("aux".into(), "oid"))
        );
        let rows = fetch_offset_page(connection, None, "items", 0, 1, 1).await.unwrap();
        assert_eq!(rows.rows.get(0).unwrap()[0], bookie_core::Value::Int(1));
    }
}
