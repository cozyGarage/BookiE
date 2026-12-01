use std::sync::Arc;

use async_trait::async_trait;
use bookie_core::{
    Connection, DriverError, OperationControl, QueryCursorId, QueryCursorPage, QueryResultBatch, Session,
    SessionCommitOutcome, TableInfo, Value,
};
use uuid::Uuid;

use bookie_policy::{AuditReceipt, Audited, AuditedSession, PolicyGuard};

mod cursor_page;
pub use cursor_page::{
    CursorPageError, CursorStreamFailure, CursorStreamResult, CursorStreamTerminal, RetainedCursorPage,
    SpooledCursorPage, spool_retained_page, stream_cursor_pages, wait_for_stream_ack,
};

#[derive(Clone)]
pub struct SharedSession {
    inner: Arc<SharedSessionInner>,
}

struct SharedSessionInner {
    session: Arc<tokio::sync::Mutex<Option<SessionHandle>>>,
    retired: tokio_util::sync::CancellationToken,
    cursor_active: std::sync::atomic::AtomicBool,
    cursor_finished: tokio::sync::Notify,
}

impl SharedSession {
    pub fn new(session: Option<SessionHandle>) -> Self {
        Self {
            inner: Arc::new(SharedSessionInner {
                session: Arc::new(tokio::sync::Mutex::new(session)),
                retired: tokio_util::sync::CancellationToken::new(),
                cursor_active: std::sync::atomic::AtomicBool::new(false),
                cursor_finished: tokio::sync::Notify::new(),
            }),
        }
    }

    pub fn ptr_eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }

    pub async fn lock(&self) -> tokio::sync::MutexGuard<'_, Option<SessionHandle>> {
        loop {
            let notified = self.inner.cursor_finished.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let mut guard = self.inner.session.lock().await;
            if !self.inner.cursor_active.load(std::sync::atomic::Ordering::Acquire) {
                self.clear_retired(&mut guard);
                return guard;
            }
            drop(guard);
            notified.await;
        }
    }

    pub fn try_is_closed(&self) -> Option<bool> {
        self.inner.session.try_lock().ok().map(|guard| guard.is_none())
    }

    pub fn try_lock_owned(&self) -> Option<tokio::sync::OwnedMutexGuard<Option<SessionHandle>>> {
        if self.inner.retired.is_cancelled() {
            return None;
        }
        let guard = self.inner.session.clone().try_lock_owned().ok()?;
        (!self.inner.retired.is_cancelled() && !self.inner.cursor_active.load(std::sync::atomic::Ordering::Acquire))
            .then_some(guard)
    }

    fn clear_retired(&self, guard: &mut Option<SessionHandle>) {
        if self.inner.retired.is_cancelled()
            && let Some(session) = guard.take()
        {
            tokio::spawn(async move {
                if let Err(error) = Box::new(session).close().await {
                    crate::driver_diagnostics::warn_driver_cleanup(&error, "session_close");
                }
            });
        }
    }

    fn retire(&self) {
        if self.inner.retired.is_cancelled() {
            return;
        }
        self.inner.retired.cancel();
        let shared = self.clone();
        tokio::spawn(async move {
            let session = shared.inner.session.lock().await.take();
            if let Some(session) = session
                && let Err(error) = Box::new(session).close().await
            {
                crate::driver_diagnostics::warn_driver_cleanup(&error, "session_close");
            }
        });
    }
}

pub async fn lock_session<'a>(
    shared: &'a SharedSession,
    control: &OperationControl,
) -> Result<tokio::sync::MutexGuard<'a, Option<SessionHandle>>, DriverError> {
    bookie_core::check_pre_dispatch(control)?;
    tokio::select! {
        biased;
        _ = shared.inner.retired.cancelled() => Err(retired_session_error()),
        _ = control.cancellation_token().cancelled() => Err(DriverError::Cancelled),
        _ = async {
            match control.deadline() {
                Some(deadline) => tokio::time::sleep_until(deadline).await,
                None => std::future::pending().await,
            }
        } => Err(DriverError::TimedOut),
        guard = shared.lock() => {
            if shared.inner.retired.is_cancelled() {
                Err(retired_session_error())
            } else {
                Ok(guard)
            }
        },
    }
}

