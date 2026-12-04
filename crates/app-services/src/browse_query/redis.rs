use super::{BoundQuery, BrowseQueryError, BrowseTarget};
use bookie_core::Value;

pub(super) fn value_query(
    target: &BrowseTarget<'_>,
    column_index: usize,
    pk_values: &[Value],
) -> Result<BoundQuery, BrowseQueryError> {
    let keys: Vec<_> = target.columns.iter().filter(|column| column.primary_key).collect();
    let Some(column) = target.columns.get(column_index) else {
        return Err(BrowseQueryError::StaleValueColumn { index: column_index });
    };
    if target.schema.is_some()
        || target
            .table
            .strip_prefix("db")
            .is_none_or(|db| db.parse::<u8>().is_err())
        || keys.len() != 1
        || keys[0].name != "Key"
        || column.name != "Value"
        || pk_values.len() != 1
        || !matches!(pk_values[0], Value::Text(_) | Value::Bytes(_))
    {
        return Err(BrowseQueryError::InvalidRedisValueTarget);
    }
    Ok(BoundQuery {
        sql: format!("SELECT \"Value\" FROM \"{}\" WHERE \"Key\" = ?", target.table),
        params: pk_values.to_vec(),
        projected_columns: None,
        reverse_rows: false,
        preview_columns: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use bookie_core::{ColumnInfo, FilterSet};

    #[test]
    fn redis_value_query_binds_text_and_binary_keys() {
        let columns = [column("Key", true), column("Type", false), column("Value", false)];
        let target = BrowseTarget {
            driver_id: "redis",
            schema: None,
            table: "db3",
            columns: &columns,
            filter: &FilterSet::default(),
            hidden_columns: None,
            long_text_preview: false,
            supports_reverse_keyset: false,
        };
        let binary_key = Value::Bytes(vec![0xff, b'?', b'\n']);
        let query = target.value_query(2, std::slice::from_ref(&binary_key)).unwrap();
        assert_eq!(query.sql, "SELECT \"Value\" FROM \"db3\" WHERE \"Key\" = ?");
        assert_eq!(query.params, vec![binary_key]);
        let invalid_target = target.value_query(1, &[Value::Text("key".into())]).unwrap_err();
        assert!(matches!(&invalid_target, BrowseQueryError::InvalidRedisValueTarget));
        assert_eq!(
            invalid_target.to_string(),
            "Redis value fetch requires a Value cell and one key from a database table"
        );

        let stale_column = target.value_query(3, &[Value::Text("key".into())]).unwrap_err();
        assert!(matches!(&stale_column, BrowseQueryError::StaleValueColumn { index: 3 }));
        assert_eq!(stale_column.to_string(), "value column no longer exists");
    }

    fn column(name: &str, primary_key: bool) -> ColumnInfo {
        ColumnInfo {
            name: name.into(),
            data_type: "string".into(),
            nullable: false,
            primary_key,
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
}
