use bookie_app_services::connection_save::{SshAuthKind, SshDraft, SshHopDraft};
use gpui::{Context, Div, Entity, prelude::*};
use secrecy::SecretString;

use crate::GridView;
use crate::connection_form::{choice_row, field, labelled_row};
use crate::surfaces::{ButtonKind, button, note, segment};
use crate::text_input::TextInput;
use bookie_gpui::theme::Theme;

fn ssh_port(text: &str) -> u16 {
    match text.trim() {
        "" => 22,
        port => port.parse().unwrap_or(0),
    }
}

pub(crate) struct HopForm {
    pub hop_id: Option<uuid::Uuid>,
    pub host: Entity<TextInput>,
    pub port: Entity<TextInput>,
    pub user: Entity<TextInput>,
    pub key: Entity<TextInput>,
    pub identity: Entity<TextInput>,
    pub secret: Entity<TextInput>,
    pub auth: SshAuthKind,
    pub stored: bool,
}

impl HopForm {
    pub fn new(cx: &mut Context<GridView>) -> Self {
        let input = |placeholder: &str, cx: &mut Context<GridView>| {
            let input = cx.new(|cx| TextInput::new(placeholder, cx));
            cx.subscribe(&input, |this, _, event: &crate::text_input::InputEvent, cx| {
                if matches!(event, crate::text_input::InputEvent::Changed) {
                    this.clear_resolved_connection_error(cx);
                    cx.notify();
                }
            })
            .detach();
            input
        };
        Self {
            hop_id: None,
            host: input("Host", cx),
            port: input("22", cx),
            user: input("User", cx),
            key: input("Private key file", cx),
            identity: input("Agent key file (optional)", cx),
            secret: cx.new(|cx| TextInput::new("Password or key passphrase", cx).masked()),
            auth: SshAuthKind::Password,
            stored: false,
        }
    }

    fn draft(&self, cx: &gpui::App) -> SshHopDraft {
        let text = |input: &Entity<TextInput>| input.read(cx).content().to_string();
        SshHopDraft {
            hop_id: self.hop_id,
            host: text(&self.host),
            port: ssh_port(&text(&self.port)),
            username: text(&self.user),
            auth: self.auth,
            key_path: text(&self.key),
            agent_identity: text(&self.identity),
            secret: SecretString::from(text(&self.secret)),
            stored_secret: self.stored,
        }
    }

    fn fill(&mut self, hop: &SshHopDraft, cx: &mut Context<GridView>) {
        self.hop_id = hop.hop_id;
        self.auth = hop.auth;
        self.stored = hop.stored_secret;
        let port = hop.port.to_string();
        for (input, text) in [
            (&self.host, hop.host.as_str()),
            (&self.port, port.as_str()),
            (&self.user, hop.username.as_str()),
            (&self.key, hop.key_path.as_str()),
            (&self.identity, hop.agent_identity.as_str()),
            (&self.secret, ""),
        ] {
            input.update(cx, |input, cx| input.set_content(text, cx));
        }
    }
}

pub(crate) struct SshForm {
    pub on: bool,
    pub openssh: bool,
    pub head: HopForm,
    pub jumps: Vec<HopForm>,
}

impl SshForm {
    pub fn new(cx: &mut Context<GridView>) -> Self {
        Self {
            on: false,
            openssh: false,
            head: HopForm::new(cx),
            jumps: Vec::new(),
        }
    }

    pub fn draft(&self, cx: &gpui::App) -> Option<SshDraft> {
        self.on.then(|| SshDraft {
            head: self.head.draft(cx),
            openssh: self.openssh,
            jumps: self.jumps.iter().map(|jump| jump.draft(cx)).collect(),
        })
    }

    pub fn fill(&mut self, draft: Option<&SshDraft>, cx: &mut Context<GridView>) {
        self.on = draft.is_some();
        self.jumps.clear();
        let Some(draft) = draft else {
            return;
        };
        self.openssh = draft.openssh;
        self.head.fill(&draft.head, cx);
        for hop in &draft.jumps {
            let mut jump = HopForm::new(cx);
            jump.fill(hop, cx);
            self.jumps.push(jump);
        }
    }

    pub fn reset(&mut self, cx: &mut Context<GridView>) {
        self.on = false;
        self.openssh = false;
        self.jumps.clear();
        self.head = HopForm::new(cx);
    }
}

