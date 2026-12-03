use super::*;
use bookie_core::import::{KeyValueItem, validate_key_value_batch};

const OPERATION: &str = "Redis non-overwriting key import";

fn key_preview(items: &[KeyValueItem<'_>], patterns: &SensitivePatterns) -> String {
    let mut output =
        String::from("Earlier keys may remain after a failure. Values for sensitive or binary keys are redacted.\n");
    for item in items.iter().take(2) {
        let key = hex::encode(&item.key[..item.key.len().min(64)]);
        let more = if item.key.len() > 64 { "…" } else { "" };
        let sensitive = std::str::from_utf8(item.key).map_or(true, |name| patterns.matches(name));
        let value = if sensitive {
            format!("[redacted, {} bytes]", item.value.len())
        } else {
            format!(
                "{}{} ({} bytes)",
                hex::encode(&item.value[..item.value.len().min(64)]),
                if item.value.len() > 64 { "…" } else { "" },
                item.value.len()
            )
        };
        output.push_str(&format!("key hex: {key}{more}; value hex: {value}\n"));
    }
    if items.len() > 2 {
        output.push_str("Additional keys and values are not shown.\n");
    }
    output
}

impl PolicyGuard {
    pub(super) async fn insert_keys(
        &self,
        database: &str,
        items: &[KeyValueItem<'_>],
        control: &OperationControl,
    ) -> Result<u64, DriverError> {
        validate_key_value_batch(database, items).map_err(|error| DriverError::Unsupported(error.to_string()))?;
        if self.ctx.driver_id != "redis" {
            return Err(DriverError::Unsupported("typed key import for this driver".into()));
        }
        self.require_governed_write_available()?;
        check_pre_dispatch(control)?;
        let facts = StatementFacts {
            class: StatementClass::Insert,
            effects: Effects::WRITES_ROWS,
            tables: vec![database.into()],
            has_where: false,
            contains_unscoped_dml: false,
            is_multi_statement: false,
            parse_error: None,
        };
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
            Some(items.len() as u64),
        );
        if let Decision::Deny { message, .. } = &decision {
            let error = DriverError::PolicyDenied(message.clone());
            self.audit_key_refusal(database, decision.rule_name(), control, &error)
                .await?;
            return Err(error);
        }
        let token = control.cancellation_token().child_token();
        let patterns = SensitivePatterns::new(&self.ctx.policy.effective_mask_patterns());
        let request = ApprovalRequest {
            principal: self.ctx.principal.clone(),
            environment: self.ctx.environment,
            connection_id: self.ctx.connection_id,
            connection_name: self.ctx.connection_name.clone(),
            sql: OPERATION.into(),
            facts,
            rule: decision.rule_name().into(),
            reason: format!(
                "Insert {} keys into {database}; existing keys are never replaced",
                items.len()
            ),
            preview: Some(key_preview(items, &patterns)),
            estimated_rows: Some(items.len() as u64),
            cancellation: Some(token.clone()),
            row_count: None,
            allow_remember: false,
        };
        let approved = tokio::select! { biased; _ = control.cancellation_token().cancelled() => Err(DriverError::Cancelled), _ = tokio::time::sleep(APPROVAL_WAIT_LIMIT) => Err(DriverError::TimedOut), answer = self.ctx.approval.request(request) => if answer == ApprovalOutcome::AllowOnce { Ok(()) } else { Err(DriverError::PolicyDenied("key import requires one-time approval".into())) } };
        token.cancel();
        if let Err(error) = approved {
            self.audit_key_refusal(database, decision.rule_name(), control, &error)
                .await?;
            return Err(error);
        }
        let operation = AuditOperation {
            operation_id: Uuid::new_v4(),
            batch_id: None,
            sql: OPERATION,
            class: AuditOperationClass::Mutation,
            targets: vec![database.into()],
            decision_rule: decision.rule_name().into(),
            approval_outcome: AuditApprovalOutcome::Approved,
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
                OPERATION,
                self.inner.insert_key_values_controlled(database, items, control),
            )
            .await
            .map_err(|error| match error {
                DriverError::PartiallyApplied { statement_index, .. }
                    if statement_index == 0 || statement_index >= items.len() =>
                {
                    DriverError::OperationOutcomeUnknown {
                        source: Box::new(DriverError::Internal(
                            "key import returned an invalid partial count".into(),
                        )),
                    }
                }
                other => other,
            })
            .and_then(|count| {
                if count == items.len() as u64 {
                    Ok(count)
                } else {
                    Err(DriverError::OperationOutcomeUnknown {
                        source: Box::new(DriverError::Internal("key import returned an incomplete count".into())),
                    })
                }
            });
        let (status, count, category) = match &result {
            Ok(count) => (AuditTerminalStatus::Succeeded, Some(*count), None),
            Err(error) => {
                let (status, uncertain) = write_error_outcome(error);
                if uncertain {
                    self.ctx.audit_state.disable_governed_writes();
                }
                let count = match error {
                    DriverError::PartiallyApplied { statement_index, .. } if *statement_index <= items.len() => {
                        Some(*statement_index as u64)
                    }
                    _ => None,
                };
                (status, count, Some(error_category(error)))
            }
        };
        self.handle_write_outcome_failure(
            self.record_outcome(
                &operation,
                AuditOutcome {
                    terminal_status: status,
                    transaction_outcome: AuditTransactionOutcome::NotApplicable,
                    rows_affected: count,
                    error_category: category,
                    duration_ms: started.elapsed().as_millis() as u64,
                },
            )
            .await,
        )?;
        pending.disarm();
        result
    }
    async fn audit_key_refusal(
        &self,
        database: &str,
        rule: &str,
        control: &OperationControl,
        error: &DriverError,
    ) -> Result<(), DriverError> {
        let operation = AuditOperation {
            operation_id: Uuid::new_v4(),
            batch_id: None,
            sql: OPERATION,
            class: AuditOperationClass::Mutation,
            targets: vec![database.into()],
            decision_rule: rule.into(),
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
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_shows_binary_values_but_masks_sensitive_and_binary_keys() {
        let items = [
            KeyValueItem {
                key: b"name",
                value: b"\0\xff",
            },
            KeyValueItem {
                key: b"password",
                value: b"secret",
            },
            KeyValueItem {
                key: b"\xff",
                value: b"hidden",
            },
        ];
        let preview = key_preview(&items, &SensitivePatterns::new(&["*password*".into()]));
        assert!(preview.contains("00ff (2 bytes)"));
        assert!(preview.contains("[redacted, 6 bytes]"));
        assert!(!preview.contains(&hex::encode(b"secret")));
        assert!(preview.contains("Additional keys and values are not shown"));
        let binary = key_preview(&items[2..], &SensitivePatterns::new(&[]));
        assert!(binary.contains("[redacted, 6 bytes]"));
        assert!(!binary.contains(&hex::encode(b"hidden")));
    }
}
