use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdministrativeOperation {
    Backup,
    Restore,
    Subscribe,
    SnapshotCreate,
    SnapshotList,
    SnapshotRestore,
    SnapshotDelete,
    SnapshotRecover,
}

impl AdministrativeOperation {
    fn label(self) -> &'static str {
        match self {
            Self::Backup => "BACKUP DATABASE",
            Self::Restore => "RESTORE DATABASE",
            Self::Subscribe => "SUBSCRIBE CHANNELS",
            Self::SnapshotCreate => "CREATE DATABASE SNAPSHOT",
            Self::SnapshotList => "LIST DATABASE SNAPSHOTS",
            Self::SnapshotRestore => "RESTORE DATABASE SNAPSHOT",
            Self::SnapshotDelete => "DELETE DATABASE SNAPSHOT",
            Self::SnapshotRecover => "RECOVER DATABASE SNAPSHOT STATE",
        }
    }

    fn rule(self) -> &'static str {
        match self {
            Self::Backup => "administrative_backup",
            Self::Restore => "administrative_restore",
            Self::Subscribe => "administrative_subscribe",
            Self::SnapshotCreate => "administrative_snapshot_create",
            Self::SnapshotList => "administrative_snapshot_list",
            Self::SnapshotRestore => "administrative_snapshot_restore",
            Self::SnapshotDelete => "administrative_snapshot_delete",
            Self::SnapshotRecover => "administrative_snapshot_recover",
        }
    }

    fn replaces_data(self) -> bool {
        matches!(self, Self::Restore | Self::SnapshotRestore)
    }

    fn requires_writable_connection(self) -> bool {
        matches!(
            self,
            Self::Restore | Self::SnapshotCreate | Self::SnapshotRestore | Self::SnapshotDelete
        )
    }

    fn requires_approval(self) -> bool {
        matches!(self, Self::Restore | Self::SnapshotRestore | Self::SnapshotDelete)
    }

    fn tracks_unknown_outcome(self) -> bool {
        self.replaces_data() || matches!(self, Self::SnapshotCreate | Self::SnapshotDelete)
    }
}

impl PolicyGuard {
    pub async fn run_administrative<T, F>(
        &self,
        operation: AdministrativeOperation,
        control: &OperationControl,
        work: F,
    ) -> Result<T, DriverError>
    where
        F: Future<Output = Result<T, DriverError>>,
    {
        self.run_administrative_inner(operation, control, None, false, work)
            .await
    }

    pub async fn run_administrative_with_dispatch<T, F>(
        &self,
        operation: AdministrativeOperation,
        control: &OperationControl,
        dispatched: Arc<AtomicBool>,
        work: F,
    ) -> Result<T, DriverError>
    where
        F: Future<Output = Result<T, DriverError>>,
    {
        self.run_administrative_inner(operation, control, Some(dispatched), false, work)
            .await
    }