#[derive(Clone, Copy)]
enum Which {
    Head,
    Jump(usize),
}

impl GridView {
    pub(crate) fn ssh_fields(&self, theme: Theme, cx: &mut Context<Self>) -> Vec<Div> {
        let ssh = &self.connection_form.ssh;
        let toggle = labelled_row(
            theme,
            "SSH tunnel",
            crate::surfaces::switch("ssh-tunnel", "SSH tunnel", ssh.on, cx, |this, on| {
                this.connection_form.ssh.on = on;
            }),
        );
        let mut rows = vec![toggle];
        if !ssh.on {
            return rows;
        }
        rows.extend(self.hop_rows(&ssh.head, Which::Head, "SSH", theme, cx));
        rows.push(choice_row(
            theme,
            "Client",
            [
                ("ssh-built-in", "Built in", false),
                ("ssh-openssh", "System OpenSSH", true),
            ]
            .into_iter()
            .map(|(id, label, openssh)| {
                segment(id, label, ssh.openssh == openssh, theme).on_click(cx.listener(move |this, _, _, cx| {
                    this.connection_form.ssh.openssh = openssh;
                    cx.notify();
                }))
            }),
        ));
        for (index, jump) in ssh.jumps.iter().enumerate() {
            rows.extend(self.hop_rows(jump, Which::Jump(index), &format!("Jump {}", index + 1), theme, cx));
        }
        if ssh.openssh {
            rows.push(note("The system OpenSSH client cannot use saved jump hosts", theme));
        }
        if !ssh.openssh {
            rows.push(labelled_row(
                theme,
                "Jump hosts",
                button(ButtonKind::Ghost, "ssh-add-jump", "Add jump host", theme)
                    .debug_selector(|| "Add jump host".into())
                    .on_click(cx.listener(|this, _, _, cx| {
                        let jump = HopForm::new(cx);
                        this.connection_form.ssh.jumps.push(jump);
                        cx.notify();
                    })),
            ));
        }
        rows
    }

    fn hop_rows(&self, hop: &HopForm, which: Which, label: &str, theme: Theme, cx: &mut Context<Self>) -> Vec<Div> {
        let (id, header) = match which {
            Which::Head => ("hop-head".to_owned(), None),
            Which::Jump(index) => (format!("hop-{index}"), Some(index)),
        };
        let name = |suffix: &str| gpui::SharedString::from(format!("{label} {suffix}"));
        let mut rows = Vec::new();
        if let Some(index) = header {
            rows.push(labelled_row(
                theme,
                gpui::SharedString::from(label.to_owned()),
                button(ButtonKind::Ghost, ("hop-remove", index), "Remove", theme)
                    .debug_selector(|| "Remove".into())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.connection_form.ssh.jumps.remove(index);
                        cx.notify();
                    })),
            ));
        }
        rows.push(
            self.connection_form
                .validation_field(theme, name("host"), &hop.host, cx),
        );
        rows.push(
            self.connection_form
                .validation_field(theme, name("port"), &hop.port, cx),
        );
        rows.push(
            self.connection_form
                .validation_field(theme, name("user"), &hop.user, cx),
        );
        rows.push(self.auth_chips(hop.auth, which, &id, theme, cx));
        match hop.auth {
            SshAuthKind::Password => rows.push(field(theme, name("password"), &hop.secret)),
            SshAuthKind::KeyFile => {
                rows.push(
                    self.connection_form
                        .validation_field(theme, name("key file"), &hop.key, cx),
                );
                rows.push(field(theme, name("passphrase"), &hop.secret));
                if let (Which::Jump(index), true) = (which, hop.stored) {
                    rows.push(labelled_row(
                        theme,
                        name("saved passphrase"),
                        button(ButtonKind::Ghost, ("hop-forget-passphrase", index), "Forget", theme)
                            .debug_selector(move || format!("hop-forget-passphrase-{index}"))
                            .tooltip("Remove the saved passphrase when the connection is saved")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(jump) = this.connection_form.ssh.jumps.get_mut(index) {
                                    jump.stored = false;
                                }
                                cx.notify();
                            })),
                    ));
                }
            }
            SshAuthKind::Agent => rows.push(field(theme, name("agent key"), &hop.identity)),
        }
        rows
    }

    fn auth_chips(&self, current: SshAuthKind, which: Which, id: &str, theme: Theme, cx: &mut Context<Self>) -> Div {
        let kinds = [
            (SshAuthKind::Password, "Password"),
            (SshAuthKind::KeyFile, "Key file"),
            (SshAuthKind::Agent, "Agent"),
        ];
        let chips = kinds.into_iter().enumerate().map(|(index, (kind, text))| {
            let chip_id = gpui::ElementId::from((gpui::SharedString::from(id.to_owned()), index));
            segment(chip_id, text, current == kind, theme).on_click(cx.listener(move |this, _, _, cx| {
                let ssh = &mut this.connection_form.ssh;
                let hop = match which {
                    Which::Head => &mut ssh.head,
                    Which::Jump(position) => &mut ssh.jumps[position],
                };
                hop.auth = kind;
                cx.notify();
            }))
        });
        choice_row(theme, "Sign in", chips)
    }
}

