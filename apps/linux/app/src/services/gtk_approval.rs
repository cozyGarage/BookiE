use std::{
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};

use async_trait::async_trait;
use bookie_policy::{ApprovalOutcome, ApprovalRequest, ApprovalSink, MAX_APPROVAL_SQL_CHARS, sql_is_reviewable};

pub struct GtkApprovalSink;

const APPROVAL_TIMEOUT: Duration = Duration::from_secs(120);
static APPROVAL_DIALOG: OnceLock<Arc<tokio::sync::Semaphore>> = OnceLock::new();

pub(crate) fn has_pending() -> bool {
    APPROVAL_DIALOG.get().is_some_and(|gate| gate.available_permits() == 0)
}

const DENY_RESPONSE: &str = "deny";
const APPROVE_ONCE_RESPONSE: &str = "once";
const APPROVE_REMEMBER_RESPONSE: &str = "remember";
const APPROVE_REMEMBER_LABEL: &str = "Approve and don't ask again";
const CLOSE_RESPONSE: &str = DENY_RESPONSE;

// Keep approval on the window that owns the connection, not another focused window.
fn preferred_approval_window<T>(
    registered_and_visible: Option<T>,
    active: Option<T>,
    any_visible: Option<T>,
    listed_toplevel: Option<T>,
) -> Option<T> {
    registered_and_visible.or(active).or(any_visible).or(listed_toplevel)
}

fn outcome_for_response(response: &str) -> ApprovalOutcome {
    match response {
        APPROVE_ONCE_RESPONSE => ApprovalOutcome::AllowOnce,
        APPROVE_REMEMBER_RESPONSE => ApprovalOutcome::AllowAndRemember,
        _ => ApprovalOutcome::Deny,
    }
}

fn build_approval_dialog(
    heading: &str,
    body: &str,
    extra_child: &impl relm4::gtk::prelude::IsA<relm4::gtk::Widget>,
    can_remember: bool,
) -> relm4::adw::AlertDialog {
    use relm4::adw::prelude::*;
    let dialog = relm4::adw::AlertDialog::builder()
        .heading(heading)
        .body(body)
        .extra_child(extra_child)
        .build();
    dialog.add_response(DENY_RESPONSE, "Deny");
    dialog.add_response(APPROVE_ONCE_RESPONSE, "Approve once");
    if can_remember {
        dialog.add_response(APPROVE_REMEMBER_RESPONSE, APPROVE_REMEMBER_LABEL);
    }
    dialog.set_response_appearance(DENY_RESPONSE, relm4::adw::ResponseAppearance::Destructive);
    dialog.set_response_appearance(APPROVE_ONCE_RESPONSE, relm4::adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some(DENY_RESPONSE));
    dialog.set_close_response(CLOSE_RESPONSE);
    dialog
}

fn sql_review_text(sql: &str) -> String {
    if sql_is_reviewable(sql) {
        sql.to_string()
    } else {
        format!(
            "This statement is longer than {MAX_APPROVAL_SQL_CHARS} characters or contains invisible or direction-changing characters, so it cannot be reviewed in full and cannot be approved."
        )
    }
}

fn approval_body(req: &ApprovalRequest) -> String {
    let targets = if req.facts.tables.is_empty() {
        "(none detected)".to_string()
    } else {
        req.facts.tables.join(", ")
    };
    let mut body = format!(
        "Rule: {}\n{}\n\nPrincipal: {}\nEnvironment: {}\nClass: {:?}\nTargets: {}",
        req.rule,
        req.reason,
        req.principal.label(),
        req.environment.display_name(),
        req.facts.class,
        targets,
    );
    if let Some(preview) = &req.preview
        && !(req.facts.tables.is_empty() && preview == "tables: ")
    {
        body.push_str("\n\n");
        body.push_str(preview);
    }
    if let Some(rows) = req.estimated_rows {
        body.push_str(&format!("\n\nExact affected-row count: {rows}"));
    }
    body
}

