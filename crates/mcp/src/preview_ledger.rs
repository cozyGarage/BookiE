use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};

use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::auth::TokenPermissions;

pub(crate) const PREVIEW_TTL: Duration = Duration::from_secs(300);
const MAX_OPEN_PREVIEWS: usize = 256;
const MAX_OPEN_PREVIEWS_PER_TOKEN: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PreviewBinding {
    pub sql_hash: [u8; 32],
    pub connection_id: Uuid,
    pub token_id: Uuid,
    pub permissions: TokenPermissions,
    pub epoch: Option<String>,
}

impl PreviewBinding {
    pub(crate) fn new(
        sql: &str,
        connection_id: Uuid,
        token_id: Uuid,
        permissions: TokenPermissions,
        epoch: Option<String>,
    ) -> Self {
        Self {
            sql_hash: Sha256::digest(sql.as_bytes()).into(),
            connection_id,
            token_id,
            permissions,
            epoch,
        }
    }
}

struct Entry {
    binding: PreviewBinding,
    expires_at: Instant,
}

#[derive(Default)]
pub(crate) struct PreviewLedger {
    entries: Mutex<HashMap<Uuid, Entry>>,
}

impl PreviewLedger {
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn issue(&self, binding: PreviewBinding) -> Uuid {
        self.issue_at(binding, Instant::now())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn issue_at(&self, binding: PreviewBinding, now: Instant) -> Uuid {
        let id = Uuid::new_v4();
        self.register_at(id, binding, now);
        id
    }

    pub(crate) fn register(&self, id: Uuid, binding: PreviewBinding) {
        self.register_at(id, binding, Instant::now());
    }

    fn register_at(&self, id: Uuid, binding: PreviewBinding, now: Instant) {
        let mut entries = self.entries.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        entries.retain(|_, entry| entry.expires_at > now);
        let own: Vec<(Uuid, Instant)> = entries
            .iter()
            .filter(|(_, entry)| entry.binding.token_id == binding.token_id)
            .map(|(id, entry)| (*id, entry.expires_at))
            .collect();
        if own.len() >= MAX_OPEN_PREVIEWS_PER_TOKEN
            && let Some((oldest, _)) = own.into_iter().min_by_key(|(_, expires_at)| *expires_at)
        {
            entries.remove(&oldest);
        }
        if entries.len() >= MAX_OPEN_PREVIEWS
            && let Some(oldest) = entries
                .iter()
                .min_by_key(|(_, entry)| entry.expires_at)
                .map(|(id, _)| *id)
        {
            entries.remove(&oldest);
        }
        entries.insert(
            id,
            Entry {
                binding,
                expires_at: now + PREVIEW_TTL,
            },
        );
    }

    pub(crate) fn is_open(&self, id: Uuid) -> bool {
        let entries = self.entries.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        entries.get(&id).is_some_and(|entry| entry.expires_at > Instant::now())
    }

    pub(crate) fn consume(&self, id: Uuid, presented: &PreviewBinding) -> bool {
        self.consume_at(id, presented, Instant::now())
    }

    pub(crate) fn consume_at(&self, id: Uuid, presented: &PreviewBinding, now: Instant) -> bool {
        let mut entries = self.entries.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(entry) = entries.remove(&id) else {
            return false;
        };
        entry.expires_at > now && entry.binding == *presented
    }

    #[cfg(test)]
    pub(crate) fn open_count(&self) -> usize {
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn binding(sql: &str) -> PreviewBinding {
        PreviewBinding::new(
            sql,
            Uuid::from_u128(1),
            Uuid::from_u128(2),
            TokenPermissions::ReadWrite,
            Some("epoch-a".into()),
        )
    }

    #[test]
    fn a_preview_commits_the_same_statement_once() {
        let ledger = PreviewLedger::default();
        let id = ledger.issue(binding("DELETE FROM t"));
        assert!(ledger.consume(id, &binding("DELETE FROM t")));
        assert!(
            !ledger.consume(id, &binding("DELETE FROM t")),
            "a preview id is single use"
        );
    }

    #[test]
    fn a_changed_statement_is_refused_and_still_spends_the_id() {
        let ledger = PreviewLedger::default();
        let id = ledger.issue(binding("DELETE FROM t WHERE id = 1"));
        assert!(!ledger.consume(id, &binding("DELETE FROM t")));
        assert!(
            !ledger.consume(id, &binding("DELETE FROM t WHERE id = 1")),
            "a failed attempt cannot be retried with the same id"
        );
    }

    #[test]
    fn another_connection_token_permission_or_session_is_refused() {
        let base = binding("UPDATE t SET v = 1");
        let others = [
            PreviewBinding {
                connection_id: Uuid::from_u128(9),
                ..base.clone()
            },
            PreviewBinding {
                token_id: Uuid::from_u128(9),
                ..base.clone()
            },
            PreviewBinding {
                permissions: TokenPermissions::ReadOnly,
                ..base.clone()
            },
            PreviewBinding {
                epoch: Some("epoch-b".into()),
                ..base.clone()
            },
            PreviewBinding {
                epoch: None,
                ..base.clone()
            },
        ];
        for other in others {
            let ledger = PreviewLedger::default();
            let id = ledger.issue(base.clone());
            assert!(!ledger.consume(id, &other), "{other:?}");
        }
    }

    #[test]
    fn an_unknown_id_is_refused() {
        assert!(!PreviewLedger::default().consume(Uuid::new_v4(), &binding("SELECT 1")));
    }

    #[test]
    fn a_preview_expires() {
        let ledger = PreviewLedger::default();
        let start = Instant::now();
        let id = ledger.issue_at(binding("DELETE FROM t"), start);
        assert!(!ledger.consume_at(id, &binding("DELETE FROM t"), start + PREVIEW_TTL));
        let fresh = ledger.issue_at(binding("DELETE FROM t"), start);
        assert!(ledger.consume_at(
            fresh,
            &binding("DELETE FROM t"),
            start + PREVIEW_TTL - Duration::from_secs(1)
        ));
    }

    #[test]
    fn one_token_cannot_push_out_another_tokens_pending_preview() {
        let ledger = PreviewLedger::default();
        let start = Instant::now();
        let victim = ledger.issue_at(binding("DELETE FROM t WHERE id = 1"), start);
        for index in 0..MAX_OPEN_PREVIEWS * 2 {
            let flood = PreviewBinding {
                token_id: Uuid::from_u128(77),
                ..binding(&format!("SELECT {index}"))
            };
            ledger.issue_at(flood, start);
        }
        assert!(
            ledger.consume_at(victim, &binding("DELETE FROM t WHERE id = 1"), start),
            "the other token's preview survives a flood"
        );
        assert_eq!(
            ledger.open_count(),
            MAX_OPEN_PREVIEWS_PER_TOKEN,
            "the flooding token is capped on its own"
        );
    }

    #[test]
    fn is_open_checks_without_spending_the_id() {
        let ledger = PreviewLedger::default();
        let id = ledger.issue(binding("DELETE FROM t"));
        assert!(ledger.is_open(id));
        assert!(ledger.is_open(id), "looking does not consume");
        assert!(!ledger.is_open(Uuid::new_v4()));
        assert!(ledger.consume(id, &binding("DELETE FROM t")));
        assert!(!ledger.is_open(id));
    }

    #[test]
    fn the_ledger_stays_bounded_and_drops_expired_previews_first() {
        let ledger = PreviewLedger::default();
        let start = Instant::now();
        for index in 0..MAX_OPEN_PREVIEWS + 40 {
            let own = PreviewBinding {
                token_id: Uuid::from_u128(1000 + index as u128),
                ..binding(&format!("DELETE FROM t WHERE id = {index}"))
            };
            ledger.issue_at(own, start);
        }
        assert_eq!(ledger.open_count(), MAX_OPEN_PREVIEWS);
        ledger.issue_at(binding("DELETE FROM t"), start + PREVIEW_TTL + Duration::from_secs(1));
        assert_eq!(ledger.open_count(), 1, "everything older had expired");
    }
}
