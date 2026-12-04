use bookie_core::{DriverError, ObjectWriteCapabilities, WriteCapability};
use sqlx::Row;

use crate::map_sqlx_error;

const CAPABILITIES_SQL: &str = "SELECT c.relkind::text AS relation_kind,
       pg_catalog.has_table_privilege(c.oid, 'INSERT') AS insert_table,
       pg_catalog.has_table_privilege(c.oid, 'UPDATE') AS update_table,
       pg_catalog.has_table_privilege(c.oid, 'DELETE') AS delete_table,
       COALESCE(
           array_agg(a.attname::text ORDER BY a.attnum)
               FILTER (WHERE a.attnum IS NOT NULL AND pg_catalog.has_column_privilege(c.oid, a.attnum, 'INSERT')),
           ARRAY[]::text[]
       ) AS insert_columns,
       COALESCE(
           array_agg(a.attname::text ORDER BY a.attnum)
               FILTER (WHERE a.attnum IS NOT NULL AND pg_catalog.has_column_privilege(c.oid, a.attnum, 'UPDATE')),
           ARRAY[]::text[]
       ) AS update_columns
FROM pg_catalog.pg_class c
JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
LEFT JOIN pg_catalog.pg_attribute a ON a.attrelid = c.oid AND a.attnum > 0 AND NOT a.attisdropped
WHERE (($1::text IS NULL AND c.relname = $2 AND pg_catalog.pg_table_is_visible(c.oid))
    OR (n.nspname = $1 AND c.relname = $2))
  AND pg_catalog.has_schema_privilege(n.oid, 'USAGE')
  AND pg_catalog.has_any_column_privilege(c.oid, 'SELECT,INSERT,UPDATE,REFERENCES')
GROUP BY c.oid, c.relkind";

pub(crate) async fn fetch(
    connection: &mut sqlx::PgConnection,
    schema: Option<&str>,
    table: &str,
) -> Result<ObjectWriteCapabilities, DriverError> {
    let Some(row) = sqlx::query(CAPABILITIES_SQL)
        .bind(schema)
        .bind(table)
        .fetch_optional(&mut *connection)
        .await
        .map_err(map_sqlx_error)?
    else {
        return Ok(ObjectWriteCapabilities::unknown());
    };

    let relation_kind: String = row.try_get("relation_kind").map_err(map_sqlx_error)?;
    if !matches!(relation_kind.as_str(), "r" | "p") {
        return Ok(ObjectWriteCapabilities::unknown());
    }

    let insert_table: bool = row.try_get("insert_table").map_err(map_sqlx_error)?;
    let update_table: bool = row.try_get("update_table").map_err(map_sqlx_error)?;
    let delete_table: bool = row.try_get("delete_table").map_err(map_sqlx_error)?;
    let insert_columns: Vec<String> = row.try_get("insert_columns").map_err(map_sqlx_error)?;
    let update_columns: Vec<String> = row.try_get("update_columns").map_err(map_sqlx_error)?;

    Ok(ObjectWriteCapabilities {
        insert: operation(insert_table, insert_columns),
        update: operation(update_table, update_columns),
        delete: if delete_table {
            WriteCapability::Granted
        } else {
            WriteCapability::Denied
        },
    })
}

fn operation(table_granted: bool, columns: Vec<String>) -> WriteCapability {
    if table_granted {
        return WriteCapability::Granted;
    }
    if columns.is_empty() {
        return WriteCapability::Denied;
    }
    WriteCapability::ColumnLimited { columns }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_grant_covers_column_grants() {
        assert_eq!(operation(true, vec!["label".into()]), WriteCapability::Granted);
    }

    #[test]
    fn column_grants_remain_distinct_from_table_grants() {
        assert_eq!(
            operation(false, vec!["first".into(), "second".into()]),
            WriteCapability::ColumnLimited {
                columns: vec!["first".into(), "second".into()]
            }
        );
    }

    #[test]
    fn no_grant_is_denied_not_unknown() {
        assert_eq!(operation(false, Vec::new()), WriteCapability::Denied);
        assert_eq!(
            ObjectWriteCapabilities::default(),
            ObjectWriteCapabilities {
                insert: WriteCapability::Unknown,
                update: WriteCapability::Unknown,
                delete: WriteCapability::Unknown,
            }
        );
        assert_ne!(operation(false, Vec::new()), WriteCapability::Unknown);
    }
}
