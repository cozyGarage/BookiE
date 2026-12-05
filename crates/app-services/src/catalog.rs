use bookie_core::{CatalogObject, CatalogObjectKind, Connection, DriverError, OperationControl, TableInfo};

pub type Catalog = (Vec<TableInfo>, Vec<TableInfo>);

pub async fn list_tables_excluding(
    connection: &dyn Connection,
    hidden_schemas: &[String],
    control: &OperationControl,
) -> Result<Vec<TableInfo>, DriverError> {
    connection
        .list_tables_excluding_controlled(hidden_schemas, control)
        .await
}

pub async fn list_views_excluding(
    connection: &dyn Connection,
    hidden_schemas: &[String],
    control: &OperationControl,
) -> Result<Vec<TableInfo>, DriverError> {
    connection
        .list_views_excluding_controlled(hidden_schemas, control)
        .await
}

pub async fn list_objects_excluding(
    connection: &dyn Connection,
    kind: CatalogObjectKind,
    schema: Option<&str>,
    hidden_schemas: &[String],
    control: &OperationControl,
) -> Result<Vec<CatalogObject>, DriverError> {
    connection
        .list_objects_excluding_controlled(kind, schema, hidden_schemas, control)
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_schema_scope_is_applied_before_catalog_results_reach_consumers() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            use bookie_core::{AttachedDatabase, ConnectOptions, DatabaseDriver, OperationControl};

            let driver = drivers_sqlite::SqliteDriver;
            let attached = tempfile::NamedTempFile::new().unwrap();
            let options = ConnectOptions {
                attached_databases: vec![AttachedDatabase::new("hidden", attached.path().to_string_lossy())],
                ..Default::default()
            };
            let connection = driver.connect(options).await.unwrap();
            let control = OperationControl::with_timeout(std::time::Duration::from_secs(5));
            connection
                .execute_controlled("CREATE TABLE visible(id INTEGER)", &control)
                .await
                .unwrap();
            connection
                .execute_controlled("CREATE TABLE hidden.visible(id INTEGER)", &control)
                .await
                .unwrap();
            let tables = list_tables_excluding(connection.as_ref(), &["hidden".to_string()], &control)
                .await
                .unwrap();
            assert!(
                tables
                    .iter()
                    .any(|table| table.name == "visible" && table.schema.is_none())
            );
            assert!(tables.iter().all(|table| table.schema.as_deref() != Some("hidden")));
        });
    }
}

pub fn routine_ref(object: &bookie_core::CatalogObject) -> Option<bookie_core::RoutineRef> {
    if object.kind != bookie_core::CatalogObjectKind::Routine {
        return None;
    }
    let identity_arguments = object.detail.as_deref().and_then(|detail| {
        let (_, arguments) = detail.split_once('(')?;
        arguments.strip_suffix(')').map(str::to_owned)
    });
    Some(bookie_core::RoutineRef {
        schema: object.schema.clone()?,
        name: object.name.clone(),
        identity_arguments,
    })
}

const DISABLED_TRIGGER: &str = "(disabled) ";

pub fn trigger_target(object: &bookie_core::CatalogObject) -> Option<(Option<String>, String, String)> {
    if object.kind != bookie_core::CatalogObjectKind::Trigger {
        return None;
    }
    let detail = object.detail.as_deref()?;
    let table = detail
        .strip_prefix(DISABLED_TRIGGER)
        .unwrap_or(detail)
        .strip_prefix("on ")?
        .to_owned();
    Some((object.schema.clone(), table, object.name.clone()))
}

pub fn routine_definition_text(lookup: bookie_core::RoutineLookup) -> Result<String, String> {
    match lookup {
        bookie_core::RoutineLookup::Found(found) if found.truncated => Ok(format!(
            "{}\n\n-- The definition was cut at {} bytes.",
            found.definition,
            found.definition.len()
        )),
        bookie_core::RoutineLookup::Found(found) => Ok(found.definition),
        bookie_core::RoutineLookup::NotFound => Err("The routine no longer exists or is not visible".into()),
        bookie_core::RoutineLookup::Ambiguous { signatures } => Err(format!(
            "More than one routine matches; signatures: {}",
            signatures.join(", ")
        )),
    }
}

#[cfg(test)]
mod routine_tests {
    use super::*;

    fn object(
        kind: bookie_core::CatalogObjectKind,
        schema: Option<&str>,
        detail: Option<&str>,
    ) -> bookie_core::CatalogObject {
        bookie_core::CatalogObject {
            kind,
            schema: schema.map(str::to_owned),
            name: "total".into(),
            detail: detail.map(str::to_owned),
        }
    }

    #[test]
    fn a_routine_row_keeps_its_identity_arguments_for_overloads() {
        let routine = routine_ref(&object(
            bookie_core::CatalogObjectKind::Routine,
            Some("app"),
            Some("function(a integer, b text)"),
        ))
        .unwrap();
        assert_eq!(routine.schema, "app");
        assert_eq!(routine.name, "total");
        assert_eq!(routine.identity_arguments.as_deref(), Some("a integer, b text"));
        let no_args = routine_ref(&object(
            bookie_core::CatalogObjectKind::Routine,
            Some("app"),
            Some("procedure()"),
        ))
        .unwrap();
        assert_eq!(no_args.identity_arguments.as_deref(), Some(""));
    }

    #[test]
    fn only_schema_qualified_routines_are_looked_up() {
        assert!(routine_ref(&object(bookie_core::CatalogObjectKind::Trigger, Some("app"), None)).is_none());
        assert!(
            routine_ref(&object(
                bookie_core::CatalogObjectKind::Routine,
                None,
                Some("function()")
            ))
            .is_none()
        );
    }

    #[test]
    fn a_trigger_row_names_its_table() {
        let trigger = object(bookie_core::CatalogObjectKind::Trigger, Some("app"), Some("on orders"));
        assert_eq!(
            trigger_target(&trigger),
            Some((Some("app".into()), "orders".into(), "total".into()))
        );
        let disabled = object(
            bookie_core::CatalogObjectKind::Trigger,
            Some("app"),
            Some("(disabled) on orders"),
        );
        assert_eq!(
            trigger_target(&disabled),
            Some((Some("app".into()), "orders".into(), "total".into()))
        );
        let odd_table = object(
            bookie_core::CatalogObjectKind::Trigger,
            Some("app"),
            Some("on orders (disabled)"),
        );
        assert_eq!(
            trigger_target(&odd_table),
            Some((Some("app".into()), "orders (disabled)".into(), "total".into()))
        );
        assert!(trigger_target(&object(bookie_core::CatalogObjectKind::Trigger, Some("app"), None)).is_none());
        assert!(
            trigger_target(&object(
                bookie_core::CatalogObjectKind::Routine,
                Some("app"),
                Some("on orders")
            ))
            .is_none()
        );
    }

    #[test]
    fn lookups_read_as_text_or_a_clear_refusal() {
        assert!(routine_definition_text(bookie_core::RoutineLookup::NotFound).is_err());
        let ambiguous = routine_definition_text(bookie_core::RoutineLookup::Ambiguous {
            signatures: vec!["total(integer)".into(), "total(text)".into()],
        })
        .unwrap_err();
        assert!(ambiguous.contains("total(integer), total(text)"), "{ambiguous}");
    }
}
