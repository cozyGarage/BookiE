use async_trait::async_trait;
pub use bookie_ssh::openssh::{AskpassPrompt, PromptAnswer, Prompter};
use secrecy::SecretString;
use tokio::sync::{mpsc, oneshot};

pub struct PendingHostKey {
    pub host: String,
    pub algorithm: String,
    pub fingerprint: String,
    pub respond: oneshot::Sender<bool>,
}

pub struct PendingSecret {
    pub label: String,
    pub respond: oneshot::Sender<Option<SecretString>>,
}

pub struct PendingConfirmation {
    pub text: String,
    pub respond: oneshot::Sender<bool>,
}

pub enum PendingSshPrompt {
    HostKey(PendingHostKey),
    Secret(PendingSecret),
    Confirmation(PendingConfirmation),
}

impl PendingSshPrompt {
    pub fn is_abandoned(&self) -> bool {
        match self {
            Self::HostKey(pending) => pending.respond.is_closed(),
            Self::Secret(pending) => pending.respond.is_closed(),
            Self::Confirmation(pending) => pending.respond.is_closed(),
        }
    }
}

impl From<PendingHostKey> for PendingSshPrompt {
    fn from(pending: PendingHostKey) -> Self {
        Self::HostKey(pending)
    }
}

pub type SshPromptInbox = mpsc::UnboundedReceiver<PendingSshPrompt>;

pub fn ssh_prompt_channel() -> (mpsc::UnboundedSender<PendingSshPrompt>, SshPromptInbox) {
    mpsc::unbounded_channel()
}

pub struct ChannelSshPrompter {
    tx: mpsc::UnboundedSender<PendingSshPrompt>,
}

impl ChannelSshPrompter {
    pub fn new(tx: mpsc::UnboundedSender<PendingSshPrompt>) -> Self {
        Self { tx }
    }

    async fn confirm(&self, pending: impl FnOnce(oneshot::Sender<bool>) -> PendingSshPrompt) -> PromptAnswer {
        let (respond, answer) = oneshot::channel();
        if self.tx.send(pending(respond)).is_err() {
            return PromptAnswer::Decline;
        }
        match answer.await {
            Ok(true) => PromptAnswer::Accept,
            _ => PromptAnswer::Decline,
        }
    }

    async fn secret(&self, label: String) -> PromptAnswer {
        let (respond, answer) = oneshot::channel();
        if self
            .tx
            .send(PendingSshPrompt::Secret(PendingSecret { label, respond }))
            .is_err()
        {
            return PromptAnswer::Decline;
        }
        match answer.await {
            Ok(Some(secret)) => PromptAnswer::Secret(secret),
            _ => PromptAnswer::Decline,
        }
    }
}

#[async_trait]
impl Prompter for ChannelSshPrompter {
    async fn answer(&self, prompt: &AskpassPrompt) -> PromptAnswer {
        match prompt {
            AskpassPrompt::HostKeyConfirmation {
                host,
                algorithm,
                fingerprint,
            } => {
                self.confirm(|respond| {
                    PendingSshPrompt::HostKey(PendingHostKey {
                        host: host.clone(),
                        algorithm: algorithm.clone(),
                        fingerprint: fingerprint.clone(),
                        respond,
                    })
                })
                .await
            }
            AskpassPrompt::Confirmation { text } => {
                self.confirm(|respond| {
                    PendingSshPrompt::Confirmation(PendingConfirmation {
                        text: server_text(text),
                        respond,
                    })
                })
                .await
            }
            AskpassPrompt::Passphrase { key_path } => {
                self.secret(format!("Enter the passphrase for the SSH key {key_path}"))
                    .await
            }
            AskpassPrompt::Password { user_host } => {
                self.secret(format!("Enter the SSH password for {user_host}")).await
            }
            AskpassPrompt::KeyboardInteractive { text } | AskpassPrompt::Other { text } => {
                self.secret(format!("The SSH server asks: {}", server_text(text))).await
            }
            AskpassPrompt::Notification { .. } => PromptAnswer::Decline,
        }
    }
}

const SERVER_TEXT_LIMIT: usize = 256;

fn server_text(text: &str) -> String {
    let flat: String = text
        .chars()
        .map(|character| if character.is_control() { ' ' } else { character })
        .collect();
    let words = flat.split_whitespace().collect::<Vec<_>>().join(" ");
    match words.char_indices().nth(SERVER_TEXT_LIMIT) {
        Some((cut, _)) => format!("{}…", &words[..cut]),
        None => words,
    }
}

#[cfg(test)]
#[path = "ssh_prompt_tests.rs"]
mod tests;
