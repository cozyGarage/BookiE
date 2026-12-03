use std::future::pending;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use bookie_core::{
    ColumnInfo, Connection, DriverError, Environment, ExecResult, ForeignKeyInfo, InboundForeignKeyInfo, IndexInfo,
    OperationControl, QueryResult, QueryResultBatch, SchemaTableMetadataVisitor, ServerMessages, TableInfo,
    Transaction, Value, check_pre_dispatch,
};
use chrono::Utc;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::approval::{ApprovalOutcome, ApprovalRequest, ApprovalSink};
use crate::audit::{
    AuditApprovalOutcome, AuditError, AuditErrorCategory, AuditEvent, AuditOperationClass, AuditPreviewState,
    AuditRecordPhase, AuditSink, AuditState, AuditTerminalStatus, AuditTransactionOutcome,
};
use crate::blast_radius::BlastRadiusRewrite;
use crate::classify::{StatementAnalysis, StatementClass, StatementFacts, analyze_parsed, analyze_statement};
use crate::config::PolicyConfig;
use crate::effects::Effects;
use crate::mask::SensitivePatterns;
use crate::parsed_sql::ParsedSql;
use crate::principal::Principal;
use crate::rules::{
    Decision, evaluate_categorical, evaluate_eligible_write, evaluate_with_effects, interactive_transaction_decision,
    shared_connection_decision,
};

const BLAST_RADIUS_TIMEOUT: Duration = Duration::from_secs(30);
const APPROVAL_WAIT_LIMIT: Duration = Duration::from_secs(600);

#[derive(Clone)]
pub struct GuardContext {
    pub connection_id: Uuid,
    pub connection_name: String,
    pub driver_id: String,
    pub environment: Environment,
    pub read_only: bool,
    pub principal: Principal,
    pub policy: Arc<PolicyConfig>,
    pub approval: Arc<dyn ApprovalSink>,
    pub audit: Arc<dyn AuditSink>,
    pub audit_state: Arc<AuditState>,
}

/// Reports that a driver stopped mid-operation, which leaves the
/// connection's protocol state unverified. The owner decides whether to
/// replace it; the guard only reports.
pub trait ConnectionFaultSink: Send + Sync {
    fn connection_became_unusable(&self, operation: &str);
}

#[derive(Clone)]
pub struct PolicyGuard {
    inner: Arc<dyn Connection>,
    ctx: GuardContext,
    fault: Option<Arc<dyn ConnectionFaultSink>>,
    mask_patterns: Option<Arc<SensitivePatterns>>,
}

enum Counter<'a> {
    Session(&'a mut dyn bookie_core::Session),
    Transaction(&'a mut dyn Transaction),
}

struct PolicyTransaction {
    guard: PolicyGuard,
    inner: Box<dyn Transaction>,
    batch_id: Uuid,
}

#[derive(Clone, Copy)]
enum TransactionAuditMode {
    AtomicBatch,
    Interactive,
}

struct Authorization {
    decision: Decision,
    analysis: StatementAnalysis,
    approval_outcome: AuditApprovalOutcome,
    preview_state: AuditPreviewState,
    approval_wait: Duration,
    runs_past_the_read_deadline: bool,
    correlation: Option<Uuid>,
}

impl Authorization {
    fn rearm(&self, control: &OperationControl) -> OperationControl {
        let deadline = control
            .deadline()
            .map(|deadline| deadline + self.approval_wait)
            .filter(|deadline| !self.runs_past_the_read_deadline || *deadline <= tokio::time::Instant::now());
        OperationControl::new(control.cancellation_token().clone(), deadline)
    }
}

fn person_write_control(control: &OperationControl, principal: &Principal) -> OperationControl {
    if matches!(principal, Principal::Agent { .. }) {
        return control.clone();
    }
    let deadline = control
        .deadline()
        .filter(|deadline| *deadline <= tokio::time::Instant::now());
    OperationControl::new(control.cancellation_token().clone(), deadline)
}

struct AuditOperation<'a> {
    operation_id: Uuid,
    batch_id: Option<Uuid>,
    sql: &'a str,
    class: AuditOperationClass,
    targets: Vec<String>,
    decision_rule: String,
    approval_outcome: AuditApprovalOutcome,
    preview_state: AuditPreviewState,
    correlation_id: Option<Uuid>,
}

struct AuditOutcome {
    terminal_status: AuditTerminalStatus,
    transaction_outcome: AuditTransactionOutcome,
    rows_affected: Option<u64>,
    error_category: Option<AuditErrorCategory>,
    duration_ms: u64,
}

struct RecordFields {
    terminal_status: AuditTerminalStatus,
    transaction_outcome: AuditTransactionOutcome,
    rows_affected: Option<u64>,
    error_category: Option<AuditErrorCategory>,
    duration_ms: Option<u64>,
    rows_skipped: Option<u64>,
}

impl RecordFields {
    fn intent(operation: &AuditOperation<'_>) -> Self {
        let transaction_outcome = if matches!(
            operation.class,
            AuditOperationClass::TransactionCommit | AuditOperationClass::TransactionRollback
        ) {
            AuditTransactionOutcome::Pending
        } else {
            AuditTransactionOutcome::NotApplicable
        };
        Self {
            terminal_status: AuditTerminalStatus::Pending,
            transaction_outcome,
            rows_affected: None,
            error_category: None,
            duration_ms: None,
            rows_skipped: None,
        }
    }
}

impl PolicyGuard {
    pub fn new(inner: Arc<dyn Connection>, ctx: GuardContext) -> Self {
        let masks_results = ctx.principal.is_agent()
            && ctx
                .policy
                .for_connection(&ctx.connection_id.to_string(), ctx.environment)
                .mask_agent_results;
        let mask_patterns =
            masks_results.then(|| Arc::new(SensitivePatterns::new(&ctx.policy.effective_mask_patterns())));
        Self {
            inner,
            ctx,
            fault: None,
            mask_patterns,
        }
    }