async fn lock_cursor_session<'a>(
    shared: &'a SharedSession,
    control: &OperationControl,
) -> Result<tokio::sync::MutexGuard<'a, Option<SessionHandle>>, DriverError> {
    bookie_core::check_pre_dispatch(control)?;
    tokio::select! {
        biased;
        _ = shared.inner.retired.cancelled() => Err(retired_session_error()),
        _ = control.cancellation_token().cancelled() => Err(DriverError::Cancelled),
        _ = async {
            match control.deadline() {
                Some(deadline) => tokio::time::sleep_until(deadline).await,
                None => std::future::pending().await,
            }
        } => Err(DriverError::TimedOut),
        guard = shared.inner.session.lock() => Ok(guard),
    }
}

pub enum SessionHandle {
    Audited(AuditedSession),
    Plain(Box<dyn Session>),
}

impl AsMut<dyn Session> for SessionHandle {
    fn as_mut(&mut self) -> &mut (dyn Session + 'static) {
        self
    }
}

impl SessionHandle {
    pub fn plain(session: Box<dyn Session>) -> Self {
        Self::Plain(session)
    }

    pub async fn query_result_sets_with_audit(
        &mut self,
        sql: &str,
        params: &[Value],
        control: &OperationControl,
    ) -> Audited<QueryResultBatch> {
        match self {
            Self::Audited(session) => {
                session
                    .query_result_sets_params_controlled_with_audit(sql, params, control)
                    .await
            }
            Self::Plain(session) => Audited {
                result: session.query_result_sets_params_controlled(sql, params, control).await,
                audit_receipts: Vec::new(),
            },
        }
    }

    pub async fn open_cursor_with_audit(
        &mut self,
        sql: &str,
        params: &[Value],
        control: &OperationControl,
    ) -> Audited<QueryCursorId> {
        match self {
            Self::Audited(session) => {
                session
                    .open_query_cursor_controlled_with_audit(sql, params, control)
                    .await
            }
            Self::Plain(session) => Audited {
                result: session.open_query_cursor_controlled(sql, params, control).await,
                audit_receipts: Vec::new(),
            },
        }
    }

    pub async fn fetch_cursor_with_audit(
        &mut self,
        cursor_id: QueryCursorId,
        control: &OperationControl,
    ) -> Audited<QueryCursorPage> {
        match self {
            Self::Audited(session) => {
                session
                    .fetch_query_cursor_page_controlled_with_audit(cursor_id, control)
                    .await
            }
            Self::Plain(session) => Audited {
                result: session.fetch_query_cursor_page_controlled(cursor_id, control).await,
                audit_receipts: Vec::new(),
            },
        }
    }

    pub async fn close_cursor_with_audit(
        &mut self,
        cursor_id: QueryCursorId,
        control: &OperationControl,
    ) -> Audited<()> {
        match self {
            Self::Audited(session) => {
                session
                    .close_query_cursor_controlled_with_audit(cursor_id, control)
                    .await
            }
            Self::Plain(session) => Audited {
                result: session.close_query_cursor_controlled(cursor_id, control).await,
                audit_receipts: Vec::new(),
            },
        }
    }
}

#[async_trait]
impl Session for SessionHandle {
    async fn list_temporary_tables_controlled(
        &mut self,
        control: &OperationControl,
    ) -> Result<Vec<TableInfo>, DriverError> {
        match self {
            Self::Audited(session) => session.list_temporary_tables_controlled(control).await,
            Self::Plain(session) => session.list_temporary_tables_controlled(control).await,
        }
    }

    async fn query_params_controlled(
        &mut self,
        sql: &str,
        params: &[Value],
        control: &OperationControl,
    ) -> Result<bookie_core::QueryResult, DriverError> {
        match self {
            Self::Audited(session) => session.query_params_controlled(sql, params, control).await,
            Self::Plain(session) => session.query_params_controlled(sql, params, control).await,
        }
    }

    async fn commit_controlled(&mut self, control: &OperationControl) -> Result<SessionCommitOutcome, DriverError> {
        match self {
            Self::Audited(session) => session.commit_controlled(control).await,
            Self::Plain(session) => session.commit_controlled(control).await,
        }
    }

