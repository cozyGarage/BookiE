use bookie_core::{
    Connection, DriverCapabilities, DriverError, ForeignKeyInfo, IndexInfo, OperationControl, check_pre_dispatch,
};

pub async fn load_table_constraints(
    connection: &dyn Connection,
    schema: Option<&str>,
    table: &str,
    capabilities: DriverCapabilities,
    control: &OperationControl,
) -> Result<(Vec<IndexInfo>, Vec<ForeignKeyInfo>), DriverError> {
    check_pre_dispatch(control)?;
    let indexes = if capabilities.supports_index_metadata {
        connection.fetch_indexes_controlled(schema, table, control).await?
    } else {
        Vec::new()
    };
    check_pre_dispatch(control)?;
    let foreign_keys = if capabilities.supports_foreign_key_metadata {
        connection.fetch_foreign_keys_controlled(schema, table, control).await?
    } else {
        Vec::new()
    };
    check_pre_dispatch(control)?;
    Ok((indexes, foreign_keys))
}