    #[must_use]
    pub fn with_fault_sink(mut self, fault: Arc<dyn ConnectionFaultSink>) -> Self {
        self.fault = Some(fault);
        self
    }

    pub fn context(&self) -> &GuardContext {
        &self.ctx
    }

    fn analyze_statement(&self, sql: &str) -> StatementAnalysis {
        analyze_statement(sql, &self.ctx.driver_id, self.mask_patterns.as_deref())
    }

    fn analyze_parsed(&self, parsed: &ParsedSql) -> StatementAnalysis {
        analyze_parsed(parsed, &self.ctx.driver_id, self.mask_patterns.as_deref(), true)
    }

    async fn authorize(&self, sql: &str, control: Option<&OperationControl>) -> Result<Authorization, DriverError> {
        self.authorize_analysis(sql, self.analyze_statement(sql), None, control)
            .await
    }

    async fn authorize_analysis(
        &self,
        sql: &str,
        analysis: StatementAnalysis,
        enforced_rows: Option<u64>,
        control: Option<&OperationControl>,
    ) -> Result<Authorization, DriverError> {
        if let Some(decision) = shared_connection_decision(sql, &self.ctx.driver_id, &analysis.facts) {
            return self.resolve_authorization(sql, analysis, decision, None, control).await;
        }
        self.authorize_with_bound(sql, analysis, enforced_rows, control, None)
            .await
    }

    async fn authorize_in_transaction(
        &self,
        sql: &str,
        control: Option<&OperationControl>,
        counter: &mut dyn Transaction,
    ) -> Result<Authorization, DriverError> {
        let parsed = ParsedSql::new(sql, &self.ctx.driver_id);
        let analysis = self.analyze_parsed(&parsed);
        if let Some(decision) = interactive_transaction_decision(&self.ctx.driver_id, &parsed, &analysis.facts) {
            return self.resolve_authorization(sql, analysis, decision, None, control).await;
        }
        if self.ctx.driver_id != "mysql"
            && let Some(decision) = shared_connection_decision(sql, &self.ctx.driver_id, &analysis.facts)
        {
            return self.resolve_authorization(sql, analysis, decision, None, control).await;
        }
        self.authorize_with_bound(sql, analysis, None, control, Some(Counter::Transaction(counter)))
            .await
    }

    async fn authorize_classified(
        &self,
        sql: &str,
        analysis: StatementAnalysis,
        control: Option<&OperationControl>,
        counter: Option<Counter<'_>>,
    ) -> Result<Authorization, DriverError> {
        self.authorize_with_bound(sql, analysis, None, control, counter).await
    }

    fn refusal_before_policy(&self, analysis: &StatementAnalysis) -> Option<Decision> {
        analysis.lexical_mode_ambiguous.then(|| Decision::Deny {
            rule: "session_lexical_mode_ambiguous".into(),
            message: "SQL token boundaries depend on the database session lexical mode".into(),
        })
    }

    async fn authorize_with_bound(
        &self,
        sql: &str,
        analysis: StatementAnalysis,
        enforced_rows: Option<u64>,
        control: Option<&OperationControl>,
        counter: Option<Counter<'_>>,
    ) -> Result<Authorization, DriverError> {
        if let Some(decision) = self.refusal_before_policy(&analysis) {
            return self.resolve_authorization(sql, analysis, decision, None, control).await;
        }
        let facts = &analysis.facts;
        let env_policy = self
            .ctx
            .policy
            .for_connection(&self.ctx.connection_id.to_string(), self.ctx.environment);
        if evaluate_categorical(
            &self.ctx.principal,
            self.ctx.environment,
            facts,
            self.ctx.read_only,
            &env_policy,
        )
        .is_some()
        {
            let joined = evaluate_with_effects(
                &self.ctx.principal,
                self.ctx.environment,
                facts,
                self.ctx.read_only,
                &env_policy,
                None,
            );
            return self
                .resolve_authorization_counting(sql, analysis, joined, None, control, counter)
                .await;
        }

        if let Some(decision) = self.governed_write_refusal() {
            return self.resolve_authorization(sql, analysis, decision, None, control).await;
        }
        let mut counter = counter;
        let defer_count = enforced_rows.is_none()
            && !self.ctx.principal.is_agent()
            && matches!(
                evaluate_eligible_write(&self.ctx.principal, self.ctx.environment, facts, &env_policy, Some(0)),
                Decision::RequireApproval { .. }
            );
        let estimated_rows = if counts_rows(facts) && env_policy.blast_radius_max_rows.is_some() && !defer_count {
            match enforced_rows {
                Some(rows) => Some(rows),
                None => self.estimate_blast_radius(&analysis, control, counter.take()).await?,
            }
        } else {
            None
        };
        let decision = evaluate_eligible_write(
            &self.ctx.principal,
            self.ctx.environment,
            facts,
            &env_policy,
            if defer_count { Some(0) } else { estimated_rows },
        );
        self.resolve_authorization_counting(sql, analysis, decision, estimated_rows, control, counter)
            .await
    }

    async fn resolve_authorization(
        &self,
        sql: &str,
        analysis: StatementAnalysis,
        decision: Decision,
        estimated_rows: Option<u64>,
        control: Option<&OperationControl>,
    ) -> Result<Authorization, DriverError> {
        self.resolve_authorization_counting(sql, analysis, decision, estimated_rows, control, None)
            .await
    }

