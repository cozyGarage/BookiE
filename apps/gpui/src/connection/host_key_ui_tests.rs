use bookie_app_services::ssh_prompt::{PendingConfirmation, PendingHostKey, PendingSecret, PendingSshPrompt};
use gpui::{Entity, TestAppContext};
use tokio::sync::oneshot;

use crate::ui_tests::open;

fn pending(host: &str) -> (PendingHostKey, oneshot::Receiver<bool>) {
    let (respond, answer) = oneshot::channel();
    let pending = PendingHostKey {
        host: host.into(),
        algorithm: "ssh-ed25519".into(),
        fingerprint: "SHA256:abc".into(),
        respond,
    };
    (pending, answer)
}

fn host_of(prompt: &PendingSshPrompt) -> Option<String> {
    match prompt {
        PendingSshPrompt::HostKey(open) => Some(open.host.clone()),
        _ => None,
    }
}

fn click(cx: &mut gpui::VisualTestContext, id: &'static str) {
    let bounds = cx.debug_bounds(id).unwrap_or_else(|| panic!("{id} is not drawn"));
    cx.simulate_click(bounds.center(), Default::default());
    cx.run_until_parked();
}

#[gpui::test]
fn an_unknown_host_key_shows_its_fingerprint_and_trust_reaches_the_ssh_handshake(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let (question, mut answer) = pending("db.example:22");
    let tx = view.read_with(cx, |view, _| view.host_key.tx.clone());
    assert!(tx.send(question.into()).is_ok());
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        let Some(PendingSshPrompt::HostKey(open)) = view.host_key.current.as_ref() else {
            panic!("the host key prompt is shown");
        };
        let detail = crate::host_key_ui::host_key_detail(open);
        assert!(detail.contains("db.example:22") && detail.contains("ssh-ed25519") && detail.contains("SHA256:abc"));
    });
    click(cx, "trust-host-key");
    assert_eq!(answer.try_recv().ok(), Some(true));
    view.read_with(cx, |view, _| assert!(view.host_key.current.is_none()));
}

#[gpui::test]
fn cancelling_the_host_key_prompt_refuses_the_key(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let (question, mut answer) = pending("db.example:22");
    let tx = view.read_with(cx, |view, _| view.host_key.tx.clone());
    assert!(tx.send(question.into()).is_ok());
    cx.run_until_parked();
    click(cx, "refuse-host-key");
    assert_eq!(answer.try_recv().ok(), Some(false));
    view.read_with(cx, |view, _| assert!(view.host_key.current.is_none()));
}

#[gpui::test]
fn an_abandoned_connection_attempt_removes_its_prompt_and_shows_the_next(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let tx = view.read_with(cx, |view, _| view.host_key.tx.clone());
    let (first, first_answer) = pending("first:22");
    let (second, _second_answer) = pending("second:22");
    assert!(tx.send(first.into()).is_ok() && tx.send(second.into()).is_ok());
    cx.run_until_parked();
    drop(first_answer);
    cx.executor().advance_clock(std::time::Duration::from_secs(2));
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        let shown = view.host_key.current.as_ref().and_then(host_of);
        assert_eq!(shown.as_deref(), Some("second:22"));
    });
}

#[gpui::test]
fn the_host_key_dialog_offers_trust_before_cancel(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let (question, _answer) = pending("db.example:22");
    let tx = view.read_with(cx, |view, _| view.host_key.tx.clone());
    assert!(tx.send(question.into()).is_ok());
    cx.run_until_parked();
    let dialog = cx
        .debug_bounds("host-key-dialog")
        .expect("the host key prompt is a dialog");
    let trust = cx.debug_bounds("trust-host-key").expect("Trust is drawn");
    let cancel = cx.debug_bounds("refuse-host-key").expect("Cancel is drawn");
    assert!(dialog.contains(&trust.center()) && dialog.contains(&cancel.center()));
    assert!(
        trust.origin.x + trust.size.width <= cancel.origin.x,
        "the primary action comes before Cancel"
    );
}

#[gpui::test]
fn privacy_preserves_the_ssh_question_until_the_host_can_be_verified(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let (question, mut answer) = pending("private-ssh.example:22002");
    let tx = view.read_with(cx, |view, _| view.host_key.tx.clone());
    assert!(tx.send(question.into()).is_ok());
    cx.run_until_parked();
    assert!(cx.debug_bounds("trust-host-key").is_some());

    view.update(cx, |view, cx| {
        view.toggle_privacy(cx);
        view.answer_host_key(true, cx);
    });
    cx.run_until_parked();
    assert!(matches!(answer.try_recv(), Err(oneshot::error::TryRecvError::Empty)));
    assert!(cx.debug_bounds("trust-host-key").is_none());
    click(cx, "host-key-disable-privacy");
    assert!(matches!(answer.try_recv(), Err(oneshot::error::TryRecvError::Empty)));
    assert_eq!(
        view.read_with(cx, |view, _| view.host_key.current.as_ref().and_then(host_of))
            .as_deref(),
        Some("private-ssh.example:22002")
    );
    click(cx, "trust-host-key");
    assert_eq!(answer.try_recv().ok(), Some(true));
}

fn ask_secret(
    view: &Entity<crate::GridView>,
    cx: &mut gpui::VisualTestContext,
) -> oneshot::Receiver<Option<secrecy::SecretString>> {
    let (respond, answer) = oneshot::channel();
    let pending = PendingSecret {
        label: "Enter the passphrase for the SSH key /home/me/.ssh/id_ed25519".into(),
        respond,
    };
    let tx = view.read_with(cx, |view, _| view.host_key.tx.clone());
    assert!(tx.send(PendingSshPrompt::Secret(pending)).is_ok());
    cx.run_until_parked();
    answer
}

