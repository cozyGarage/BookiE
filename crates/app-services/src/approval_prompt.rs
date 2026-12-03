use std::time::Duration;

use async_trait::async_trait;
pub use bookie_policy::{ApprovalOutcome, ApprovalRequest, Principal};
use bookie_policy::{ApprovalSink, ReviewableApprovalSink};
use tokio::sync::{mpsc, oneshot};

pub const APPROVAL_TIMEOUT: Duration = Duration::from_secs(120);
const SQL_NOTICE_CHARS: usize = 80;

pub fn requester_line(principal: &Principal) -> String {
    match principal.sanitized() {
        Principal::Human { session } => format!("Person ({session})"),
        Principal::Agent { token, client, model } => match (client, model) {
            (Some(client), Some(model)) => format!("Agent {client} ({model}), token {token}"),
            (Some(client), None) => format!("Agent {client}, token {token}"),
            (None, Some(model)) => format!("Agent ({model}), token {token}"),
            (None, None) => format!("Agent, token {token}"),
        },
    }
}

pub fn queue_line(position: usize, total: usize) -> Option<String> {
    (position > 0 && total > 0).then(|| format!("Request {position} of {total}"))
}

pub fn approval_detail(request: &ApprovalRequest, position: usize, total: usize) -> String {
    let mut detail = Vec::new();
    if let Some(queue) = queue_line(position, total) {
        detail.push(queue);
    }
    detail.push(format!("Rule: {}", request.rule));
    detail.push(request.reason.clone());
    detail.push(format!(
        "Requester: {}  Connection: {} ({})  Class: {:?}",
        requester_line(&request.principal),
        request.connection_name,
        request.environment.display_name(),
        request.facts.class
    ));
    if let Some(rows) = request.estimated_rows {
        detail.push(format!("Exact affected-row count: {rows}"));
    }
    if let Some(preview) = &request.preview {
        detail.push(preview.clone());
    }
    detail.join("\n")
}

pub fn deny_is_primary(request: &ApprovalRequest) -> bool {
    request.environment == bookie_core::Environment::Prod
        && (request.facts.contains_unscoped_dml
            || request.facts.is_multi_statement
            || request.facts.parse_error.is_some())
}

pub fn lapse_notice(request: &ApprovalRequest) -> String {
    let sql: String = request.sql.chars().take(SQL_NOTICE_CHARS).collect();
    let ellipsis = if request.sql.chars().count() > SQL_NOTICE_CHARS {
        "…"
    } else {
        ""
    };
    format!(
        "Approval lapsed for {} ({}): {sql}{ellipsis}",
        request.connection_name,
        requester_line(&request.principal)
    )
}

pub struct PendingApproval {
    pub request: ApprovalRequest,
    pub respond: oneshot::Sender<ApprovalOutcome>,
}

pub type ApprovalInbox = mpsc::UnboundedReceiver<PendingApproval>;

pub fn channel() -> (ChannelApprovalSink, ApprovalInbox) {
    let (tx, inbox) = mpsc::unbounded_channel();
    (ChannelApprovalSink::new(tx), inbox)
}

pub fn reviewable_prompt_sink(tx: mpsc::UnboundedSender<PendingApproval>) -> std::sync::Arc<dyn ApprovalSink> {
    std::sync::Arc::new(ReviewableApprovalSink::new(ChannelApprovalSink::new(tx)))
}

pub fn prompt_channel() -> (mpsc::UnboundedSender<PendingApproval>, ApprovalInbox) {
    mpsc::unbounded_channel()
}

#[derive(Clone)]
pub struct ChannelApprovalSink {
    tx: mpsc::UnboundedSender<PendingApproval>,
    timeout: Duration,
}

impl ChannelApprovalSink {
    pub fn new(tx: mpsc::UnboundedSender<PendingApproval>) -> Self {
        Self {
            tx,
            timeout: APPROVAL_TIMEOUT,
        }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }
}

