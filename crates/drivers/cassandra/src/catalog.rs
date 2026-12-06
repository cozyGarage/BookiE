use bookie_core::{ColumnInfo, DriverError, TableInfo};

use crate::{CassandraConnection, text};

const SYSTEM_KEYSPACES: [&str; 10] = [
    "system",
    "system_schema",
    "system_auth",
    "system_distributed",
    "system_traces",
    "system_views",
    "system_virtual_schema",
    "system_replicated_keys",
    "system_auth_v2",
    "system_distributed_everywhere",
];

pub(crate) async fn tables(connection: &CassandraConnection, cql: &str) -> Result<Vec<TableInfo>, DriverError> {
    let result = connection.read(cql, &[], usize::MAX).await?;
    let mut found: Vec<TableInfo> = result
        .rows
        .iter()
        .filter_map(|row| Some((text(row.first()?)?, text(row.get(1)?)?)))
        .filter(|(keyspace, _)| !SYSTEM_KEYSPACES.contains(&keyspace.as_str()))
        .map(|(keyspace, name)| TableInfo {
            schema: Some(keyspace),
            name,
        })
        .collect();
    found.sort_by(|left, right| (&left.schema, &left.name).cmp(&(&right.schema, &right.name)));
    Ok(found)
}

pub(crate) async fn tables_bounded(
    connection: &CassandraConnection,
    cql: &str,
    excluded_schemas: &[String],
) -> Result<bookie_core::CatalogListing<TableInfo>, DriverError> {
    let (keyspaces, mut truncated) = keyspaces_bounded(connection, excluded_schemas).await?;
    let order_column = if cql == VIEWS_CQL { "view_name" } else { "table_name" };
    let mut items = Vec::with_capacity(bookie_core::CATALOG_OBJECT_LIMIT.min(1024));
    for keyspace in keyspaces {
        let remaining = bookie_core::CATALOG_OBJECT_LIMIT.saturating_sub(items.len());
        let cql = format!(
            "{cql} WHERE keyspace_name = {} ORDER BY {order_column} LIMIT {}",
            literal(&keyspace),
            remaining.saturating_add(1)
        );
        let result = connection.read(&cql, &[], remaining).await?;
        items.extend(result.rows.iter().filter_map(|row| {
            Some(TableInfo {
                schema: Some(text(row.first()?)?),
                name: text(row.get(1)?)?,
            })
        }));
        if result.truncated {
            truncated = true;
            break;
        }
    }
    let mut listing = bookie_core::CatalogListing::from_lookahead(items, bookie_core::CATALOG_OBJECT_LIMIT);
    listing.truncated |= truncated;
    listing
        .items
        .sort_by(|left, right| (&left.schema, &left.name).cmp(&(&right.schema, &right.name)));
    Ok(listing)
}

async fn keyspaces_bounded(
    connection: &CassandraConnection,
    excluded_schemas: &[String],
) -> Result<(Vec<String>, bool), DriverError> {
    let limit = keyspaces_fetch_limit(excluded_schemas);
    let query = format!("{KEYSPACES_CQL} LIMIT {}", limit.saturating_add(1));
    let result = connection.read(&query, &[], limit).await?;
    Ok(visible_keyspaces(&result, excluded_schemas))
}

fn keyspaces_fetch_limit(excluded_schemas: &[String]) -> usize {
    let hidden = excluded_schemas.len().min(bookie_core::CATALOG_OBJECT_LIMIT);
    bookie_core::CATALOG_OBJECT_LIMIT
        .saturating_add(hidden)
        .saturating_add(SYSTEM_KEYSPACES.len())
}

fn visible_keyspaces(result: &bookie_core::QueryResult, excluded_schemas: &[String]) -> (Vec<String>, bool) {
    let mut keyspaces = result
        .rows
        .iter()
        .filter_map(|row| text(row.first()?))
        .filter(|keyspace| !SYSTEM_KEYSPACES.contains(&keyspace.as_str()) && !excluded_schemas.contains(keyspace))
        .collect::<Vec<_>>();
    keyspaces.sort_unstable();
    keyspaces.dedup();
    let mut listing = bookie_core::CatalogListing::from_lookahead(keyspaces, bookie_core::CATALOG_OBJECT_LIMIT);
    listing.truncated |= result.truncated;
    (listing.items, listing.truncated)
}

pub(crate) async fn tables_for_keyspace_bounded(
    connection: &CassandraConnection,
    keyspace: &str,
) -> Result<bookie_core::CatalogListing<TableInfo>, DriverError> {
    if SYSTEM_KEYSPACES.contains(&keyspace) {
        return Ok(bookie_core::CatalogListing {
            items: Vec::new(),
            truncated: false,
        });
    }
    let cql = format!(
        "{TABLES_CQL} WHERE keyspace_name = {} LIMIT {}",
        literal(keyspace),
        bookie_core::CATALOG_OBJECT_LIMIT + 1
    );
    let result = connection.read(&cql, &[], bookie_core::CATALOG_OBJECT_LIMIT).await?;
    let items = result
        .rows
        .iter()
        .filter_map(|row| Some((text(row.first()?)?, text(row.get(1)?)?)))
        .map(|(keyspace, name)| TableInfo {
            schema: Some(keyspace),
            name,
        })
        .collect();
    let mut listing = bookie_core::CatalogListing::from_lookahead(items, bookie_core::CATALOG_OBJECT_LIMIT);
    listing.truncated |= result.truncated;
    listing
        .items
        .sort_by(|left, right| (&left.schema, &left.name).cmp(&(&right.schema, &right.name)));
    Ok(listing)
}

