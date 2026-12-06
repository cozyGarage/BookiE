use super::*;

fn host_key() -> AskpassPrompt {
    AskpassPrompt::HostKeyConfirmation {
        host: "db.example:22".into(),
        algorithm: "ssh-ed25519".into(),
        fingerprint: "SHA256:abc".into(),
    }
}

async fn answer_with(reply: Option<bool>) -> PromptAnswer {
    let (tx, mut inbox) = ssh_prompt_channel();
    let prompter = ChannelSshPrompter::new(tx);
    let ui = tokio::spawn(async move {
        let Some(PendingSshPrompt::HostKey(pending)) = inbox.recv().await else {
            panic!("a host key prompt reached the inbox");
        };
        assert_eq!(
            (
                pending.host.as_str(),
                pending.algorithm.as_str(),
                pending.fingerprint.as_str()
            ),
            ("db.example:22", "ssh-ed25519", "SHA256:abc")
        );
        if let Some(reply) = reply {
            let _ = pending.respond.send(reply);
        }
    });
    let answer = prompter.answer(&host_key()).await;
    ui.await.expect("ui task");
    answer
}

#[tokio::test]
async fn trusting_the_host_key_accepts_and_anything_else_declines() {
    assert!(matches!(answer_with(Some(true)).await, PromptAnswer::Accept));
    assert!(matches!(answer_with(Some(false)).await, PromptAnswer::Decline));
    assert!(matches!(answer_with(None).await, PromptAnswer::Decline));
}

#[tokio::test]
async fn without_a_listening_window_the_host_key_is_declined() {
    let (tx, inbox) = ssh_prompt_channel();
    drop(inbox);
    let answer = ChannelSshPrompter::new(tx).answer(&host_key()).await;
    assert!(matches!(answer, PromptAnswer::Decline));
}

async fn ask(prompt: AskpassPrompt, reply: impl FnOnce(PendingSshPrompt) + Send + 'static) -> PromptAnswer {
    let (tx, mut inbox) = ssh_prompt_channel();
    let prompter = ChannelSshPrompter::new(tx);
    let ui = tokio::spawn(async move { reply(inbox.recv().await.expect("the prompt reached the inbox")) });
    let answer = prompter.answer(&prompt).await;
    ui.await.expect("ui task");
    answer
}

fn secret_text(answer: PromptAnswer) -> Option<String> {
    match answer {
        PromptAnswer::Secret(secret) => Some(secrecy::ExposeSecret::expose_secret(&secret).to_owned()),
        _ => None,
    }
}

#[tokio::test]
async fn secret_questions_show_what_is_asked_and_return_the_typed_secret() {
    let cases = [
        (
            AskpassPrompt::Passphrase {
                key_path: "/home/me/.ssh/id_ed25519".into(),
            },
            "Enter the passphrase for the SSH key /home/me/.ssh/id_ed25519",
        ),
        (
            AskpassPrompt::Password {
                user_host: "me@db".into(),
            },
            "Enter the SSH password for me@db",
        ),
        (
            AskpassPrompt::KeyboardInteractive {
                text: "(me@db) Verification code: ".into(),
            },
            "The SSH server asks: (me@db) Verification code:",
        ),
    ];
    for (prompt, expected) in cases {
        let answer = ask(prompt, move |pending| {
            let PendingSshPrompt::Secret(pending) = pending else {
                panic!("{expected}: a secret prompt was expected");
            };
            assert_eq!(pending.label, expected);
            let _ = pending
                .respond
                .send(Some(secrecy::SecretString::from("typed".to_owned())));
        })
        .await;
        assert_eq!(secret_text(answer).as_deref(), Some("typed"), "{expected}");
    }
}

#[tokio::test]
async fn a_cancelled_secret_or_refused_confirmation_declines() {
    let password = AskpassPrompt::Password {
        user_host: "me@db".into(),
    };
    let cancelled = ask(password, |pending| {
        let PendingSshPrompt::Secret(pending) = pending else {
            panic!("a secret prompt was expected");
        };
        let _ = pending.respond.send(None);
    })
    .await;
    assert!(matches!(cancelled, PromptAnswer::Decline));

    let confirm = |reply: bool| {
        ask(
            AskpassPrompt::Confirmation {
                text: "Allow use of key id_ed25519?".into(),
            },
            move |pending| {
                let PendingSshPrompt::Confirmation(pending) = pending else {
                    panic!("a confirmation was expected");
                };
                assert_eq!(pending.text, "Allow use of key id_ed25519?");
                let _ = pending.respond.send(reply);
            },
        )
    };
    assert!(matches!(confirm(true).await, PromptAnswer::Accept));
    assert!(matches!(confirm(false).await, PromptAnswer::Decline));
}

#[tokio::test]
async fn notifications_are_not_shown_as_questions() {
    let (tx, mut inbox) = ssh_prompt_channel();
    let answer = ChannelSshPrompter::new(tx)
        .answer(&AskpassPrompt::Notification {
            text: "Touch your key".into(),
        })
        .await;
    assert!(matches!(answer, PromptAnswer::Decline));
    assert!(inbox.try_recv().is_err());
}

#[tokio::test]
async fn independent_windows_receive_and_answer_only_their_own_prompts() {
    let (first_tx, mut first_inbox) = ssh_prompt_channel();
    let (second_tx, mut second_inbox) = ssh_prompt_channel();
    let first = ChannelSshPrompter::new(first_tx);
    let second = ChannelSshPrompter::new(second_tx);
    let first_prompt = host_key();
    let mut second_prompt = host_key();
    if let AskpassPrompt::HostKeyConfirmation { host, .. } = &mut second_prompt {
        *host = "other.example:22".into();
    }
    let (first_answer, second_answer, ()) =
        tokio::join!(first.answer(&first_prompt), second.answer(&second_prompt), async {
            let Some(PendingSshPrompt::HostKey(first_pending)) = first_inbox.recv().await else {
                panic!("the first window got its host key");
            };
            let Some(PendingSshPrompt::HostKey(second_pending)) = second_inbox.recv().await else {
                panic!("the second window got its host key");
            };
            assert_eq!(first_pending.host, "db.example:22");
            assert_eq!(second_pending.host, "other.example:22");
            first_pending.respond.send(true).unwrap();
            second_pending.respond.send(false).unwrap();
        });
    assert!(matches!(first_answer, PromptAnswer::Accept));
    assert!(matches!(second_answer, PromptAnswer::Decline));
}

#[test]
fn server_text_is_one_line_without_control_characters_and_bounded() {
    assert_eq!(server_text("Code:\n\x1b[31m  next\tline "), "Code: [31m next line");
    let long = "x".repeat(SERVER_TEXT_LIMIT + 50);
    let shown = server_text(&long);
    assert_eq!(shown.chars().count(), SERVER_TEXT_LIMIT + 1);
    assert!(shown.ends_with('…'));
}