async fn acquire_dialog_permit(
    gate: Arc<tokio::sync::Semaphore>,
    deadline: tokio::time::Instant,
    cancellation: Option<tokio_util::sync::CancellationToken>,
) -> Option<tokio::sync::OwnedSemaphorePermit> {
    match cancellation {
        Some(cancellation) => tokio::select! {
            biased;
            _ = cancellation.cancelled() => None,
            permit = tokio::time::timeout_at(deadline, gate.acquire_owned()) => {
                permit.ok()?.ok()
            },
        },
        None => tokio::time::timeout_at(deadline, gate.acquire_owned()).await.ok()?.ok(),
    }
}

#[async_trait]
impl ApprovalSink for GtkApprovalSink {
    async fn request(&self, req: ApprovalRequest) -> ApprovalOutcome {
        // Include dialog-queue wait in the deadline to bound queued approvals.
        let deadline = tokio::time::Instant::now() + APPROVAL_TIMEOUT;
        let gate = APPROVAL_DIALOG
            .get_or_init(|| Arc::new(tokio::sync::Semaphore::new(1)))
            .clone();
        let Some(permit) = acquire_dialog_permit(gate, deadline, req.cancellation.clone()).await else {
            return ApprovalOutcome::Deny;
        };
        let (tx, rx) = tokio::sync::oneshot::channel::<ApprovalOutcome>();
        let tx = Arc::new(Mutex::new(Some(tx)));
        let permit = Arc::new(Mutex::new(Some(permit)));

        let can_remember = req.may_be_remembered();
        let heading = format!("Approve write: {}", req.connection_name);
        let body = approval_body(&req);

        let heading_c = heading.clone();
        let body_c = body.clone();
        let tx_c = tx.clone();
        let permit_c = permit.clone();
        let reviewable = sql_is_reviewable(&req.sql);
        let sql_c = sql_review_text(&req.sql);
        let cancellation = req.cancellation.clone();
        let connection_id = req.connection_id;
        glib::MainContext::default().invoke(move || {
            use relm4::adw::prelude::*;
            use relm4::gtk;

            if tokio::time::Instant::now() >= deadline {
                if let Ok(mut guard) = tx.lock()
                    && let Some(sender) = guard.take()
                {
                    let _ = sender.send(ApprovalOutcome::Deny);
                }
                if let Ok(mut permit) = permit_c.lock() {
                    permit.take();
                }
                return;
            }

            let sql_view = gtk::Label::builder()
                .label(&sql_c)
                .xalign(0.0)
                .yalign(0.0)
                .wrap(true)
                .wrap_mode(gtk::pango::WrapMode::WordChar)
                .selectable(true)
                .css_classes(["monospace"])
                .build();
            let sql_scroll = gtk::ScrolledWindow::builder()
                .min_content_height(180)
                .max_content_height(360)
                .child(&sql_view)
                .build();
            let dialog = build_approval_dialog(&heading_c, &body_c, &sql_scroll, can_remember);
            if !reviewable {
                dialog.set_response_enabled(APPROVE_ONCE_RESPONSE, false);
                dialog.set_response_enabled(APPROVE_REMEMBER_RESPONSE, false);
            }

            let timer = Arc::new(Mutex::new(None::<glib::SourceId>));
            let timer_response = timer.clone();
            let permit_response = permit_c.clone();

            dialog.connect_response(None, move |_dlg, response| {
                if let Ok(mut timer) = timer_response.lock()
                    && let Some(source) = timer.take()
                {
                    source.remove();
                }
                let outcome = outcome_for_response(response);
                if let Ok(mut guard) = tx_c.lock()
                    && let Some(sender) = guard.take()
                {
                    let _ = sender.send(outcome);
                }
                if let Ok(mut permit) = permit_response.lock() {
                    permit.take();
                }
            });

            let dialog_timeout = dialog.clone();
            let tx_timeout = tx.clone();
            let permit_timeout = permit_c.clone();
            let timer_timeout = timer.clone();
            let source = glib::timeout_add_local(Duration::from_millis(50), move || {
                let cancelled = cancellation.as_ref().is_some_and(|token| token.is_cancelled());
                if !cancelled && tokio::time::Instant::now() < deadline {
                    return glib::ControlFlow::Continue;
                }
                // Clear the active source before force_close triggers its response callback.
                if let Ok(mut timer) = timer_timeout.lock() {
                    timer.take();
                }
                if let Ok(mut guard) = tx_timeout.lock()
                    && let Some(sender) = guard.take()
                {
                    let _ = sender.send(ApprovalOutcome::Deny);
                }
                dialog_timeout.force_close();
                if let Ok(mut permit) = permit_timeout.lock() {
                    permit.take();
                }
                glib::ControlFlow::Break
            });
            if let Ok(mut timer) = timer.lock() {
                *timer = Some(source);
            }

            // Active window may belong to a different connection in a multi-window session.
            let application = gtk::Application::default();
            let window = preferred_approval_window(
                crate::services::window_registry::window_for(connection_id).filter(|window| window.is_visible()),
                application.active_window(),
                application.windows().into_iter().find(|window| window.is_visible()),
                gtk::Window::list_toplevels()
                    .into_iter()
                    .filter_map(|widget| widget.downcast::<gtk::Window>().ok())
                    .find(|window| window.is_visible()),
            );
            if let Some(window) = window {
                dialog.present(Some(&window));
                return;
            }
            if let Ok(mut timer) = timer.lock()
                && let Some(source) = timer.take()
            {
                source.remove();
            }
            if let Ok(mut guard) = tx.lock()
                && let Some(sender) = guard.take()
            {
                let _ = sender.send(ApprovalOutcome::Deny);
            }
            if let Ok(mut permit) = permit_c.lock() {
                permit.take();
            }
        });

        rx.await.unwrap_or(ApprovalOutcome::Deny)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approval_body_omits_empty_table_preview_but_keeps_meaningful_previews() {
        let mut req = ApprovalRequest {
            principal: bookie_policy::Principal::human_gui(),
            environment: bookie_core::Environment::Prod,
            connection_id: uuid::Uuid::new_v4(),
            connection_name: "db".into(),
            sql: "SET @x = 5".into(),
            facts: bookie_policy::StatementFacts::unparseable("test"),
            rule: "test".into(),
            reason: "test".into(),
            preview: Some("tables: ".into()),
            estimated_rows: Some(3),
            cancellation: None,
            row_count: None,
            allow_remember: true,
        };
        let body = approval_body(&req);
        assert!(body.contains("Targets: (none detected)"));
        assert!(!body.contains("tables:"));
        assert!(body.contains("Exact affected-row count: 3"));
        req.preview = Some("other important information".into());
        assert!(approval_body(&req).contains("other important information"));
        req.facts.tables.push("jobs".into());
        req.preview = Some("tables: jobs".into());
        assert!(approval_body(&req).contains("tables: jobs"));
    }

    #[test]
    #[ignore = "requires an isolated GTK display"]
    fn the_dialog_defaults_to_deny_and_closes_as_deny() {
        use relm4::adw::prelude::*;
        relm4::adw::init().unwrap();
        let scroll = relm4::gtk::ScrolledWindow::new();
        let dialog = build_approval_dialog("Approve write: db", "body", &scroll, true);
        assert_eq!(dialog.default_response().as_deref(), Some(DENY_RESPONSE));
        assert_eq!(dialog.close_response().as_str(), DENY_RESPONSE);
        assert_ne!(DENY_RESPONSE, APPROVE_ONCE_RESPONSE);
        assert!(dialog.has_response(DENY_RESPONSE));
        assert!(dialog.has_response(APPROVE_ONCE_RESPONSE));
        assert!(dialog.has_response(APPROVE_REMEMBER_RESPONSE));
        let other = relm4::gtk::ScrolledWindow::new();
        let without = build_approval_dialog("Approve write: db", "body", &other, false);
        assert!(!without.has_response(APPROVE_REMEMBER_RESPONSE));
    }

    #[test]
    fn the_remember_label_is_short_enough_not_to_be_ellipsized() {
        assert!(APPROVE_REMEMBER_LABEL.chars().count() <= 30);
    }

    #[test]
    fn remember_response_allows_and_remembers() {
        assert_eq!(
            outcome_for_response(APPROVE_REMEMBER_RESPONSE),
            ApprovalOutcome::AllowAndRemember
        );
    }

    #[test]
    fn dismissed_approval_denies() {
        assert_eq!(outcome_for_response(CLOSE_RESPONSE), ApprovalOutcome::Deny);
    }

    #[test]
    fn unexpected_approval_response_denies() {
        assert_eq!(outcome_for_response("unexpected"), ApprovalOutcome::Deny);
    }

    #[test]
    fn approve_once_response_allows_one_operation() {
        assert_eq!(outcome_for_response(APPROVE_ONCE_RESPONSE), ApprovalOutcome::AllowOnce);
    }

    #[test]
    fn a_statement_that_cannot_be_shown_in_full_is_not_approvable() {
        let tail = "; DROP TABLE accounts";
        let long = format!("{}{tail}", "x".repeat(MAX_APPROVAL_SQL_CHARS));
        assert!(!sql_is_reviewable(&long));
        assert!(!sql_review_text(&long).contains("DROP"));
        assert!(sql_is_reviewable(&"x".repeat(MAX_APPROVAL_SQL_CHARS)));
        assert_eq!(sql_review_text("short query"), "short query");
    }

    #[tokio::test(start_paused = true)]
    async fn waiting_behind_another_approval_denies_at_the_end_to_end_deadline() {
        let gate = Arc::new(tokio::sync::Semaphore::new(1));
        let active_dialog = gate.clone().acquire_owned().await.expect("active dialog permit");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(120);
        let waiting = tokio::spawn(acquire_dialog_permit(gate, deadline, None));

        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_secs(120)).await;

        assert!(waiting.await.expect("approval queue waiter").is_none());
        drop(active_dialog);
    }