    async fn query_result_sets_params_controlled(
        &mut self,
        sql: &str,
        params: &[Value],
        control: &OperationControl,
    ) -> Result<QueryResultBatch, DriverError> {
        self.query_result_sets_with_audit(sql, params, control).await.result
    }

    async fn open_query_cursor_controlled(
        &mut self,
        sql: &str,
        params: &[Value],
        control: &OperationControl,
    ) -> Result<QueryCursorId, DriverError> {
        self.open_cursor_with_audit(sql, params, control).await.result
    }

    async fn fetch_query_cursor_page_controlled(
        &mut self,
        cursor_id: QueryCursorId,
        control: &OperationControl,
    ) -> Result<QueryCursorPage, DriverError> {
        self.fetch_cursor_with_audit(cursor_id, control).await.result
    }

    async fn close_query_cursor_controlled(
        &mut self,
        cursor_id: QueryCursorId,
        control: &OperationControl,
    ) -> Result<(), DriverError> {
        self.close_cursor_with_audit(cursor_id, control).await.result
    }

    async fn fetch_completion_columns_controlled(
        &mut self,
        schema: Option<&str>,
        table: &str,
        control: &OperationControl,
    ) -> Result<Vec<String>, DriverError> {
        match self {
            Self::Audited(session) => {
                session
                    .fetch_completion_columns_controlled(schema, table, control)
                    .await
            }
            Self::Plain(session) => {
                session
                    .fetch_completion_columns_controlled(schema, table, control)
                    .await
            }
        }
    }

    async fn lexical_settings_controlled(
        &mut self,
        control: &OperationControl,
    ) -> Result<Option<bookie_core::sql_syntax::script::LexicalSettings>, DriverError> {
        match self {
            Self::Audited(session) => session.lexical_settings_controlled(control).await,
            Self::Plain(session) => session.lexical_settings_controlled(control).await,
        }
    }

    fn is_usable(&self) -> bool {
        match self {
            Self::Audited(session) => session.is_usable(),
            Self::Plain(session) => session.is_usable(),
        }
    }

    fn transaction_open(&self) -> bool {
        match self {
            Self::Audited(session) => session.transaction_open(),
            Self::Plain(session) => session.transaction_open(),
        }
    }

    async fn close(self: Box<Self>) -> Result<(), DriverError> {
        match *self {
            Self::Audited(session) => Box::new(session).close().await,
            Self::Plain(session) => session.close().await,
        }
    }
}

pub async fn close_for_teardown(shared: SharedSession) -> Result<(), DriverError> {
    let session = shared.lock().await.take();
    match session {
        Some(session) => Box::new(session).close().await,
        None => Ok(()),
    }
}

#[derive(Clone)]
pub enum StatementTarget {
    Pool(Arc<dyn Connection>),
    GuardedPool(Arc<PolicyGuard>),
    Session { id: Uuid, shared: SharedSession },
    Retired { id: Uuid },
}

pub struct StatementCursor {
    pub target: StatementTarget,
    pub id: QueryCursorId,
    pub owned_session: bool,
    reserved: bool,
    runtime: Option<tokio::runtime::Handle>,
}

impl Drop for StatementCursor {
    fn drop(&mut self) {
        if self.reserved
            && let StatementTarget::Session { shared, .. } = &self.target
        {
            shared.inner.retired.cancel();
            if let Some(runtime) = &self.runtime {
                let session_shared = shared.clone();
                runtime.spawn(async move {
                    let session = session_shared.inner.session.lock().await.take();
                    if let Some(session) = session
                        && let Err(error) = Box::new(session).close().await
                    {
                        crate::driver_diagnostics::warn_driver_cleanup(&error, "session_close");
                    }
                });
            }
            shared
                .inner
                .cursor_active
                .store(false, std::sync::atomic::Ordering::Release);
            shared.inner.cursor_finished.notify_waiters();
        }
    }
}

impl StatementCursor {
    pub async fn fetch_page_with_audit(&self, control: &OperationControl) -> Audited<QueryCursorPage> {
        self.fetch_page_with_dispatch(control).await.0
    }

