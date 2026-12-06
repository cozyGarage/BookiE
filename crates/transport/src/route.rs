use std::path::Path;
use std::sync::Arc;

use bookie_ssh::openssh::{
    ForwardRoute, ForwardTarget, LocalEndpoint, OpenSshAuth, OpenSshConfig, OpenSshContext, OpenSshForward,
    OpenSshSession, Prompter, SshDestination,
};
use bookie_ssh::{SshAuth, SshConfig, SshTunnel, UnknownHostKey};
use bookie_storage::SavedSshConfig;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::TransportError;

#[derive(Clone)]
pub enum SshRoute {
    Builtin(Vec<SshConfig>),
    OpenSsh(OpenSshConfig),
}

pub enum Tunnel {
    Builtin(SshTunnel),
    OpenSsh(OpenSshForward),
}

impl Tunnel {
    pub fn socket_dir(&self) -> Option<&Path> {
        match self {
            Self::Builtin(tunnel) => tunnel.socket_dir(),
            Self::OpenSsh(forward) => match forward.local_endpoint() {
                LocalEndpoint::Unix(path) => path.parent(),
                LocalEndpoint::Tcp(_) => None,
            },
        }
    }

    pub fn is_closed(&self) -> bool {
        match self {
            Self::Builtin(tunnel) => tunnel.is_closed(),
            Self::OpenSsh(forward) => forward.session().is_closed(),
        }
    }
}

#[derive(Clone)]
pub struct OpenSshEnvironment {
    pub context: OpenSshContext,
    pub prompter: Arc<dyn Prompter>,
}

#[derive(Clone)]
pub struct SshEnvironment {
    pub unknown_host_key: UnknownHostKey,
    pub builtin_prompter: Option<Arc<dyn Prompter>>,
    pub openssh: Option<OpenSshEnvironment>,
    pub system_openssh_on_demand: bool,
    pub audit: Option<super::TransportAuditContext>,
}

impl SshEnvironment {
    pub fn builtin(unknown_host_key: UnknownHostKey) -> Self {
        Self {
            unknown_host_key,
            builtin_prompter: None,
            openssh: None,
            system_openssh_on_demand: false,
            audit: None,
        }
    }

    pub fn with_audit(mut self, audit: super::TransportAuditContext) -> Self {
        self.audit = Some(audit);
        self
    }

    pub fn set_builtin_prompter(&mut self, prompter: Arc<dyn Prompter>) {
        self.builtin_prompter = Some(prompter);
    }
}

pub(crate) async fn openssh_config(id: Uuid, saved: &SavedSshConfig) -> Result<OpenSshConfig, TransportError> {
    openssh_config_in_sandbox(id, saved, running_in_flatpak()).await
}

pub(crate) async fn openssh_config_in_sandbox(
    id: Uuid,
    saved: &SavedSshConfig,
    sandboxed: bool,
) -> Result<OpenSshConfig, TransportError> {
    ensure_system_ssh_available(sandboxed)?;
    if saved.jump.is_some() {
        return Err(TransportError::Ssh(
            "the system OpenSSH client takes jump hosts from ~/.ssh/config (ProxyJump); remove the saved jump \
             hops or switch this connection to the built-in SSH client"
                .into(),
        ));
    }
    let mut hop = crate::resolve_saved_ssh_hop(id, saved, 0).await?;
    hop.local_port = saved.local_port;
    build_openssh_config(&hop, sandboxed)
}

pub fn openssh_config_for(config: &SshConfig) -> Result<OpenSshConfig, TransportError> {
    build_openssh_config(config, running_in_flatpak())
}

