use bookie_core::{ColumnInfo, DriverError, OperationControl, TableInfo, Value};
use oracledb::Metadata;

use crate::OracleConnection;

pub(crate) const TABLES_SQL: &str = "SELECT t.owner, t.table_name FROM all_tables t \
    JOIN all_users u ON u.username = t.owner WHERE u.oracle_maintained = 'N' \
    AND t.nested = 'NO' AND t.secondary = 'N' ORDER BY t.owner, t.table_name";

pub(crate) const VIEWS_SQL: &str = "SELECT v.owner, v.view_name FROM all_views v \
    JOIN all_users u ON u.username = v.owner WHERE u.oracle_maintained = 'N' ORDER BY v.owner, v.view_name";

const COLUMNS_SQL: &str = "SELECT c.column_name, c.data_type, c.nullable, c.data_default, \
    CASE WHEN EXISTS (SELECT 1 FROM all_constraints k JOIN all_cons_columns kc \
        ON kc.owner = k.owner AND kc.constraint_name = k.constraint_name \
        WHERE k.constraint_type = 'P' AND k.owner = c.owner AND k.table_name = c.table_name \
        AND kc.column_name = c.column_name) THEN 1 ELSE 0 END, \
    c.identity_column, c.virtual_column, cc.comments \
    FROM all_tab_cols c LEFT JOIN all_col_comments cc \
        ON cc.owner = c.owner AND cc.table_name = c.table_name AND cc.column_name = c.column_name \
    WHERE c.owner = :1 AND c.table_name = :2 AND c.hidden_column = 'NO' ORDER BY c.column_id";

pub(crate) fn column_info(column: &Metadata) -> ColumnInfo {
    ColumnInfo {
        name: column.name().to_string(),
        data_type: column.data_type(),
        nullable: column.nullable(),
        primary_key: false,
        is_auto_increment: false,
        default_value: None,
        is_generated: false,
        comment: None,
        collation: None,
        ddl_data_type: None,
        enum_type: None,
        domain_type: None,
    }
}

pub(crate) async fn list(
    connection: &OracleConnection,
    sql: &str,
    control: Option<&OperationControl>,
) -> Result<Vec<TableInfo>, DriverError> {
    let result = connection
        .read_query_with_control(sql, Vec::new(), usize::MAX, control)
        .await?;
    Ok(result
        .rows
        .iter()
        .filter_map(|row| match (row.first(), row.get(1)) {
            (Some(Value::Text(schema)), Some(Value::Text(name))) => Some(TableInfo {
                schema: Some(schema.clone()),
                name: name.clone(),
            }),
            _ => None,
        })
        .collect())
}

pub(crate) async fn list_bounded(
    connection: &OracleConnection,
    sql: &str,
    excluded_schemas: &[String],
    included_schema: Option<&str>,
    control: &OperationControl,
) -> Result<bookie_core::CatalogListing<TableInfo>, DriverError> {
    let mut ordered_sql = format!("SELECT * FROM ({sql})");
    let (filters, binds) = schema_filters(excluded_schemas, included_schema);
    if !filters.is_empty() {
        ordered_sql.push_str(" WHERE ");
        ordered_sql.push_str(&filters.join(" AND "));
    }
    ordered_sql.push_str(" ORDER BY 1, 2");
    let bounded_sql = format!(
        "SELECT * FROM ({ordered_sql}) WHERE ROWNUM <= {}",
        bookie_core::CATALOG_OBJECT_LIMIT + 1
    );
    let result = connection
        .read_query_with_control(
            &bounded_sql,
            binds,
            bookie_core::CATALOG_OBJECT_LIMIT + 1,
            Some(control),
        )
        .await?;
    let items = result
        .rows
        .iter()
        .filter_map(|row| match (row.first(), row.get(1)) {
            (Some(Value::Text(schema)), Some(Value::Text(name))) => Some(TableInfo {
                schema: Some(schema.clone()),
                name: name.clone(),
            }),
            _ => None,
        })
        .collect();
    Ok(bookie_core::CatalogListing::from_lookahead(
        items,
        bookie_core::CATALOG_OBJECT_LIMIT,
    ))
}