    async fn resolve_authorization_counting(
        &self,
        sql: &str,
        analysis: StatementAnalysis,
        decision: Decision,
        estimated_rows: Option<u64>,
        control: Option<&OperationControl>,
        counter: Option<Counter<'_>>,
    ) -> Result<Authorization, DriverError> {
        let facts = &analysis.facts;
        let runs_past_the_read_deadline = !matches!(self.ctx.principal, Principal::Agent { .. })
            && ((facts.writes() && facts.class != StatementClass::Administrative)
                || facts.class == StatementClass::Unparseable);
        let decision = match decision {
            Decision::RequireApproval { .. }
                if matches!(self.ctx.principal, Principal::Agent { .. })
                    && !crate::approval::sql_is_reviewable(sql) =>
            {
                Decision::Deny {
                    rule: "agent_sql_not_reviewable".into(),
                    message: "This statement is too long or contains invisible or direction-changing characters, so \
                              a person cannot review it in the approval dialog"
                        .into(),
                }
            }
            other => other,
        };
        match decision {
            Decision::Allow { .. } => Ok(Authorization {
                decision,
                analysis,
                approval_outcome: AuditApprovalOutcome::NotRequired,
                preview_state: AuditPreviewState::NotRequested,
                approval_wait: Duration::ZERO,
                runs_past_the_read_deadline,
                correlation: control.and_then(OperationControl::correlation),
            }),
            Decision::Deny { ref message, .. } => {
                let mut operation = self.operation(
                    sql,
                    None,
                    facts,
                    &decision,
                    AuditApprovalOutcome::NotRequired,
                    AuditPreviewState::NotRequested,
                );
                operation.correlation_id = control.and_then(OperationControl::correlation);
                let audit_result = self
                    .record_outcome(
                        &operation,
                        AuditOutcome {
                            terminal_status: AuditTerminalStatus::Denied,
                            transaction_outcome: AuditTransactionOutcome::NotApplicable,
                            rows_affected: None,
                            error_category: Some(AuditErrorCategory::Policy),
                            duration_ms: 0,
                        },
                    )
                    .await;
                self.handle_non_execution_audit_failure(audit_result)?;
                Err(DriverError::PolicyDenied(message.clone()))
            }
            Decision::RequireApproval {
                ref rule,
                ref reason,
                ref preview,
            } => {
                let row_count = (estimated_rows.is_none() && counts_rows(facts) && analysis.blast_radius.is_some())
                    .then(|| tokio::sync::watch::channel(None));
                let approval = self.ctx.approval.request(ApprovalRequest {
                    principal: self.ctx.principal.clone(),
                    environment: self.ctx.environment,
                    connection_id: self.ctx.connection_id,
                    connection_name: self.ctx.connection_name.clone(),
                    sql: crate::rules::approval_text(sql),
                    facts: facts.clone(),
                    rule: rule.clone(),
                    reason: reason.clone(),
                    preview: preview.clone(),
                    estimated_rows,
                    cancellation: control.map(|control| control.cancellation_token().clone()),
                    row_count: row_count.as_ref().map(|(_, receiver)| receiver.clone()),
                    allow_remember: true,
                });
                let approval_started = tokio::time::Instant::now();
                let outcome = self
                    .wait_for_approval(
                        approval,
                        control,
                        &analysis,
                        row_count.map(|(sender, _)| sender),
                        counter,
                    )
                    .await;
                let preview_state = match preview {
                    Some(value) => AuditPreviewState::Available(value.clone()),
                    None => AuditPreviewState::Unavailable,
                };
                let outcome = match outcome {
                    Ok(outcome) => outcome,
                    Err(error) => {
                        let approval_outcome = match error {
                            DriverError::Cancelled => AuditApprovalOutcome::Cancelled,
                            DriverError::TimedOut => AuditApprovalOutcome::TimedOut,
                            _ => AuditApprovalOutcome::Denied,
                        };
                        let mut operation =
                            self.operation(sql, None, facts, &decision, approval_outcome, preview_state);
                        operation.correlation_id = control.and_then(OperationControl::correlation);
                        let audit_result = self
                            .record_outcome(
                                &operation,
                                AuditOutcome {
                                    terminal_status: controlled_error_terminal_status(&error),
                                    transaction_outcome: AuditTransactionOutcome::NotApplicable,
                                    rows_affected: None,
                                    error_category: Some(error_category(&error)),
                                    duration_ms: 0,
                                },
                            )
                            .await;
                        self.handle_non_execution_audit_failure(audit_result)?;
                        return Err(error);
                    }
                };
                match outcome {
                    ApprovalOutcome::AllowOnce | ApprovalOutcome::AllowAndRemember | ApprovalOutcome::UsedGrant => {
                        Ok(Authorization {
                            decision: Decision::Allow {
                                rule: format!("{rule}:approved"),
                            },
                            analysis,
                            approval_outcome: approved_audit_outcome(outcome),
                            preview_state,
                            approval_wait: approval_started.elapsed(),
                            runs_past_the_read_deadline,
                            correlation: control.and_then(OperationControl::correlation),
                        })
                    }
                    ApprovalOutcome::Deny => {
                        let message = format!("approval denied: {reason}");
                        let mut operation =
                            self.operation(sql, None, facts, &decision, AuditApprovalOutcome::Denied, preview_state);
                        operation.correlation_id = control.and_then(OperationControl::correlation);
                        let audit_result = self
                            .record_outcome(
                                &operation,
                                AuditOutcome {
                                    terminal_status: AuditTerminalStatus::Denied,
                                    transaction_outcome: AuditTransactionOutcome::NotApplicable,
                                    rows_affected: None,
                                    error_category: Some(AuditErrorCategory::Policy),
                                    duration_ms: 0,
                                },
                            )
                            .await;
                        self.handle_non_execution_audit_failure(audit_result)?;
                        Err(DriverError::PolicyDenied(message))
                    }
                }
            }
        }
    }