fn build_openssh_config(config: &SshConfig, sandboxed: bool) -> Result<OpenSshConfig, TransportError> {
    ensure_system_ssh_available(sandboxed)?;
    let destination = SshDestination::new(&config.host, Some(config.port), Some(config.username.clone()))
        .map_err(|error| TransportError::Ssh(error.to_string()))?;
    let auth = match &config.auth {
        SshAuth::Password { password } => OpenSshAuth::Password {
            password: password.clone(),
        },
        SshAuth::PrivateKey { path, passphrase } => OpenSshAuth::PrivateKey {
            path: Some(path.clone()),
            passphrase: passphrase.clone(),
        },
        SshAuth::Agent => OpenSshAuth::Agent,
        SshAuth::AgentIdentity { .. } => {
            return Err(TransportError::Ssh(
                "choosing one agent key needs the built-in SSH client".into(),
            ));
        }
    };
    Ok(OpenSshConfig {
        destination,
        jump_hosts: Vec::new(),
        auth,
        local_port: config.local_port,
    })
}

pub(crate) async fn open_openssh(
    config: &OpenSshConfig,
    environment: &SshEnvironment,
    remote: (&str, u16),
    socket_name: Option<String>,
    cancel: CancellationToken,
) -> Result<OpenSshForward, TransportError> {
    let openssh = tokio::select! {
        openssh = openssh_for(environment, shared_system_openssh_context()) => openssh?,
        () = cancel.cancelled() => return Err(TransportError::Cancelled),
    };
    let session = OpenSshSession::connect(config, &openssh.context, openssh.prompter.clone(), cancel)
        .await
        .map_err(map_openssh_error)?;
    let target = ForwardTarget::new(remote.0, remote.1).map_err(map_openssh_error)?;
    let route = forward_route(socket_name, config.local_port)?;
    session.forward(target, route).await.map_err(map_openssh_error)
}

pub(crate) fn forward_route(
    socket_name: Option<String>,
    local_port: Option<u16>,
) -> Result<ForwardRoute, TransportError> {
    match (socket_name, local_port) {
        (Some(_), Some(port)) => Err(fixed_port_needs_tcp(port)),
        (Some(name), None) => Ok(ForwardRoute::NamedUnixSocket(name)),
        (None, Some(port)) => Ok(ForwardRoute::FixedLoopbackTcp(port)),
        (None, None) => Ok(ForwardRoute::LoopbackTcp),
    }
}

pub(crate) fn fixed_port_needs_tcp(port: u16) -> TransportError {
    TransportError::Ssh(format!(
        "local port {port} cannot be used because this connection forwards through a Unix socket so TLS can verify \
         the server name; clear the local port or change the TLS mode"
    ))
}

fn map_openssh_error(error: bookie_ssh::openssh::OpenSshError) -> TransportError {
    use bookie_ssh::openssh::OpenSshError;

    match error {
        error @ OpenSshError::HostKeyUnknown { .. } => TransportError::HostKeyRefused(error.to_string()),
        error @ OpenSshError::HostKeyChanged { .. } => TransportError::HostKeyChanged(error.to_string()),
        error @ OpenSshError::HostKeyRevoked { .. } => TransportError::HostKeyRevoked(error.to_string()),
        error @ OpenSshError::Timeout { .. } => TransportError::SshTimeout(error.to_string()),
        OpenSshError::Cancelled => TransportError::Cancelled,
        error => TransportError::Ssh(error.to_string()),
    }
}

const ASKPASS_PROGRAM: &str = "bookie-askpass";

static SHARED_OPENSSH_CONTEXT: tokio::sync::OnceCell<OpenSshContext> = tokio::sync::OnceCell::const_new();

async fn shared_system_openssh_context() -> Result<OpenSshContext, TransportError> {
    SHARED_OPENSSH_CONTEXT
        .get_or_try_init(system_openssh_context)
        .await
        .cloned()
}

async fn openssh_for(
    environment: &SshEnvironment,
    shared_context: impl std::future::Future<Output = Result<OpenSshContext, TransportError>>,
) -> Result<OpenSshEnvironment, TransportError> {
    match (&environment.openssh, environment.system_openssh_on_demand) {
        (Some(openssh), _) => Ok(openssh.clone()),
        (None, true) => Ok(OpenSshEnvironment {
            context: shared_context.await?,
            prompter: environment
                .builtin_prompter
                .clone()
                .unwrap_or_else(|| Arc::new(bookie_ssh::openssh::UnattendedPrompter)),
        }),
        (None, false) => Err(TransportError::Ssh(
            "the system OpenSSH client is not available in this process".into(),
        )),
    }
}