pub(crate) const TABLES_CQL: &str = "SELECT keyspace_name, table_name FROM system_schema.tables";
pub(crate) const VIEWS_CQL: &str = "SELECT keyspace_name, view_name FROM system_schema.views";
const KEYSPACES_CQL: &str = "SELECT keyspace_name FROM system_schema.keyspaces";

pub(crate) async fn columns(
    connection: &CassandraConnection,
    keyspace: Option<&str>,
    table: &str,
) -> Result<Vec<ColumnInfo>, DriverError> {
    let keyspace = keyspace
        .or(connection.keyspace.as_deref())
        .ok_or_else(|| DriverError::Unsupported("a keyspace is needed to read a table's columns".into()))?;
    let cql = format!(
        "SELECT column_name, type, kind, position FROM system_schema.columns \
         WHERE keyspace_name = {} AND table_name = {}",
        literal(keyspace),
        literal(table)
    );
    let result = connection.read(&cql, &[], usize::MAX).await?;
    let mut columns: Vec<(u8, i64, ColumnInfo)> = result
        .rows
        .iter()
        .filter_map(|row| {
            let name = text(row.first()?)?;
            let data_type = text(row.get(1)?)?;
            let kind = text(row.get(2)?)?;
            let position = match row.get(3) {
                Some(bookie_core::Value::Int(position)) => *position,
                _ => 0,
            };
            let primary_key = matches!(kind.as_str(), "partition_key" | "clustering");
            let order = match kind.as_str() {
                "partition_key" => 0,
                "clustering" => 1,
                "static" => 2,
                _ => 3,
            };
            Some((
                order,
                position,
                ColumnInfo {
                    name,
                    data_type,
                    nullable: !primary_key,
                    primary_key,
                    is_auto_increment: false,
                    default_value: None,
                    is_generated: false,
                    comment: None,
                    collation: None,
                    ddl_data_type: None,
                    enum_type: None,
                    domain_type: None,
                },
            ))
        })
        .collect();
    columns.sort_by(|left, right| (left.0, left.1, &left.2.name).cmp(&(right.0, right.1, &right.2.name)));
    Ok(columns.into_iter().map(|(_, _, column)| column).collect())
}

fn literal(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn string_literals_double_their_quotes() {
        assert_eq!(literal("o'brien"), "'o''brien'");
    }

    #[test]
    fn system_and_hidden_keyspaces_are_removed_before_table_limits_are_applied() {
        let rows: Vec<Vec<bookie_core::Value>> = ["system", "system_schema", "private", "public"]
            .into_iter()
            .map(|name| vec![bookie_core::Value::Text(name.into())])
            .collect();
        let result = bookie_core::QueryResult {
            columns: Vec::new(),
            rows: rows.into(),
            truncated: false,
        };

        let (keyspaces, truncated) = visible_keyspaces(&result, &["private".into()]);

        assert_eq!(keyspaces, ["public"]);
        assert!(!truncated);
    }

    #[test]
    fn keyspace_scan_budget_allows_for_filtered_names_before_the_visible_cap() {
        let hidden = vec!["private".to_owned(), "internal".to_owned()];
        assert_eq!(
            keyspaces_fetch_limit(&[]),
            bookie_core::CATALOG_OBJECT_LIMIT + SYSTEM_KEYSPACES.len()
        );
        assert_eq!(
            keyspaces_fetch_limit(&hidden),
            bookie_core::CATALOG_OBJECT_LIMIT + SYSTEM_KEYSPACES.len() + hidden.len()
        );
        let hidden_at_cap = vec![String::new(); bookie_core::CATALOG_OBJECT_LIMIT];
        assert_eq!(
            keyspaces_fetch_limit(&hidden_at_cap),
            bookie_core::CATALOG_OBJECT_LIMIT * 2 + SYSTEM_KEYSPACES.len()
        );
        assert_eq!(
            keyspaces_fetch_limit(&vec![String::new(); bookie_core::CATALOG_OBJECT_LIMIT * 4]),
            bookie_core::CATALOG_OBJECT_LIMIT * 2 + SYSTEM_KEYSPACES.len()
        );
    }

    #[test]
    fn visible_keyspaces_apply_the_cap_after_system_and_hidden_filters() {
        let mut names = SYSTEM_KEYSPACES
            .iter()
            .map(|name| (*name).to_owned())
            .collect::<Vec<_>>();
        names.push("private".into());
        names.extend((0..=bookie_core::CATALOG_OBJECT_LIMIT).map(|index| format!("user_{index:05}")));
        let rows: Vec<Vec<bookie_core::Value>> = names
            .into_iter()
            .map(|name| vec![bookie_core::Value::Text(name)])
            .collect();
        let result = bookie_core::QueryResult {
            columns: Vec::new(),
            rows: rows.into(),
            truncated: false,
        };

        let (keyspaces, truncated) = visible_keyspaces(&result, &["private".into()]);

        assert_eq!(keyspaces.len(), bookie_core::CATALOG_OBJECT_LIMIT);
        assert!(truncated);
        assert_eq!(keyspaces.first().map(String::as_str), Some("user_00000"));
        assert_eq!(keyspaces.last().map(String::as_str), Some("user_09999"));
    }
}
