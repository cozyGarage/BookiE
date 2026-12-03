use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::classify::StatementFacts;
use crate::principal::Principal;
use bookie_core::Environment;
use tokio_util::sync::CancellationToken;

pub const MAX_APPROVAL_SQL_CHARS: usize = 16_384;

pub fn sql_is_reviewable(sql: &str) -> bool {
    sql.chars().count() <= MAX_APPROVAL_SQL_CHARS && !sql.chars().any(is_unreviewable_character)
}

fn is_unreviewable_character(character: char) -> bool {
    (character.is_control() && !matches!(character, '\n' | '\r' | '\t'))
        || is_default_ignorable_code_point(character)
        || matches!(character, '\u{2028}'..='\u{2029}' | '\u{FFF9}'..='\u{FFFB}')
}

fn is_default_ignorable_code_point(character: char) -> bool {
    matches!(
        character,
        '\u{00AD}'
            | '\u{034F}'
            | '\u{061C}'
            | '\u{115F}'..='\u{1160}'
            | '\u{17B4}'..='\u{17B5}'
            | '\u{180B}'..='\u{180F}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{206F}'
            | '\u{3164}'
            | '\u{FE00}'..='\u{FE0F}'
            | '\u{FEFF}'
            | '\u{FFA0}'
            | '\u{FFF0}'..='\u{FFF8}'
            | '\u{1BCA0}'..='\u{1BCA3}'
            | '\u{1D173}'..='\u{1D17A}'
            | '\u{E0000}'..='\u{E0FFF}'
    )
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApprovalRequest {
    pub principal: Principal,
    pub environment: Environment,
    pub connection_id: Uuid,
    pub connection_name: String,
    pub sql: String,
    pub facts: StatementFacts,
    pub rule: String,
    pub reason: String,
    pub preview: Option<String>,
    pub estimated_rows: Option<u64>,
    /// Runtime-only cancellation scope for interactive approval UI.
    #[serde(skip)]
    pub cancellation: Option<CancellationToken>,
    #[serde(skip)]
    pub row_count: Option<tokio::sync::watch::Receiver<Option<u64>>>,
    #[serde(default = "rememberable_default")]
    pub allow_remember: bool,
}

fn rememberable_default() -> bool {
    true
}

impl ApprovalRequest {
    pub fn may_be_remembered(&self) -> bool {
        self.allow_remember
            && self.environment != Environment::Prod
            && matches!(self.principal, Principal::Human { .. })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalOutcome {
    AllowOnce,
    Deny,
    AllowAndRemember,
    UsedGrant,
}

#[async_trait]
pub trait ApprovalSink: Send + Sync {
    async fn request(&self, req: ApprovalRequest) -> ApprovalOutcome;
}

/// Always allows. Tests may use this to isolate policy decisions from UI.
pub struct AutoApproveSink;

#[async_trait]
impl ApprovalSink for AutoApproveSink {
    async fn request(&self, _req: ApprovalRequest) -> ApprovalOutcome {
        ApprovalOutcome::AllowOnce
    }
}

/// Always denies RequireApproval. Default for headless agentd without a
/// configured interactive strategy.
pub struct DenyApprovalSink;

#[async_trait]
impl ApprovalSink for DenyApprovalSink {
    async fn request(&self, _req: ApprovalRequest) -> ApprovalOutcome {
        ApprovalOutcome::Deny
    }
}

pub struct ReviewableApprovalSink<S> {
    inner: S,
}

impl<S: ApprovalSink> ReviewableApprovalSink<S> {
    pub fn new(inner: S) -> Self {
        Self { inner }
    }
}

#[async_trait]
impl<S: ApprovalSink> ApprovalSink for ReviewableApprovalSink<S> {
    async fn request(&self, req: ApprovalRequest) -> ApprovalOutcome {
        if !sql_is_reviewable(&req.sql) {
            return ApprovalOutcome::Deny;
        }
        self.inner.request(req).await
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalGrant {
    pub connection_id: Uuid,
    pub connection_name: String,
    pub rule: String,
    pub principal: Principal,
}

#[derive(Debug, Default)]
pub struct ApprovalGrants {
    grants: std::sync::Mutex<Vec<ApprovalGrant>>,
}

impl ApprovalGrants {
    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<ApprovalGrant>> {
        self.grants.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn list(&self) -> Vec<ApprovalGrant> {
        self.lock().clone()
    }

    pub fn revoke(&self, grant: &ApprovalGrant) -> bool {
        let mut grants = self.lock();
        let before = grants.len();
        grants.retain(|existing| existing != grant);
        grants.len() != before
    }

    pub fn revoke_connection(&self, connection_id: Uuid) {
        self.lock().retain(|grant| grant.connection_id != connection_id);
    }

    fn covers(&self, grant: &ApprovalGrant) -> bool {
        self.lock().contains(grant)
    }

    pub(crate) fn add(&self, grant: ApprovalGrant) {
        let mut grants = self.lock();
        if !grants.contains(&grant) {
            grants.push(grant);
        }
    }
}

fn grant_for(req: &ApprovalRequest) -> ApprovalGrant {
    ApprovalGrant {
        connection_id: req.connection_id,
        connection_name: req.connection_name.clone(),
        rule: req.rule.clone(),
        principal: req.principal.clone(),
    }
}

pub struct RememberingApprovalSink<S> {
    inner: S,
    grants: std::sync::Arc<ApprovalGrants>,
}

impl<S: ApprovalSink> RememberingApprovalSink<S> {
    pub fn new(inner: S, grants: std::sync::Arc<ApprovalGrants>) -> Self {
        Self { inner, grants }
    }
}

#[async_trait]
impl<S: ApprovalSink> ApprovalSink for RememberingApprovalSink<S> {
    async fn request(&self, req: ApprovalRequest) -> ApprovalOutcome {
        let may_remember = req.may_be_remembered();
        let grant = grant_for(&req);
        if may_remember && self.grants.covers(&grant) {
            return ApprovalOutcome::UsedGrant;
        }
        match self.inner.request(req).await {
            ApprovalOutcome::AllowAndRemember if may_remember => {
                self.grants.add(grant);
                ApprovalOutcome::AllowAndRemember
            }
            ApprovalOutcome::AllowAndRemember | ApprovalOutcome::UsedGrant => ApprovalOutcome::AllowOnce,
            other => other,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(principal: Principal, environment: Environment) -> ApprovalRequest {
        ApprovalRequest {
            principal,
            environment,
            connection_id: Uuid::nil(),
            connection_name: "db".into(),
            sql: "DELETE FROM t".into(),
            facts: StatementFacts::unparseable("test"),
            rule: "rule".into(),
            reason: "reason".into(),
            preview: None,
            estimated_rows: None,
            cancellation: None,
            row_count: None,
            allow_remember: true,
        }
    }

    struct CountingSink(std::sync::Arc<std::sync::atomic::AtomicUsize>);

    #[async_trait]
    impl ApprovalSink for CountingSink {
        async fn request(&self, _req: ApprovalRequest) -> ApprovalOutcome {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            ApprovalOutcome::AllowOnce
        }
    }

    #[tokio::test]
    async fn an_unreviewable_statement_never_reaches_the_inner_sink() {
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let sink = ReviewableApprovalSink::new(CountingSink(calls.clone()));
        let mut long = request(Principal::human_gui(), Environment::Local);
        long.sql = "x".repeat(MAX_APPROVAL_SQL_CHARS + 1);
        let mut hidden = request(Principal::human_gui(), Environment::Local);
        hidden.sql = "SELECT 1\u{202E}; DROP TABLE t".into();
        assert_eq!(sink.request(long).await, ApprovalOutcome::Deny);
        assert_eq!(sink.request(hidden).await, ApprovalOutcome::Deny);
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0);
        let fine = request(Principal::human_gui(), Environment::Local);
        assert_eq!(sink.request(fine).await, ApprovalOutcome::AllowOnce);
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[test]
    fn only_a_person_outside_production_is_offered_remember() {
        let agent = || Principal::Agent {
            token: "token".into(),
            client: None,
            model: None,
        };
        assert!(request(Principal::human_gui(), Environment::Local).may_be_remembered());
        assert!(request(Principal::human_gui(), Environment::Staging).may_be_remembered());
        let mut once = request(Principal::human_gui(), Environment::Local);
        once.allow_remember = false;
        assert!(!once.may_be_remembered());
        assert!(!request(Principal::human_gui(), Environment::Prod).may_be_remembered());
        assert!(!request(agent(), Environment::Local).may_be_remembered());
        assert!(!request(agent(), Environment::Prod).may_be_remembered());
    }
}