    async fn wait_for_approval(
        &self,
        approval: impl std::future::Future<Output = ApprovalOutcome>,
        control: Option<&OperationControl>,
        analysis: &StatementAnalysis,
        row_count: Option<tokio::sync::watch::Sender<Option<u64>>>,
        counter: Option<Counter<'_>>,
    ) -> Result<ApprovalOutcome, DriverError> {
        let count_token = control.map_or_else(CancellationToken::new, |control| {
            control.cancellation_token().child_token()
        });
        let counting = self.count_while_waiting(analysis, row_count, counter, &count_token);
        let counted = std::sync::atomic::AtomicBool::new(false);
        tokio::pin!(approval, counting);
        let outcome = {
            let waited = async {
                loop {
                    tokio::select! {
                        biased;
                        outcome = &mut approval => return outcome,
                        () = &mut counting, if !counted.load(std::sync::atomic::Ordering::Relaxed) => {
                            counted.store(true, std::sync::atomic::Ordering::Relaxed);
                        }
                    }
                }
            };
            match control {
                Some(control) => tokio::select! {
                    biased;
                    _ = control.cancellation_token().cancelled() => Err(DriverError::Cancelled),
                    _ = tokio::time::sleep(APPROVAL_WAIT_LIMIT) => {
                        control.cancellation_token().cancel();
                        Err(DriverError::TimedOut)
                    },
                    outcome = waited => Ok(outcome),
                },
                None => tokio::time::timeout(APPROVAL_WAIT_LIMIT, waited)
                    .await
                    .map_err(|_| DriverError::TimedOut),
            }
        };
        count_token.cancel();
        if !counted.load(std::sync::atomic::Ordering::Relaxed) {
            counting.await;
        }
        outcome
    }

    async fn count_while_waiting(
        &self,
        analysis: &StatementAnalysis,
        row_count: Option<tokio::sync::watch::Sender<Option<u64>>>,
        counter: Option<Counter<'_>>,
        token: &CancellationToken,
    ) {
        let Some(sender) = row_count else { return };
        let control = OperationControl::new(token.clone(), None);
        let estimate = self.estimate_blast_radius(analysis, Some(&control), counter);
        tokio::pin!(estimate);
        let counted = tokio::select! {
            counted = &mut estimate => counted,
            () = tokio::time::sleep(BLAST_RADIUS_TIMEOUT) => {
                token.cancel();
                estimate.await
            }
        };
        if let Ok(Some(rows)) = counted {
            let _ = sender.send(Some(rows));
        }
    }

    fn enforced_batch_rows(&self, analysis: &StatementAnalysis, expect_one: &[usize]) -> Option<u64> {
        let mut total = 0u64;
        for (index, rows) in analysis.known_statement_rows.iter().enumerate() {
            if expect_one.contains(&index) {
                total += 1;
                continue;
            }
            total += (*rows)?;
        }
        Some(total)
    }

    async fn estimate_blast_radius(
        &self,
        analysis: &StatementAnalysis,
        control: Option<&OperationControl>,
        counter: Option<Counter<'_>>,
    ) -> Result<Option<u64>, DriverError> {
        let rewrite = match &analysis.blast_radius {
            None => return Ok(None),
            Some(BlastRadiusRewrite::Known(rows)) => return Ok(Some(*rows)),
            Some(BlastRadiusRewrite::CountQuery(rewrite)) => rewrite,
        };
        let operation = self.metadata_operation("BLAST RADIUS ESTIMATE", analysis.facts.tables.clone());
        self.record_intent(&operation).await.map_err(|error| {
            DriverError::PolicyDenied(format!(
                "operation denied because audit intent could not be persisted: {error}"
            ))
        })?;
        let start = Instant::now();
        let owned_control;
        let control = match control {
            Some(control) => {
                owned_control = person_write_control(control, &self.ctx.principal);
                &owned_control
            }
            None => {
                owned_control = OperationControl::with_timeout(BLAST_RADIUS_TIMEOUT);
                &owned_control
            }
        };
        let count = async {
            match counter {
                Some(Counter::Session(session)) => {
                    session.query_params_controlled(&rewrite.count_sql, &[], control).await
                }
                Some(Counter::Transaction(transaction)) => {
                    transaction.query_controlled(&rewrite.count_sql, control).await
                }
                None => self.inner.query_controlled(&rewrite.count_sql, control).await,
            }
        };
        let result = self.caught_read("BLAST RADIUS COUNT", count).await;
        let rows = result.as_ref().ok().map(|value| value.rows.len() as u64);
        let audit_result = match &result {
            Ok(_) => {
                self.record_outcome(
                    &operation,
                    AuditOutcome {
                        terminal_status: AuditTerminalStatus::Succeeded,
                        transaction_outcome: AuditTransactionOutcome::NotApplicable,
                        rows_affected: rows,
                        error_category: None,
                        duration_ms: start.elapsed().as_millis() as u64,
                    },
                )
                .await
            }
            Err(error) => {
                self.record_outcome(
                    &operation,
                    AuditOutcome {
                        terminal_status: controlled_error_terminal_status(error),
                        transaction_outcome: AuditTransactionOutcome::NotApplicable,
                        rows_affected: None,
                        error_category: Some(error_category(error)),
                        duration_ms: start.elapsed().as_millis() as u64,
                    },
                )
                .await
            }
        };
        audit_result.map_err(|error| {
            DriverError::PolicyDenied(format!(
                "operation denied because blast-radius audit outcome could not be persisted: {error}"
            ))
        })?;

        let Ok(result) = result else {
            return Ok(None);
        };
        let Some(cell) = result.rows.first().and_then(|row| row.first()) else {
            return Ok(None);
        };
        Ok(match cell {
            Value::Int(value) => u64::try_from(*value).ok(),
            Value::Decimal(value) => value.to_string().parse().ok(),
            Value::Text(value) => value.parse().ok(),
            _ => None,
        })
    }