#[cfg(test)]
mod port_tests {
    #[test]
    fn ssh_port_rejects_invalid_values_instead_of_using_default() {
        assert_eq!(super::ssh_port(""), 22);
        assert_eq!(super::ssh_port(" 2222 "), 2222);
        assert_eq!(super::ssh_port("abc"), 0);
        assert_eq!(super::ssh_port("65536"), 0);
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    #[gpui::test]
    fn the_ssh_tunnel_is_a_switch(cx: &mut TestAppContext) {
        use gpui_kit::test::TestQueryExt as _;
        let (view, cx) = crate::ui_tests::open(cx);
        cx.simulate_resize(gpui::size(gpui::px(1100.0), gpui::px(1600.0)));
        view.update(cx, |view, cx| {
            view.open_connection_dialog(cx);
            view.connection_form.ssh_open = true;
            cx.notify();
        });
        cx.run_until_parked();
        let switch = cx.update(|window, _| window.find_by_label("SSH tunnel").bounds());
        cx.simulate_click(switch.center(), Default::default());
        cx.run_until_parked();
        view.read_with(cx, |view, _| assert!(view.connection_form.ssh.on));
        assert!(
            cx.debug_bounds("System OpenSSH").is_some(),
            "turning SSH on shows its fields"
        );
    }

    #[gpui::test]
    fn system_openssh_hides_the_add_jump_host_control(cx: &mut TestAppContext) {
        let (view, cx) = crate::ui_tests::open(cx);
        cx.simulate_resize(gpui::size(gpui::px(1100.0), gpui::px(1600.0)));
        view.update(cx, |view, cx| {
            view.open_connection_dialog(cx);
            view.connection_form.ssh.on = true;
            view.connection_form.ssh_open = true;
            cx.notify();
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("Add jump host").is_some());
        let openssh = cx
            .debug_bounds("System OpenSSH")
            .expect("System OpenSSH choice is rendered");
        cx.simulate_click(openssh.center(), Default::default());
        cx.run_until_parked();
        view.read_with(cx, |view, _| assert!(view.connection_form.ssh.openssh));
        assert!(cx.debug_bounds("Add jump host").is_none());
    }

    #[gpui::test]
    fn a_saved_jump_host_passphrase_can_be_forgotten_from_the_form(cx: &mut TestAppContext) {
        let (view, cx) = crate::ui_tests::open(cx);
        cx.simulate_resize(gpui::size(gpui::px(1100.0), gpui::px(1600.0)));
        view.update(cx, |view, cx| {
            view.open_connection_dialog(cx);
            view.connection_form.ssh.on = true;
            view.connection_form.ssh_open = true;
            let mut jump = super::HopForm::new(cx);
            jump.auth = bookie_app_services::connection_save::SshAuthKind::KeyFile;
            jump.stored = true;
            view.connection_form.ssh.jumps.push(jump);
            cx.notify();
        });
        cx.run_until_parked();
        let forget = cx
            .debug_bounds("hop-forget-passphrase-0")
            .expect("a saved passphrase offers Forget");
        cx.simulate_click(forget.center(), Default::default());
        cx.run_until_parked();
        let draft = view.read_with(cx, |view, cx| view.connection_form.ssh.jumps[0].draft(cx));
        assert!(!draft.stored_secret, "saving now drops the stored passphrase");
        assert!(cx.debug_bounds("hop-forget-passphrase-0").is_none());
    }
}