pub async fn system_openssh(prompter: Arc<dyn Prompter>) -> Result<OpenSshEnvironment, TransportError> {
    Ok(OpenSshEnvironment {
        context: system_openssh_context().await?,
        prompter,
    })
}

async fn system_openssh_context() -> Result<OpenSshContext, TransportError> {
    let ssh = |error: bookie_ssh::openssh::OpenSshError| TransportError::Ssh(error.to_string());
    let ssh_program = find_in_path("ssh", std::env::var_os("PATH").as_deref())
        .ok_or_else(|| TransportError::Ssh("the ssh program was not found on PATH".into()))?;
    let askpass_program = beside_current_exe(ASKPASS_PROGRAM)
        .or_else(|| find_in_path(ASKPASS_PROGRAM, std::env::var_os("PATH").as_deref()))
        .ok_or_else(|| TransportError::Ssh(format!("the {ASKPASS_PROGRAM} helper is not installed")))?;
    let base = bookie_ssh::openssh::OpenSshRuntime::default_base().map_err(ssh)?;
    let runtime = bookie_ssh::openssh::OpenSshRuntime::acquire(&base).map_err(ssh)?;
    bookie_ssh::openssh::sweep_stale_masters(&runtime, &ssh_program).await;
    Ok(OpenSshContext {
        runtime,
        ssh_program,
        askpass_program,
        timeouts: Default::default(),
    })
}

fn beside_current_exe(name: &str) -> Option<std::path::PathBuf> {
    beside_executable(&std::env::current_exe().ok()?, name)
}

fn beside_executable(executable: &Path, name: &str) -> Option<std::path::PathBuf> {
    let candidate = executable.parent()?.join(name);
    is_executable(&candidate).then_some(candidate)
}

fn find_in_path(name: &str, path: Option<&std::ffi::OsStr>) -> Option<std::path::PathBuf> {
    std::env::split_paths(path?)
        .filter(|directory| directory.is_absolute())
        .map(|directory| directory.join(name))
        .find(|candidate| is_executable(candidate))
}

fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_forward_route_follows_the_socket_name_and_local_port() {
        assert_eq!(forward_route(None, None).unwrap(), ForwardRoute::LoopbackTcp);
        assert_eq!(
            forward_route(None, Some(15432)).unwrap(),
            ForwardRoute::FixedLoopbackTcp(15432)
        );
        assert_eq!(
            forward_route(Some("pg".into()), None).unwrap(),
            ForwardRoute::NamedUnixSocket("pg".into())
        );
    }

    #[test]
    fn a_fixed_port_with_a_forwarded_socket_is_refused_naming_the_port() {
        let error = forward_route(Some("pg".into()), Some(15432)).unwrap_err();
        assert!(error.to_string().contains("15432"), "{error}");
    }

    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn a_program_is_found_only_in_absolute_path_entries_and_only_when_executable() {
        let directory = tempfile::tempdir().unwrap();
        let program = directory.path().join("ssh");
        std::fs::write(&program, "#!/bin/sh\n").unwrap();
        let path = std::env::join_paths(["relative/bin".into(), directory.path().to_path_buf()]).unwrap();

        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(find_in_path("ssh", Some(&path)), None);

        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(find_in_path("ssh", Some(&path)), Some(program));
        assert_eq!(find_in_path("ssh", None), None);
    }

    const FAKE_SSH_THAT_HANGS_WHILE_PROMPTING: &str = r#"#!/bin/sh
dir='@DIR@'
case " $* " in
  *" -O "*) exit 0 ;;
