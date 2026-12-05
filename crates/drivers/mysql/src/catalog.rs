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
    exclude_schemas(&mut query, excluded_schemas);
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

fn exclude_schemas(query: &mut QueryBuilder<MySql>, excluded_schemas: &[String]) {
    if excluded_schemas.is_empty() {
        return;
    }
    query.push(" AND table_schema NOT IN (");
    let mut separated = query.separated(", ");
    for schema in excluded_schemas {
        separated.push_bind(schema);
    }
    separated.push_unseparated(")");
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
    let text = text_column(&row, 1)?;
    Ok(text.map(|text| bookie_core::cap_definition_marked(&text)))
}

pub(super) async fn trigger_definition(
    connection: &mut sqlx::MySqlConnection,
    schema: Option<&str>,
    table: &str,
    name: &str,
) -> Result<Option<String>, DriverError> {
    let found: Option<String> = sqlx::query_scalar(
        "SELECT CAST(trigger_schema AS CHAR)
         FROM information_schema.triggers
         WHERE trigger_schema = COALESCE(?, DATABASE()) AND event_object_table = ? AND trigger_name = ?",
    )
    .bind(schema)
    .bind(table)
    .bind(name)
    .fetch_optional(&mut *connection)
    .await
    .map_err(super::map_sqlx_error)?;
    let Some(trigger_schema) = found else {
        return Ok(None);
    };
    let target = format!(
        "{}.{}",
        bookie_core::sql_dialect::quote_ident("mysql", &trigger_schema),
        bookie_core::sql_dialect::quote_ident("mysql", name)
    );
    let row = sqlx::query(sqlx::AssertSqlSafe(format!("SHOW CREATE TRIGGER {target}")))
        .fetch_one(&mut *connection)
        .await
        .map_err(super::map_sqlx_error)?;
    Ok(text_column(&row, 2)?.map(|text| bookie_core::cap_definition_marked(&text)))
}

fn text_column(row: &sqlx::mysql::MySqlRow, index: usize) -> Result<Option<String>, DriverError> {
    match row.try_get::<Option<String>, _>(index) {
        Ok(text) => Ok(text),
        Err(_) => Ok(row
            .try_get::<Option<Vec<u8>>, _>(index)
            .map_err(super::map_sqlx_error)?
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())),
    }
}

pub(super) const SUPPORTED_KINDS: &[bookie_core::CatalogObjectKind] = &[
    bookie_core::CatalogObjectKind::Routine,
    bookie_core::CatalogObjectKind::Trigger,
];

pub(super) fn require_supported_kind(kind: bookie_core::CatalogObjectKind) -> Result<(), DriverError> {
    if SUPPORTED_KINDS.contains(&kind) {
        return Ok(());
    }
    Err(DriverError::Unsupported(format!("listing {} objects", kind.as_str())))
}

pub(super) async fn list_objects(
    connection: &mut sqlx::MySqlConnection,
    kind: bookie_core::CatalogObjectKind,
    schema: Option<&str>,
) -> Result<Vec<bookie_core::CatalogObject>, DriverError> {
    require_supported_kind(kind)?;
    let limit = i64::try_from(bookie_core::CATALOG_OBJECT_LIMIT).unwrap_or(i64::MAX);
    let sql = if kind == bookie_core::CatalogObjectKind::Trigger {
        "SELECT CAST(trigger_schema AS CHAR), CAST(trigger_name AS CHAR), CONCAT('on ', CAST(event_object_table AS CHAR))
         FROM information_schema.triggers
         WHERE trigger_schema = COALESCE(?, DATABASE())
         ORDER BY 1, 2, 3
         LIMIT ?"
    } else {
        "SELECT CAST(routine_schema AS CHAR), CAST(routine_name AS CHAR), LOWER(CAST(routine_type AS CHAR))
         FROM information_schema.routines
         WHERE routine_schema = COALESCE(?, DATABASE())
         ORDER BY 1, 2, 3
         LIMIT ?"
    };
    let rows = sqlx::query(sql)
        .bind(schema)
        .bind(limit)
        .fetch_all(&mut *connection)
        .await
        .map_err(super::map_sqlx_error)?;
    rows.iter()
        .map(|row| {
            Ok(bookie_core::CatalogObject {
                kind,
                schema: row.try_get(0).map_err(super::map_sqlx_error)?,
                name: row.try_get(1).map_err(super::map_sqlx_error)?,
                detail: row.try_get(2).map_err(super::map_sqlx_error)?,
            })
        })
        .collect()
}

pub(super) async fn routine_definition(
    connection: &mut sqlx::MySqlConnection,
    routine: &bookie_core::RoutineRef,
) -> Result<bookie_core::RoutineLookup, DriverError> {
    let kinds: Vec<String> = sqlx::query_scalar(
        "SELECT CAST(routine_type AS CHAR)
         FROM information_schema.routines
         WHERE routine_schema = ? AND routine_name = ?
         ORDER BY 1
         LIMIT 3",
    )
    .bind(routine.schema.as_str())
    .bind(routine.name.as_str())
    .fetch_all(&mut *connection)
    .await
    .map_err(super::map_sqlx_error)?;
    let kind = match kinds.as_slice() {
        [] => return Ok(bookie_core::RoutineLookup::NotFound),
        [kind] if kind.eq_ignore_ascii_case("FUNCTION") => "FUNCTION",
        [kind] if kind.eq_ignore_ascii_case("PROCEDURE") => "PROCEDURE",
        [other] => return Err(DriverError::Unsupported(format!("{other} definitions"))),
        many => {
            return Ok(bookie_core::RoutineLookup::Ambiguous {
                signatures: many
                    .iter()
                    .map(|kind| format!("{} {}", kind.to_ascii_lowercase(), routine.name))
                    .collect(),
            });
        }
    };
    let target = format!(
        "{}.{}",
        bookie_core::sql_dialect::quote_ident("mysql", &routine.schema),
        bookie_core::sql_dialect::quote_ident("mysql", &routine.name)
    );
    let row = sqlx::query(sqlx::AssertSqlSafe(format!("SHOW CREATE {kind} {target}")))
        .fetch_one(&mut *connection)
        .await
        .map_err(super::map_sqlx_error)?;
    let text = text_column(&row, 2)?;
    let Some(text) = text else {
        return Err(DriverError::Unsupported(
            "routine definitions without the privilege to read this routine's body".into(),
        ));
    };
    let total_bytes = text.len() as u64;
    let (definition, truncated) = bookie_core::cap_definition(&text, bookie_core::ROUTINE_DEFINITION_LIMIT_BYTES);
    Ok(bookie_core::RoutineLookup::Found(bookie_core::RoutineDefinition {
        schema: routine.schema.clone(),
        name: routine.name.clone(),
        kind: kind.to_ascii_lowercase(),
        identity_arguments: String::new(),
        definition,
        total_bytes: Some(total_bytes),
        truncated,
    }))
}

#[cfg(test)]
mod tests {
    use super::exclude_schemas;
    use sqlx::{MySql, QueryBuilder};

    #[test]
    fn hidden_schemas_filter_the_catalog_column() {
        let hidden = vec!["private".to_string()];
        let mut query = QueryBuilder::<MySql>::new("SELECT table_schema FROM information_schema.tables WHERE 1 = 1");

        exclude_schemas(&mut query, &hidden);

        assert!(query.sql().as_str().contains("AND table_schema NOT IN (?)"));
    }
}
