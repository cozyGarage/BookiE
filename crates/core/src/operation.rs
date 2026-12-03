use std::future::Future;
use std::time::Duration;

use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::DriverError;

#[derive(Clone, Debug)]
pub struct OperationControl {
    cancellation_token: CancellationToken,
    deadline: Option<Instant>,
    correlation: Option<uuid::Uuid>,
}

impl OperationControl {
    pub fn new(cancellation_token: CancellationToken, deadline: Option<Instant>) -> Self {
        Self {
            cancellation_token,
            deadline,
            correlation: None,
        }
    }

    pub fn with_correlation(mut self, correlation: uuid::Uuid) -> Self {
        self.correlation = Some(correlation);
        self
    }

    pub fn correlation(&self) -> Option<uuid::Uuid> {
        self.correlation
    }

    pub fn cancellation_token(&self) -> &CancellationToken {
        &self.cancellation_token
    }

    pub fn deadline(&self) -> Option<Instant> {
        self.deadline
    }

    pub fn with_timeout(timeout: Duration) -> Self {
        Self::new(CancellationToken::new(), Some(Instant::now() + timeout))
    }
}

pub const CONTROL_SETUP_TIMEOUT: Duration = Duration::from_secs(2);
pub const CANCELLATION_DISPATCH_TIMEOUT: Duration = Duration::from_secs(2);
pub const CANCELLATION_GRACE: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Interruption {
    Cancelled,
    TimedOut,
}

impl Interruption {
    pub fn into_error(self) -> DriverError {
        match self {
            Self::Cancelled => DriverError::Cancelled,
            Self::TimedOut => DriverError::TimedOut,
        }
    }
}

pub fn check_pre_dispatch(control: &OperationControl) -> Result<(), DriverError> {
    if control.cancellation_token.is_cancelled() {
        return Err(DriverError::Cancelled);
    }
    if control.deadline.is_some_and(|deadline| deadline <= Instant::now()) {
        return Err(DriverError::TimedOut);
    }
    Ok(())
}

pub async fn run_cancellable_setup<T>(
    operation: impl Future<Output = T>,
    control: &OperationControl,
) -> Result<T, DriverError> {
    check_pre_dispatch(control)?;
    match control.deadline {
        Some(deadline) => tokio::select! {
            biased;
            _ = control.cancellation_token.cancelled() => Err(DriverError::Cancelled),
            _ = tokio::time::sleep_until(deadline) => Err(DriverError::TimedOut),
            result = operation => Ok(result),
        },
        None => tokio::select! {
            biased;
            _ = control.cancellation_token.cancelled() => Err(DriverError::Cancelled),
            result = operation => Ok(result),
        },
    }
}

pub async fn run_controlled_setup<T, F>(operation: F, control: &OperationControl) -> Result<T, DriverError>
where
    F: Future<Output = T>,
{
    check_pre_dispatch(control)?;
    let ceiling = Instant::now() + CONTROL_SETUP_TIMEOUT;
    let setup_deadline = control.deadline.map_or(ceiling, |deadline| deadline.min(ceiling));
    tokio::select! {
        biased;
        _ = control.cancellation_token.cancelled() => Err(DriverError::Cancelled),
        _ = tokio::time::sleep_until(setup_deadline) => Err(DriverError::TimedOut),
        result = operation => Ok(result),
    }
}

/// Run `operation` and, if the caller cancels or the deadline passes,
/// ask the server to stop the statement through `cancellation` before
/// deciding the outcome. `confirms_cancellation` recognises the error
/// the engine reports for a statement it actually aborted; only that
/// error proves the interruption reached the database. Anything else,
/// including a cancellation request that never lands, yields
/// `OperationOutcomeUnknown`.
pub async fn run_server_cancellable<T, Op, Cancel>(
    operation: Op,
    cancellation: Cancel,
    confirms_cancellation: fn(&DriverError) -> bool,
    control: &OperationControl,
) -> Result<T, DriverError>
where
    Op: Future<Output = Result<T, DriverError>>,
    Cancel: Future<Output = Result<(), DriverError>>,
{
    run_server_cancellable_inner(operation, cancellation, confirms_cancellation, false, control).await
}

pub async fn run_server_cancellable_preserving_transaction_rollback<T, Op, Cancel>(
    operation: Op,
    cancellation: Cancel,
    confirms_cancellation: fn(&DriverError) -> bool,
    control: &OperationControl,
) -> Result<T, DriverError>
where
    Op: Future<Output = Result<T, DriverError>>,
    Cancel: Future<Output = Result<(), DriverError>>,
{
    run_server_cancellable_inner(operation, cancellation, confirms_cancellation, true, control).await
}