    async fn fetch_page_with_dispatch(&self, control: &OperationControl) -> (Audited<QueryCursorPage>, bool) {
        let StatementTarget::Session { shared, .. } = &self.target else {
            return (
                audited_error(DriverError::Internal("cursor target is not a session".into())),
                false,
            );
        };
        let mut session = match lock_cursor_session(shared, control).await {
            Ok(session) => session,
            Err(error) => return (audited_error(error), false),
        };
        match session.as_mut() {
            Some(session) => (session.fetch_cursor_with_audit(self.id, control).await, true),
            None => (
                audited_error(DriverError::Unsupported("the cursor session was closed".into())),
                true,
            ),
        }
    }

    pub async fn finish_with_audit(mut self, close_cursor: bool) -> Audited<()> {
        let StatementTarget::Session { shared, .. } = &self.target else {
            return audited_error(DriverError::Internal("cursor target is not a session".into()));
        };
        let control = OperationControl::with_timeout(std::time::Duration::from_secs(10));
        let mut guard = match lock_cursor_session(shared, &control).await {
            Ok(guard) => guard,
            Err(error) => {
                shared.retire();
                return audited_error(error);
            }
        };
        let Some(session) = guard.as_mut() else {
            return audited_error(DriverError::Unsupported("the session was closed".into()));
        };
        let mut audit_receipts = Vec::new();
        let close = if close_cursor {
            let closed = session.close_cursor_with_audit(self.id, &control).await;
            merge_audit_receipts(&mut audit_receipts, closed.audit_receipts);
            closed.result
        } else {
            Ok(())
        };
        let rollback_control = OperationControl::with_timeout(std::time::Duration::from_secs(10));
        let rollback = if session.is_usable() {
            session
                .query_result_sets_with_audit("ROLLBACK", &[], &rollback_control)
                .await
        } else {
            audited_error(retired_session_error())
        };
        merge_audit_receipts(&mut audit_receipts, rollback.audit_receipts);
        let detached = if self.owned_session || rollback.result.is_err() {
            guard.take()
        } else {
            None
        };
        self.reserved = false;
        shared
            .inner
            .cursor_active
            .store(false, std::sync::atomic::Ordering::Release);
        shared.inner.cursor_finished.notify_waiters();
        drop(guard);
        let session_close = match detached {
            Some(session) => Box::new(session).close().await,
            None => Ok(()),
        };
        Audited {
            result: close.and(rollback.result.map(|_| ())).and(session_close),
            audit_receipts,
        }
    }

    pub async fn finish(self, close_cursor: bool) -> Result<(), DriverError> {
        self.finish_with_audit(close_cursor).await.result
    }
}

impl StatementTarget {
    pub async fn open_query_cursor_with_audit(
        &self,
        sql: &str,
        params: &[Value],
        control: &OperationControl,
    ) -> Audited<Option<StatementCursor>> {
        let (target, owned_session) = match self.cursor_target(control).await {
            Ok(Some(target)) => target,
            Ok(None) => return audited_ok(None),
            Err(error) => return audited_error(error),
        };
        open_query_cursor_on_target(target, owned_session, sql, params, control).await
    }

    async fn cursor_target(&self, control: &OperationControl) -> Result<Option<(StatementTarget, bool)>, DriverError> {
        match self {
            Self::Pool(connection) => {
                let session = cursor_page::wait_for_stream_control(control, connection.open_session()).await??;
                let shared = crate::interactive_session::SharedSession::new(Some(SessionHandle::plain(session)));
                Ok(Some((
                    Self::Session {
                        id: Uuid::new_v4(),
                        shared,
                    },
                    true,
                )))
            }
            Self::GuardedPool(guard) => {
                let session = cursor_page::wait_for_stream_control(control, guard.open_session_with_audit()).await??;
                let shared = crate::interactive_session::SharedSession::new(Some(SessionHandle::Audited(session)));
                Ok(Some((
                    Self::Session {
                        id: Uuid::new_v4(),
                        shared,
                    },
                    true,
                )))
            }
            Self::Session { shared, .. } => {
                let session = lock_session(shared, control).await?;
                if session
                    .as_ref()
                    .is_none_or(|session| session.transaction_open() || !session.is_usable())
                {
                    return Ok(None);
                }
                Ok(Some((self.clone(), false)))
            }
            Self::Retired { .. } => Err(retired_session_error()),
        }
    }

