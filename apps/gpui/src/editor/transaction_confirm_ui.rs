use crate::surfaces::{ButtonKind, ConfirmDialog, button, confirm_dialog};
use crate::*;

impl GridView {
    pub(crate) fn transaction_confirm_overlay(&self, theme: Theme, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let pending = self.transaction_confirm.as_ref()?;
        let action = match pending.control {
            bookie_app_services::statement_plan::TransactionControl::Begin
            | bookie_app_services::statement_plan::TransactionControl::BeginReadWrite
            | bookie_app_services::statement_plan::TransactionControl::BeginReadOnly
            | bookie_app_services::statement_plan::TransactionControl::BeginReadOnlySnapshot => "start a transaction",
            bookie_app_services::statement_plan::TransactionControl::Commit { chain: false } => {
                "commit the transaction"
            }
            bookie_app_services::statement_plan::TransactionControl::Commit { chain: true } => {
                "commit and begin another transaction"
            }
            bookie_app_services::statement_plan::TransactionControl::Rollback { chain: false } => {
                "roll back the transaction"
            }
            bookie_app_services::statement_plan::TransactionControl::Rollback { chain: true } => {
                "roll back and begin another transaction"
            }
        };
        let dialog = ConfirmDialog {
            id: "transaction-confirm",
            title: "Run this transaction command?".into(),
            body: if self.transaction_open() {
                format!("This statement will {action} in the active Session and will pass through the normal policy and audit checks.")
            } else {
                format!("This statement will {action}. Transaction commands on a shared connection are blocked; use Begin transaction in the editor toolbar. The command still passes through policy and audit checks.")
            }
            .into(),
            sql: Some(self.privacy_text(&pending.sql, "Statement hidden").to_owned().into()),
        };
        let actions = vec![
            button(
                ButtonKind::Primary,
                "confirm-transaction-command",
                "Run statement",
                theme,
            )
            .debug_selector(|| "confirm-transaction-command".into())
            .on_click(cx.listener(|this, _, _, cx| this.confirm_transaction_boundary(cx))),
            button(ButtonKind::Ghost, "cancel-transaction-command", "Cancel", theme)
                .debug_selector(|| "cancel-transaction-command".into())
                .on_click(cx.listener(|this, _, _, cx| this.cancel_transaction_boundary(cx))),
        ];
        Some(confirm_dialog(dialog, actions, theme))
    }
}
