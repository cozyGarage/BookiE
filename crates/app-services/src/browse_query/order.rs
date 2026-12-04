use bookie_core::ColumnInfo;

pub(super) fn resolved_order_by(
    driver_id: &str,
    columns: &[ColumnInfo],
    sort: &[(usize, bool)],
    row_id_order: bool,
) -> Option<String> {
    let is_postgres = driver_id == "postgres";
    let null_order = if is_postgres { " NULLS LAST" } else { "" };
    let mut terms = Vec::new();
    let mut selected: Vec<&str> = Vec::new();
    for &(index, ascending) in sort {
        let Some(column) = columns.get(index) else {
            continue;
        };
        if selected.contains(&column.name.as_str()) {
            continue;
        }
        let direction = if ascending { "ASC" } else { "DESC" };
        terms.push(format!(
            "{} {direction}{null_order}",
            bookie_core::sql_dialect::quote_ident(driver_id, &column.name)
        ));
        selected.push(column.name.as_str());
    }
    let key_columns = columns
        .iter()
        .filter(|column| column.primary_key && driver_id != "cassandra");
    for column in key_columns {
        if selected.contains(&column.name.as_str()) {
            continue;
        }
        terms.push(format!(
            "{} ASC",
            bookie_core::sql_dialect::quote_ident(driver_id, &column.name)
        ));
    }
    if row_id_order && is_postgres && !columns.iter().any(|column| column.primary_key) {
        terms.extend(["tableoid ASC".to_owned(), "ctid ASC".to_owned()]);
    }
    (!terms.is_empty()).then(|| terms.join(", "))
}