    pub async fn query(
        &self,
        sql: &str,
        params: &[Value],
        control: &OperationControl,
    ) -> Result<QueryResultBatch, DriverError> {
        self.query_with_audit(sql, params, control).await.result
    }

    pub async fn query_with_audit(
        &self,
        sql: &str,
        params: &[Value],
        control: &OperationControl,
    ) -> Audited<QueryResultBatch> {
        match self {
            Self::Pool(connection) => Audited {
                result: connection.query_result_sets_controlled(sql, params, control).await,
                audit_receipts: Vec::new(),
            },
            Self::GuardedPool(guard) => {
                guard
                    .query_result_sets_controlled_with_audit(sql, params, control)
                    .await
            }
            Self::Session { shared, .. } => match lock_session(shared, control).await {
                Ok(mut guard) => match guard.as_mut() {
                    Some(session) if session.is_usable() => {
                        session.query_result_sets_with_audit(sql, params, control).await
                    }
                    Some(_) => audited_error(retired_session_error()),
                    None => audited_error(DriverError::Unsupported("the session was closed".into())),
                },
                Err(error) => audited_error(error),
            },
            Self::Retired { .. } => audited_error(retired_session_error()),
        }
    }

    pub async fn lexical_settings(
        &self,
        control: &OperationControl,
    ) -> Result<Option<bookie_core::sql_syntax::script::LexicalSettings>, DriverError> {
        match self {
            Self::Pool(connection) => connection.lexical_settings_controlled(control).await,
            Self::GuardedPool(guard) => guard.lexical_settings_controlled(control).await,
            Self::Session { shared, .. } => match lock_session(shared, control).await?.as_mut() {
                Some(session) if session.is_usable() => session.lexical_settings_controlled(control).await,
                Some(_) => Err(retired_session_error()),
                None => Err(DriverError::Unsupported("the session was closed".into())),
            },
            Self::Retired { .. } => Err(retired_session_error()),
        }
    }

    pub async fn session_state(&self) -> Option<(Uuid, bool, bool)> {
        match self {
            Self::Pool(_) | Self::GuardedPool(_) => None,
            Self::Retired { id } => Some((*id, false, false)),
            Self::Session { id, shared } => {
                let session = shared.lock().await;
                Some(match session.as_ref() {
                    Some(session) => (*id, session.transaction_open(), session.is_usable()),
                    None => (*id, false, false),
                })
            }
        }
    }
}

pub async fn open_query_cursor_on_target(
    target: StatementTarget,
    owned_session: bool,
    sql: &str,
    params: &[Value],
    control: &OperationControl,
) -> Audited<Option<StatementCursor>> {
    let StatementTarget::Session { shared, .. } = &target else {
        return audited_error(DriverError::Internal("cursor target is not a session".into()));
    };
    let mut guard = match lock_session(shared, control).await {
        Ok(guard) => guard,
        Err(error) => {
            if owned_session && let Err(cleanup_error) = close_for_teardown(shared.clone()).await {
                crate::driver_diagnostics::warn_driver_cleanup(&cleanup_error, "setup_close");
            }
            return audited_error(error);
        }
    };
    if guard.as_ref().is_none_or(|session| !session.is_usable()) {
        let detached = if owned_session { guard.take() } else { None };
        drop(guard);
        if let Some(session) = detached
            && let Err(error) = Box::new(session).close().await
        {
            crate::driver_diagnostics::warn_driver_cleanup(&error, "setup_close");
        }
        return audited_error(retired_session_error());
    }
    let Some(session) = guard.as_mut() else {
        return audited_error(retired_session_error());
    };
    if !owned_session && session.transaction_open() {
        return audited_ok(None);
    }
    let begin = session
        .query_result_sets_with_audit("BEGIN READ ONLY ISOLATION LEVEL REPEATABLE READ", &[], control)
        .await;
    let mut audit_receipts = begin.audit_receipts;
    let (cursor, begin_succeeded) = match begin.result {
        Ok(_) => {
            let cursor = session.open_cursor_with_audit(sql, params, control).await;
            merge_audit_receipts(&mut audit_receipts, cursor.audit_receipts);
            (cursor.result, true)
        }
        Err(error) => (Err(error), false),
    };
    match cursor {
        Ok(id) => {
            shared
                .inner
                .cursor_active
                .store(true, std::sync::atomic::Ordering::Release);
            drop(guard);
            Audited {
                result: Ok(Some(StatementCursor {
                    target,
                    id,
                    owned_session,
                    reserved: true,
                    runtime: Some(tokio::runtime::Handle::current()),
                })),
                audit_receipts,
            }
        }
        Err(error) => {
            let rollback_control = OperationControl::with_timeout(std::time::Duration::from_secs(10));
            let rollback = session
                .query_result_sets_with_audit("ROLLBACK", &[], &rollback_control)
                .await;
            merge_audit_receipts(&mut audit_receipts, rollback.audit_receipts);
            let close_session = owned_session || rollback.result.is_err();
            let detached = if close_session { guard.take() } else { None };
            drop(guard);
            let close = match detached {
                Some(session) => Box::new(session).close().await,
                None => Ok(()),
            };
            Audited {
                result: if let Err(rollback_error) = rollback.result {
                    Err(DriverError::TransactionRollbackFailed {
                        statement_index: 0,
                        source: Box::new(error),
                        rollback_error: Box::new(rollback_error),
                    })
                } else if let Err(close_error) = close {
                    Err(close_error)
                } else if begin_succeeded && matches!(error, DriverError::Unsupported(_)) {
                    Ok(None)
                } else {
                    Err(error)
                },
                audit_receipts,
            }
        }
    }
}