    fn operation<'a>(
        &self,
        sql: &'a str,
        batch_id: Option<Uuid>,
        facts: &StatementFacts,
        decision: &Decision,
        approval_outcome: AuditApprovalOutcome,
        preview_state: AuditPreviewState,
    ) -> AuditOperation<'a> {
        AuditOperation {
            operation_id: Uuid::new_v4(),
            batch_id,
            sql,
            class: AuditOperationClass::from_statement(facts.class, facts.writes()),
            targets: facts.tables.clone(),
            decision_rule: decision.rule_name().to_string(),
            approval_outcome,
            preview_state,
            correlation_id: None,
        }
    }

    fn metadata_operation<'a>(&self, operation: &'a str, targets: Vec<String>) -> AuditOperation<'a> {
        AuditOperation {
            operation_id: Uuid::new_v4(),
            batch_id: None,
            sql: operation,
            class: AuditOperationClass::Read,
            targets,
            decision_rule: "metadata_read".into(),
            approval_outcome: AuditApprovalOutcome::NotRequired,
            preview_state: AuditPreviewState::NotRequested,
            correlation_id: None,
        }
    }

    fn table_metadata_operation<'a>(
        &self,
        operation: &'a str,
        schema: Option<&str>,
        table: &str,
    ) -> AuditOperation<'a> {
        let target = schema.map_or_else(|| table.to_string(), |schema| format!("{schema}.{table}"));
        self.metadata_operation(operation, vec![target])
    }

    fn commit_operation(batch_id: Uuid) -> AuditOperation<'static> {
        AuditOperation {
            operation_id: Uuid::new_v4(),
            batch_id: Some(batch_id),
            sql: "COMMIT",
            class: AuditOperationClass::TransactionCommit,
            targets: Vec::new(),
            decision_rule: "transaction_commit".into(),
            approval_outcome: AuditApprovalOutcome::NotRequired,
            preview_state: AuditPreviewState::NotRequested,
            correlation_id: None,
        }
    }

    async fn record_intent(&self, operation: &AuditOperation<'_>) -> Result<(), AuditError> {
        let result = self
            .record(operation, AuditRecordPhase::Intent, RecordFields::intent(operation))
            .await;
        if matches!(&result, Err(AuditError::UnresolvedWrite | AuditError::WriteInFlight)) {
            if matches!(&result, Err(AuditError::UnresolvedWrite)) {
                self.ctx.audit_state.disable_governed_writes();
            }
            if self
                .record_outcome(
                    operation,
                    AuditOutcome {
                        terminal_status: AuditTerminalStatus::Denied,
                        transaction_outcome: AuditTransactionOutcome::NotApplicable,
                        rows_affected: None,
                        error_category: Some(AuditErrorCategory::Policy),
                        duration_ms: 0,
                    },
                )
                .await
                .is_err()
            {
                self.ctx.audit_state.disable_after_audit_failure();
            }
        }
        result
    }

    async fn record_outcome(&self, operation: &AuditOperation<'_>, outcome: AuditOutcome) -> Result<(), AuditError> {
        let fields = RecordFields {
            terminal_status: outcome.terminal_status,
            transaction_outcome: outcome.transaction_outcome,
            rows_affected: outcome.rows_affected,
            error_category: outcome.error_category,
            duration_ms: Some(outcome.duration_ms),
            rows_skipped: None,
        };
        self.record(operation, AuditRecordPhase::Outcome, fields).await
    }

    async fn record(
        &self,
        operation: &AuditOperation<'_>,
        phase: AuditRecordPhase,
        fields: RecordFields,
    ) -> Result<(), AuditError> {
        let RecordFields {
            terminal_status,
            transaction_outcome,
            rows_affected,
            error_category,
            duration_ms,
            rows_skipped,
        } = fields;
        let sql_hash = self.ctx.audit.hash_sql(operation.sql).await?;
        let principal = self.ctx.principal.sanitized();
        let error = error_category.map(sanitized_error_detail);
        self.ctx
            .audit
            .record(AuditEvent {
                timestamp: Utc::now(),
                operation_id: operation.operation_id,
                batch_id: operation.batch_id,
                phase,
                principal,
                connection_id: self.ctx.connection_id,
                connection_name: self.ctx.connection_name.clone(),
                environment: self.ctx.environment,
                driver_id: self.ctx.driver_id.clone(),
                operation_class: operation.class,
                redacted_sql: "[REDACTED]".into(),
                sql_hash: sql_hash.value,
                sql_hash_key_id: Some(sql_hash.key_id),
                targets: operation.targets.clone(),
                decision_rule: operation.decision_rule.clone(),
                approval_outcome: operation.approval_outcome,
                preview_state: operation.preview_state.clone(),
                terminal_status,
                transaction_outcome,
                error_category,
                error,
                rows_affected,
                rows_skipped,
                duration_ms,
                transport_attempt: None,
                administrative_action: None,
                reconciliation: None,
                correlation_id: operation.correlation_id,
            })
            .await
    }

    fn require_governed_write_available(&self) -> Result<(), DriverError> {
        if self.ctx.audit_state.governed_writes_disabled() {
            return Err(DriverError::PolicyDenied(
                "governed writes are disabled because a prior audit outcome could not be persisted".into(),
            ));
        }
        Ok(())
    }

    fn governed_write_refusal(&self) -> Option<Decision> {
        let error = self.require_governed_write_available().err()?;
        let message = match error {
            DriverError::PolicyDenied(message) => message,
            error => error.to_string(),
        };
        Some(Decision::Deny {
            rule: "governed_write_lockdown".into(),
            message,
        })
    }

    async fn prepare_governed_read(&self, operation: &AuditOperation<'_>) -> Result<(), DriverError> {
        if !self.ctx.principal.is_agent() && matches!(self.ctx.environment, Environment::Local | Environment::Dev) {
            return Ok(());
        }
        self.record_intent(operation).await.map_err(|error| {
            DriverError::PolicyDenied(format!(
                "operation denied because audit intent could not be persisted: {error}"
            ))
        })
    }

    fn allows_unaudited_local_write(&self) -> bool {
        !self.ctx.principal.is_agent()
            && matches!(self.ctx.environment, Environment::Local | Environment::Dev)
            && self
                .ctx
                .policy
                .for_connection(&self.ctx.connection_id.to_string(), self.ctx.environment)
                .human_allow_unaudited_writes
    }

    fn intent_is_required(&self) -> bool {
        !self.allows_unaudited_local_write()
    }

    fn handle_intent_failure(&self, result: Result<(), AuditError>) -> Result<(), DriverError> {
        let Err(error) = result else {
            return Ok(());
        };
        match &error {
            AuditError::UnresolvedWrite => {
                return Err(DriverError::PolicyDenied(format!(
                    "operation denied because an unresolved write outcome blocks this connection: {error}"
                )));
            }
            AuditError::WriteInFlight => {
                return Err(DriverError::PolicyDenied(format!(
                    "operation denied because another write is still in flight for this connection: {error}"
                )));
            }
            _ => {}
        }
        if self.intent_is_required() {
            return Err(DriverError::PolicyDenied(format!(
                "operation denied because audit intent could not be persisted: {error}"
            )));
        }
        tracing::warn!(error = %error, "audit intent could not be persisted; local human write is continuing");
        Ok(())
    }

    fn handle_non_execution_audit_failure(&self, result: Result<(), AuditError>) -> Result<(), DriverError> {
        let Err(error) = result else {
            return Ok(());
        };
        Err(DriverError::PolicyDenied(format!(
            "operation denied because audit recording failed: {error}"
        )))
    }

    fn handle_read_audit_failure(&self, result: Result<(), AuditError>) -> Result<(), DriverError> {
        let Err(error) = result else {
            return Ok(());
        };
        if self.ctx.principal.is_agent() {
            return Err(DriverError::Internal(format!(
                "audit recording failed after read execution: {error}"
            )));
        }
        tracing::warn!(error = %error, "audit outcome could not be persisted after read execution");
        Ok(())
    }

    fn handle_write_outcome_failure(&self, result: Result<(), AuditError>) -> Result<(), DriverError> {
        let Err(error) = result else {
            return Ok(());
        };
        self.ctx.audit_state.disable_globally();
        Err(DriverError::Internal(format!(
            "audit outcome could not be persisted; the operation may have succeeded and further governed writes are disabled: {error}"
        )))
    }

    fn should_mask(&self) -> bool {
        self.mask_patterns.is_some()
    }

    fn releasable_messages(&self, messages: ServerMessages) -> ServerMessages {
        if self.should_mask() {
            return ServerMessages::default();
        }
        messages
    }

    fn mask_result(&self, result: QueryResult) -> QueryResult {
        self.mask_result_for_analysis(None, result)
    }

    /// Like `mask_result`, but when `sql` is available it also consults the
    /// parsed statement's projection so an alias or wrapping expression
    /// cannot hide a sensitive source column from the result-set-name match.
    fn mask_result_for_analysis(&self, analysis: Option<&StatementAnalysis>, result: QueryResult) -> QueryResult {
        let Some(patterns) = self.mask_patterns.as_deref() else {
            return result;
        };
        let sensitive_positions = analysis.map(|analysis| {
            analysis
                .sensitive_positions
                .as_ref()
                .filter(|positions| positions.len() == result.columns.len())
                .cloned()
                .unwrap_or_else(|| vec![true; result.columns.len()])
        });
        patterns.mask(result, sensitive_positions.as_deref())
    }

    fn mask_result_batch_for_analysis(
        &self,
        analysis: &StatementAnalysis,
        batch: QueryResultBatch,
    ) -> QueryResultBatch {
        if !self.should_mask() {
            return batch;
        }
        let truncated = batch.truncated;
        let rows_affected = batch.rows_affected;
        let result_sets = batch
            .result_sets
            .into_iter()
            .map(|result_set| self.mask_result_for_analysis(Some(analysis), result_set))
            .collect();
        QueryResultBatch {
            result_sets,
            truncated,
            messages: ServerMessages::default(),
            rows_affected,
        }
    }

    async fn audit_read_result<T>(
        &self,
        operation: &AuditOperation<'_>,
        start: Instant,
        result: &Result<T, DriverError>,
        rows: Option<u64>,
    ) -> Result<(), DriverError> {
        let audit_result = match result {
            Ok(_) => {
                self.record_outcome(
                    operation,
                    AuditOutcome {
                        terminal_status: AuditTerminalStatus::Succeeded,
                        transaction_outcome: AuditTransactionOutcome::NotApplicable,
                        rows_affected: rows,
                        error_category: None,
                        duration_ms: start.elapsed().as_millis() as u64,
                    },
                )
                .await
            }
            Err(error) => {
                self.record_outcome(
                    operation,
                    AuditOutcome {
                        terminal_status: AuditTerminalStatus::Failed,
                        transaction_outcome: AuditTransactionOutcome::NotApplicable,
                        rows_affected: None,
                        error_category: Some(error_category(error)),
                        duration_ms: start.elapsed().as_millis() as u64,
                    },
                )
                .await
            }
        };
        self.handle_read_audit_failure(audit_result)
    }

    async fn audit_controlled_read_result<T>(
        &self,
        operation: &AuditOperation<'_>,
        start: Instant,
        result: &Result<T, DriverError>,
        rows: Option<u64>,
    ) -> Result<(), DriverError> {
        let audit_result = match result {
            Ok(_) => {
                self.record_outcome(
                    operation,
                    AuditOutcome {
                        terminal_status: AuditTerminalStatus::Succeeded,
                        transaction_outcome: AuditTransactionOutcome::NotApplicable,
                        rows_affected: rows,
                        error_category: None,
                        duration_ms: start.elapsed().as_millis() as u64,
                    },
                )
                .await
            }
            Err(error) => {
                let terminal_status = controlled_error_terminal_status(error);
                self.record_outcome(
                    operation,
                    AuditOutcome {
                        terminal_status,
                        transaction_outcome: AuditTransactionOutcome::NotApplicable,
                        rows_affected: None,
                        error_category: Some(error_category(error)),
                        duration_ms: start.elapsed().as_millis() as u64,
                    },
                )
                .await
            }
        };
        self.handle_read_audit_failure(audit_result)
    }

    async fn audit_transaction_result<T>(
        &self,
        operation: &AuditOperation<'_>,
        start: Instant,
        result: &Result<T, DriverError>,
        rows: Option<u64>,
        mode: TransactionAuditMode,
    ) -> Result<(), DriverError> {
        let audit_result = match result {
            Ok(_) => {
                self.record_outcome(
                    operation,
                    AuditOutcome {
                        terminal_status: AuditTerminalStatus::Succeeded,
                        transaction_outcome: AuditTransactionOutcome::NotApplicable,
                        rows_affected: rows,
                        error_category: None,
                        duration_ms: start.elapsed().as_millis() as u64,
                    },
                )
                .await
            }
            Err(error) => {
                let outcome = match mode {
                    TransactionAuditMode::AtomicBatch => transaction_error_outcome(error),
                    TransactionAuditMode::Interactive => interactive_transaction_error_outcome(error),
                };
                let (terminal_status, transaction_outcome, disables_governed_writes) = outcome;
                if disables_governed_writes {
                    self.ctx.audit_state.disable_governed_writes();
                }
                self.record_outcome(
                    operation,
                    AuditOutcome {
                        terminal_status,
                        transaction_outcome,
                        rows_affected: None,
                        error_category: Some(error_category(error)),
                        duration_ms: start.elapsed().as_millis() as u64,
                    },
                )
                .await
            }
        };
        if result.is_err() || operation.class.is_write() {
            return self.handle_write_outcome_failure(audit_result);
        }
        self.handle_read_audit_failure(audit_result)
    }

    async fn audit_write_result<T>(
        &self,
        operation: &AuditOperation<'_>,
        start: Instant,
        result: &Result<T, DriverError>,
        rows: Option<u64>,
    ) -> Result<(), DriverError> {
        let audit_result = match result {
            Ok(_) => {
                self.record_outcome(
                    operation,
                    AuditOutcome {
                        terminal_status: AuditTerminalStatus::Succeeded,
                        transaction_outcome: AuditTransactionOutcome::NotApplicable,
                        rows_affected: rows,
                        error_category: None,
                        duration_ms: start.elapsed().as_millis() as u64,
                    },
                )
                .await
            }
            Err(error) => {
                let (terminal_status, disables_governed_writes) = write_error_outcome(error);
                if disables_governed_writes {
                    self.ctx.audit_state.disable_governed_writes();
                }
                self.record_outcome(
                    operation,
                    AuditOutcome {
                        terminal_status,
                        transaction_outcome: AuditTransactionOutcome::NotApplicable,
                        rows_affected: None,
                        error_category: Some(error_category(error)),
                        duration_ms: start.elapsed().as_millis() as u64,
                    },
                )
                .await
            }
        };
        self.handle_write_outcome_failure(audit_result)
    }
}

