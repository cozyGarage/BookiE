use super::*;

#[async_trait]
impl Connection for PolicyGuard {
    /// The guard adds policy, not a driver. Whether an interrupted
    /// operation can be stopped on the server is a property of the
    /// connection underneath, and the interface only ever holds guarded
    /// connections, so failing to forward this would report every engine
    /// as unable to cancel.
    fn supports_server_cancellation(&self) -> bool {
        self.caught_sync("SERVER CANCELLATION CAPABILITY", || {
            self.inner.supports_server_cancellation()
        })
        .unwrap_or(false)
    }

    async fn insert_text_documents_controlled(
        &self,
        collection: &str,
        documents: &[Vec<bookie_core::import::DocumentField<'_>>],
        control: &OperationControl,
    ) -> Result<u64, DriverError> {
        self.insert_documents(collection, documents, control).await
    }

    async fn insert_key_values_controlled(
        &self,
        database: &str,
        items: &[bookie_core::import::KeyValueItem<'_>],
        control: &OperationControl,
    ) -> Result<u64, DriverError> {
        self.insert_keys(database, items, control).await
    }

    async fn list_collations(&self) -> Result<Vec<bookie_core::CollationInfo>, DriverError> {
        self.governed_list_collations().await
    }

    async fn list_collations_controlled(
        &self,
        control: &OperationControl,
    ) -> Result<Vec<bookie_core::CollationInfo>, DriverError> {
        self.governed_list_collations_controlled(control).await
    }

    async fn list_databases(&self) -> Result<Vec<String>, DriverError> {
        self.governed_list_databases().await
    }

    async fn list_databases_controlled(&self, control: &OperationControl) -> Result<Vec<String>, DriverError> {
        self.governed_list_databases_controlled(control).await
    }

    async fn list_databases_bounded_controlled(
        &self,
        control: &OperationControl,
    ) -> Result<bookie_core::CatalogListing<String>, DriverError> {
        self.governed_list_databases_bounded_controlled(control).await
    }

    async fn table_sizes(&self, schema: Option<&str>) -> Result<Vec<bookie_core::TableSize>, DriverError> {
        self.governed_table_sizes(schema).await
    }

    async fn table_sizes_controlled(
        &self,
        schema: Option<&str>,
        control: &OperationControl,
    ) -> Result<Vec<bookie_core::TableSize>, DriverError> {
        self.governed_table_sizes_controlled(schema, control).await
    }

    async fn list_tables(&self) -> Result<Vec<TableInfo>, DriverError> {
        self.governed_list_tables().await
    }

    async fn list_tables_controlled(&self, control: &OperationControl) -> Result<Vec<TableInfo>, DriverError> {
        self.governed_list_tables_controlled(control).await
    }

    async fn list_tables_bounded_controlled(
        &self,
        control: &OperationControl,
    ) -> Result<bookie_core::CatalogListing<TableInfo>, DriverError> {
        self.governed_list_tables_bounded_controlled(control).await
    }

    async fn list_tables_for_schema_bounded_controlled(
        &self,
        schema: &str,
        control: &OperationControl,
    ) -> Result<bookie_core::CatalogListing<TableInfo>, DriverError> {
        self.governed_list_tables_for_schema_bounded_controlled(schema, control)
            .await
    }

    async fn list_tables_excluding_bounded_controlled(
        &self,
        schemas: &[String],
        control: &OperationControl,
    ) -> Result<bookie_core::CatalogListing<TableInfo>, DriverError> {
        self.governed_list_tables_excluding_bounded_controlled(schemas, control)
            .await
    }

    async fn list_views_excluding_bounded_controlled(
        &self,
        schemas: &[String],
        control: &OperationControl,
    ) -> Result<bookie_core::CatalogListing<TableInfo>, DriverError> {
        self.governed_list_views_excluding_bounded_controlled(schemas, control)
            .await
    }

    async fn list_tables_in(&self, s: &[String], c: &OperationControl) -> Result<Vec<TableInfo>, DriverError> {
        self.governed_list_tables_in(s, c).await
    }

    async fn list_tables_excluding(&self, schemas: &[String]) -> Result<Vec<TableInfo>, DriverError> {
        self.governed_list_tables_excluding(schemas).await
    }

    async fn list_tables_excluding_controlled(
        &self,
        schemas: &[String],
        control: &OperationControl,
    ) -> Result<Vec<TableInfo>, DriverError> {
        self.governed_list_tables_excluding_controlled(schemas, control).await
    }

    async fn list_views(&self) -> Result<Vec<TableInfo>, DriverError> {
        self.governed_list_views().await
    }

    async fn list_views_controlled(&self, control: &OperationControl) -> Result<Vec<TableInfo>, DriverError> {
        self.governed_list_views_controlled(control).await
    }

    async fn list_views_excluding(&self, schemas: &[String]) -> Result<Vec<TableInfo>, DriverError> {
        self.governed_list_views_excluding(schemas).await
    }

    async fn list_views_excluding_controlled(
        &self,
        schemas: &[String],
        control: &OperationControl,
    ) -> Result<Vec<TableInfo>, DriverError> {
        self.governed_list_views_excluding_controlled(schemas, control).await
    }

    async fn list_objects(
        &self,
        kind: bookie_core::CatalogObjectKind,
        schema: Option<&str>,
    ) -> Result<Vec<bookie_core::CatalogObject>, DriverError> {
        self.governed_list_objects(kind, schema).await
    }

    async fn list_objects_controlled(
        &self,
        kind: bookie_core::CatalogObjectKind,
        schema: Option<&str>,
        control: &OperationControl,
    ) -> Result<Vec<bookie_core::CatalogObject>, DriverError> {
        self.governed_list_objects_controlled(kind, schema, control).await
    }

    async fn list_objects_excluding(
        &self,
        kind: bookie_core::CatalogObjectKind,
        schema: Option<&str>,
        excluded_schemas: &[String],
    ) -> Result<Vec<bookie_core::CatalogObject>, DriverError> {
        self.governed_list_objects_excluding(kind, schema, excluded_schemas)
            .await
    }

    async fn list_objects_excluding_controlled(
        &self,
        kind: bookie_core::CatalogObjectKind,
        schema: Option<&str>,
        excluded_schemas: &[String],
        control: &OperationControl,
    ) -> Result<Vec<bookie_core::CatalogObject>, DriverError> {
        self.governed_list_objects_excluding_controlled(kind, schema, excluded_schemas, control)
            .await
    }

    async fn view_definition(&self, schema: Option<&str>, name: &str) -> Result<Option<String>, DriverError> {
        self.governed_view_definition(schema, name).await
    }

    async fn view_definition_controlled(
        &self,
        schema: Option<&str>,
        name: &str,
        control: &OperationControl,
    ) -> Result<Option<String>, DriverError> {
        self.governed_view_definition_controlled(schema, name, control).await
    }

    async fn trigger_definition(
        &self,
        schema: Option<&str>,
        table: &str,
        name: &str,
    ) -> Result<Option<String>, DriverError> {
        self.governed_trigger_definition(schema, table, name).await
    }

    async fn trigger_definition_controlled(
        &self,
        schema: Option<&str>,
        table: &str,
        name: &str,
        control: &OperationControl,
    ) -> Result<Option<String>, DriverError> {
        self.governed_trigger_definition_controlled(schema, table, name, control)
            .await
    }

    async fn routine_definition(
        &self,
        routine: &bookie_core::RoutineRef,
    ) -> Result<bookie_core::RoutineLookup, DriverError> {
        self.governed_routine_definition(routine).await
    }

    async fn routine_definition_controlled(
        &self,
        routine: &bookie_core::RoutineRef,
        control: &OperationControl,
    ) -> Result<bookie_core::RoutineLookup, DriverError> {
        self.governed_routine_definition_controlled(routine, control).await
    }

    async fn fetch_columns(&self, schema: Option<&str>, table: &str) -> Result<Vec<ColumnInfo>, DriverError> {
        let operation = self.table_metadata_operation("FETCH COLUMNS", schema, table);
        self.prepare_governed_read(&operation).await?;
        let start = Instant::now();
        let result = self
            .caught_read("FETCH COLUMNS", self.inner.fetch_columns(schema, table))
            .await;
        let rows = result.as_ref().ok().map(|columns| columns.len() as u64);
        self.audit_read_result(&operation, start, &result, rows).await?;
        result
    }

    async fn fetch_columns_controlled(
        &self,
        schema: Option<&str>,
        table: &str,
        control: &OperationControl,
    ) -> Result<Vec<ColumnInfo>, DriverError> {
        check_pre_dispatch(control)?;
        let operation = self.table_metadata_operation("FETCH COLUMNS", schema, table);
        self.prepare_governed_read(&operation).await?;
        let start = Instant::now();
        let result = self
            .caught_read(
                "FETCH COLUMNS",
                self.inner.fetch_columns_controlled(schema, table, control),
            )
            .await;
        let rows = result.as_ref().ok().map(|columns| columns.len() as u64);
        self.audit_read_result(&operation, start, &result, rows).await?;
        result
    }

    async fn fetch_schema_table_metadata_controlled(
        &self,
        tables: &[TableInfo],
        include_foreign_keys: bool,
        control: &OperationControl,
        visit: &mut SchemaTableMetadataVisitor<'_>,
    ) -> Result<(), DriverError> {
        check_pre_dispatch(control)?;
        let targets = tables
            .iter()
            .map(|table| {
                table
                    .schema
                    .as_ref()
                    .map_or_else(|| table.name.clone(), |schema| format!("{schema}.{}", table.name))
            })
            .collect();
        let operation = self.metadata_operation("FETCH SCHEMA METADATA", targets);
        self.prepare_governed_read(&operation).await?;
        let start = Instant::now();
        let mut rows = 0u64;
        let mut failed_table = false;
        let mut interrupted = None;
        let result = {
            let mut governed_visit =
                |index: usize, result: Result<(Vec<ColumnInfo>, Vec<ForeignKeyInfo>), DriverError>| {
                    if let Ok((columns, keys)) = &result {
                        rows = rows.saturating_add(columns.len() as u64 + keys.len() as u64);
                    } else {
                        failed_table = true;
                        if let Err(error) = &result {
                            let status = controlled_error_terminal_status(error);
                            if matches!(
                                status,
                                AuditTerminalStatus::Cancelled
                                    | AuditTerminalStatus::TimedOut
                                    | AuditTerminalStatus::Unknown
                            ) {
                                interrupted.get_or_insert((status, error_category(error)));
                            }
                        }
                    }
                    visit(index, result)
                };
            self.caught_read(
                "FETCH SCHEMA METADATA",
                self.inner.fetch_schema_table_metadata_controlled(
                    tables,
                    include_foreign_keys,
                    control,
                    &mut governed_visit,
                ),
            )
            .await
        };
        if failed_table && result.is_ok() {
            if let Some((terminal_status, error_category)) = interrupted {
                let audit_result = self
                    .record_outcome(
                        &operation,
                        AuditOutcome {
                            terminal_status,
                            transaction_outcome: AuditTransactionOutcome::NotApplicable,
                            rows_affected: None,
                            error_category: Some(error_category),
                            duration_ms: start.elapsed().as_millis() as u64,
                        },
                    )
                    .await;
                self.handle_read_audit_failure(audit_result)?;
            } else {
                let audit_result: Result<(), DriverError> =
                    Err(DriverError::query("one or more schema metadata reads failed"));
                self.audit_read_result(&operation, start, &audit_result, Some(rows))
                    .await?;
            }
        } else {
            self.audit_read_result(&operation, start, &result, Some(rows)).await?;
        }
        result
    }

    async fn fetch_rows(
        &self,
        schema: Option<&str>,
        table: &str,
        offset: u64,
        limit: u64,
    ) -> Result<QueryResult, DriverError> {
        let operation = self.table_metadata_operation("FETCH ROWS", schema, table);
        self.prepare_governed_read(&operation).await?;
        let start = Instant::now();
        let result = self
            .caught_read("FETCH ROWS", self.inner.fetch_rows(schema, table, offset, limit))
            .await
            .map(|rows| self.mask_result(rows));
        let row_count = result.as_ref().ok().map(|rows| rows.rows.len() as u64);
        self.audit_read_result(&operation, start, &result, row_count).await?;
        result
    }

    async fn fetch_rows_controlled(
        &self,
        schema: Option<&str>,
        table: &str,
        offset: u64,
        limit: u64,
        control: &OperationControl,
    ) -> Result<QueryResult, DriverError> {
        check_pre_dispatch(control)?;
        let operation = self.table_metadata_operation("FETCH ROWS", schema, table);
        self.prepare_governed_read(&operation).await?;
        let start = Instant::now();
        let result = self
            .caught_read(
                "FETCH ROWS",
                self.inner.fetch_rows_controlled(schema, table, offset, limit, control),
            )
            .await
            .map(|rows| self.mask_result(rows));
        let row_count = result.as_ref().ok().map(|rows| rows.rows.len() as u64);
        self.audit_read_result(&operation, start, &result, row_count).await?;
        result
    }

    async fn fetch_rows_with_columns(
        &self,
        schema: Option<&str>,
        table: &str,
        offset: u64,
        limit: u64,
        columns: &[ColumnInfo],
    ) -> Result<QueryResult, DriverError> {
        let operation = self.table_metadata_operation("FETCH ROWS", schema, table);
        self.prepare_governed_read(&operation).await?;
        let start = Instant::now();
        let result = self
            .caught_read(
                "FETCH ROWS",
                self.inner
                    .fetch_rows_with_columns(schema, table, offset, limit, columns),
            )
            .await
            .map(|rows| self.mask_result(rows));
        let row_count = result.as_ref().ok().map(|rows| rows.rows.len() as u64);
        self.audit_read_result(&operation, start, &result, row_count).await?;
        result
    }

    async fn fetch_rows_with_columns_controlled(
        &self,
        schema: Option<&str>,
        table: &str,
        offset: u64,
        limit: u64,
        columns: &[ColumnInfo],
        control: &OperationControl,
    ) -> Result<QueryResult, DriverError> {
        check_pre_dispatch(control)?;
        let operation = self.table_metadata_operation("FETCH ROWS", schema, table);
        self.prepare_governed_read(&operation).await?;
        let start = Instant::now();
        let result = self
            .caught_read(
                "FETCH ROWS",
                self.inner
                    .fetch_rows_with_columns_controlled(schema, table, offset, limit, columns, control),
            )
            .await
            .map(|rows| self.mask_result(rows));
        let row_count = result.as_ref().ok().map(|rows| rows.rows.len() as u64);
        self.audit_read_result(&operation, start, &result, row_count).await?;
        result
    }

    async fn query(&self, sql: &str) -> Result<QueryResult, DriverError> {
        let authorization = self.authorize(sql, None).await?;
        if authorization.analysis.facts.writes() {
            return self
                .execute_query_write(sql, None, authorization, |inner| inner.query(sql))
                .await;
        }
        let operation = self.operation(
            sql,
            None,
            &authorization.analysis.facts,
            &authorization.decision,
            authorization.approval_outcome,
            authorization.preview_state,
        );
        self.prepare_governed_read(&operation).await?;
        let start = Instant::now();
        let result = self
            .caught_read("QUERY", self.inner.query(sql))
            .await
            .map(|value| self.mask_result_for_analysis(Some(&authorization.analysis), value));
        let rows = result.as_ref().ok().map(|value| value.rows.len() as u64);
        self.audit_read_result(&operation, start, &result, rows).await?;
        result
    }

    async fn query_controlled(&self, sql: &str, control: &OperationControl) -> Result<QueryResult, DriverError> {
        let authorization = self.authorize(sql, Some(control)).await?;
        let control = &authorization.rearm(control);
        if authorization.analysis.facts.writes() {
            return self
                .execute_query_write(sql, None, authorization, |inner| inner.query_controlled(sql, control))
                .await;
        }
        let operation = self.operation(
            sql,
            None,
            &authorization.analysis.facts,
            &authorization.decision,
            authorization.approval_outcome,
            authorization.preview_state,
        );
        self.prepare_governed_read(&operation).await?;
        let start = Instant::now();
        let result = self
            .caught_read("QUERY", self.inner.query_controlled(sql, control))
            .await
            .map(|value| self.mask_result_for_analysis(Some(&authorization.analysis), value));
        let rows = result.as_ref().ok().map(|value| value.rows.len() as u64);
        self.audit_read_result(&operation, start, &result, rows).await?;
        result
    }

    async fn query_params(&self, sql: &str, params: &[Value]) -> Result<QueryResult, DriverError> {
        let authorization = self.authorize(sql, None).await?;
        if authorization.analysis.facts.writes() {
            return self
                .execute_query_write(sql, None, authorization, |inner| inner.query_params(sql, params))
                .await;
        }
        let operation = self.operation(
            sql,
            None,
            &authorization.analysis.facts,
            &authorization.decision,
            authorization.approval_outcome,
            authorization.preview_state,
        );
        self.prepare_governed_read(&operation).await?;
        let start = Instant::now();
        let result = self
            .caught_read("QUERY PARAMS", self.inner.query_params(sql, params))
            .await
            .map(|value| self.mask_result_for_analysis(Some(&authorization.analysis), value));
        let rows = result.as_ref().ok().map(|value| value.rows.len() as u64);
        self.audit_read_result(&operation, start, &result, rows).await?;
        result
    }

    async fn query_params_controlled(
        &self,
        sql: &str,
        params: &[Value],
        control: &OperationControl,
    ) -> Result<QueryResult, DriverError> {
        let authorization = self.authorize(sql, Some(control)).await?;
        let control = &authorization.rearm(control);
        if authorization.analysis.facts.writes() {
            return self
                .execute_query_write(sql, None, authorization, |inner| {
                    inner.query_params_controlled(sql, params, control)
                })
                .await;
        }
        let operation = self.operation(
            sql,
            None,
            &authorization.analysis.facts,
            &authorization.decision,
            authorization.approval_outcome,
            authorization.preview_state,
        );
        self.prepare_governed_read(&operation).await?;
        let start = Instant::now();
        let result = self
            .caught_read("QUERY PARAMS", self.inner.query_params_controlled(sql, params, control))
            .await
            .map(|value| self.mask_result_for_analysis(Some(&authorization.analysis), value));
        let rows = result.as_ref().ok().map(|value| value.rows.len() as u64);
        self.audit_read_result(&operation, start, &result, rows).await?;
        result
    }

    async fn query_result_sets_controlled(
        &self,
        sql: &str,
        params: &[Value],
        control: &OperationControl,
    ) -> Result<QueryResultBatch, DriverError> {
        let authorization = self.authorize(sql, Some(control)).await?;
        let control = &authorization.rearm(control);
        let operation = self.operation(
            sql,
            None,
            &authorization.analysis.facts,
            &authorization.decision,
            authorization.approval_outcome,
            authorization.preview_state,
        );
        let start = Instant::now();
        if authorization.analysis.facts.writes() {
            self.require_governed_write_available()?;
            self.handle_intent_failure(self.record_intent(&operation).await)?;
            let mut pending_write = self.ctx.audit_state.pending_write();
            let result = self
                .caught_write(
                    "a write statement",
                    self.inner.query_result_sets_controlled(sql, params, control),
                )
                .await
                .map(|batch| self.mask_result_batch_for_analysis(&authorization.analysis, batch));
            let rows = result.as_ref().ok().and_then(|batch| batch.rows_affected);
            self.audit_write_result(&operation, start, &result, rows).await?;
            pending_write.disarm();
            return result;
        }

        self.prepare_governed_read(&operation).await?;
        let result = self
            .caught_read(
                "QUERY RESULT SETS",
                self.inner.query_result_sets_controlled(sql, params, control),
            )
            .await
            .map(|batch| self.mask_result_batch_for_analysis(&authorization.analysis, batch));
        let rows = result.as_ref().ok().map(QueryResultBatch::retained_rows);
        self.audit_read_result(&operation, start, &result, rows).await?;
        result
    }

    async fn query_result_sets_bounded_controlled(
        &self,
        sql: &str,
        params: &[Value],
        max_rows: usize,
        max_bytes: usize,
        control: &OperationControl,
    ) -> Result<QueryResultBatch, DriverError> {
        let authorization = self.authorize(sql, Some(control)).await?;
        let control = &authorization.rearm(control);
        let operation = self.operation(
            sql,
            None,
            &authorization.analysis.facts,
            &authorization.decision,
            authorization.approval_outcome,
            authorization.preview_state,
        );
        let start = Instant::now();
        if authorization.analysis.facts.writes() {
            let result: Result<QueryResultBatch, DriverError> = Err(DriverError::PolicyDenied(
                "bounded query results require a read-only statement".into(),
            ));
            self.audit_read_result(&operation, start, &result, None).await?;
            return result;
        }
        self.prepare_governed_read(&operation).await?;
        let result = self
            .caught_read(
                "BOUNDED QUERY RESULT SETS",
                self.inner
                    .query_result_sets_bounded_controlled(sql, params, max_rows, max_bytes, control),
            )
            .await
            .map(|batch| self.mask_result_batch_for_analysis(&authorization.analysis, batch));
        let rows = result.as_ref().ok().map(QueryResultBatch::retained_rows);
        self.audit_read_result(&operation, start, &result, rows).await?;
        result
    }

    async fn execute(&self, sql: &str) -> Result<ExecResult, DriverError> {
        let authorization = self.authorize(sql, None).await?;
        self.execute_write(sql, None, authorization, |inner| inner.execute(sql))
            .await
    }

    async fn execute_controlled(&self, sql: &str, control: &OperationControl) -> Result<ExecResult, DriverError> {
        let authorization = self.authorize(sql, Some(control)).await?;
        let control = &authorization.rearm(control);
        self.execute_write(sql, None, authorization, |inner| inner.execute_controlled(sql, control))
            .await
    }

    async fn execute_controlled_with_token(
        &self,
        sql: &str,
        control: &OperationControl,
    ) -> Result<(ExecResult, Option<bookie_core::CommitToken>), (DriverError, Option<bookie_core::CommitToken>)> {
        let authorization = self
            .authorize(sql, Some(control))
            .await
            .map_err(|error| (error, None))?;
        let token = std::sync::Arc::new(std::sync::Mutex::new(None));
        let captured = token.clone();
        let result = self
            .execute_write(sql, None, authorization, move |inner| async move {
                match inner.execute_controlled_with_token(sql, control).await {
                    Ok((rows, found)) => {
                        *captured.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = found;
                        Ok(rows)
                    }
                    Err((error, found)) => {
                        *captured.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = found;
                        Err(error)
                    }
                }
            })
            .await;
        let found = token.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
        match result {
            Ok(rows) => Ok((rows, found)),
            Err(error) => Err((error, found)),
        }
    }

    async fn execute_params(&self, sql: &str, params: &[Value]) -> Result<ExecResult, DriverError> {
        let authorization = self.authorize(sql, None).await?;
        self.execute_write(sql, None, authorization, |inner| inner.execute_params(sql, params))
            .await
    }

    async fn execute_params_controlled(
        &self,
        sql: &str,
        params: &[Value],
        control: &OperationControl,
    ) -> Result<ExecResult, DriverError> {
        let authorization = self.authorize(sql, Some(control)).await?;
        let control = &authorization.rearm(control);
        self.execute_write(sql, None, authorization, |inner| {
            inner.execute_params_controlled(sql, params, control)
        })
        .await
    }

    async fn execute_in_transaction(&self, statements: &[(String, Vec<Value>)]) -> Result<Vec<u64>, DriverError> {
        let combined = batch_text(statements);
        let authorization = self.authorize(&combined, None).await?;
        self.require_governed_write_available()?;
        let batch_id = Uuid::new_v4();
        let operation = self.operation(
            &combined,
            Some(batch_id),
            &authorization.analysis.facts,
            &authorization.decision,
            authorization.approval_outcome,
            authorization.preview_state,
        );
        self.handle_intent_failure(self.record_intent(&operation).await)?;
        let mut pending_write = self.ctx.audit_state.pending_write();
        let start = Instant::now();
        let result = self
            .caught_write("EXECUTE IN TRANSACTION", self.inner.execute_in_transaction(statements))
            .await;
        let rows = result.as_ref().ok().map(|values| values.iter().sum());
        self.audit_transaction_result(&operation, start, &result, rows, TransactionAuditMode::AtomicBatch)
            .await?;
        pending_write.disarm();
        result
    }

    async fn execute_in_transaction_controlled(
        &self,
        statements: &[(String, Vec<Value>)],
        control: &OperationControl,
    ) -> Result<Vec<u64>, DriverError> {
        check_pre_dispatch(control)?;
        let combined = batch_text(statements);
        let authorization = self.authorize(&combined, Some(control)).await?;
        let control = &authorization.rearm(control);
        self.require_governed_write_available()?;
        let batch_id = Uuid::new_v4();
        let operation = self.operation(
            &combined,
            Some(batch_id),
            &authorization.analysis.facts,
            &authorization.decision,
            authorization.approval_outcome,
            authorization.preview_state,
        );
        self.handle_intent_failure(self.record_intent(&operation).await)?;
        let mut pending_write = self.ctx.audit_state.pending_write();
        let start = Instant::now();
        let result = self
            .caught_write(
                "EXECUTE IN TRANSACTION",
                self.inner.execute_in_transaction_controlled(statements, control),
            )
            .await;
        let rows = result.as_ref().ok().map(|values| values.iter().sum());
        self.audit_transaction_result(&operation, start, &result, rows, TransactionAuditMode::AtomicBatch)
            .await?;
        pending_write.disarm();
        result
    }

    async fn execute_in_transaction_checked(
        &self,
        statements: &[(String, Vec<Value>)],
        expect_one: &[usize],
    ) -> Result<Vec<u64>, DriverError> {
        if expect_one.is_empty() {
            return self.execute_in_transaction(statements).await;
        }
        let combined = batch_text(statements);
        let analysis = self.analyze_statement(&combined);
        let enforced_rows = self.enforced_batch_rows(&analysis, expect_one);
        let authorization = self
            .authorize_analysis(&combined, analysis, enforced_rows, None)
            .await?;
        self.require_governed_write_available()?;
        let operation = self.operation(
            &combined,
            Some(Uuid::new_v4()),
            &authorization.analysis.facts,
            &authorization.decision,
            authorization.approval_outcome,
            authorization.preview_state,
        );
        self.handle_intent_failure(self.record_intent(&operation).await)?;
        let mut pending_write = self.ctx.audit_state.pending_write();
        let start = Instant::now();
        let result = self
            .caught_write(
                "EXECUTE CHECKED TRANSACTION",
                self.inner.execute_in_transaction_checked(statements, expect_one),
            )
            .await;
        let rows = result.as_ref().ok().map(|values| values.iter().sum());
        self.audit_transaction_result(&operation, start, &result, rows, TransactionAuditMode::AtomicBatch)
            .await?;
        pending_write.disarm();
        result
    }

    async fn execute_in_transaction_checked_controlled(
        &self,
        statements: &[(String, Vec<Value>)],
        expect_one: &[usize],
        control: &OperationControl,
    ) -> Result<Vec<u64>, DriverError> {
        self.execute_in_transaction_checked_with_messages_controlled(statements, expect_one, control)
            .await
            .map(|result| result.rows_affected)
    }

    async fn execute_in_transaction_checked_with_messages_controlled(
        &self,
        statements: &[(String, Vec<Value>)],
        expect_one: &[usize],
        control: &OperationControl,
    ) -> Result<TransactionExecResult, DriverError> {
        check_pre_dispatch(control)?;
        let combined = batch_text(statements);
        let authorization = if expect_one.is_empty() {
            self.authorize(&combined, Some(control)).await?
        } else {
            let analysis = self.analyze_statement(&combined);
            let enforced_rows = self.enforced_batch_rows(&analysis, expect_one);
            self.authorize_analysis(&combined, analysis, enforced_rows, Some(control))
                .await?
        };
        let control = &authorization.rearm(control);
        self.require_governed_write_available()?;
        let operation = self.operation(
            &combined,
            Some(Uuid::new_v4()),
            &authorization.analysis.facts,
            &authorization.decision,
            authorization.approval_outcome,
            authorization.preview_state,
        );
        self.handle_intent_failure(self.record_intent(&operation).await)?;
        let mut pending_write = self.ctx.audit_state.pending_write();
        let start = Instant::now();
        let action = if expect_one.is_empty() {
            "EXECUTE IN TRANSACTION"
        } else {
            "EXECUTE CHECKED TRANSACTION"
        };
        let result = self
            .caught_write(
                action,
                self.inner
                    .execute_in_transaction_checked_with_messages_controlled(statements, expect_one, control),
            )
            .await;
        let rows = result.as_ref().ok().map(|result| result.rows_affected.iter().sum());
        self.audit_transaction_result(&operation, start, &result, rows, TransactionAuditMode::AtomicBatch)
            .await?;
        pending_write.disarm();
        result.map(|mut result| {
            result.messages = self.releasable_messages(result.messages);
            result
        })
    }

    async fn fetch_indexes(&self, schema: Option<&str>, table: &str) -> Result<Vec<IndexInfo>, DriverError> {
        let operation = self.table_metadata_operation("FETCH INDEXES", schema, table);
        self.prepare_governed_read(&operation).await?;
        let start = Instant::now();
        let result = self
            .caught_read("FETCH INDEXES", self.inner.fetch_indexes(schema, table))
            .await;
        let rows = result.as_ref().ok().map(|indexes| indexes.len() as u64);
        self.audit_read_result(&operation, start, &result, rows).await?;
        result
    }

    async fn fetch_indexes_controlled(
        &self,
        schema: Option<&str>,
        table: &str,
        control: &OperationControl,
    ) -> Result<Vec<IndexInfo>, DriverError> {
        check_pre_dispatch(control)?;
        let operation = self.table_metadata_operation("FETCH INDEXES", schema, table);
        self.prepare_governed_read(&operation).await?;
        let start = Instant::now();
        let result = self
            .caught_read(
                "FETCH INDEXES",
                self.inner.fetch_indexes_controlled(schema, table, control),
            )
            .await;
        let rows = result.as_ref().ok().map(|indexes| indexes.len() as u64);
        self.audit_read_result(&operation, start, &result, rows).await?;
        result
    }

    async fn fetch_foreign_keys(&self, schema: Option<&str>, table: &str) -> Result<Vec<ForeignKeyInfo>, DriverError> {
        let operation = self.table_metadata_operation("FETCH FOREIGN KEYS", schema, table);
        self.prepare_governed_read(&operation).await?;
        let start = Instant::now();
        let result = self
            .caught_read("FETCH FOREIGN KEYS", self.inner.fetch_foreign_keys(schema, table))
            .await;
        let rows = result.as_ref().ok().map(|keys| keys.len() as u64);
        self.audit_read_result(&operation, start, &result, rows).await?;
        result
    }

    async fn fetch_inbound_foreign_keys(
        &self,
        schema: Option<&str>,
        table: &str,
    ) -> Result<Vec<InboundForeignKeyInfo>, DriverError> {
        let operation = self.table_metadata_operation("FETCH INBOUND FOREIGN KEYS", schema, table);
        self.prepare_governed_read(&operation).await?;
        let start = Instant::now();
        let result = self
            .caught_read(
                "FETCH INBOUND FOREIGN KEYS",
                self.inner.fetch_inbound_foreign_keys(schema, table),
            )
            .await;
        let rows = result.as_ref().ok().map(|keys| keys.len() as u64);
        self.audit_read_result(&operation, start, &result, rows).await?;
        result
    }

    async fn fetch_view_editability(
        &self,
        schema: Option<&str>,
        table: &str,
    ) -> Result<bookie_core::ViewEditability, DriverError> {
        let operation = self.table_metadata_operation("FETCH VIEW EDITABILITY", schema, table);
        self.prepare_governed_read(&operation).await?;
        let start = Instant::now();
        let result = self
            .caught_read(
                "FETCH VIEW EDITABILITY",
                self.inner.fetch_view_editability(schema, table),
            )
            .await;
        self.audit_read_result(&operation, start, &result, None).await?;
        result
    }

    async fn fetch_view_editability_controlled(
        &self,
        schema: Option<&str>,
        table: &str,
        control: &OperationControl,
    ) -> Result<bookie_core::ViewEditability, DriverError> {
        check_pre_dispatch(control)?;
        let operation = self.table_metadata_operation("FETCH VIEW EDITABILITY", schema, table);
        self.prepare_governed_read(&operation).await?;
        let start = Instant::now();
        let result = self
            .caught_read(
                "FETCH VIEW EDITABILITY",
                self.inner.fetch_view_editability_controlled(schema, table, control),
            )
            .await;
        self.audit_read_result(&operation, start, &result, None).await?;
        result
    }

    async fn fetch_table_write_capabilities(
        &self,
        schema: Option<&str>,
        table: &str,
    ) -> Result<bookie_core::ObjectWriteCapabilities, DriverError> {
        let operation = self.table_metadata_operation("FETCH TABLE WRITE CAPABILITIES", schema, table);
        self.prepare_governed_read(&operation).await?;
        let start = Instant::now();
        let result = self
            .caught_read(
                "FETCH TABLE WRITE CAPABILITIES",
                self.inner.fetch_table_write_capabilities(schema, table),
            )
            .await;
        self.audit_read_result(&operation, start, &result, None).await?;
        result
    }

    async fn fetch_table_write_capabilities_controlled(
        &self,
        schema: Option<&str>,
        table: &str,
        control: &OperationControl,
    ) -> Result<bookie_core::ObjectWriteCapabilities, DriverError> {
        check_pre_dispatch(control)?;
        let operation = self.table_metadata_operation("FETCH TABLE WRITE CAPABILITIES", schema, table);
        self.prepare_governed_read(&operation).await?;
        let start = Instant::now();
        let result = self
            .caught_read(
                "FETCH TABLE WRITE CAPABILITIES",
                self.inner
                    .fetch_table_write_capabilities_controlled(schema, table, control),
            )
            .await;
        self.audit_read_result(&operation, start, &result, None).await?;
        result
    }

    async fn fetch_enum_labels(&self, schema: &str, name: &str) -> Result<Vec<String>, DriverError> {
        let operation = self.metadata_operation("FETCH ENUM LABELS", vec![format!("{schema}.{name}")]);
        self.prepare_governed_read(&operation).await?;
        let start = Instant::now();
        let result = self
            .caught_read("FETCH ENUM LABELS", self.inner.fetch_enum_labels(schema, name))
            .await;
        let rows = result.as_ref().ok().map(|labels| labels.len() as u64);
        self.audit_read_result(&operation, start, &result, rows).await?;
        result
    }

    async fn fetch_enum_labels_controlled(
        &self,
        schema: &str,
        name: &str,
        control: &OperationControl,
    ) -> Result<Vec<String>, DriverError> {
        check_pre_dispatch(control)?;
        let operation = self.metadata_operation("FETCH ENUM LABELS", vec![format!("{schema}.{name}")]);
        self.prepare_governed_read(&operation).await?;
        let start = Instant::now();
        let result = self
            .caught_read(
                "FETCH ENUM LABELS",
                self.inner.fetch_enum_labels_controlled(schema, name, control),
            )
            .await;
        let rows = result.as_ref().ok().map(|labels| labels.len() as u64);
        self.audit_read_result(&operation, start, &result, rows).await?;
        result
    }

    async fn fetch_foreign_keys_controlled(
        &self,
        schema: Option<&str>,
        table: &str,
        control: &OperationControl,
    ) -> Result<Vec<ForeignKeyInfo>, DriverError> {
        check_pre_dispatch(control)?;
        let operation = self.table_metadata_operation("FETCH FOREIGN KEYS", schema, table);
        self.prepare_governed_read(&operation).await?;
        let start = Instant::now();
        let result = self
            .caught_read(
                "FETCH FOREIGN KEYS",
                self.inner.fetch_foreign_keys_controlled(schema, table, control),
            )
            .await;
        let rows = result.as_ref().ok().map(|keys| keys.len() as u64);
        self.audit_read_result(&operation, start, &result, rows).await?;
        result
    }

    async fn fetch_inbound_foreign_keys_controlled(
        &self,
        schema: Option<&str>,
        table: &str,
        control: &OperationControl,
    ) -> Result<Vec<InboundForeignKeyInfo>, DriverError> {
        check_pre_dispatch(control)?;
        let operation = self.table_metadata_operation("FETCH INBOUND FOREIGN KEYS", schema, table);
        self.prepare_governed_read(&operation).await?;
        let start = Instant::now();
        let result = self
            .caught_read(
                "FETCH INBOUND FOREIGN KEYS",
                self.inner.fetch_inbound_foreign_keys_controlled(schema, table, control),
            )
            .await;
        let rows = result.as_ref().ok().map(|keys| keys.len() as u64);
        self.audit_read_result(&operation, start, &result, rows).await?;
        result
    }

    async fn open_session(&self) -> Result<Box<dyn bookie_core::Session>, DriverError> {
        let inner = self.caught_read("OPEN SESSION", self.inner.open_session()).await?;
        Ok(self.wrap_session(inner))
    }

    async fn open_pooled_session_controlled(
        &self,
        control: &OperationControl,
    ) -> Result<Box<dyn bookie_core::Session>, DriverError> {
        check_pre_dispatch(control)?;
        let inner = self
            .caught_read(
                "OPEN POOLED SESSION",
                self.inner.open_pooled_session_controlled(control),
            )
            .await?;
        Ok(self.wrap_session(inner))
    }

    async fn begin(&self) -> Result<Box<dyn Transaction>, DriverError> {
        let inner = self.caught_write("BEGIN", self.inner.begin()).await;
        self.wrap_begin(inner)
    }

    async fn begin_controlled(&self, control: &OperationControl) -> Result<Box<dyn Transaction>, DriverError> {
        let inner = self.caught_write("BEGIN", self.inner.begin_controlled(control)).await;
        self.wrap_begin(inner)
    }

    async fn server_version(&self) -> Result<Option<String>, DriverError> {
        let operation = self.metadata_operation("SERVER VERSION", Vec::new());
        self.prepare_governed_read(&operation).await?;
        let start = Instant::now();
        let result = self.caught_read("SERVER VERSION", self.inner.server_version()).await;
        self.audit_read_result(&operation, start, &result, None).await?;
        result
    }

    async fn server_version_controlled(&self, control: &OperationControl) -> Result<Option<String>, DriverError> {
        check_pre_dispatch(control)?;
        let operation = self.metadata_operation("SERVER VERSION", Vec::new());
        self.prepare_governed_read(&operation).await?;
        let start = Instant::now();
        let result = self
            .caught_read("SERVER VERSION", self.inner.server_version_controlled(control))
            .await;
        self.audit_read_result(&operation, start, &result, None).await?;
        result
    }

    async fn resolve_commit(
        &self,
        token: &bookie_core::CommitToken,
    ) -> Result<bookie_core::CommitResolution, DriverError> {
        self.caught_read("RESOLVE COMMIT", self.inner.resolve_commit(token))
            .await
    }

    async fn ping(&self) -> Result<(), DriverError> {
        self.caught_read("PING", self.inner.ping()).await
    }

    async fn lexical_settings_controlled(
        &self,
        control: &OperationControl,
    ) -> Result<Option<bookie_core::sql_syntax::script::LexicalSettings>, DriverError> {
        self.caught_read("LEXICAL SETTINGS", self.inner.lexical_settings_controlled(control))
            .await
    }

    async fn close(self: Box<Self>) -> Result<(), DriverError> {
        Ok(())
    }
}

impl PolicyGuard {
    fn wrap_begin(
        &self,
        inner: Result<Box<dyn Transaction>, DriverError>,
    ) -> Result<Box<dyn Transaction>, DriverError> {
        if matches!(inner, Err(DriverError::OperationOutcomeUnknown { .. })) {
            self.ctx.audit_state.disable_governed_writes();
        }
        Ok(Box::new(PolicyTransaction {
            guard: self.clone(),
            inner: inner?,
            batch_id: Uuid::new_v4(),
        }))
    }

    async fn execute_write<'a, F, Fut>(
        &'a self,
        sql: &'a str,
        batch_id: Option<Uuid>,
        authorization: Authorization,
        execute: F,
    ) -> Result<ExecResult, DriverError>
    where
        F: FnOnce(&'a Arc<dyn Connection>) -> Fut,
        Fut: std::future::Future<Output = Result<ExecResult, DriverError>>,
    {
        self.require_governed_write_available()?;
        let mut operation = self.operation(
            sql,
            batch_id,
            &authorization.analysis.facts,
            &authorization.decision,
            authorization.approval_outcome,
            authorization.preview_state,
        );
        operation.correlation_id = authorization.correlation;
        self.handle_intent_failure(self.record_intent(&operation).await)?;
        let mut pending_write = self.ctx.audit_state.pending_write();
        let start = Instant::now();
        let result = self.caught_write("a write statement", execute(&self.inner)).await;
        let rows = result.as_ref().ok().map(|value| value.rows_affected);
        self.audit_write_result(&operation, start, &result, rows).await?;
        pending_write.disarm();
        result
    }

    async fn execute_query_write<'a, F, Fut>(
        &'a self,
        sql: &'a str,
        batch_id: Option<Uuid>,
        authorization: Authorization,
        execute: F,
    ) -> Result<QueryResult, DriverError>
    where
        F: FnOnce(&'a Arc<dyn Connection>) -> Fut,
        Fut: std::future::Future<Output = Result<QueryResult, DriverError>>,
    {
        self.require_governed_write_available()?;
        let mut operation = self.operation(
            sql,
            batch_id,
            &authorization.analysis.facts,
            &authorization.decision,
            authorization.approval_outcome,
            authorization.preview_state,
        );
        operation.correlation_id = authorization.correlation;
        self.handle_intent_failure(self.record_intent(&operation).await)?;
        let mut pending_write = self.ctx.audit_state.pending_write();
        let start = Instant::now();
        let result = self
            .caught_write("a write statement", execute(&self.inner))
            .await
            .map(|value| self.mask_result_for_analysis(Some(&authorization.analysis), value));
        self.audit_write_result(&operation, start, &result, None).await?;
        pending_write.disarm();
        result
    }
}

async fn run_transaction_query<F>(
    guard: &PolicyGuard,
    batch_id: Uuid,
    sql: &str,
    authorization: Authorization,
    operation_name: &'static str,
    execution: F,
) -> Result<QueryResult, DriverError>
where
    F: std::future::Future<Output = Result<QueryResult, DriverError>> + Send,
{
    let operation = guard.operation(
        sql,
        Some(batch_id),
        &authorization.analysis.facts,
        &authorization.decision,
        authorization.approval_outcome,
        authorization.preview_state,
    );
    if authorization.analysis.facts.writes() {
        guard.require_governed_write_available()?;
        guard.handle_intent_failure(guard.record_intent(&operation).await)?;
        let mut pending_write = guard.ctx.audit_state.pending_write();
        let start = Instant::now();
        let result = guard
            .caught_write(operation_name, execution)
            .await
            .map(|value| guard.mask_result_for_analysis(Some(&authorization.analysis), value));
        guard
            .audit_transaction_result(&operation, start, &result, None, TransactionAuditMode::Interactive)
            .await?;
        pending_write.disarm();
        return result;
    }
    guard.prepare_governed_read(&operation).await?;
    let start = Instant::now();
    let result = guard
        .caught_read(operation_name, execution)
        .await
        .map(|value| guard.mask_result_for_analysis(Some(&authorization.analysis), value));
    let rows = result.as_ref().ok().map(|value| value.rows.len() as u64);
    guard
        .audit_transaction_result(&operation, start, &result, rows, TransactionAuditMode::Interactive)
        .await?;
    result
}

#[async_trait]
impl Transaction for PolicyTransaction {
    async fn query(&mut self, sql: &str) -> Result<QueryResult, DriverError> {
        let authorization = self.guard.authorize_in_transaction(sql, None, &mut *self.inner).await?;
        run_transaction_query(
            &self.guard,
            self.batch_id,
            sql,
            authorization,
            "QUERY",
            self.inner.query(sql),
        )
        .await
    }

    async fn query_controlled(&mut self, sql: &str, control: &OperationControl) -> Result<QueryResult, DriverError> {
        let authorization = self
            .guard
            .authorize_in_transaction(sql, Some(control), &mut *self.inner)
            .await?;
        let control = &authorization.rearm(control);
        run_transaction_query(
            &self.guard,
            self.batch_id,
            sql,
            authorization,
            "QUERY",
            self.inner.query_controlled(sql, control),
        )
        .await
    }

    async fn query_params(&mut self, sql: &str, params: &[Value]) -> Result<QueryResult, DriverError> {
        let authorization = self.guard.authorize_in_transaction(sql, None, &mut *self.inner).await?;
        run_transaction_query(
            &self.guard,
            self.batch_id,
            sql,
            authorization,
            "QUERY PARAMS",
            self.inner.query_params(sql, params),
        )
        .await
    }

    async fn query_params_controlled(
        &mut self,
        sql: &str,
        params: &[Value],
        control: &OperationControl,
    ) -> Result<QueryResult, DriverError> {
        let authorization = self
            .guard
            .authorize_in_transaction(sql, Some(control), &mut *self.inner)
            .await?;
        let control = &authorization.rearm(control);
        run_transaction_query(
            &self.guard,
            self.batch_id,
            sql,
            authorization,
            "QUERY PARAMS",
            self.inner.query_params_controlled(sql, params, control),
        )
        .await
    }

    async fn execute(&mut self, sql: &str) -> Result<ExecResult, DriverError> {
        let authorization = self.guard.authorize_in_transaction(sql, None, &mut *self.inner).await?;
        self.guard.require_governed_write_available()?;
        let operation = self.guard.operation(
            sql,
            Some(self.batch_id),
            &authorization.analysis.facts,
            &authorization.decision,
            authorization.approval_outcome,
            authorization.preview_state,
        );
        self.guard
            .handle_intent_failure(self.guard.record_intent(&operation).await)?;
        let mut pending_write = self.guard.ctx.audit_state.pending_write();
        let start = Instant::now();
        let result = self.guard.caught_write("EXECUTE", self.inner.execute(sql)).await;
        let rows = result.as_ref().ok().map(|value| value.rows_affected);
        self.guard
            .audit_transaction_result(&operation, start, &result, rows, TransactionAuditMode::Interactive)
            .await?;
        pending_write.disarm();
        result
    }

    async fn execute_controlled(&mut self, sql: &str, control: &OperationControl) -> Result<ExecResult, DriverError> {
        let authorization = self
            .guard
            .authorize_in_transaction(sql, Some(control), &mut *self.inner)
            .await?;
        let control = &authorization.rearm(control);
        self.guard.require_governed_write_available()?;
        let mut operation = self.guard.operation(
            sql,
            Some(self.batch_id),
            &authorization.analysis.facts,
            &authorization.decision,
            authorization.approval_outcome,
            authorization.preview_state,
        );
        operation.correlation_id = authorization.correlation;
        self.guard
            .handle_intent_failure(self.guard.record_intent(&operation).await)?;
        let mut pending_write = self.guard.ctx.audit_state.pending_write();
        let start = Instant::now();
        let result = self
            .guard
            .caught_write("EXECUTE", self.inner.execute_controlled(sql, control))
            .await;
        let rows = result.as_ref().ok().map(|value| value.rows_affected);
        self.guard
            .audit_transaction_result(&operation, start, &result, rows, TransactionAuditMode::Interactive)
            .await?;
        pending_write.disarm();
        result
    }

    async fn execute_params(&mut self, sql: &str, params: &[Value]) -> Result<ExecResult, DriverError> {
        let authorization = self.guard.authorize_in_transaction(sql, None, &mut *self.inner).await?;
        self.guard.require_governed_write_available()?;
        let operation = self.guard.operation(
            sql,
            Some(self.batch_id),
            &authorization.analysis.facts,
            &authorization.decision,
            authorization.approval_outcome,
            authorization.preview_state,
        );
        self.guard
            .handle_intent_failure(self.guard.record_intent(&operation).await)?;
        let mut pending_write = self.guard.ctx.audit_state.pending_write();
        let start = Instant::now();
        let result = self
            .guard
            .caught_write("EXECUTE PARAMS", self.inner.execute_params(sql, params))
            .await;
        let rows = result.as_ref().ok().map(|value| value.rows_affected);
        self.guard
            .audit_transaction_result(&operation, start, &result, rows, TransactionAuditMode::Interactive)
            .await?;
        pending_write.disarm();
        result
    }

    async fn execute_params_controlled(
        &mut self,
        sql: &str,
        params: &[Value],
        control: &OperationControl,
    ) -> Result<ExecResult, DriverError> {
        let authorization = self
            .guard
            .authorize_in_transaction(sql, Some(control), &mut *self.inner)
            .await?;
        let control = &authorization.rearm(control);
        self.guard.require_governed_write_available()?;
        let operation = self.guard.operation(
            sql,
            Some(self.batch_id),
            &authorization.analysis.facts,
            &authorization.decision,
            authorization.approval_outcome,
            authorization.preview_state,
        );
        self.guard
            .handle_intent_failure(self.guard.record_intent(&operation).await)?;
        let mut pending_write = self.guard.ctx.audit_state.pending_write();
        let start = Instant::now();
        let result = self
            .guard
            .caught_write(
                "EXECUTE PARAMS",
                self.inner.execute_params_controlled(sql, params, control),
            )
            .await;
        let rows = result.as_ref().ok().map(|value| value.rows_affected);
        self.guard
            .audit_transaction_result(&operation, start, &result, rows, TransactionAuditMode::Interactive)
            .await?;
        pending_write.disarm();
        result
    }

    async fn commit(self: Box<Self>) -> Result<(), DriverError> {
        self.guard.require_governed_write_available()?;
        let operation = PolicyGuard::commit_operation(self.batch_id);
        self.guard.record_intent(&operation).await.map_err(|error| {
            DriverError::PolicyDenied(format!(
                "commit denied because audit intent could not be persisted: {error}"
            ))
        })?;
        let mut pending_write = self.guard.ctx.audit_state.pending_write();
        let start = Instant::now();
        let result = self.guard.caught_write("COMMIT", self.inner.commit()).await;
        let (status, transaction_outcome, category) = match &result {
            Ok(()) => (AuditTerminalStatus::Succeeded, AuditTransactionOutcome::Committed, None),
            Err(error) if is_ambiguous_post_dispatch(error) => {
                self.guard.ctx.audit_state.disable_governed_writes();
                (
                    AuditTerminalStatus::Unknown,
                    AuditTransactionOutcome::Unknown,
                    Some(error_category(error)),
                )
            }
            Err(error) => (
                AuditTerminalStatus::Failed,
                AuditTransactionOutcome::Failed,
                Some(error_category(error)),
            ),
        };
        let audit_result = self
            .guard
            .record_outcome(
                &operation,
                AuditOutcome {
                    terminal_status: status,
                    transaction_outcome,
                    rows_affected: None,
                    error_category: category,
                    duration_ms: start.elapsed().as_millis() as u64,
                },
            )
            .await;
        self.guard.handle_write_outcome_failure(audit_result)?;
        pending_write.disarm();
        result
    }

    async fn rollback(self: Box<Self>) -> Result<(), DriverError> {
        let operation = AuditOperation {
            operation_id: Uuid::new_v4(),
            batch_id: Some(self.batch_id),
            sql: "ROLLBACK",
            class: AuditOperationClass::TransactionRollback,
            targets: Vec::new(),
            decision_rule: "transaction_rollback".into(),
            approval_outcome: AuditApprovalOutcome::NotRequired,
            preview_state: AuditPreviewState::NotRequested,
            correlation_id: None,
        };
        self.guard.record_intent(&operation).await.map_err(|error| {
            DriverError::PolicyDenied(format!(
                "rollback denied because audit intent could not be persisted: {error}"
            ))
        })?;
        let mut pending_write = self.guard.ctx.audit_state.pending_write();
        let start = Instant::now();
        let result = self.guard.caught_write("ROLLBACK", self.inner.rollback()).await;
        let (status, transaction_outcome, category) = match &result {
            Ok(()) => (
                AuditTerminalStatus::Succeeded,
                AuditTransactionOutcome::RolledBack,
                None,
            ),
            Err(error) if is_ambiguous_post_dispatch(error) => {
                self.guard.ctx.audit_state.disable_governed_writes();
                (
                    AuditTerminalStatus::Unknown,
                    AuditTransactionOutcome::Unknown,
                    Some(error_category(error)),
                )
            }
            Err(error) => (
                AuditTerminalStatus::Failed,
                AuditTransactionOutcome::Failed,
                Some(error_category(error)),
            ),
        };
        let audit_result = self
            .guard
            .record_outcome(
                &operation,
                AuditOutcome {
                    terminal_status: status,
                    transaction_outcome,
                    rows_affected: None,
                    error_category: category,
                    duration_ms: start.elapsed().as_millis() as u64,
                },
            )
            .await;
        self.guard.handle_write_outcome_failure(audit_result)?;
        pending_write.disarm();
        result
    }

    async fn rollback_controlled(self: Box<Self>, control: &OperationControl) -> Result<(), DriverError> {
        let operation = AuditOperation {
            operation_id: Uuid::new_v4(),
            batch_id: Some(self.batch_id),
            sql: "ROLLBACK",
            class: AuditOperationClass::TransactionRollback,
            targets: Vec::new(),
            decision_rule: "transaction_rollback".into(),
            approval_outcome: AuditApprovalOutcome::NotRequired,
            preview_state: AuditPreviewState::NotRequested,
            correlation_id: control.correlation(),
        };
        self.guard.record_intent(&operation).await.map_err(|error| {
            DriverError::PolicyDenied(format!(
                "rollback denied because audit intent could not be persisted: {error}"
            ))
        })?;
        let mut pending_write = self.guard.ctx.audit_state.pending_write();
        let start = Instant::now();
        let result = self
            .guard
            .caught_write("ROLLBACK", self.inner.rollback_controlled(control))
            .await;
        let (status, transaction_outcome, category) = match &result {
            Ok(()) => (
                AuditTerminalStatus::Succeeded,
                AuditTransactionOutcome::RolledBack,
                None,
            ),
            Err(error) => {
                self.guard.ctx.audit_state.disable_governed_writes();
                (
                    AuditTerminalStatus::Unknown,
                    AuditTransactionOutcome::Unknown,
                    Some(error_category(error)),
                )
            }
        };
        let audit_result = self
            .guard
            .record_outcome(
                &operation,
                AuditOutcome {
                    terminal_status: status,
                    transaction_outcome,
                    rows_affected: None,
                    error_category: category,
                    duration_ms: start.elapsed().as_millis() as u64,
                },
            )
            .await;
        self.guard.handle_write_outcome_failure(audit_result)?;
        pending_write.disarm();
        result
    }
}

fn batch_text(statements: &[(String, Vec<Value>)]) -> String {
    statements
        .iter()
        .map(|(sql, _)| sql.trim().trim_end_matches(';'))
        .collect::<Vec<_>>()
        .join("\n;\n")
}