fn schema_filters(excluded_schemas: &[String], included_schema: Option<&str>) -> (Vec<String>, Vec<String>) {
    let mut filters = Vec::new();
    let mut binds = Vec::with_capacity(excluded_schemas.len() + usize::from(included_schema.is_some()));
    for schemas in excluded_schemas.chunks(1000) {
        let placeholders = (binds.len() + 1..=binds.len() + schemas.len())
            .map(|index| format!(":{index}"))
            .collect::<Vec<_>>()
            .join(", ");
        filters.push(format!("owner NOT IN ({placeholders})"));
        binds.extend_from_slice(schemas);
    }
    if let Some(schema) = included_schema {
        filters.push(format!("owner = :{}", binds.len() + 1));
        binds.push(schema.to_string());
    }
    (filters, binds)
}

pub(crate) async fn columns(
    connection: &OracleConnection,
    schema: Option<&str>,
    table: &str,
    control: Option<&OperationControl>,
) -> Result<Vec<ColumnInfo>, DriverError> {
    let owner = match schema {
        Some(schema) => schema.to_string(),
        None => current_schema(connection, control).await?,
    };
    let result = connection
        .read_query_with_control(COLUMNS_SQL, vec![owner, table.to_string()], usize::MAX, control)
        .await?;
    Ok(result.rows.iter().map(declared_column).collect())
}

pub(crate) async fn view_definition(
    connection: &OracleConnection,
    schema: Option<&str>,
    name: &str,
    control: Option<&OperationControl>,
) -> Result<Option<String>, DriverError> {
    let owner = match schema {
        Some(schema) => schema.to_string(),
        None => current_schema(connection, control).await?,
    };
    let result = connection
        .read_query_with_control(
            "SELECT text FROM all_views WHERE owner = :1 AND view_name = :2",
            vec![owner.clone(), name.to_string()],
            1,
            control,
        )
        .await?;
    let Some(body) = result.rows.iter().next().and_then(|row| text(row, 0)) else {
        return Ok(None);
    };
    let definition = format!(
        "CREATE OR REPLACE VIEW {}.{} AS\n{}",
        bookie_core::sql_dialect::quote_ident("oracle", &owner),
        bookie_core::sql_dialect::quote_ident("oracle", name),
        body.trim_start()
    );
    Ok(Some(bookie_core::cap_definition_marked(&definition)))
}

async fn current_schema(
    connection: &OracleConnection,
    control: Option<&OperationControl>,
) -> Result<String, DriverError> {
    let result = connection
        .read_query_with_control(
            "SELECT sys_context('USERENV', 'CURRENT_SCHEMA') FROM dual",
            Vec::new(),
            1,
            control,
        )
        .await?;
    match result.rows.iter().next().and_then(|row| row.first()) {
        Some(Value::Text(schema)) => Ok(schema.clone()),
        _ => Err(DriverError::Internal("oracle did not report the current schema".into())),
    }
}

fn text(row: &[Value], index: usize) -> Option<String> {
    match row.get(index) {
        Some(Value::Text(value)) => Some(value.clone()),
        _ => None,
    }
}

fn declared_column(row: &[Value]) -> ColumnInfo {
    ColumnInfo {
        name: text(row, 0).unwrap_or_default(),
        data_type: text(row, 1).unwrap_or_default(),
        nullable: text(row, 2).as_deref() == Some("Y"),
        primary_key: matches!(row.get(4), Some(Value::Decimal(flag)) if !flag.is_zero()),
        is_auto_increment: text(row, 5).as_deref() == Some("YES"),
        default_value: text(row, 3).map(|value| value.trim().to_string()),
        is_generated: text(row, 6).as_deref() == Some("YES"),
        comment: text(row, 7),
        collation: None,
        ddl_data_type: None,
        enum_type: None,
        domain_type: None,
    }
}

pub(crate) const SUPPORTED_KINDS: &[bookie_core::CatalogObjectKind] = &[bookie_core::CatalogObjectKind::Routine];

const ROUTINES_SQL: &str = "SELECT o.owner, o.object_name, LOWER(o.object_type) FROM all_objects o \
    WHERE o.owner = :1 AND o.object_type IN ('FUNCTION', 'PROCEDURE') \
    ORDER BY o.object_name FETCH FIRST 10000 ROWS ONLY";