fn catalog_target(kind: bookie_core::CatalogObjectKind, schema: Option<&str>) -> Vec<String> {
    match schema.filter(|_| kind.is_schema_scoped()) {
        Some(schema) => vec![format!("{}:{schema}", kind.as_str())],
        None => vec![kind.as_str().to_string()],
    }
}

fn sanitized_error_detail(category: AuditErrorCategory) -> String {
    match category {
        AuditErrorCategory::Policy => "policy_denied",
        AuditErrorCategory::Audit => "audit_error",
        AuditErrorCategory::Connection => "connection_error",
        AuditErrorCategory::Authentication => "authentication_error",
        AuditErrorCategory::Tls => "tls_error",
        AuditErrorCategory::Query => "query_error",
        AuditErrorCategory::ReadOnly => "read_only",
        AuditErrorCategory::Unsupported => "unsupported",
        AuditErrorCategory::Internal => "internal_error",
        AuditErrorCategory::Transaction => "transaction_error",
        AuditErrorCategory::Cancelled => "cancelled",
        AuditErrorCategory::Timeout => "timeout",
        AuditErrorCategory::Unknown => "unknown_error",
    }
    .into()
}

fn controlled_error_terminal_status(error: &DriverError) -> AuditTerminalStatus {
    match error {
        DriverError::Cancelled => AuditTerminalStatus::Cancelled,
        DriverError::TimedOut => AuditTerminalStatus::TimedOut,
        DriverError::OperationOutcomeUnknown { .. } => AuditTerminalStatus::Unknown,
        _ => AuditTerminalStatus::Failed,
    }
}

