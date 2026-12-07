use std::time::Duration;

use bookie_core::{DatabaseSnapshotSession, DriverError, OperationControl};
use bookie_storage::{
    DatabaseSnapshotIntent as StoredIntent, SnapshotIntentOperation, SnapshotRecoveryPhase, SnapshotStore,
};

use super::{complete_staged_restore, storage_error};

const CLEANUP_TIMEOUT: Duration = Duration::from_secs(300);

pub(super) fn cleanup_control() -> OperationControl {
    OperationControl::with_timeout(CLEANUP_TIMEOUT)
}

pub(super) async fn recover_unfinished(
    session: &mut dyn DatabaseSnapshotSession,
    store: &SnapshotStore,
    control: &OperationControl,
) -> Result<(), DriverError> {
    let identity = session.identity().clone();
    let pending: Vec<StoredIntent> = store
        .catalog()
        .await
        .map_err(storage_error)?
        .intents
        .into_iter()
        .filter(|intent| intent.identity == identity)
        .collect();
    for intent in &pending {
        recover(session, store, intent, control).await?;
    }
    Ok(())
}

pub(super) async fn recover_after_failure<T>(
    session: &mut dyn DatabaseSnapshotSession,
    store: &SnapshotStore,
    intent_id: uuid::Uuid,
    failure: DriverError,
) -> Result<T, DriverError> {
    let identity = session.identity().clone();
    let catalog = match store.catalog().await {
        Ok(catalog) => catalog,
        Err(error) => {
            return Err(DriverError::OperationOutcomeUnknown {
                source: Box::new(DriverError::Internal(format!(
                    "{failure}; the snapshot catalog could not be read for recovery: {error}"
                ))),
            });
        }
    };
    let intent = catalog
        .intents
        .into_iter()
        .find(|intent| intent.identity == identity && intent.id == intent_id);
    let Some(intent) = intent else {
        return Err(failure);
    };
    match recover(session, store, &intent, &cleanup_control()).await {
        Ok(Recovered::RolledBack) => Err(match failure {
            DriverError::OperationOutcomeUnknown { source } => *source,
            failure => failure,
        }),
        Ok(Recovered::Completed) => Err(DriverError::Internal(match intent.operation {
            SnapshotIntentOperation::Delete => format!("the snapshot was deleted, but the delete reported: {failure}"),
            SnapshotIntentOperation::Restore if intent.staging_name.is_none() => {
                format!("the snapshot was restored without a safety copy, but the restore reported: {failure}")
            }
            SnapshotIntentOperation::Restore => {
                format!("the snapshot was restored and its safety copy kept, but the restore reported: {failure}")
            }
            SnapshotIntentOperation::Create => {
                format!("the snapshot was created, but the operation reported: {failure}")
            }
        })),
        Err(recovery) => Err(DriverError::OperationOutcomeUnknown {
            source: Box::new(DriverError::Internal(format!(
                "{failure}; automatic snapshot recovery also failed: {recovery}"
            ))),
        }),
    }
}

enum Recovered {
    RolledBack,
    Completed,
}

async fn recover(
    session: &mut dyn DatabaseSnapshotSession,
    store: &SnapshotStore,
    intent: &StoredIntent,
    control: &OperationControl,
) -> Result<Recovered, DriverError> {
    match intent.operation {
        SnapshotIntentOperation::Create => session.discard(&intent.snapshot_name, control).await?,
        SnapshotIntentOperation::Delete => {
            if intent.phase == SnapshotRecoveryPhase::DeleteDispatched
                && !session.object_exists(&intent.snapshot_name, control).await?
            {
                store
                    .advance_intent(&intent.identity, intent.id, SnapshotRecoveryPhase::ServerObjectDeleted)
                    .await
                    .map_err(storage_error)?;
                store
                    .complete_delete(&intent.identity, intent.id)
                    .await
                    .map_err(storage_error)?;
                return Ok(Recovered::Completed);
            }
        }
        SnapshotIntentOperation::Restore => {
            if recover_restore(session, store, intent, control).await? {
                return Ok(Recovered::Completed);
            }
        }
    }
    store
        .discard_reconciled(&intent.identity, intent.id)
        .await
        .map_err(storage_error)?;
    Ok(Recovered::RolledBack)
}

async fn recover_restore(
    session: &mut dyn DatabaseSnapshotSession,
    store: &SnapshotStore,
    intent: &StoredIntent,
    control: &OperationControl,
) -> Result<bool, DriverError> {
    let (Some(staging), Some(safety_copy)) = (intent.staging_name.as_deref(), intent.safety_copy_name.as_deref())
    else {
        match intent.phase {
            SnapshotRecoveryPhase::IntentWritten => return Ok(false),
            SnapshotRecoveryPhase::NativeRestoreCompleted => {
                store
                    .complete_restore(&intent.identity, intent.id, None)
                    .await
                    .map_err(storage_error)?;
                return Ok(true);
            }
            SnapshotRecoveryPhase::NativeRestoreDispatched => {
                return Err(DriverError::OperationOutcomeUnknown {
                    source: Box::new(DriverError::Internal(
                        "the native restore may still be running; inspect the database on the server before clearing this operation".into(),
                    )),
                });
            }
            _ => {}
        }
        return Err(DriverError::Internal(
            "the restore intent has neither a staging database nor a valid native restore phase".into(),
        ));
    };
    let source = intent.identity.database_name.as_str();
    let source_exists = session.object_exists(source, control).await?;
    let safety_exists = session.object_exists(safety_copy, control).await?;
    let staging_exists = session.object_exists(staging, control).await?;
    if source_exists
        && safety_exists
        && staging_exists
        && matches!(
            intent.phase,
            SnapshotRecoveryPhase::PromotionDispatched | SnapshotRecoveryPhase::TargetPromoted
        )
    {
        return Err(DriverError::OperationOutcomeUnknown {
            source: Box::new(DriverError::Internal(
                "restore promotion may have changed the live database while its staging object remains; inspect the database before clearing this operation".into(),
            )),
        });
    }
    match (source_exists, safety_exists) {
        (false, true) => session.undo_live_rename(source, safety_copy, control).await?,
        (false, false) => {
            return Err(DriverError::PolicyDenied(format!(
                "the database {source} and its restore safety copy are both missing; check the server before retrying"
            )));
        }
        (true, true)
            if !staging_exists
                && matches!(
                    intent.phase,
                    SnapshotRecoveryPhase::PromotionDispatched | SnapshotRecoveryPhase::TargetPromoted
                ) =>
        {
            store
                .advance_intent(&intent.identity, intent.id, SnapshotRecoveryPhase::TargetPromoted)
                .await
                .map_err(storage_error)?;
            complete_staged_restore(session, store, intent, staging, safety_copy, control).await?;
            return Ok(true);
        }
        _ => {}
    }
    if staging_exists {
        session.discard(staging, control).await?;
    }
    Ok(false)
}