    #[tokio::test(start_paused = true)]
    async fn cancellation_while_waiting_for_an_approval_dialog_denies_immediately() {
        let gate = Arc::new(tokio::sync::Semaphore::new(1));
        let active_dialog = gate.clone().acquire_owned().await.expect("active dialog permit");
        let cancellation = tokio_util::sync::CancellationToken::new();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(120);
        let waiting = tokio::spawn(acquire_dialog_permit(gate, deadline, Some(cancellation.clone())));

        tokio::task::yield_now().await;
        cancellation.cancel();

        assert!(waiting.await.expect("approval queue waiter").is_none());
        drop(active_dialog);
    }

    #[test]
    fn the_connections_own_visible_window_wins_over_a_different_active_window() {
        assert_eq!(
            preferred_approval_window(Some("owner"), Some("last-focused"), Some("other"), Some("toplevel")),
            Some("owner")
        );
    }

    #[test]
    fn an_unregistered_or_hidden_connection_falls_back_to_the_active_window() {
        assert_eq!(
            preferred_approval_window(None, Some("last-focused"), Some("other"), Some("toplevel")),
            Some("last-focused")
        );
    }

    #[test]
    fn no_active_window_falls_back_to_any_other_visible_window() {
        assert_eq!(
            preferred_approval_window(None, None, Some("other"), Some("toplevel")),
            Some("other")
        );
    }

    #[test]
    fn nothing_visible_falls_back_to_a_listed_toplevel() {
        assert_eq!(
            preferred_approval_window(None, None, None, Some("toplevel")),
            Some("toplevel")
        );
    }

    #[test]
    fn no_window_anywhere_denies_by_finding_none() {
        assert_eq!(preferred_approval_window::<&str>(None, None, None, None), None);
    }
}