async fn run_server_cancellable_inner<T, Op, Cancel>(
    operation: Op,
    cancellation: Cancel,
    confirms_cancellation: fn(&DriverError) -> bool,
    preserve_transaction_rollback: bool,
    control: &OperationControl,
) -> Result<T, DriverError>
where
    Op: Future<Output = Result<T, DriverError>>,
    Cancel: Future<Output = Result<(), DriverError>>,
{
    check_pre_dispatch(control)?;
    let mut operation = Box::pin(operation);
    let interruption = match tokio::select! {
        biased;
        result = &mut operation => Ok(result),
        _ = control.cancellation_token.cancelled() => Err(Interruption::Cancelled),
        _ = wait_for_deadline(control.deadline) => Err(Interruption::TimedOut),
    } {
        Ok(result) => {
            return settle_noticed_stop(result, control, confirms_cancellation, preserve_transaction_rollback);
        }
        Err(interruption) => interruption,
    };

    let mut dispatch = Box::pin(tokio::time::timeout(CANCELLATION_DISPATCH_TIMEOUT, cancellation));
    let dispatch_result = tokio::select! {
        result = &mut operation => {
            if dispatch.await.is_err() {
                return Err(unknown_outcome(interruption.into_error()));
            }
            return classify_interrupted(result, interruption, confirms_cancellation, preserve_transaction_rollback);
        },
        result = &mut dispatch => result,
    };
    if dispatch_result.is_err() {
        return Err(unknown_outcome(interruption.into_error()));
    }
    match tokio::time::timeout(CANCELLATION_GRACE, &mut operation).await {
        Ok(result) => classify_interrupted(
            result,
            interruption,
            confirms_cancellation,
            preserve_transaction_rollback,
        ),
        Err(_) => Err(unknown_outcome(interruption.into_error())),
    }
}

fn settle_noticed_stop<T>(
    result: Result<T, DriverError>,
    control: &OperationControl,
    confirms_cancellation: fn(&DriverError) -> bool,
    preserve_transaction_rollback: bool,
) -> Result<T, DriverError> {
    match result {
        Err(error) if control.cancellation_token.is_cancelled() && confirms_cancellation(&error) => Err(
            confirmed_interruption(error, Interruption::Cancelled, preserve_transaction_rollback),
        ),
        other => other,
    }
}

fn classify_interrupted<T>(
    result: Result<T, DriverError>,
    interruption: Interruption,
    confirms_cancellation: fn(&DriverError) -> bool,
    preserve_transaction_rollback: bool,
) -> Result<T, DriverError> {
    match result {
        Ok(_) => Err(unknown_outcome(interruption.into_error())),
        Err(error) if confirms_cancellation(&error) => Err(confirmed_interruption(
            error,
            interruption,
            preserve_transaction_rollback,
        )),
        Err(error) => Err(unknown_outcome(error)),
    }
}

fn confirmed_interruption(
    error: DriverError,
    interruption: Interruption,
    preserve_transaction_rollback: bool,
) -> DriverError {
    match (error, preserve_transaction_rollback) {
        (DriverError::Transaction { statement_index, .. }, true) => DriverError::Transaction {
            statement_index,
            source: Box::new(interruption.into_error()),
        },
        _ => interruption.into_error(),
    }
}

async fn wait_for_deadline(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}

pub async fn run_controlled<T, F>(operation: F, control: &OperationControl) -> Result<T, DriverError>
where
    F: Future<Output = Result<T, DriverError>>,
{
    if control.cancellation_token.is_cancelled() {
        return Err(DriverError::Cancelled);
    }

    if control.deadline.is_some_and(|deadline| deadline <= Instant::now()) {
        return Err(DriverError::TimedOut);
    }

    match control.deadline {
        Some(deadline) => {
            tokio::select! {
                biased;
                _ = control.cancellation_token.cancelled() => Err(unknown_outcome(DriverError::Cancelled)),
                _ = tokio::time::sleep_until(deadline) => Err(unknown_outcome(DriverError::TimedOut)),
                result = operation => result,
            }
        }
        None => {
            tokio::select! {
                biased;
                _ = control.cancellation_token.cancelled() => Err(unknown_outcome(DriverError::Cancelled)),
                result = operation => result,
            }
        }
    }
}

fn unknown_outcome(interruption: DriverError) -> DriverError {
    DriverError::OperationOutcomeUnknown {
        source: Box::new(interruption),
    }
}

#[cfg(test)]
#[path = "operation_tests.rs"]
mod tests;