esac
echo "$$" > "$dir/master.pid"
exec sleep 300
"#;

    async fn wait_until_dead(pid: u32) -> bool {
        let Some(pid) = i32::try_from(pid).ok().and_then(rustix::process::Pid::from_raw) else {
            return false;
        };
        for _ in 0..100 {
            if rustix::process::test_kill_process(pid) == Err(rustix::io::Errno::SRCH) {
                return true;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        false
    }

    fn fake_context(dir: &Path, name: &str) -> OpenSshContext {
        let base = dir.join(name);
        std::fs::create_dir(&base).unwrap();
        OpenSshContext {
            runtime: bookie_ssh::openssh::OpenSshRuntime::acquire(&base).unwrap(),
            ssh_program: dir.join(format!("{name}-ssh")),
            askpass_program: dir.join("askpass"),
            timeouts: Default::default(),
        }
    }

    #[tokio::test]
    async fn the_system_client_comes_from_the_process_only_when_provided_or_allowed_on_demand() {
        let dir = tempfile::tempdir().unwrap();
        let shared = fake_context(dir.path(), "shared");
        let explicit = OpenSshEnvironment {
            context: fake_context(dir.path(), "explicit"),
            prompter: Arc::new(bookie_ssh::openssh::UnattendedPrompter),
        };
        let gui_prompter: Arc<dyn Prompter> = Arc::new(bookie_ssh::openssh::UnattendedPrompter);
        let unavailable = || async { Err(TransportError::Ssh("ssh is missing".into())) };
        let available = || async { Ok(shared.clone()) };
        let mut environment = SshEnvironment::builtin(bookie_ssh::UnknownHostKey::Refuse);

        let refused = openssh_for(&environment, available()).await.err().unwrap();
        assert!(
            refused.to_string().contains("not available in this process"),
            "{refused}"
        );

        environment.system_openssh_on_demand = true;
        let fallback = openssh_for(&environment, available()).await.unwrap();
        assert_eq!(fallback.context.ssh_program, shared.ssh_program);

        environment.builtin_prompter = Some(gui_prompter.clone());
        let prompted = openssh_for(&environment, available()).await.unwrap();
        assert!(std::ptr::addr_eq(
            Arc::as_ptr(&prompted.prompter),
            Arc::as_ptr(&gui_prompter)
        ));

        let missing = openssh_for(&environment, unavailable()).await.err().unwrap();
        assert!(missing.to_string().contains("ssh is missing"), "{missing}");

        environment.openssh = Some(explicit.clone());
        let chosen = openssh_for(&environment, unavailable()).await.unwrap();
        assert_eq!(chosen.context.ssh_program, explicit.context.ssh_program);
    }

    #[tokio::test]
    async fn cancelling_while_open_openssh_is_connecting_stops_the_master_and_removes_its_directory() {
        let dir = tempfile::Builder::new()
            .prefix("bookie-ssh-cancel-")
            .tempdir_in("/tmp")
            .unwrap();
        let script = dir.path().join("ssh");
        std::fs::write(
            &script,
            FAKE_SSH_THAT_HANGS_WHILE_PROMPTING.replace("@DIR@", &dir.path().display().to_string()),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let base = dir.path().join("run");
        std::fs::create_dir(&base).unwrap();
        let runtime = bookie_ssh::openssh::OpenSshRuntime::acquire(&base).unwrap();
        let context = bookie_ssh::openssh::OpenSshContext {
            runtime: runtime.clone(),
            ssh_program: script,
            askpass_program: dir.path().join("askpass"),
            timeouts: bookie_ssh::openssh::OpenSshTimeouts {
                handshake: std::time::Duration::from_secs(60),
                grace: std::time::Duration::from_millis(300),
                ..Default::default()
            },
        };
        let environment = SshEnvironment {
            unknown_host_key: bookie_ssh::UnknownHostKey::Refuse,
            builtin_prompter: None,
            openssh: Some(OpenSshEnvironment {
                context,
                prompter: Arc::new(bookie_ssh::openssh::UnattendedPrompter),
            }),
            system_openssh_on_demand: false,
            audit: None,
        };
        let config = OpenSshConfig {
            destination: SshDestination::new("bastion", None, None).unwrap(),
            jump_hosts: Vec::new(),
            auth: OpenSshAuth::Agent,
            local_port: None,
        };

        let cancel = CancellationToken::new();
        let connecting = open_openssh(&config, &environment, ("db.internal", 5432), None, cancel.clone());
        let pid_file = dir.path().join("master.pid");
        let pid_file_for_start = pid_file.clone();
        let cancelling = async {
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                while !std::fs::read_to_string(&pid_file_for_start)
                    .ok()
                    .and_then(|pid| pid.trim().parse::<u32>().ok())
                    .is_some()
                {
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("the fake OpenSSH master must start before cancellation");
            cancel.cancel();
        };
        let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            tokio::join!(connecting, cancelling)
        })
        .await
        .expect("cancellation must stop the connect well before the 60s handshake timeout");
        assert!(result.is_err(), "a cancelled connect must fail");

        let pid: u32 = std::fs::read_to_string(pid_file).unwrap().trim().parse().unwrap();
        assert!(wait_until_dead(pid).await, "the master process must stop");

        let leftovers: Vec<_> = std::fs::read_dir(runtime.instance_dir())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name() != "lock")
            .collect();
        assert!(
            leftovers.is_empty(),
            "the master directory must be removed: {leftovers:?}"
        );
    }
}