async fn wait_for_control_deadline(control: &OperationControl) {
    match control.deadline() {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => pending::<()>().await,
    }
}

fn write_error_outcome(error: &DriverError) -> (AuditTerminalStatus, bool) {
    match error {
        DriverError::Cancelled => (AuditTerminalStatus::Cancelled, false),
        DriverError::TimedOut => (AuditTerminalStatus::TimedOut, false),
        DriverError::OperationOutcomeUnknown { .. } => (AuditTerminalStatus::Unknown, true),
        _ if is_ambiguous_post_dispatch(error) => (AuditTerminalStatus::Unknown, true),
        _ => (AuditTerminalStatus::Failed, false),
    }
}

fn transaction_error_outcome(error: &DriverError) -> (AuditTerminalStatus, AuditTransactionOutcome, bool) {
    match error {
        DriverError::Cancelled => (AuditTerminalStatus::Cancelled, AuditTransactionOutcome::Pending, false),
        DriverError::TimedOut => (AuditTerminalStatus::TimedOut, AuditTransactionOutcome::Pending, false),
        DriverError::Transaction { source, .. } if matches!(source.as_ref(), DriverError::Cancelled) => (
            AuditTerminalStatus::Cancelled,
            AuditTransactionOutcome::RolledBack,
            false,
        ),
        DriverError::Transaction { source, .. } if matches!(source.as_ref(), DriverError::TimedOut) => (
            AuditTerminalStatus::TimedOut,
            AuditTransactionOutcome::RolledBack,
            false,
        ),
        DriverError::Transaction { source, .. } if !is_ambiguous_post_dispatch(source) => {
            (AuditTerminalStatus::Failed, AuditTransactionOutcome::RolledBack, false)
        }
        DriverError::PartiallyApplied { source, .. } if !is_ambiguous_post_dispatch(source) => {
            (AuditTerminalStatus::Failed, AuditTransactionOutcome::Failed, false)
        }
        DriverError::ConnectionRefused
        | DriverError::DatabaseFileNotFound(_)
        | DriverError::AuthFailed
        | DriverError::IntegratedAuth(_)
        | DriverError::Tls(_) => (AuditTerminalStatus::Failed, AuditTransactionOutcome::RolledBack, false),
        _ => (AuditTerminalStatus::Unknown, AuditTransactionOutcome::Unknown, true),
    }
}

