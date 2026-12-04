use bookie_core::sql_ddl::{DraftColumn, build_create_table};
use bookie_core::{ColumnInfo, ForeignKeyInfo, IndexInfo};

pub fn structure_summary(
    columns: &[ColumnInfo],
    indexes: Option<&[IndexInfo]>,
    foreign_keys: Option<&[ForeignKeyInfo]>,
) -> String {
    let mut lines = vec![format!("Columns ({})", columns.len())];
    lines.extend(columns.iter().map(column_line));
    if let Some(indexes) = indexes {
        lines.push(format!("Indexes ({})", indexes.len()));
        lines.extend(indexes.iter().map(index_line));
    } else {
        lines.push("Index metadata unavailable".into());
    }
    if let Some(foreign_keys) = foreign_keys {
        lines.push(format!("Foreign keys ({})", foreign_keys.len()));
        lines.extend(foreign_keys.iter().map(foreign_key_line));
    } else {
        lines.push("Foreign key metadata unavailable".into());
    }
    lines.join("\n")
}

pub fn create_table_script(
    driver_id: &str,
    schema: Option<&str>,
    table: &str,
    columns: &[ColumnInfo],
    indexes: Option<&[IndexInfo]>,
    foreign_keys: Option<&[ForeignKeyInfo]>,
) -> Result<String, String> {
    let drafts: Vec<DraftColumn> = columns.iter().cloned().map(DraftColumn::from_info).collect();
    let secondary: Vec<IndexInfo> = indexes
        .unwrap_or_default()
        .iter()
        .filter(|index| !index.primary && index.constraint.is_none())
        .cloned()
        .collect();
    let statements = build_create_table(
        driver_id,
        schema,
        table,
        &drafts,
        &secondary,
        foreign_keys.unwrap_or_default(),
    )
    .map_err(|error| error.to_string())?;
    let mut script = String::new();
    if indexes.is_none() {
        script.push_str("-- Index metadata unavailable\n");
    }
    if foreign_keys.is_none() {
        script.push_str("-- Foreign key metadata unavailable\n");
    }
    script.push_str(
        &statements
            .into_iter()
            .map(|statement| format!("{statement};"))
            .collect::<Vec<_>>()
            .join("\n"),
    );
    Ok(script)
}

fn column_line(column: &ColumnInfo) -> String {
    let mut notes = Vec::new();
    if column.primary_key {
        notes.push("primary key".to_string());
    }
    if column.is_auto_increment {
        notes.push("auto increment".into());
    }
    if !column.nullable {
        notes.push("not null".into());
    }
    if let Some(default) = &column.default_value {
        notes.push(format!("default {default}"));
    }
    let tail = if notes.is_empty() {
        String::new()
    } else {
        format!(" · {}", notes.join(", "))
    };
    format!("  {} {}{tail}", column.name, column.data_type)
}

fn index_line(index: &IndexInfo) -> String {
    let kind = if index.primary {
        " primary"
    } else if index.unique {
        " unique"
    } else {
        ""
    };
    format!("  {} ({}){kind}", index.name, index.columns.join(", "))
}

fn foreign_key_line(key: &ForeignKeyInfo) -> String {
    let target = match &key.ref_schema {
        Some(schema) => format!("{schema}.{}", key.ref_table),
        None => key.ref_table.clone(),
    };
    let mut line = format!(
        "  {} ({}) → {target} ({})",
        key.name,
        key.columns.join(", "),
        key.ref_columns.join(", ")
    );
    if let Some(rule) = &key.on_delete {
        line.push_str(&format!(" on delete {rule}"));
    }
    if let Some(rule) = &key.on_update {
        line.push_str(&format!(" on update {rule}"));
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    fn column(name: &str, key: bool) -> ColumnInfo {
        ColumnInfo {
            name: name.into(),
            data_type: "INTEGER".into(),
            nullable: !key,
            primary_key: key,
            is_auto_increment: key,
            default_value: None,
            is_generated: false,
            comment: None,
            collation: None,
            ddl_data_type: Some("INTEGER".into()),
            enum_type: None,
            domain_type: None,
        }
    }

    #[test]
    fn columns_indexes_and_foreign_keys_read_as_plain_lines() {
        let index = IndexInfo {
            name: "by_owner".into(),
            columns: vec!["owner".into()],
            unique: true,
            primary: false,
            predicate: None,
            constraint: None,
            has_expression_key: false,
            using_clause: None,
        };
        let key = ForeignKeyInfo {
            name: "fk_owner".into(),
            columns: vec!["owner".into()],
            ref_schema: None,
            ref_table: "people".into(),
            ref_columns: vec!["id".into()],
            on_delete: Some("CASCADE".into()),
            on_update: None,
        };
        let text = structure_summary(
            &[column("id", true), column("owner", false)],
            Some(&[index]),
            Some(&[key]),
        );
        assert_eq!(
            text,
            "Columns (2)\n  id INTEGER · primary key, auto increment, not null\n  owner INTEGER\n\
             Indexes (1)\n  by_owner (owner) unique\n\
             Foreign keys (1)\n  fk_owner (owner) → people (id) on delete CASCADE"
        );
    }

    #[test]
    fn a_table_without_indexes_or_keys_says_so_with_zero_counts() {
        let text = structure_summary(&[column("id", false)], Some(&[]), Some(&[]));
        assert!(text.ends_with("Indexes (0)\nForeign keys (0)"), "{text}");
    }

    #[test]
    fn unavailable_metadata_is_distinct_from_a_supported_empty_list() {
        let columns = [column("id", false)];
        let indexes_only = structure_summary(&columns, Some(&[]), None);
        assert!(
            indexes_only.ends_with("Indexes (0)\nForeign key metadata unavailable"),
            "{indexes_only}"
        );
        let keys_only = structure_summary(&columns, None, Some(&[]));
        assert!(
            keys_only.ends_with("Index metadata unavailable\nForeign keys (0)"),
            "{keys_only}"
        );
    }

    #[test]
    fn create_script_discloses_unavailable_metadata_without_hiding_supported_metadata() {
        let script = create_table_script("postgres", None, "items", &[column("id", false)], None, Some(&[])).unwrap();
        assert!(
            script.starts_with("-- Index metadata unavailable\nCREATE TABLE"),
            "{script}"
        );
        assert!(!script.contains("Foreign key metadata unavailable"), "{script}");
    }

    #[test]
    fn a_create_table_script_has_the_table_its_secondary_indexes_and_skips_the_primary_key_index() {
        let secondary = IndexInfo {
            name: "by_owner".into(),
            columns: vec!["owner".into()],
            unique: false,
            primary: false,
            predicate: None,
            constraint: None,
            has_expression_key: false,
            using_clause: None,
        };
        let primary = IndexInfo {
            name: "orders_pkey".into(),
            primary: true,
            ..secondary.clone()
        };
        let script = create_table_script(
            "postgres",
            Some("public"),
            "orders",
            &[column("id", true), column("owner", false)],
            Some(&[primary, secondary]),
            Some(&[]),
        )
        .unwrap();
        assert!(script.starts_with("CREATE TABLE \"public\".\"orders\""), "{script}");
        assert!(script.contains("CREATE INDEX \"by_owner\""), "{script}");
        assert!(!script.contains("orders_pkey"), "{script}");
        assert!(create_table_script("postgres", None, "t", &[], Some(&[]), Some(&[])).is_err());
    }
}