    pub async fn run_administrative_with_connection<T, F>(
        &self,
        operation: AdministrativeOperation,
        control: &OperationControl,
        dispatched: Arc<AtomicBool>,
        work: F,
    ) -> Result<T, DriverError>
    where
        T: Send,
        F: for<'a> FnOnce(&'a dyn Connection) -> Pin<Box<dyn Future<Output = Result<T, DriverError>> + Send + 'a>>
            + Send,
    {
        let connection = self.inner.clone();
        self.run_administrative_inner(operation, control, Some(dispatched), true, async move {
            work(connection.as_ref()).await
        })
        .await
    }

    async fn run_administrative_inner<T, F>(
        &self,
        operation: AdministrativeOperation,
        control: &OperationControl,
        dispatched: Option<Arc<AtomicBool>>,
        finish_work_after_cancellation: bool,
        work: F,
    ) -> Result<T, DriverError>
    where
        F: Future<Output = Result<T, DriverError>>,
    {
        check_pre_dispatch(control)?;
        let decision = self.administrative_decision(operation);
        let authorization = self
            .resolve_authorization(
                operation.label(),
                administrative_analysis(operation),
                decision,
                None,
                Some(control),
            )
            .await?;
        self.run_authorized_administrative(
            operation,
            control,
            dispatched,
            authorization,
            finish_work_after_cancellation,
            work,
        )
        .await
    }

    async fn run_authorized_administrative<T, F>(
        &self,
        operation: AdministrativeOperation,
        control: &OperationControl,
        dispatched: Option<Arc<AtomicBool>>,
        authorization: Authorization,
        finish_work_after_cancellation: bool,
        work: F,
    ) -> Result<T, DriverError>
    where
        F: Future<Output = Result<T, DriverError>>,
    {
        let control = &authorization.rearm(control);
        let mut pending_restore = match (operation.tracks_unknown_outcome(), dispatched.clone()) {
            (true, Some(dispatched)) => Some(self.ctx.audit_state.pending_write_after_dispatch(dispatched)),
            _ => None,
        };
        let audit = AuditOperation {
            operation_id: Uuid::new_v4(),
            batch_id: None,
            sql: operation.label(),
            class: AuditOperationClass::Administrative,
            targets: Vec::new(),
            decision_rule: authorization.decision.rule_name().to_string(),
            approval_outcome: authorization.approval_outcome,
            preview_state: authorization.preview_state,
            correlation_id: None,
        };
        self.record_intent(&audit).await.map_err(|error| {
            DriverError::PolicyDenied(format!(
                "operation denied because audit intent could not be persisted: {error}"
            ))
        })?;
        let started = Instant::now();
        let result = if finish_work_after_cancellation {
            run_work_with_cleanup(control, work).await
        } else {
            tokio::select! {
                biased;
                _ = control.cancellation_token().cancelled() => Err(DriverError::Cancelled),
                _ = wait_for_control_deadline(control) => {
                    control.cancellation_token().cancel();
                    Err(DriverError::TimedOut)
                },
                result = work => result,
            }
        };
        let result = self.resolve_restore_outcome(operation, dispatched.as_ref(), result);
        let outcome = AuditOutcome {
            terminal_status: result
                .as_ref()
                .map_or_else(controlled_error_terminal_status, |_| AuditTerminalStatus::Succeeded),
            transaction_outcome: AuditTransactionOutcome::NotApplicable,
            rows_affected: None,
            error_category: result.as_ref().err().map(error_category),
            duration_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        };
        let recorded = self.record_outcome(&audit, outcome).await;
        self.handle_write_outcome_failure(recorded)?;
        if let Some(pending) = &mut pending_restore {
            pending.disarm();
        }
        result
    }

    fn resolve_restore_outcome<T>(
        &self,
        operation: AdministrativeOperation,
        dispatched: Option<&Arc<AtomicBool>>,
        result: Result<T, DriverError>,
    ) -> Result<T, DriverError> {
        match result {
            Err(error)
                if operation.tracks_unknown_outcome()
                    && dispatched.as_ref().is_some_and(|state| state.load(Ordering::Acquire)) =>
            {
                self.ctx.audit_state.disable_governed_writes();
                Err(match error {
                    DriverError::OperationOutcomeUnknown { .. } => error,
                    error => DriverError::OperationOutcomeUnknown {
                        source: Box::new(error),
                    },
                })
            }
            result => result,
        }
    }

    fn administrative_decision(&self, operation: AdministrativeOperation) -> Decision {
        if self.ctx.principal.is_agent() {
            return Decision::Deny {
                rule: "agent_administrative_operation".into(),
                message: "agents cannot run backups, restores, subscriptions or snapshot operations".into(),
            };
        }
        if operation.requires_writable_connection() {
            if self.ctx.read_only {
                return Decision::Deny {
                    rule: "connection_read_only".into(),
                    message: "connection is marked read-only; snapshot operations require a writable connection".into(),
                };
            }
            if let Some(refusal) = self.governed_write_refusal() {
                return refusal;
            }
        }
        if !operation.requires_approval() {
            return Decision::Allow {
                rule: operation.rule().into(),
            };
        }
        Decision::RequireApproval {
            rule: operation.rule().into(),
            reason: if operation == AdministrativeOperation::SnapshotDelete {
                "deleting a database snapshot is irreversible".into()
            } else {
                "restoring replaces the data in this database".into()
            },
            preview: None,
        }
    }
}

async fn run_work_with_cleanup<T, F>(control: &OperationControl, work: F) -> Result<T, DriverError>
where
    F: Future<Output = Result<T, DriverError>>,
{
    let mut work = Box::pin(work);
    tokio::select! {
        biased;
        result = work.as_mut() => result,
        _ = control.cancellation_token().cancelled() => work.await,
        _ = wait_for_control_deadline(control) => {
            control.cancellation_token().cancel();
            work.await
        },
    }
}

fn administrative_analysis(operation: AdministrativeOperation) -> StatementAnalysis {
    let effects = match operation {
        AdministrativeOperation::Restore | AdministrativeOperation::SnapshotRestore => {
            Effects::WRITES_ROWS.union(Effects::WRITES_SCHEMA).union(Effects::ADMIN)
        }
        AdministrativeOperation::SnapshotCreate | AdministrativeOperation::SnapshotDelete => {
            Effects::WRITES_SCHEMA.union(Effects::ADMIN)
        }
        AdministrativeOperation::Backup
        | AdministrativeOperation::Subscribe
        | AdministrativeOperation::SnapshotList
        | AdministrativeOperation::SnapshotRecover => Effects::READS.union(Effects::ADMIN),
    };
    StatementAnalysis {
        facts: StatementFacts {
            class: StatementClass::Administrative,
            effects,
            tables: Vec::new(),
            has_where: true,
            contains_unscoped_dml: false,
            is_multi_statement: false,
            parse_error: None,
        },
        lexical_mode_ambiguous: false,
        blast_radius: None,
        rolls_back_to_savepoint: false,
        sensitive_positions: None,
        known_statement_rows: Vec::new(),
    }
}
