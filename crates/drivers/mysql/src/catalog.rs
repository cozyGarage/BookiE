use bookie_core::{DriverError, TableInfo};
use sqlx::{MySql, QueryBuilder, Row};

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

pub(super) async fn list_relations_bounded(
    connection: &mut sqlx::MySqlConnection,
    kind: Option<&str>,
    excluded_schemas: &[String],
    included_schema: Option<&str>,
) -> Result<bookie_core::CatalogListing<TableInfo>, DriverError> {
    let mut query = QueryBuilder::<MySql>::new(
        "SELECT CAST(table_schema AS CHAR), CAST(table_name AS CHAR)
         FROM information_schema.tables WHERE table_schema = DATABASE()",
    );
    if let Some(kind) = kind {
        query.push(" AND table_type = ").push_bind(kind);
    }
    if let Some(schema) = included_schema {
        query.push(" AND table_schema = ").push_bind(schema);
    }
    if !excluded_schemas.is_empty() {
        query.push(" AND DATABASE() NOT IN (");
        let mut separated = query.separated(", ");
        for schema in excluded_schemas {
            separated.push_bind(schema);
        }
        separated.push_unseparated(")");
    }
    query
        .push(" ORDER BY table_name LIMIT ")
        .push_bind((bookie_core::CATALOG_OBJECT_LIMIT + 1) as i64);
    let rows = query
        .build()
        .fetch_all(&mut *connection)
        .await
        .map_err(super::map_sqlx_error)?;
    let items = rows
        .into_iter()
        .map(|row| TableInfo {
            schema: Some(row.get::<String, _>(0)),
            name: row.get::<String, _>(1),
        })
        .collect();
    Ok(bookie_core::CatalogListing::from_lookahead(
        items,
        bookie_core::CATALOG_OBJECT_LIMIT,
    ))
}