fn type_secret(view: &Entity<crate::GridView>, cx: &mut gpui::VisualTestContext, text: &str) {
    let input = view.read_with(cx, |view, _| {
        view.host_key.secret.clone().expect("the secret field is shown")
    });
    input.update(cx, |input, cx| input.set_content(text, cx));
}

fn typed(answer: &mut oneshot::Receiver<Option<secrecy::SecretString>>) -> Option<Option<String>> {
    answer
        .try_recv()
        .ok()
        .map(|secret| secret.map(|secret| secrecy::ExposeSecret::expose_secret(&secret).to_owned()))
}

#[gpui::test]
fn a_key_passphrase_typed_in_the_dialog_reaches_ssh_and_the_field_is_cleared(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let mut answer = ask_secret(&view, cx);
    assert!(cx.debug_bounds("ssh-secret-input").is_some());
    let focused = cx.update(|window, cx| {
        let input = view
            .read(cx)
            .host_key
            .secret
            .clone()
            .expect("the secret field is shown");
        input.read(cx).focus_handle_for_tests().is_focused(window)
    });
    assert!(focused, "the secret field takes the keyboard when the dialog opens");
    type_secret(&view, cx, "correct horse");
    click(cx, "answer-ssh-prompt");
    assert_eq!(typed(&mut answer), Some(Some("correct horse".into())));
    view.read_with(cx, |view, _| {
        assert!(view.host_key.current.is_none() && view.host_key.secret.is_none());
    });
}

#[gpui::test]
fn cancelling_a_secret_prompt_sends_nothing(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let mut answer = ask_secret(&view, cx);
    type_secret(&view, cx, "half typed");
    click(cx, "refuse-host-key");
    assert_eq!(typed(&mut answer), Some(None));
}

#[gpui::test]
fn an_ssh_confirmation_is_allowed_or_refused_from_the_dialog(cx: &mut TestAppContext) {
    for (button, expected) in [("answer-ssh-prompt", true), ("refuse-host-key", false)] {
        let (view, cx) = open(cx);
        let (respond, mut answer) = oneshot::channel();
        let pending = PendingConfirmation {
            text: "Allow use of key id_ed25519?".into(),
            respond,
        };
        let tx = view.read_with(cx, |view, _| view.host_key.tx.clone());
        assert!(tx.send(PendingSshPrompt::Confirmation(pending)).is_ok());
        cx.run_until_parked();
        click(cx, button);
        assert_eq!(answer.try_recv().ok(), Some(expected), "{button}");
    }
}

#[gpui::test]
fn enter_in_the_secret_field_sends_it(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let mut answer = ask_secret(&view, cx);
    cx.simulate_keystrokes("s e c r e t enter");
    cx.run_until_parked();
    assert_eq!(typed(&mut answer), Some(Some("secret".into())));
}

#[gpui::test]
fn escape_in_the_secret_field_cancels_the_prompt(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let mut answer = ask_secret(&view, cx);
    cx.simulate_keystrokes("a b escape");
    cx.run_until_parked();
    assert_eq!(typed(&mut answer), Some(None));
}

#[gpui::test]
fn privacy_hides_secret_and_confirmation_prompts_until_turned_off(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    view.update(cx, |view, cx| view.toggle_privacy(cx));
    cx.run_until_parked();
    let mut answer = ask_secret(&view, cx);
    assert!(cx.debug_bounds("ssh-secret-input").is_none());
    assert!(cx.debug_bounds("answer-ssh-prompt").is_none());
    view.update(cx, |view, cx| view.answer_host_key(true, cx));
    assert!(matches!(answer.try_recv(), Err(oneshot::error::TryRecvError::Empty)));
    click(cx, "host-key-disable-privacy");
    assert!(cx.debug_bounds("ssh-secret-input").is_some());
    cx.simulate_keystrokes("o k enter");
    cx.run_until_parked();
    assert_eq!(typed(&mut answer), Some(Some("ok".into())));
}

#[gpui::test]
fn an_abandoned_secret_prompt_is_cleared_and_the_next_prompt_gets_an_empty_field(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let first = ask_secret(&view, cx);
    type_secret(&view, cx, "for the first");
    let mut second = ask_secret(&view, cx);
    drop(first);
    cx.executor().advance_clock(std::time::Duration::from_secs(2));
    cx.run_until_parked();
    let input = view.read_with(cx, |view, _| {
        view.host_key.secret.clone().expect("the next prompt has a field")
    });
    assert_eq!(input.read_with(cx, |input, _| input.content().to_owned()), "");
    cx.simulate_keystrokes("n e w enter");
    cx.run_until_parked();
    assert_eq!(typed(&mut second), Some(Some("new".into())));
}

#[gpui::test]
fn an_abandoned_secret_prompt_does_not_hand_the_keyboard_back_to_where_typing_would_land(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let grid = cx.update(|window, cx| {
        let grid = view.read(cx).table_focus(cx);
        window.focus(&grid, cx);
        grid
    });
    let answer = ask_secret(&view, cx);
    cx.run_until_parked();
    assert!(!cx.update(|window, _| grid.is_focused(window)));
    drop(answer);
    cx.executor().advance_clock(std::time::Duration::from_secs(2));
    cx.run_until_parked();
    cx.run_until_parked();
    view.read_with(cx, |view, _| assert!(view.host_key.current.is_none()));
    assert!(
        !cx.update(|window, _| grid.is_focused(window)),
        "keys still being typed for the secret must not reach the grid or editor"
    );
}
