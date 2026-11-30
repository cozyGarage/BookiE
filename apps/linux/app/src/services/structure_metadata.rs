use bookie_core::{
    CollationInfo, Connection, DriverCapabilities, DriverError, ForeignKeyInfo, IndexInfo, OperationControl,
    check_pre_dispatch,
};

use bookie_app_services::structure_metadata::load_table_constraints;

#[derive(Debug, Default)]
pub struct StructureMetadata {
    pub indexes_supported: bool,
    pub foreign_keys_supported: bool,
    pub indexes: Vec<IndexInfo>,
    pub foreign_keys: Vec<ForeignKeyInfo>,
    pub collations: Vec<CollationInfo>,
}

pub async fn load_structure_metadata(
    connection: &dyn Connection,
    schema: Option<&str>,
    table: &str,
    capabilities: DriverCapabilities,
    control: &OperationControl,
) -> Result<StructureMetadata, DriverError> {
    let (indexes, foreign_keys) = load_table_constraints(connection, schema, table, capabilities, control).await?;
    let collations = load_collations(connection, control).await?;
    Ok(StructureMetadata {
        indexes_supported: capabilities.supports_index_metadata,
        foreign_keys_supported: capabilities.supports_foreign_key_metadata,
        indexes,
        foreign_keys,
        collations,
    })
}

pub async fn load_collations(
    connection: &dyn Connection,
    control: &OperationControl,
) -> Result<Vec<CollationInfo>, DriverError> {
    check_pre_dispatch(control)?;
    let collations = connection.list_collations_controlled(control).await.unwrap_or_default();
    check_pre_dispatch(control)?;
    Ok(collations)
}

#[cfg(test)]
#[path = "structure_metadata_tests.rs"]
mod tests;
