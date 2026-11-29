use bookie_app_services::server_messages_view::MessagesView;
use bookie_app_services::statement_timing::StatementTiming;
use bookie_core::ServerMessages;

use super::StatementOutcome;

#[derive(Debug, Clone, Default)]
pub struct OutcomeDetail {
    pub messages: ServerMessages,
    pub approval_wait_ms: u128,
    pub first_row_ms: Option<u128>,
    pub rows_affected: Option<u64>,
    pub is_write: bool,
}

pub(super) fn totals(outcomes: &[StatementOutcome]) -> (StatementTiming, MessagesView) {
    let timing = StatementTiming::total(outcomes.iter().map(|outcome| {
        StatementTiming::new(outcome.elapsed_ms, outcome.detail.approval_wait_ms)
            .with_first_row(outcome.detail.first_row_ms)
    }));
    let mut messages = ServerMessages::default();
    for outcome in outcomes {
        messages.extend(outcome.detail.messages.clone());
    }
    (timing, MessagesView::new(&messages))
}

pub(super) fn status_with_messages(status: &str, view: &MessagesView) -> String {
    match view.status_suffix() {
        Some(suffix) => format!("{status} · {suffix}"),
        None => status.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use bookie_core::{MessageSeverity, ServerMessage};

    use super::*;
    use crate::ui::editor::{StatementIdentity, StatementOutcomeKind};

    fn outcome(elapsed_ms: u128, approval_wait_ms: u128, texts: &[&str]) -> StatementOutcome {
        let mut messages = ServerMessages::default();
        for text in texts {
            messages.push(ServerMessage::new(MessageSeverity::Notice, None, text));
        }
        StatementOutcome {
            identity: StatementIdentity::default(),
            sql_preview: String::new(),
            sql: String::new(),
            elapsed_ms,
            kind: StatementOutcomeKind::Rows(Vec::new()),
            pinned: false,
            detail: OutcomeDetail {
                messages,
                approval_wait_ms,
                ..OutcomeDetail::default()
            },
        }
    }

    #[test]
    fn status_line_shows_the_message_count_only_when_present() {
        let empty = MessagesView::new(&ServerMessages::default());
        assert_eq!(status_with_messages("done in 5 ms", &empty), "done in 5 ms");
        let (_, messages) = totals(&[outcome(5, 0, &["a", "b"])]);
        assert_eq!(
            status_with_messages("done in 5 ms", &messages),
            "done in 5 ms · 2 messages"
        );
    }

    #[test]
    fn a_script_totals_its_timing_and_counts_every_statements_messages() {
        let (timing, view) = totals(&[outcome(10, 5, &["a", "b"]), outcome(20, 0, &["c"])]);
        assert_eq!(timing, StatementTiming::new(30, 5));
        assert_eq!(view.total(), 3);
    }

    #[test]
    fn a_script_omits_first_row_timing_when_a_statement_is_buffered() {
        let mut streamed = outcome(40, 0, &[]);
        streamed.detail.first_row_ms = Some(10);
        let (timing, _) = totals(&[streamed, outcome(20, 0, &[])]);
        assert_eq!(timing.first_row_ms, None);
    }
}
