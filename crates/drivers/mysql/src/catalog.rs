use bookie_core::{DriverError, TableInfo};
use sqlx::Row;

pub(super) async fn list_relations(
    connection: &mut sqlx::MySqlConnection,
    kind: Option<&str>,
) -> Result<Vec<TableInfo>, DriverError> {
    let rows = sqlx::query(
        "SELECT CAST(table_schema AS CHAR), CAST(table_name AS CHAR)
         FROM information_schema.tables
         WHERE table_schema = DATABASE() AND (? IS NULL OR table_type = ?)
         ORDER BY table_name",
    )
    .bind(kind)
    .bind(kind)
    .fetch_all(&mut *connection)
    .await
    .map_err(super::map_sqlx_error)?;
    Ok(rows
        .into_iter()
        .map(|row| TableInfo {
            schema: Some(row.get::<String, _>(0)),
            name: row.get::<String, _>(1),
        })
        .collect())
}

pub(super) async fn view_definition(
    connection: &mut sqlx::MySqlConnection,
    schema: Option<&str>,
    name: &str,
) -> Result<Option<String>, DriverError> {
    let found: Option<String> = sqlx::query_scalar(
        "SELECT CAST(table_schema AS CHAR)
         FROM information_schema.views
         WHERE table_schema = COALESCE(?, DATABASE()) AND table_name = ?",
    )
    .bind(schema)
    .bind(name)
    .fetch_optional(&mut *connection)
    .await
    .map_err(super::map_sqlx_error)?;
    let Some(view_schema) = found else {
        return Ok(None);
    };
    let target = format!(
        "{}.{}",
        bookie_core::sql_dialect::quote_ident("mysql", &view_schema),
        bookie_core::sql_dialect::quote_ident("mysql", name)
    );
    let row = sqlx::query(sqlx::AssertSqlSafe(format!("SHOW CREATE VIEW {target}")))
        .fetch_one(&mut *connection)
        .await
        .map_err(super::map_sqlx_error)?;
    let text = match row.try_get::<Option<String>, _>(1) {
        Ok(text) => text,
        Err(_) => row
            .try_get::<Option<Vec<u8>>, _>(1)
            .map_err(super::map_sqlx_error)?
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned()),
    };
    Ok(text.map(|text| bookie_core::cap_definition(&text, bookie_core::ROUTINE_DEFINITION_LIMIT_BYTES).0))
}
