use std::collections::VecDeque;
use std::time::Duration;

use bookie_app_services::approval_prompt::{
    ApprovalInbox, ApprovalOutcome, ApprovalRequest, PendingApproval, approval_detail, deny_is_primary, lapse_notice,
    prompt_channel,
};

use crate::notifications::NoticeKind;
use crate::surfaces::{ButtonKind, ConfirmDialog, button, confirm_dialog};
use crate::*;

pub(crate) struct ApprovalUi {
    pub tx: tokio::sync::mpsc::UnboundedSender<PendingApproval>,
    pub current: Option<PendingApproval>,
    queue: VecDeque<PendingApproval>,
    serial: u64,
    position: usize,
    total: usize,
    attention_pending: bool,
}

impl ApprovalUi {
    pub fn new() -> (Self, ApprovalInbox) {
        let (tx, inbox) = prompt_channel();
        let ui = Self {
            tx,
            current: None,
            queue: VecDeque::new(),
            serial: 0,
            position: 0,
            total: 0,
            attention_pending: false,
        };
        (ui, inbox)
    }

    pub(crate) fn take_attention_pending(&mut self) -> bool {
        std::mem::take(&mut self.attention_pending)
    }

    #[cfg(test)]
    pub(crate) fn queue_position(&self) -> (usize, usize) {
        (self.position, self.total)
    }

    fn take_arrived_row_count(&mut self) -> bool {
        let Some(request) = self.current.as_mut().map(|open| &mut open.request) else {
            return false;
        };
        let arrived = request.row_count.as_ref().and_then(|count| *count.borrow());
        if request.estimated_rows.is_some() || arrived.is_none() {
            return false;
        }
        request.estimated_rows = arrived;
        true
    }
}

impl GridView {
    pub(crate) fn watch_approvals(inbox: ApprovalInbox, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let mut inbox = inbox;
            while let Some(pending) = inbox.recv().await {
                if this.update(cx, |this, cx| this.show_approval(pending, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn show_approval(&mut self, pending: PendingApproval, cx: &mut Context<Self>) {
        if self.approval.current.is_some() {
            self.approval.queue.push_back(pending);
            self.approval.total = self.approval.position + self.approval.queue.len();
        } else {
            self.approval.position = 1;
            self.approval.total = 1;
            self.activate_approval(pending, cx);
        }
        cx.notify();
    }

    fn activate_approval(&mut self, pending: PendingApproval, cx: &mut Context<Self>) {
        self.approval.serial += 1;
        let serial = self.approval.serial;
        self.approval.current = Some(pending);
        self.approval.attention_pending = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let done = this.update(cx, |this, cx| {
                    if this.approval.serial != serial || this.approval.current.is_none() {
                        return true;
                    }
                    if this
                        .approval
                        .current
                        .as_ref()
                        .is_some_and(|open| open.respond.is_closed())
                    {
                        this.lapse_current_approval(cx);
                        return true;
                    }
                    if this.approval.take_arrived_row_count() {
                        cx.notify();
                    }
                    false
                });
                if done.unwrap_or(true) {
                    break;
                }
            }
        })
        .detach();
    }

    fn lapse_current_approval(&mut self, cx: &mut Context<Self>) {
        if let Some(open) = self.approval.current.take() {
            self.record_lapsed_approval(&open.request, cx);
        }
        self.next_approval(cx);
    }

    pub(crate) fn record_lapsed_approval(&mut self, request: &ApprovalRequest, cx: &mut Context<Self>) {
        let text = if self.privacy_mode {
            format!("Approval lapsed: {}. {PRIVATE_SQL}", private_statement_kind(request))
        } else {
            lapse_notice(request)
        };
        self.status = text.clone();
        self.push_notice(text, NoticeKind::Error, cx);
    }

    fn next_approval(&mut self, cx: &mut Context<Self>) {
        self.approval.current = None;
        while let Some(next) = self.approval.queue.pop_front() {
            if next.respond.is_closed() {
                self.record_lapsed_approval(&next.request, cx);
                continue;
            }
            self.approval.position += 1;
            self.activate_approval(next, cx);
            break;
        }
        if self.approval.current.is_none() {
            self.approval.position = 0;
            self.approval.total = 0;
        }
        cx.notify();
    }

    pub(crate) fn answer_approval(&mut self, outcome: ApprovalOutcome, cx: &mut Context<Self>) {
        if let Some(open) = self.approval.current.take() {
            let _ = open.respond.send(outcome);
        }
        self.next_approval(cx);
    }

    pub(crate) fn flush_approval_attention(&mut self, window: &mut Window) {
        if !self.approval.take_attention_pending() {
            return;
        }
        if should_request_attention(self.fonts.settings.approval_attention, window.is_window_active()) {
            window.request_attention();
        }
    }

    pub(crate) fn approval_texts(&self, request: &ApprovalRequest) -> (String, String) {
        if self.privacy_mode {
            let mut hidden = request.clone();
            hidden.connection_name = "Connection hidden".into();
            hidden.preview = None;
            (
                approval_detail(&hidden, self.approval.position, self.approval.total),
                format!("{}. {PRIVATE_SQL}", private_statement_kind(request)),
            )
        } else {
            (
                approval_detail(request, self.approval.position, self.approval.total),
                request.sql.clone(),
            )
        }
    }

    pub(crate) fn approval_overlay(&self, theme: Theme, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let request = &self.approval.current.as_ref()?.request;
        let (body, sql) = self.approval_texts(request);
        let dialog = ConfirmDialog {
            id: "approval",
            title: "This write needs your approval".into(),
            body: body.into(),
            sql: Some(sql.into()),
        };
        Some(confirm_dialog(
            dialog,
            approval_actions(deny_is_primary(request), theme, cx),
            theme,
        ))
    }
}

pub(crate) fn should_request_attention(setting_enabled: bool, window_active: bool) -> bool {
    setting_enabled && !window_active
}

fn approval_actions(deny_leads: bool, theme: Theme, cx: &mut Context<GridView>) -> Vec<crate::surfaces::Button> {
    let (approve_kind, deny_kind) = if deny_leads {
        (ButtonKind::Ghost, ButtonKind::Primary)
    } else {
        (ButtonKind::Primary, ButtonKind::Ghost)
    };
    vec![
        button(approve_kind, "approve-write", "Approve once", theme)
            .debug_selector(|| "approve-write".into())
            .tooltip("Run this statement once")
            .on_click(cx.listener(|this, _, _, cx| this.answer_approval(ApprovalOutcome::AllowOnce, cx))),
        button(deny_kind, "deny-write", "Deny", theme)
            .debug_selector(|| "deny-write".into())
            .on_click(cx.listener(|this, _, _, cx| this.answer_approval(ApprovalOutcome::Deny, cx))),
    ]
}

const PRIVATE_SQL: &str = "The SQL is hidden while privacy mode is on.";

fn private_statement_kind(request: &ApprovalRequest) -> String {
    match request.facts.tables.as_slice() {
        [] => format!("{:?} statement", request.facts.class),
        tables => format!("{:?} statement on {}", request.facts.class, tables.join(", ")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attention_is_only_requested_when_enabled_and_the_window_is_unfocused() {
        assert!(should_request_attention(true, false));
        assert!(!should_request_attention(true, true));
        assert!(!should_request_attention(false, false));
        assert!(!should_request_attention(false, true));
    }
}
