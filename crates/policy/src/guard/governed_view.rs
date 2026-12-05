use super::*;

fn view_target(schema: Option<&str>, name: &str) -> Vec<String> {
    vec![format!("view:{}.{name}", schema.unwrap_or_default())]
}

fn trigger_target(schema: Option<&str>, table: &str, name: &str) -> Vec<String> {
    vec![format!("trigger:{}.{table}.{name}", schema.unwrap_or_default())]
}

fn found_rows(definition: &Option<String>) -> u64 {
    u64::from(definition.is_some())
}

impl PolicyGuard {
    pub(super) async fn governed_view_definition(
        &self,
        schema: Option<&str>,
        name: &str,
    ) -> Result<Option<String>, DriverError> {
        let operation = self.metadata_operation("VIEW DEFINITION", view_target(schema, name));
        self.prepare_governed_read(&operation).await?;
        let start = Instant::now();
        let result = self
            .caught_read("VIEW DEFINITION", self.inner.view_definition(schema, name))
            .await;
        let rows = result.as_ref().ok().map(found_rows);
        self.audit_read_result(&operation, start, &result, rows).await?;
        result
    }

    pub(super) async fn governed_view_definition_controlled(
        &self,
        schema: Option<&str>,
        name: &str,
        control: &OperationControl,
    ) -> Result<Option<String>, DriverError> {
        check_pre_dispatch(control)?;
        let operation = self.metadata_operation("VIEW DEFINITION", view_target(schema, name));
        self.prepare_governed_read(&operation).await?;
        let start = Instant::now();
        let result = self
            .caught_read(
                "VIEW DEFINITION",
                self.inner.view_definition_controlled(schema, name, control),
            )
            .await;
        let rows = result.as_ref().ok().map(found_rows);
        self.audit_read_result(&operation, start, &result, rows).await?;
        result
    }

    pub(super) async fn governed_trigger_definition(
        &self,
        schema: Option<&str>,
        table: &str,
        name: &str,
    ) -> Result<Option<String>, DriverError> {
        let operation = self.metadata_operation("TRIGGER DEFINITION", trigger_target(schema, table, name));
        self.prepare_governed_read(&operation).await?;
        let start = Instant::now();
        let result = self
            .caught_read("TRIGGER DEFINITION", self.inner.trigger_definition(schema, table, name))
            .await;
        let rows = result.as_ref().ok().map(found_rows);
        self.audit_read_result(&operation, start, &result, rows).await?;
        result
    }

    pub(super) async fn governed_trigger_definition_controlled(
        &self,
        schema: Option<&str>,
        table: &str,
        name: &str,
        control: &OperationControl,
    ) -> Result<Option<String>, DriverError> {
        check_pre_dispatch(control)?;
        let operation = self.metadata_operation("TRIGGER DEFINITION", trigger_target(schema, table, name));
        self.prepare_governed_read(&operation).await?;
        let start = Instant::now();
        let result = self
            .caught_read(
                "TRIGGER DEFINITION",
                self.inner.trigger_definition_controlled(schema, table, name, control),
            )
            .await;
        let rows = result.as_ref().ok().map(found_rows);
        self.audit_read_result(&operation, start, &result, rows).await?;
        result
    }
}
