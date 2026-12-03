use super::*;
use bookie_core::import::DocumentField;

const DOCUMENT_OPERATION: &str = "MongoDB text document import";

fn document_facts(collection: &str) -> StatementFacts {
    StatementFacts {
        class: StatementClass::Insert,
        effects: Effects::WRITES_ROWS,
        tables: vec![collection.to_owned()],
        has_where: false,
        contains_unscoped_dml: false,
        is_multi_statement: false,
        parse_error: None,
    }
}

fn preview(documents: &[Vec<DocumentField<'_>>], patterns: &SensitivePatterns) -> String {
    let mut result = format!(
        "{} documents. Existing documents with the same _id are not replaced. Earlier documents may remain if a later insert fails. MongoDB generates an _id when one is absent.\n",
        documents.len()
    );
    for row in documents.iter().take(2) {
        result.push('{');
        for (index, field) in row.iter().take(20).enumerate() {
            if index > 0 {
                result.push_str(", ");
            }
            let mut name_chars = field.name.chars();
            let mut name: String = name_chars.by_ref().take(80).collect();
            if name_chars.next().is_some() {
                name.push('…');
            }
            result.push_str(&serde_json::to_string(&name).unwrap_or_default());
            result.push_str(": ");
            if patterns.matches(field.name) && field.value.is_some() {
                result.push_str("[redacted]");
            } else if let Some(value) = field.value {
                let mut characters = value.chars();
                let shown: String = characters.by_ref().take(80).collect();
                result.push_str(&serde_json::to_string(&shown).unwrap_or_default());
                if characters.next().is_some() {
                    result.push_str("…");
                }
            } else {
                result.push_str("null");
            }
        }
        if row.len() > 20 {
            result.push_str(", …");
        }
        result.push_str("}\n");
    }
    if documents.len() > 2 {
        result.push_str("Additional documents are not shown.\n");
    }
    result
}

impl PolicyGuard {
    pub(super) async fn insert_documents(
        &self,
        collection: &str,
        documents: &[Vec<DocumentField<'_>>],
        control: &OperationControl,
    ) -> Result<u64, DriverError> {
        self.insert_documents_for_target("", collection, documents, control)
            .await
    }

    pub async fn insert_documents_for_target(
        &self,
        database: &str,
        collection: &str,
        documents: &[Vec<DocumentField<'_>>],
        control: &OperationControl,
    ) -> Result<u64, DriverError> {
        bookie_core::import::validate_document_batch(collection, documents)
            .map_err(|error| DriverError::Unsupported(error.to_string()))?;
        if self.ctx.driver_id != "mongodb" {
            return Err(DriverError::Unsupported("typed document import for this driver".into()));
        }
        self.require_governed_write_available()?;
        check_pre_dispatch(control)?;
        let target = if database.is_empty() {
            collection.to_owned()
        } else {
            format!("{database}.{collection}")
        };
        let facts = document_facts(&target);
        let env_policy = self
            .ctx
            .policy
            .for_connection(&self.ctx.connection_id.to_string(), self.ctx.environment);
        let decision = evaluate_with_effects(
            &self.ctx.principal,
            self.ctx.environment,
            &facts,
            self.ctx.read_only,
            &env_policy,
            Some(documents.len() as u64),
        );
        let outcome = self
            .document_approval(&target, documents, control, &facts, &decision)
            .await?;
        let operation = AuditOperation {
            operation_id: Uuid::new_v4(),
            batch_id: None,
            sql: DOCUMENT_OPERATION,
            class: AuditOperationClass::Mutation,
            targets: vec![target.clone()],
            decision_rule: decision.rule_name().to_owned(),
            approval_outcome: outcome,
            preview_state: AuditPreviewState::NotRequested,
            correlation_id: control.correlation(),
        };
        self.require_governed_write_available()?;
        check_pre_dispatch(control)?;
        self.handle_non_execution_audit_failure(self.record_intent(&operation).await)?;
        let mut pending = self.ctx.audit_state.pending_write();
        let started = Instant::now();
        let result = self
            .caught_write(
                DOCUMENT_OPERATION,
                self.inner
                    .insert_text_documents_controlled(collection, documents, control),
            )
            .await
            .and_then(|count| {
                if count == documents.len() as u64 {
                    Ok(count)
                } else {
                    Err(DriverError::OperationOutcomeUnknown {
                        source: Box::new(DriverError::Internal(
                            "document insert returned an incomplete count".into(),
                        )),
                    })
                }
            });
        let rows_affected = match &result {
            Ok(count) => Some(*count),
            Err(DriverError::PartiallyApplied { statement_index, .. }) if *statement_index <= documents.len() => {
                Some(*statement_index as u64)
            }
            _ => None,
        };
        self.audit_write_result(&operation, started, &result, rows_affected)
            .await?;
        pending.disarm();
        result
    }

    async fn document_approval(
        &self,
        target: &str,
        documents: &[Vec<DocumentField<'_>>],
        control: &OperationControl,
        facts: &StatementFacts,
        decision: &Decision,
    ) -> Result<AuditApprovalOutcome, DriverError> {
        let (rule, result) = match decision {
            Decision::Allow { .. } => return Ok(AuditApprovalOutcome::NotRequired),
            Decision::Deny { rule, message } => (rule, Err(DriverError::PolicyDenied(message.clone()))),
            Decision::RequireApproval { rule, reason, .. } => {
                let patterns = SensitivePatterns::new(&self.ctx.policy.effective_mask_patterns());
                let approval_cancel = control.cancellation_token().child_token();
                let request = ApprovalRequest {
                    principal: self.ctx.principal.clone(),
                    environment: self.ctx.environment,
                    connection_id: self.ctx.connection_id,
                    connection_name: self.ctx.connection_name.clone(),
                    sql: DOCUMENT_OPERATION.into(),
                    facts: facts.clone(),
                    rule: rule.clone(),
                    reason: format!("{reason}; collection {target}"),
                    preview: Some(preview(documents, &patterns)),
                    estimated_rows: Some(documents.len() as u64),
                    cancellation: Some(approval_cancel.clone()),
                    row_count: None,
                    allow_remember: false,
                };
                let response = tokio::select! {
                    biased;
                    _ = control.cancellation_token().cancelled() => Err(DriverError::Cancelled),
                    _ = tokio::time::sleep(APPROVAL_WAIT_LIMIT) => Err(DriverError::TimedOut),
                    outcome = self.ctx.approval.request(request) => match outcome {
                        ApprovalOutcome::Deny => Err(DriverError::PolicyDenied("document import was not approved".into())),
                        ApprovalOutcome::AllowOnce => Ok(AuditApprovalOutcome::Approved),
                        _ => Err(DriverError::PolicyDenied("document import requires one-time approval".into())),
                    },
                };
                approval_cancel.cancel();
                (rule, response)
            }
        };
        if let Err(error) = &result {
            let operation = AuditOperation {
                operation_id: Uuid::new_v4(),
                batch_id: None,
                sql: DOCUMENT_OPERATION,
                class: AuditOperationClass::Mutation,
                targets: vec![target.to_owned()],
                decision_rule: rule.clone(),
                approval_outcome: match error {
                    DriverError::Cancelled => AuditApprovalOutcome::Cancelled,
                    DriverError::TimedOut => AuditApprovalOutcome::TimedOut,
                    _ => AuditApprovalOutcome::Denied,
                },
                preview_state: AuditPreviewState::NotRequested,
                correlation_id: control.correlation(),
            };
            let status = match error {
                DriverError::Cancelled => AuditTerminalStatus::Cancelled,
                DriverError::TimedOut => AuditTerminalStatus::TimedOut,
                _ => AuditTerminalStatus::Denied,
            };
            self.handle_non_execution_audit_failure(
                self.record_outcome(
                    &operation,
                    AuditOutcome {
                        terminal_status: status,
                        transaction_outcome: AuditTransactionOutcome::NotApplicable,
                        rows_affected: None,
                        error_category: Some(error_category(error)),
                        duration_ms: 0,
                    },
                )
                .await,
            )?;
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_marks_truncated_field_names() {
        let name = format!("{}suffix", "x".repeat(80));
        let fields = vec![vec![DocumentField {
            name: &name,
            value: Some("value"),
        }]];
        let shown = preview(&fields, &SensitivePatterns::new(&[]));
        assert!(shown.contains(&format!("{}…", "x".repeat(80))));
        assert!(!shown.contains("suffix"));
    }

    #[test]
    fn preview_masks_sensitive_values_and_escapes_control_characters() {
        let fields = vec![vec![
            DocumentField {
                name: "password",
                value: Some("secret-value"),
            },
            DocumentField {
                name: "line",
                value: Some("first\nsecond"),
            },
        ]];
        let patterns = SensitivePatterns::new(&["*password*".into()]);
        let shown = preview(&fields, &patterns);
        assert!(!shown.contains("secret-value"));
        assert!(shown.contains("[redacted]"));
        assert!(shown.contains("first\\nsecond"));
    }
}
