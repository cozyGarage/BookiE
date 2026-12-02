use std::collections::HashSet;

use bookie_core::{ColumnInfo, FilterSet, KEYSET_OFFSET_THRESHOLD, Value, build_filter_where, keyset_where_clause};
use thiserror::Error;

use order::resolved_order_by;

mod long_text;
mod mongodb;
mod order;
mod redis;

pub use long_text::{mark_partial_cells, parse_partial};

pub struct BrowseTarget<'a> {
    pub driver_id: &'a str,
    pub schema: Option<&'a str>,
    pub table: &'a str,
    pub columns: &'a [ColumnInfo],
    pub filter: &'a FilterSet,
    pub hidden_columns: Option<&'a HashSet<String>>,
    pub long_text_preview: bool,
    pub supports_reverse_keyset: bool,
}

#[derive(Debug)]
pub struct BoundQuery {
    pub sql: String,
    pub params: Vec<Value>,
    pub projected_columns: Option<Vec<usize>>,
    pub reverse_rows: bool,
    pub preview_columns: Vec<usize>,
}

#[derive(Debug, Error)]
pub enum BrowseQueryError {
    #[error(transparent)]
    Filter(#[from] bookie_core::BuildFilterError),
    #[error(transparent)]
    ValueSelect(#[from] bookie_core::sql_dialect::BuildSqlError),
    #[error(transparent)]
    Keyset(#[from] bookie_core::KeysetError),
    #[error("value column no longer exists")]
    StaleValueColumn { index: usize },
    #[error("Redis value fetch requires a Value cell and one key from a database table")]
    InvalidRedisValueTarget,
    #[error("MongoDB value fetch requires its single _id key")]
    InvalidMongoValueTarget,
}

#[derive(Debug)]
pub enum PageQuery {
    Native,
    Sql(BoundQuery),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PageDirection {
    Forward,
    Before,
    Last,
}

impl BrowseTarget<'_> {
    fn filtered_query(&self, projection: &str) -> Result<BoundQuery, BrowseQueryError> {
        let filter = build_filter_where(self.driver_id, self.columns, self.filter)?;
        let quote = |s| bookie_core::sql_dialect::quote_ident(self.driver_id, s);
        let target = match self.schema {
            Some(schema) => format!("{}.{}", quote(schema), quote(self.table)),
            None => quote(self.table),
        };
        let mut query = BoundQuery {
            sql: format!("SELECT {projection} FROM {target}"),
            params: Vec::new(),
            projected_columns: None,
            reverse_rows: false,
            preview_columns: Vec::new(),
        };
        if let Some((clause, params)) = filter {
            query.sql.push_str(" WHERE ");
            query.sql.push_str(&clause);
            query.params = params;
        }
        Ok(query)
    }

    pub fn full_select(&self, sort: Option<(usize, bool)>, row_id_order: bool) -> Result<BoundQuery, BrowseQueryError> {
        self.full_select_ordered(sort.as_slice(), row_id_order)
    }

    pub fn full_select_ordered(
        &self,
        sort: &[(usize, bool)],
        row_id_order: bool,
    ) -> Result<BoundQuery, BrowseQueryError> {
        let mut query = self.filtered_query("*")?;
        if let Some(order) = resolved_order_by(self.driver_id, self.columns, sort, row_id_order) {
            query.sql.push_str(" ORDER BY ");
            query.sql.push_str(&order);
        }
        Ok(query)
    }

    pub fn count(&self) -> Result<BoundQuery, BrowseQueryError> {
        self.filtered_query(bookie_core::sql_dialect::count_all_expression(self.driver_id))
    }

    pub fn estimated_count(&self) -> Option<BoundQuery> {
        if !self.filter.is_empty() {
            return None;
        }
        match self.driver_id {
            "postgres" => {
                let schema = self.schema.unwrap_or("public");
                Some(BoundQuery {
                    sql: "SELECT reltuples::bigint AS count FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace WHERE n.nspname = $1 AND c.relname = $2 AND c.reltuples >= 0".to_string(),
                    params: vec![Value::Text(schema.to_string()), Value::Text(self.table.to_string())],
                    projected_columns: None,
                    reverse_rows: false,
                    preview_columns: Vec::new(),
                })
            }
            "mysql" | "mariadb" => {
                let (sql, params) = match self.schema {
                    Some(schema) => (
                        "SELECT table_rows AS count FROM information_schema.tables WHERE table_schema = ? AND table_name = ? AND table_rows IS NOT NULL".to_string(),
                        vec![Value::Text(schema.to_string()), Value::Text(self.table.to_string())],
                    ),
                    None => (
                        "SELECT table_rows AS count FROM information_schema.tables WHERE table_schema = DATABASE() AND table_name = ? AND table_rows IS NOT NULL".to_string(),
                        vec![Value::Text(self.table.to_string())],
                    ),
                };
                Some(BoundQuery {
                    sql,
                    params,
                    projected_columns: None,
                    reverse_rows: false,
                    preview_columns: Vec::new(),
                })
            }
            "mssql" => {
                let schema = self.schema.unwrap_or("dbo");
                Some(BoundQuery {
                    sql: "SELECT SUM(p.rows) AS count FROM sys.tables t JOIN sys.partitions p ON t.object_id = p.object_id JOIN sys.schemas s ON t.schema_id = s.schema_id WHERE s.name = @P1 AND t.name = @P2 AND p.index_id IN (0, 1)".to_string(),
                    params: vec![Value::Text(schema.to_string()), Value::Text(self.table.to_string())],
                    projected_columns: None,
                    reverse_rows: false,
                    preview_columns: Vec::new(),
                })
            }
            _ => None,
        }
    }

    pub fn value_query(&self, column_index: usize, pk_values: &[Value]) -> Result<BoundQuery, BrowseQueryError> {
        if self.driver_id == "mongodb" {
            return mongodb::value_query(self, column_index, pk_values);
        }
        if self.driver_id == "redis" {
            return redis::value_query(self, column_index, pk_values);
        }
        let (sql, params) = bookie_core::sql_dialect::build_keyed_value_select(
            self.driver_id,
            self.schema,
            self.table,
            self.columns,
            column_index,
            pk_values,
        )?;
        Ok(BoundQuery {
            sql,
            params,
            projected_columns: None,
            reverse_rows: false,
            preview_columns: Vec::new(),
        })
    }

    pub fn page(
        &self,
        offset: u64,
        limit: u64,
        sort: Option<(usize, bool)>,
        cursor: Option<&[Value]>,
    ) -> Result<PageQuery, BrowseQueryError> {
        self.page_with(offset, limit, sort.as_slice(), cursor, false, PageDirection::Forward)
    }

    pub fn page_ordered(
        &self,
        offset: u64,
        limit: u64,
        sort: &[(usize, bool)],
        cursor: Option<&[Value]>,
    ) -> Result<PageQuery, BrowseQueryError> {
        self.page_with(offset, limit, sort, cursor, false, PageDirection::Forward)
    }

    pub fn page_before(
        &self,
        offset: u64,
        limit: u64,
        sort: Option<(usize, bool)>,
        cursor: Option<&[Value]>,
    ) -> Result<PageQuery, BrowseQueryError> {
        self.page_with(offset, limit, sort.as_slice(), cursor, false, PageDirection::Before)
    }

    pub fn page_last(
        &self,
        offset: u64,
        limit: u64,
        sort: Option<(usize, bool)>,
    ) -> Result<PageQuery, BrowseQueryError> {
        self.page_with(offset, limit, sort.as_slice(), None, false, PageDirection::Last)
    }

    pub fn page_by_row_id(
        &self,
        offset: u64,
        limit: u64,
        sort: Option<(usize, bool)>,
        cursor: Option<&[Value]>,
    ) -> Result<PageQuery, BrowseQueryError> {
        self.page_with(offset, limit, sort.as_slice(), cursor, true, PageDirection::Forward)
    }

    fn page_with(
        &self,
        offset: u64,
        limit: u64,
        sort: &[(usize, bool)],
        cursor: Option<&[Value]>,
        row_id_order: bool,
        direction: PageDirection,
    ) -> Result<PageQuery, BrowseQueryError> {
        let (mut projection, projected) = self.projection();
        let previewing = match long_text::projection(self).filter(|_| projected.is_none()) {
            Some(preview) => {
                projection = preview;
                true
            }
            None => false,
        };
        let mut query = self.filtered_query(&projection)?;
        query.projected_columns = projected;
        if previewing {
            query.preview_columns = long_text::preview_columns(self);
        }
        let order = if sort.is_empty() && matches!(self.driver_id, "mongodb" | "redis") {
            None
        } else {
            resolved_order_by(self.driver_id, self.columns, sort, row_id_order)
        };
        let keys: Vec<&str> = self
            .columns
            .iter()
            .filter(|c| c.primary_key)
            .map(|c| c.name.as_str())
            .collect();
        let before_is_supported = direction != PageDirection::Before || self.supports_reverse_keyset;
        let cursor = valid_keyset_cursor(cursor, offset, sort, &keys).filter(|_| before_is_supported);
        let seek_last = direction == PageDirection::Last
            && offset >= KEYSET_OFFSET_THRESHOLD
            && sort.is_empty()
            && !keys.is_empty()
            && self.supports_reverse_keyset;
        let before = direction == PageDirection::Before;
        let cursor_applied = !seek_last
            && append_keyset_clause(
                &mut query,
                self.driver_id,
                &keys,
                cursor,
                before,
                self.filter.is_empty(),
            )?;
        let actual_offset = if seek_last || cursor_applied {
            0
        } else {
            if self.filter.is_empty() && order.is_none() && !previewing {
                return Ok(PageQuery::Native);
            }
            offset
        };
        let order = page_order(self.driver_id, &keys, order, (before && cursor_applied) || seek_last);
        query
            .sql
            .push_str(&bookie_core::sql_dialect::build_order_and_pagination(
                self.driver_id,
                order.as_deref(),
                limit,
                actual_offset,
            ));
        query.reverse_rows = (before && cursor_applied) || seek_last;
        Ok(PageQuery::Sql(query))
    }

    fn projection(&self) -> (String, Option<Vec<usize>>) {
        let projected = self.projected_columns();
        let sql = projected.as_ref().map_or_else(
            || "*".to_owned(),
            |indices| {
                indices
                    .iter()
                    .map(|&index| bookie_core::sql_dialect::quote_ident(self.driver_id, &self.columns[index].name))
                    .collect::<Vec<_>>()
                    .join(", ")
            },
        );
        (sql, projected)
    }

    fn projected_columns(&self) -> Option<Vec<usize>> {
        let hidden = self.hidden_columns?;
        if hidden.is_empty()
            || matches!(self.driver_id, "mongodb" | "redis")
            || !self.columns.iter().any(|column| column.primary_key)
        {
            return None;
        }
        let mut required = HashSet::new();
        for (index, column) in self.columns.iter().enumerate() {
            if !hidden.contains(&column.name) || column.primary_key {
                required.insert(index);
            }
        }
        (required.len() < self.columns.len())
            .then(|| (0..self.columns.len()).filter(|i| required.contains(i)).collect())
    }
}

fn valid_keyset_cursor<'a>(
    cursor: Option<&'a [Value]>,
    offset: u64,
    sort: &[(usize, bool)],
    keys: &[&str],
) -> Option<&'a [Value]> {
    cursor.filter(|values| {
        offset >= KEYSET_OFFSET_THRESHOLD && sort.is_empty() && !keys.is_empty() && values.len() == keys.len()
    })
}

fn page_order(driver_id: &str, keys: &[&str], order: Option<String>, reverse: bool) -> Option<String> {
    if !reverse {
        return order;
    }
    bookie_core::keyset_order_by_before(driver_id, keys)
        .trim()
        .strip_prefix("ORDER BY")
        .map(str::trim)
        .map(str::to_owned)
}

fn append_keyset_clause(
    query: &mut BoundQuery,
    driver_id: &str,
    keys: &[&str],
    cursor: Option<&[Value]>,
    before: bool,
    filter_is_empty: bool,
) -> Result<bool, BrowseQueryError> {
    let Some(cursor) = cursor else {
        return Ok(false);
    };
    let (clause, params) = if before {
        bookie_core::keyset_before_where_clause(driver_id, keys, cursor, query.params.len())
    } else {
        keyset_where_clause(driver_id, keys, cursor, query.params.len())
    }?;
    query.sql.push_str(if filter_is_empty { " WHERE " } else { " AND " });
    query.sql.push_str(&clause);
    query.params.extend(params);
    Ok(true)
}

pub fn foreign_key_candidates_query(
    driver_id: &str,
    schema: Option<&str>,
    table: &str,
    column: &str,
    limit: usize,
) -> BoundQuery {
    let quote = |s: &str| bookie_core::sql_dialect::quote_ident(driver_id, s);
    let target = match schema {
        Some(s) if !s.is_empty() => format!("{}.{}", quote(s), quote(table)),
        _ => quote(table),
    };
    let col = quote(column);
    let sql = match driver_id {
        "mssql" => format!("SELECT DISTINCT TOP ({limit}) {col} FROM {target} WHERE {col} IS NOT NULL ORDER BY {col}"),
        "oracle" => format!(
            "SELECT DISTINCT {col} FROM {target} WHERE {col} IS NOT NULL ORDER BY {col} FETCH FIRST {limit} ROWS ONLY"
        ),
        _ => format!("SELECT DISTINCT {col} FROM {target} WHERE {col} IS NOT NULL ORDER BY {col} LIMIT {limit}"),
    };
    BoundQuery {
        sql,
        params: Vec::new(),
        projected_columns: None,
        reverse_rows: false,
        preview_columns: Vec::new(),
    }
}

pub fn format_candidate_value(val: &Value) -> Option<String> {
    match val {
        Value::Null => None,
        Value::Text(t) => Some(t.clone()),
        Value::Int(i) => Some(i.to_string()),
        Value::Float(f) => Some(f.to_string()),
        Value::Decimal(d) => Some(d.to_string()),
        Value::Uuid(u) => Some(u.to_string()),
        Value::Date(d) => Some(d.to_string()),
        Value::DateTime(dt) => Some(dt.to_string()),
        Value::TimestampTz(ts) => Some(ts.to_rfc3339()),
        _ => None,
    }
}

#[cfg(test)]
#[path = "browse_query_tests.rs"]
mod tests;