fn interactive_transaction_error_outcome(error: &DriverError) -> (AuditTerminalStatus, AuditTransactionOutcome, bool) {
    match error {
        DriverError::Query { .. } | DriverError::ReadOnly => {
            (AuditTerminalStatus::Failed, AuditTransactionOutcome::Failed, false)
        }
        DriverError::SessionEndedByServer { .. } => {
            (AuditTerminalStatus::Failed, AuditTransactionOutcome::RolledBack, false)
        }
        _ => transaction_error_outcome(error),
    }
}

pub fn is_ambiguous_post_dispatch(error: &DriverError) -> bool {
    match error {
        DriverError::Disconnected
        | DriverError::SessionEndedByServer { .. }
        | DriverError::Internal(_)
        | DriverError::CommitUnconfirmed(_)
        | DriverError::OperationOutcomeUnknown { .. } => true,
        DriverError::Transaction { source, .. } | DriverError::PartiallyApplied { source, .. } => {
            is_ambiguous_post_dispatch(source)
        }
        DriverError::TransactionRollbackFailed { .. } => true,
        DriverError::ConnectionRefused
        | DriverError::DatabaseFileNotFound(_)
        | DriverError::AuthFailed
        | DriverError::IntegratedAuth(_)
        | DriverError::Tls(_)
        | DriverError::Query { .. }
        | DriverError::ConcurrentModification
        | DriverError::ReadOnly
        | DriverError::PolicyDenied(_)
        | DriverError::Unsupported(_)
        | DriverError::Cancelled
        | DriverError::TimedOut => false,
    }
}

fn error_category(error: &DriverError) -> AuditErrorCategory {
    match error {
        DriverError::ConnectionRefused
        | DriverError::DatabaseFileNotFound(_)
        | DriverError::Disconnected
        | DriverError::SessionEndedByServer { .. } => AuditErrorCategory::Connection,
        DriverError::AuthFailed | DriverError::IntegratedAuth(_) => AuditErrorCategory::Authentication,
        DriverError::Tls(_) => AuditErrorCategory::Tls,
        DriverError::Query { .. } => AuditErrorCategory::Query,
        DriverError::ConcurrentModification => AuditErrorCategory::Transaction,
        DriverError::ReadOnly => AuditErrorCategory::ReadOnly,
        DriverError::PolicyDenied(_) => AuditErrorCategory::Policy,
        DriverError::Unsupported(_) => AuditErrorCategory::Unsupported,
        DriverError::Internal(_) => AuditErrorCategory::Internal,
        DriverError::Cancelled => AuditErrorCategory::Cancelled,
        DriverError::TimedOut => AuditErrorCategory::Timeout,
        DriverError::OperationOutcomeUnknown { .. } | DriverError::CommitUnconfirmed(_) => AuditErrorCategory::Unknown,
        DriverError::Transaction { .. } | DriverError::PartiallyApplied { .. } => AuditErrorCategory::Transaction,
        DriverError::TransactionRollbackFailed { .. } => AuditErrorCategory::Unknown,
    }
}

mod administrative;
mod audit_receipt;
mod bulk;
mod bulk_multirow;
mod connection;
mod document_import;
mod excluded_catalog;
mod governed_listing;
mod governed_routine;
mod panic_boundary;
mod scoped_tables;
mod session;

pub use administrative::AdministrativeOperation;
pub use audit_receipt::{AuditReceipt, Audited, AuditedSession};
pub use bulk::{
    BulkBatch, BulkBatchOutcome, BulkInsertEnd, BulkInsertRequest, BulkInsertScope, MAX_BULK_ROW_BUDGET,
    MAX_SKIPPED_ROWS, SkippedRow,
};

#[cfg(test)]
#[path = "guard_tests.rs"]
mod guard_tests;

fn approved_audit_outcome(outcome: ApprovalOutcome) -> AuditApprovalOutcome {
    match outcome {
        ApprovalOutcome::AllowAndRemember => AuditApprovalOutcome::ApprovedAndRemembered,
        ApprovalOutcome::UsedGrant => AuditApprovalOutcome::ApprovedByGrant,
        _ => AuditApprovalOutcome::Approved,
    }
}

fn counts_rows(facts: &StatementFacts) -> bool {
    facts.contains_mutating_dml()
        && facts.class != StatementClass::Administrative
        && !facts.effects.contains(Effects::ADMIN)
        && !facts.effects.contains(Effects::UNKNOWN)
}