pub fn retired_session_error() -> DriverError {
    DriverError::Unsupported("the editor session was retired; reopen Session before running more SQL".into())
}

pub fn audited_ok<T>(value: T) -> Audited<T> {
    Audited {
        result: Ok(value),
        audit_receipts: Vec::new(),
    }
}

pub fn audited_error<T>(error: DriverError) -> Audited<T> {
    Audited {
        result: Err(error),
        audit_receipts: Vec::new(),
    }
}

pub fn merge_audit_receipts(target: &mut Vec<AuditReceipt>, incoming: Vec<AuditReceipt>) {
    for receipt in incoming {
        if !target.contains(&receipt) {
            target.push(receipt);
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum CommitSessionError {
    #[error("commit was not sent: {0}")]
    BeforeDispatch(DriverError),
    #[error(transparent)]
    Session(DriverError),
}

impl CommitSessionError {
    pub fn into_driver_error(self) -> DriverError {
        match self {
            Self::BeforeDispatch(error) | Self::Session(error) => error,
        }
    }
}

pub async fn commit_session(shared: &SharedSession) -> Result<SessionCommitOutcome, DriverError> {
    commit_session_detailed(shared)
        .await
        .map_err(CommitSessionError::into_driver_error)
}

pub async fn commit_session_detailed(shared: &SharedSession) -> Result<SessionCommitOutcome, CommitSessionError> {
    let control = OperationControl::with_timeout(std::time::Duration::from_secs(30));
    commit_session_controlled(shared, &control).await
}

async fn commit_session_controlled(
    shared: &SharedSession,
    control: &OperationControl,
) -> Result<SessionCommitOutcome, CommitSessionError> {
    let mut guard = lock_session(shared, control)
        .await
        .map_err(CommitSessionError::BeforeDispatch)?;
    let session = guard
        .as_mut()
        .ok_or_else(|| CommitSessionError::Session(DriverError::Unsupported("the session was closed".into())))?;
    session
        .commit_controlled(control)
        .await
        .map_err(CommitSessionError::Session)
}

pub async fn rollback_and_close(shared: &SharedSession) -> Result<(), DriverError> {
    let Some(mut session) = shared.lock().await.take() else {
        return Err(DriverError::Unsupported("the session was closed".into()));
    };
    if !session.is_usable() {
        return Box::new(session).close().await;
    }
    let control = OperationControl::with_timeout(std::time::Duration::from_secs(30));
    let rollback = session.query_params_controlled("ROLLBACK", &[], &control).await;
    let close = Box::new(session).close().await;
    match (rollback, close) {
        (Err(error), _) => Err(error),
        (Ok(_), result) => result,
    }
}
