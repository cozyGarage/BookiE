use std::collections::VecDeque;
use std::time::Duration;

use bookie_app_services::ssh_prompt::{PendingHostKey, PendingSshPrompt, SshPromptInbox, ssh_prompt_channel};

use crate::surfaces::{ButtonKind, ConfirmDialog, button, confirm_dialog, confirm_dialog_with_field};
use crate::*;

pub(crate) struct HostKeyUi {
    pub tx: tokio::sync::mpsc::UnboundedSender<PendingSshPrompt>,
    pub current: Option<PendingSshPrompt>,
    queue: VecDeque<PendingSshPrompt>,
    serial: u64,
    pub secret: Option<Entity<TextInput>>,
    secret_needs_focus: bool,
}

impl HostKeyUi {
    pub fn new() -> (Self, SshPromptInbox) {
        let (tx, inbox) = ssh_prompt_channel();
        let ui = Self {
            tx,
            current: None,
            queue: VecDeque::new(),
            serial: 0,
            secret: None,
            secret_needs_focus: false,
        };
        (ui, inbox)
    }
}

impl GridView {
    pub(crate) fn watch_host_keys(inbox: SshPromptInbox, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let mut inbox = inbox;
            while let Some(pending) = inbox.recv().await {
                if this.update(cx, |this, cx| this.show_host_key(pending, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn show_host_key(&mut self, pending: PendingSshPrompt, cx: &mut Context<Self>) {
        if self.host_key.current.is_some() {
            self.host_key.queue.push_back(pending);
        } else {
            self.activate_host_key(pending, cx);
        }
        cx.notify();
    }

    fn activate_host_key(&mut self, pending: PendingSshPrompt, cx: &mut Context<Self>) {
        self.host_key.serial += 1;
        let serial = self.host_key.serial;
        if matches!(pending, PendingSshPrompt::Secret(_)) {
            self.open_secret_input(cx);
        }
        self.host_key.current = Some(pending);
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let done = this.update(cx, |this, cx| {
                    let ui = &this.host_key;
                    if ui.serial != serial || ui.current.is_none() {
                        return true;
                    }
                    if ui.current.as_ref().is_some_and(PendingSshPrompt::is_abandoned) {
                        if matches!(ui.current, Some(PendingSshPrompt::Secret(_))) {
                            this.surface_focus.opener = None;
                            this.surface_focus.returns.clear();
                        }
                        this.next_host_key(cx);
                        return true;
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

    fn open_secret_input(&mut self, cx: &mut Context<Self>) {
        let input = cx.new(|cx| TextInput::new("Password, passphrase or code", cx).masked());
        cx.subscribe(&input, |this, _, event: &InputEvent, cx| match event {
            InputEvent::Submit => this.answer_host_key(true, cx),
            InputEvent::Cancel => this.answer_host_key(false, cx),
            InputEvent::Changed => {}
        })
        .detach();
        self.host_key.secret = Some(input);
        self.host_key.secret_needs_focus = true;
    }

    pub(crate) fn ssh_secret_has_keyboard(&self, cx: &App) -> bool {
        self.host_key.secret.is_some() && !self.privacy_mode && self.top_surface(cx) == Some(crate::Surface::HostKey)
    }

    pub(crate) fn focus_ssh_secret(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.host_key.secret_needs_focus || !self.ssh_secret_has_keyboard(cx) {
            return;
        }
        self.host_key.secret_needs_focus = false;
        if let Some(input) = &self.host_key.secret {
            window.focus(&input.focus_handle(cx), cx);
        }
    }

    fn next_host_key(&mut self, cx: &mut Context<Self>) {
        self.host_key.current = None;
        if let Some(input) = self.host_key.secret.take() {
            input.update(cx, |input, cx| input.set_content_quiet("", cx));
        }
        while let Some(next) = self.host_key.queue.pop_front() {
            if !next.is_abandoned() {
                self.activate_host_key(next, cx);
                break;
            }
        }
        cx.notify();
    }

    pub(crate) fn answer_host_key(&mut self, accept: bool, cx: &mut Context<Self>) {
        if accept && self.privacy_mode {
            return;
        }
        match self.host_key.current.take() {
            Some(PendingSshPrompt::HostKey(open)) => {
                let _ = open.respond.send(accept);
            }
            Some(PendingSshPrompt::Confirmation(open)) => {
                let _ = open.respond.send(accept);
            }
            Some(PendingSshPrompt::Secret(open)) => {
                let typed = self
                    .host_key
                    .secret
                    .as_ref()
                    .map(|input| secrecy::SecretString::from(input.read(cx).content().to_owned()));
                let _ = open.respond.send(typed.filter(|_| accept));
            }
            None => {}
        }
        self.next_host_key(cx);
    }

    pub(crate) fn host_key_overlay(&self, theme: Theme, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        match self.host_key.current.as_ref()? {
            PendingSshPrompt::HostKey(open) => Some(self.host_key_dialog(open, theme, cx)),
            PendingSshPrompt::Confirmation(open) => {
                let body = if self.privacy_mode {
                    "Privacy mode hides this SSH request. Turn it off to read it before you allow it.".into()
                } else {
                    open.text.clone()
                };
                let dialog = ConfirmDialog {
                    id: "host-key",
                    title: "Confirm the SSH request".into(),
                    body: body.into(),
                    sql: None,
                };
                Some(confirm_dialog(
                    dialog,
                    ssh_answer_actions("Allow", self.privacy_mode, theme, cx),
                    theme,
                ))
            }
            PendingSshPrompt::Secret(open) => {
                let body = if self.privacy_mode {
                    "Privacy mode hides what SSH is asking for. Turn it off to see which host or key the secret is for."
                        .into()
                } else {
                    open.label.clone()
                };
                let dialog = ConfirmDialog {
                    id: "host-key",
                    title: "SSH needs a secret to connect".into(),
                    body: body.into(),
                    sql: None,
                };
                let field = self
                    .host_key
                    .secret
                    .clone()
                    .filter(|_| !self.privacy_mode)
                    .map(|input| {
                        div()
                            .debug_selector(|| "ssh-secret-input".into())
                            .child(input)
                            .into_any_element()
                    });
                Some(confirm_dialog_with_field(
                    dialog,
                    field,
                    ssh_answer_actions("Continue", self.privacy_mode, theme, cx),
                    theme,
                ))
            }
        }
    }

    fn host_key_dialog(&self, open: &PendingHostKey, theme: Theme, cx: &mut Context<Self>) -> Stateful<Div> {
        let (title, body) = if self.privacy_mode {
            (
                "SSH host verification",
                "Privacy mode hides the SSH host. Turn it off to review the host and fingerprint before trusting it."
                    .into(),
            )
        } else {
            ("Trust this SSH host?", host_key_detail(open))
        };
        let dialog = ConfirmDialog {
            id: "host-key",
            title: title.into(),
            body: body.into(),
            sql: None,
        };
        confirm_dialog(dialog, host_key_actions(self.privacy_mode, theme, cx), theme)
    }
}

pub(crate) fn host_key_detail(open: &PendingHostKey) -> String {
    format!(
        "This computer has not connected to {} before. Its {} key fingerprint is {}. Compare it with the fingerprint your server administrator gave you before trusting it.",
        open.host, open.algorithm, open.fingerprint
    )
}

fn ssh_answer_actions(
    label: &'static str,
    privacy: bool,
    theme: Theme,
    cx: &mut Context<GridView>,
) -> Vec<crate::surfaces::Button> {
    let action = if privacy {
        disable_privacy_button(theme, cx)
    } else {
        button(ButtonKind::Primary, "answer-ssh-prompt", label, theme)
            .debug_selector(|| "answer-ssh-prompt".into())
            .on_click(cx.listener(|view, _, _, cx| view.answer_host_key(true, cx)))
    };
    vec![action, refuse_button(theme, cx)]
}

fn disable_privacy_button(theme: Theme, cx: &mut Context<GridView>) -> crate::surfaces::Button {
    button(
        ButtonKind::Ghost,
        "host-key-disable-privacy",
        "Turn off privacy mode",
        theme,
    )
    .debug_selector(|| "host-key-disable-privacy".into())
    .on_click(cx.listener(|view, _, _, cx| view.toggle_privacy(cx)))
}

fn refuse_button(theme: Theme, cx: &mut Context<GridView>) -> crate::surfaces::Button {
    button(ButtonKind::Ghost, "refuse-host-key", "Cancel", theme)
        .debug_selector(|| "refuse-host-key".into())
        .on_click(cx.listener(|this, _, _, cx| this.answer_host_key(false, cx)))
}

fn host_key_actions(privacy: bool, theme: Theme, cx: &mut Context<GridView>) -> Vec<crate::surfaces::Button> {
    let action = if privacy {
        disable_privacy_button(theme, cx)
    } else {
        button(ButtonKind::Primary, "trust-host-key", "Trust", theme)
            .debug_selector(|| "trust-host-key".into())
            .tooltip("Record this host key and connect")
            .on_click(cx.listener(|view, _, _, cx| view.answer_host_key(true, cx)))
    };
    vec![action, refuse_button(theme, cx)]
}