#[async_trait]
impl ApprovalSink for ChannelApprovalSink {
    async fn request(&self, req: ApprovalRequest) -> ApprovalOutcome {
        let cancellation = req.cancellation.clone();
        let (respond, answer) = oneshot::channel();
        if self.tx.send(PendingApproval { request: req, respond }).is_err() {
            return ApprovalOutcome::Deny;
        }
        let cancelled = async {
            match &cancellation {
                Some(token) => token.cancelled().await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            biased;
            () = cancelled => ApprovalOutcome::Deny,
            answered = tokio::time::timeout(self.timeout, answer) => match answered {
                Ok(Ok(outcome)) => outcome,
                _ => ApprovalOutcome::Deny,
            },
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
pub fn sample_request(sql: &str) -> ApprovalRequest {
    ApprovalRequest {
        principal: bookie_policy::Principal::human_gui(),
        environment: bookie_core::Environment::Prod,
        connection_id: uuid::Uuid::nil(),
        connection_name: "db".into(),
        sql: sql.into(),
        facts: bookie_policy::StatementFacts::unparseable("test"),
        rule: "rule".into(),
        reason: "reason".into(),
        preview: None,
        estimated_rows: None,
        cancellation: None,
        row_count: None,
        allow_remember: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(sql: &str) -> ApprovalRequest {
        sample_request(sql)
    }

    #[test]
    fn deny_leads_only_for_a_risky_write_on_prod() {
        let mut risky = request("DELETE FROM t");
        assert!(deny_is_primary(&risky), "an unparseable Prod statement leads with Deny");
        risky.facts.parse_error = None;
        assert!(
            !deny_is_primary(&risky),
            "a scoped, single Prod statement keeps Approve first"
        );
        risky.facts.contains_unscoped_dml = true;
        assert!(deny_is_primary(&risky));
        risky.facts.contains_unscoped_dml = false;
        risky.facts.is_multi_statement = true;
        assert!(deny_is_primary(&risky));
        risky.environment = bookie_core::Environment::Dev;
        assert!(!deny_is_primary(&risky), "outside Prod the default stays");
    }

    #[tokio::test]
    async fn the_answer_given_in_the_window_is_the_outcome() {
        let (sink, mut inbox) = channel();
        let asked = tokio::spawn(async move { sink.request(request("UPDATE t SET a = 1")).await });
        let pending = inbox.recv().await.expect("a prompt");
        assert_eq!(pending.request.sql, "UPDATE t SET a = 1");
        let _ = pending.respond.send(ApprovalOutcome::AllowOnce);
        assert_eq!(asked.await.expect("joined"), ApprovalOutcome::AllowOnce);
    }

    #[tokio::test]
    async fn a_prompt_nobody_answers_is_denied_when_it_times_out() {
        let (sink, mut inbox) = channel();
        let sink = sink.with_timeout(Duration::from_millis(30));
        let asked = tokio::spawn(async move { sink.request(request("DELETE FROM t")).await });
        let pending = inbox.recv().await.expect("a prompt");
        assert_eq!(asked.await.expect("joined"), ApprovalOutcome::Deny);
        assert!(pending.respond.is_closed(), "the window can see the question is gone");
    }

    #[tokio::test]
    async fn a_closed_window_or_a_dropped_answer_denies() {
        let (sink, inbox) = channel();
        drop(inbox);
        assert_eq!(sink.request(request("DELETE FROM t")).await, ApprovalOutcome::Deny);
        let (sink, mut inbox) = channel();
        let asked = tokio::spawn(async move { sink.request(request("DELETE FROM t")).await });
        drop(inbox.recv().await);
        assert_eq!(asked.await.expect("joined"), ApprovalOutcome::Deny);
    }

    #[tokio::test]
    async fn cancelling_the_operation_denies_the_open_prompt() {
        let (sink, mut inbox) = channel();
        let token = tokio_util::sync::CancellationToken::new();
        let mut req = request("DELETE FROM t");
        req.cancellation = Some(token.clone());
        let asked = tokio::spawn(async move { sink.request(req).await });
        let _pending = inbox.recv().await.expect("a prompt");
        token.cancel();
        assert_eq!(asked.await.expect("joined"), ApprovalOutcome::Deny);
    }

    #[tokio::test]
    async fn a_statement_nobody_can_read_never_reaches_the_prompt() {
        let (sink, mut inbox) = channel();
        let sink = ReviewableApprovalSink::new(sink);
        let hidden = "SELECT 1\u{202E}; DROP TABLE t";
        assert_eq!(sink.request(request(hidden)).await, ApprovalOutcome::Deny);
        assert!(inbox.try_recv().is_err(), "the question was never asked");
    }

    fn agent_request(sql: &str) -> ApprovalRequest {
        let mut request = sample_request(sql);
        request.principal = Principal::Agent {
            token: "super-secret-agent-token".into(),
            client: Some("claude".into()),
            model: Some("opus".into()),
        };
        request
    }

    #[test]
    fn person_and_agent_requester_lines_differ_and_hide_the_raw_token() {
        let person = requester_line(&Principal::human_gui());
        let agent = requester_line(&agent_request("DELETE FROM t").principal);
        assert!(person.starts_with("Person"), "{person}");
        assert!(agent.starts_with("Agent claude"), "{agent}");
        assert_ne!(person, agent);
        assert!(!agent.contains("super-secret"));
        assert!(agent.contains("sha256:"), "{agent}");
    }

    #[test]
    fn approval_detail_names_the_requester_and_queue_position() {
        let person = approval_detail(&sample_request("UPDATE t SET a = 1"), 1, 2);
        let agent = approval_detail(&agent_request("DELETE FROM t"), 2, 2);
        assert!(person.contains("Request 1 of 2"), "{person}");
        assert!(person.contains("Requester: Person"), "{person}");
        assert!(agent.contains("Request 2 of 2"), "{agent}");
        assert!(agent.contains("Requester: Agent claude"), "{agent}");
        assert!(!agent.contains("super-secret"));
    }

    #[test]
    fn a_lapsed_request_notice_names_connection_requester_and_sql_prefix() {
        let notice = lapse_notice(&agent_request("DELETE FROM customers WHERE id = 1"));
        assert!(notice.contains("Approval lapsed for db"));
        assert!(notice.contains("Agent claude"));
        assert!(notice.contains("DELETE FROM customers"));
        assert!(!notice.contains("super-secret"));
    }
}