const ROUTINE_LINES: usize = 10_000;

pub(crate) async fn list_objects(
    connection: &OracleConnection,
    kind: bookie_core::CatalogObjectKind,
    schema: Option<&str>,
    control: Option<&OperationControl>,
) -> Result<Vec<bookie_core::CatalogObject>, DriverError> {
    if !SUPPORTED_KINDS.contains(&kind) {
        return Err(DriverError::Unsupported(format!("listing {} objects", kind.as_str())));
    }
    let owner = match schema {
        Some(schema) => schema.to_string(),
        None => current_schema(connection, control).await?,
    };
    let result = connection
        .read_query_with_control(ROUTINES_SQL, vec![owner], bookie_core::CATALOG_OBJECT_LIMIT, control)
        .await?;
    Ok(result
        .rows
        .iter()
        .filter_map(|row| {
            Some(bookie_core::CatalogObject {
                kind,
                schema: text(row, 0),
                name: text(row, 1)?,
                detail: text(row, 2),
            })
        })
        .collect())
}

pub(crate) async fn routine_definition(
    connection: &OracleConnection,
    routine: &bookie_core::RoutineRef,
    control: Option<&OperationControl>,
) -> Result<bookie_core::RoutineLookup, DriverError> {
    let kinds = connection
        .read_query_with_control(
            "SELECT object_type FROM all_objects WHERE owner = :1 AND object_name = :2 \
             AND object_type IN ('FUNCTION', 'PROCEDURE')",
            vec![routine.schema.clone(), routine.name.clone()],
            2,
            control,
        )
        .await?;
    let Some(kind) = kinds.rows.iter().next().and_then(|row| text(row, 0)) else {
        return Ok(bookie_core::RoutineLookup::NotFound);
    };
    let lines = connection
        .read_query_with_control(
            "SELECT text FROM (SELECT text, line, \
                 SUM(LENGTHB(text)) OVER (ORDER BY line) - LENGTHB(text) AS before_bytes \
                 FROM all_source WHERE owner = :1 AND name = :2 AND type = :3) \
             WHERE before_bytes <= :4 ORDER BY line",
            vec![
                routine.schema.clone(),
                routine.name.clone(),
                kind.clone(),
                bookie_core::ROUTINE_DEFINITION_LIMIT_BYTES.to_string(),
            ],
            ROUTINE_LINES + 1,
            control,
        )
        .await?;
    let mut source = String::from("CREATE OR REPLACE ");
    let mut line_count = 0;
    for row in lines.rows.iter() {
        line_count += 1;
        if line_count > ROUTINE_LINES {
            break;
        }
        source.push_str(&text(row, 0).unwrap_or_default());
    }
    if line_count == 0 {
        return Err(DriverError::Unsupported(
            "routine definitions without the privilege to read this routine's source".into(),
        ));
    }
    let (definition, cut) = bookie_core::cap_definition(&source, bookie_core::ROUTINE_DEFINITION_LIMIT_BYTES);
    Ok(bookie_core::RoutineLookup::Found(bookie_core::RoutineDefinition {
        schema: routine.schema.clone(),
        name: routine.name.clone(),
        kind: kind.to_ascii_lowercase(),
        identity_arguments: String::new(),
        definition,
        total_bytes: (line_count <= ROUTINE_LINES && !cut).then_some(source.len() as u64),
        truncated: cut || line_count > ROUTINE_LINES,
    }))
}

#[cfg(test)]
mod tests {
    use super::schema_filters;

    #[test]
    fn schema_filters_chunk_oracle_exclusions_at_one_thousand() {
        let excluded = (0..1001).map(|index| format!("SCHEMA_{index}")).collect::<Vec<_>>();
        let (filters, binds) = schema_filters(&excluded, Some("VISIBLE"));

        assert_eq!(filters.len(), 3);
        assert!(filters[0].starts_with("owner NOT IN (:1"));
        assert!(filters[0].ends_with(":1000)"));
        assert_eq!(filters[1], "owner NOT IN (:1001)");
        assert_eq!(filters[2], "owner = :1002");
        assert_eq!(binds.len(), 1002);
        assert_eq!(binds[1001], "VISIBLE");
    }
}
