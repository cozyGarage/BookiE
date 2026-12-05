use bookie_core::{DriverError, TableInfo};
use sqlx::Row;

use crate::map_sqlx_error;

pub(crate) const TEMPORARY_TABLES_SQL: &str = "SELECT n.nspname, c.relname
    FROM pg_catalog.pg_class c
    JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
    WHERE c.relnamespace = pg_catalog.pg_my_temp_schema()
      AND c.relkind IN ('r', 'p')
      AND pg_catalog.has_any_column_privilege(c.oid, 'SELECT,INSERT,UPDATE,REFERENCES')
    ORDER BY c.relname";

pub(crate) async fn list_tables(
    connection: &mut sqlx::PgConnection,
    excluded_schemas: &[String],
) -> Result<Vec<TableInfo>, DriverError> {
    list_relations(connection, &["r", "p"], excluded_schemas).await
}

pub(crate) async fn list_tables_bounded(
    connection: &mut sqlx::PgConnection,
    excluded_schemas: &[String],
) -> Result<bookie_core::CatalogListing<TableInfo>, DriverError> {
    list_relations_bounded(connection, &["r", "p"], excluded_schemas).await
}

pub(crate) async fn list_tables_for_schema_bounded(
    connection: &mut sqlx::PgConnection,
    schema: &str,
) -> Result<bookie_core::CatalogListing<TableInfo>, DriverError> {
    list_relations_bounded_for_schema(connection, &["r", "p"], schema).await
}

pub(crate) async fn list_views_bounded(
    connection: &mut sqlx::PgConnection,
    excluded_schemas: &[String],
) -> Result<bookie_core::CatalogListing<TableInfo>, DriverError> {
    list_relations_bounded(connection, &["v", "m"], excluded_schemas).await
}

async fn list_relations_bounded(
    connection: &mut sqlx::PgConnection,
    relation_kinds: &[&str],
    excluded_schemas: &[String],
) -> Result<bookie_core::CatalogListing<TableInfo>, DriverError> {
    let relation_kinds = relation_kinds
        .iter()
        .map(|kind| (*kind).to_string())
        .collect::<Vec<_>>();
    let rows = sqlx::query(
        "SELECT n.nspname, c.relname
         FROM pg_catalog.pg_class c
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
         WHERE c.relkind::text = ANY($3)
           AND n.nspname NOT IN ('pg_catalog', 'information_schema')
           AND n.nspname !~ '^pg_(toast_)?temp_[0-9]+$'
           AND NOT (n.nspname = ANY($2))
           AND pg_catalog.has_schema_privilege(n.oid, 'USAGE')
           AND pg_catalog.has_any_column_privilege(c.oid, 'SELECT,INSERT,UPDATE,REFERENCES')
         ORDER BY n.nspname, c.relname LIMIT $1",
    )
    .bind((bookie_core::CATALOG_OBJECT_LIMIT + 1) as i64)
    .bind(excluded_schemas)
    .bind(relation_kinds)
    .fetch_all(connection)
    .await
    .map_err(map_sqlx_error)?;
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

async fn list_relations_bounded_for_schema(
    connection: &mut sqlx::PgConnection,
    relation_kinds: &[&str],
    schema: &str,
) -> Result<bookie_core::CatalogListing<TableInfo>, DriverError> {
    let relation_kinds = relation_kinds
        .iter()
        .map(|kind| (*kind).to_string())
        .collect::<Vec<_>>();
    let rows = sqlx::query(
        "SELECT n.nspname, c.relname
         FROM pg_catalog.pg_class c
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
         WHERE c.relkind::text = ANY($2)
           AND n.nspname = $3
           AND n.nspname NOT IN ('pg_catalog', 'information_schema')
           AND n.nspname !~ '^pg_(toast_)?temp_[0-9]+$'
           AND pg_catalog.has_schema_privilege(n.oid, 'USAGE')
           AND pg_catalog.has_any_column_privilege(c.oid, 'SELECT,INSERT,UPDATE,REFERENCES')
         ORDER BY n.nspname, c.relname LIMIT $1",
    )
    .bind((bookie_core::CATALOG_OBJECT_LIMIT + 1) as i64)
    .bind(relation_kinds)
    .bind(schema)
    .fetch_all(connection)
    .await
    .map_err(map_sqlx_error)?;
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

pub(crate) async fn list_views(
    connection: &mut sqlx::PgConnection,
    excluded_schemas: &[String],
) -> Result<Vec<TableInfo>, DriverError> {
    list_relations(connection, &["v", "m"], excluded_schemas).await
}

async fn list_relations(
    connection: &mut sqlx::PgConnection,
    relation_kinds: &[&str],
    excluded_schemas: &[String],
) -> Result<Vec<TableInfo>, DriverError> {
    let relation_kinds = relation_kinds
        .iter()
        .map(|kind| (*kind).to_string())
        .collect::<Vec<_>>();
    let rows = sqlx::query(
        "SELECT n.nspname, c.relname
         FROM pg_catalog.pg_class c
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
         WHERE c.relkind::text = ANY($1)
           AND n.nspname NOT IN ('pg_catalog', 'information_schema')
           AND n.nspname !~ '^pg_(toast_)?temp_[0-9]+$'
           AND NOT EXISTS (
             SELECT 1 FROM pg_catalog.unnest($2::text[]) AS hidden_schema(schema_name)
             WHERE hidden_schema.schema_name = n.nspname
           )
           AND pg_catalog.has_schema_privilege(n.oid, 'USAGE')
           AND pg_catalog.has_any_column_privilege(c.oid, 'SELECT,INSERT,UPDATE,REFERENCES')
         ORDER BY n.nspname, c.relname",
    )
    .bind(relation_kinds)
    .bind(excluded_schemas)
    .fetch_all(&mut *connection)
    .await
    .map_err(map_sqlx_error)?;
    Ok(rows
        .into_iter()
        .map(|row| TableInfo {
            schema: Some(row.get::<String, _>(0)),
            name: row.get::<String, _>(1),
        })
        .collect())
}