pub(crate) fn running_in_flatpak() -> bool {
    flatpak_marked(
        std::env::var_os("FLATPAK_ID").is_some(),
        std::path::Path::new("/.flatpak-info").exists(),
    )
}

fn flatpak_marked(has_flatpak_id: bool, has_marker_file: bool) -> bool {
    has_flatpak_id || has_marker_file
}

fn ensure_system_ssh_available(sandboxed: bool) -> Result<(), TransportError> {
    if sandboxed {
        return Err(TransportError::SystemSshUnavailableInSandbox);
    }
    Ok(())
}

#[cfg(test)]
mod sandbox_tests {
    use super::*;

    #[test]
    fn the_system_client_is_refused_only_inside_the_sandbox() {
        assert!(matches!(
            ensure_system_ssh_available(true),
            Err(TransportError::SystemSshUnavailableInSandbox)
        ));
        assert!(ensure_system_ssh_available(false).is_ok());
    }

    #[test]
    fn building_a_system_ssh_route_inside_the_sandbox_is_refused_before_any_process_starts() {
        let config = SshConfig {
            host: "bastion.example".into(),
            port: 22,
            username: "me".into(),
            auth: SshAuth::Agent,
            local_port: None,
        };
        assert!(matches!(
            build_openssh_config(&config, true),
            Err(TransportError::SystemSshUnavailableInSandbox)
        ));
        assert!(build_openssh_config(&config, false).is_ok());
    }

    #[test]
    fn the_refusal_names_the_remedy() {
        let message = TransportError::SystemSshUnavailableInSandbox.to_string();
        assert!(message.contains("Flatpak"), "{message}");
        assert!(message.contains("built-in SSH client"), "{message}");
    }
}

#[cfg(test)]
mod location_tests {
    use super::*;

    #[test]
    fn a_sibling_is_found_only_when_it_is_an_executable_beside_the_binary() {
        let directory = tempfile::tempdir().unwrap();
        let executable = directory.path().join("bookie");
        let sibling = directory.path().join("bookie-askpass");
        std::fs::write(&sibling, b"#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&sibling, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        assert_eq!(beside_executable(&executable, "bookie-askpass"), Some(sibling.clone()));
        assert_eq!(beside_executable(&executable, "absent"), None);

        std::fs::set_permissions(&sibling, std::os::unix::fs::PermissionsExt::from_mode(0o644)).unwrap();
        assert_eq!(
            beside_executable(&executable, "bookie-askpass"),
            None,
            "a non-executable sibling is refused"
        );
    }

    #[test]
    fn a_flatpak_is_recognised_by_either_marker() {
        assert!(flatpak_marked(true, false));
        assert!(flatpak_marked(false, true));
        assert!(!flatpak_marked(false, false));
    }
}

#[cfg(test)]
#[path = "route_tests.rs"]
mod error_mapping_tests;
