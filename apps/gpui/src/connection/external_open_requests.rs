use std::ffi::OsString;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

const MAX_PENDING_REQUESTS: usize = 8;

#[derive(Clone)]
pub(crate) struct Inbox {
    sender: async_channel::Sender<Vec<OsString>>,
    overflowed: Arc<AtomicBool>,
}

impl Inbox {
    pub(crate) fn new() -> (Self, async_channel::Receiver<Vec<OsString>>) {
        let (sender, receiver) = async_channel::bounded(MAX_PENDING_REQUESTS);
        (
            Self {
                sender,
                overflowed: Arc::new(AtomicBool::new(false)),
            },
            receiver,
        )
    }

    pub(crate) fn enqueue(&self, arguments: Vec<OsString>) {
        if matches!(
            self.sender.try_send(arguments),
            Err(async_channel::TrySendError::Full(_))
        ) {
            self.overflowed.store(true, Ordering::Relaxed);
        }
    }

    pub(crate) fn overflowed(&self) -> bool {
        self.overflowed.swap(false, Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_open_request_queue_reports_dropped_work() {
        let (inbox, receiver) = Inbox::new();
        for _ in 0..MAX_PENDING_REQUESTS {
            inbox.enqueue(Vec::new());
        }
        inbox.enqueue(Vec::new());
        assert!(inbox.overflowed());
        assert!(!inbox.overflowed());
        drop(receiver);
    }
}

#[cfg(target_os = "linux")]
pub(crate) mod linux {
    use std::ffi::OsString;
    use std::io::{self, Read, Write};
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::{Path, PathBuf};
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    use std::thread;
    use std::time::Duration;

    use super::Inbox;

    const MAX_ARGUMENTS: usize = 32;
    const MAX_REQUEST_BYTES: usize = 64 * 1024;
    const SOCKET_MODE: u32 = 0o600;
    const DIRECTORY_MODE: u32 = 0o700;

    pub(crate) struct Shutdown {
        stopped: Arc<AtomicBool>,
        #[cfg(test)]
        thread: thread::JoinHandle<()>,
    }

    impl Shutdown {
        pub(crate) fn stop(&self) {
            self.stopped.store(true, Ordering::Relaxed);
        }

        #[cfg(test)]
        fn join(self) {
            self.thread.join().expect("open-request listener stops");
        }
    }

    pub(crate) enum InstanceRole {
        Primary(Shutdown),
        Forwarded,
    }

    pub(crate) fn start_or_forward(arguments: &[OsString], inbox: Inbox) -> Result<InstanceRole, String> {
        let runtime = bookie_app_services::runtime_dir().map_err(|error| error.to_string())?;
        start_or_forward_at(&runtime.join("bookie").join("open.sock"), arguments, inbox)
    }

    fn start_or_forward_at(path: &Path, arguments: &[OsString], inbox: Inbox) -> Result<InstanceRole, String> {
        let directory = path
            .parent()
            .ok_or_else(|| "the open-request socket has no parent directory".to_string())?;
        ensure_private_directory(directory)?;
        for _ in 0..3 {
            match UnixStream::connect(path) {
                Ok(mut stream) => {
                    write_request(&mut stream, arguments).map_err(|error| error.to_string())?;
                    return Ok(InstanceRole::Forwarded);
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => {
                    remove_stale_socket(path)?;
                    continue;
                }
                Err(error) if error.kind() == io::ErrorKind::AddrInUse => continue,
                Err(error) => return Err(error.to_string()),
            }
            match UnixListener::bind(path) {
                Ok(listener) => {
                    if let Err(error) = listener.set_nonblocking(true) {
                        let _ = std::fs::remove_file(path);
                        return Err(error.to_string());
                    }
                    if let Err(error) = std::fs::set_permissions(path, std::fs::Permissions::from_mode(SOCKET_MODE)) {
                        let _ = std::fs::remove_file(path);
                        return Err(error.to_string());
                    }
                    let stopped = Arc::new(AtomicBool::new(false));
                    let thread_stop = stopped.clone();
                    let thread_path = path.to_path_buf();
                    let thread = thread::Builder::new()
                        .name("bookie-open-requests".into())
                        .spawn(move || serve(listener, thread_path, inbox, thread_stop))
                        .map_err(|error| {
                            let _ = std::fs::remove_file(path);
                            error.to_string()
                        })?;
                    #[cfg(test)]
                    let shutdown = Shutdown { stopped, thread };
                    #[cfg(not(test))]
                    let shutdown = {
                        drop(thread);
                        Shutdown { stopped }
                    };
                    return Ok(InstanceRole::Primary(shutdown));
                }
                Err(error) if error.kind() == io::ErrorKind::AddrInUse => continue,
                Err(error) => return Err(error.to_string()),
            }
        }
        Err("another BookiE instance did not finish starting".into())
    }

    fn ensure_private_directory(directory: &Path) -> Result<(), String> {
        match std::fs::symlink_metadata(directory) {
            Ok(metadata) if metadata.is_dir() => check_private_directory(directory, &metadata),
            Ok(_) => Err(format!("{} is not a directory", directory.display())),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                std::fs::DirBuilder::new()
                    .recursive(true)
                    .mode(DIRECTORY_MODE)
                    .create(directory)
                    .map_err(|error| error.to_string())?;
                let metadata = std::fs::symlink_metadata(directory).map_err(|error| error.to_string())?;
                check_private_directory(directory, &metadata)
            }
            Err(error) => Err(error.to_string()),
        }
    }

    fn check_private_directory(directory: &Path, metadata: &std::fs::Metadata) -> Result<(), String> {
        if metadata.uid() != unsafe { libc::geteuid() } || metadata.permissions().mode() & 0o777 != DIRECTORY_MODE {
            return Err(format!(
                "{} must be owned by this user with mode 0700",
                directory.display()
            ));
        }
        Ok(())
    }

    fn remove_stale_socket(path: &Path) -> Result<(), String> {
        let metadata = std::fs::symlink_metadata(path).map_err(|error| error.to_string())?;
        if !metadata.file_type().is_socket() || metadata.uid() != unsafe { libc::geteuid() } {
            return Err(format!("{} is not an owned Unix socket", path.display()));
        }
        std::fs::remove_file(path).map_err(|error| error.to_string())
    }

    fn serve(listener: UnixListener, path: PathBuf, inbox: Inbox, stopped: Arc<AtomicBool>) {
        while !stopped.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                    if let Ok(arguments) = read_request(&mut stream) {
                        inbox.enqueue(arguments);
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => thread::sleep(Duration::from_millis(50)),
                Err(_) => break,
            }
        }
        let _ = std::fs::remove_file(path);
    }

    fn write_request(stream: &mut UnixStream, arguments: &[OsString]) -> io::Result<()> {
        let bytes = encoded_request(arguments)?;
        stream.set_write_timeout(Some(Duration::from_secs(2)))?;
        stream.write_all(&bytes)
    }

    fn read_request(stream: &mut UnixStream) -> io::Result<Vec<OsString>> {
        let mut count = [0; 2];
        stream.read_exact(&mut count)?;
        let count = u16::from_be_bytes(count) as usize;
        if count > MAX_ARGUMENTS {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "too many open-request arguments",
            ));
        }
        let mut total = 2;
        let mut arguments = Vec::with_capacity(count);
        for _ in 0..count {
            let mut size = [0; 4];
            stream.read_exact(&mut size)?;
            total += size.len();
            let size = u32::from_be_bytes(size) as usize;
            total = total.saturating_add(size);
            if total > MAX_REQUEST_BYTES {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "open request is too large"));
            }
            let mut argument = vec![0; size];
            stream.read_exact(&mut argument)?;
            arguments.push(OsString::from_vec(argument));
        }
        Ok(arguments)
    }

    fn encoded_request(arguments: &[OsString]) -> io::Result<Vec<u8>> {
        if arguments.len() > MAX_ARGUMENTS {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "too many open-request arguments",
            ));
        }
        let mut bytes = (arguments.len() as u16).to_be_bytes().to_vec();
        for argument in arguments {
            let argument = argument.as_os_str().as_bytes();
            let size = u32::try_from(argument.len())
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "open-request argument is too large"))?;
            bytes.extend_from_slice(&size.to_be_bytes());
            bytes.extend_from_slice(argument);
            if bytes.len() > MAX_REQUEST_BYTES {
                return Err(io::Error::new(io::ErrorKind::InvalidInput, "open request is too large"));
            }
        }
        Ok(bytes)
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::os::unix::ffi::OsStringExt;

        #[test]
        fn request_encoding_preserves_non_utf8_arguments_and_batches() {
            let arguments = vec![
                OsString::from_vec(vec![b'/', b't', b'm', b'p', b'/', 0xff]),
                "two.sql".into(),
            ];
            let encoded = encoded_request(&arguments).unwrap();
            let (mut writer, mut reader) = UnixStream::pair().unwrap();
            writer.write_all(&encoded).unwrap();
            assert_eq!(read_request(&mut reader).unwrap(), arguments);
        }

        #[test]
        fn a_running_instance_receives_the_followup_request() {
            let directory = tempfile::tempdir().unwrap();
            let path = directory.path().join("bookie").join("open.sock");
            let (primary, requests) = Inbox::new();
            let InstanceRole::Primary(shutdown) = start_or_forward_at(&path, &[], primary).unwrap() else {
                panic!("first process must own the socket");
            };
            let (secondary, _) = Inbox::new();
            let arguments = vec!["report.sql".into()];
            assert!(matches!(
                start_or_forward_at(&path, &arguments, secondary).unwrap(),
                InstanceRole::Forwarded
            ));
            assert_eq!(requests.recv_blocking().unwrap(), arguments);
            shutdown.stop();
            shutdown.join();
            assert!(!path.exists());
        }

        #[test]
        fn request_size_is_bounded() {
            let arguments = vec![OsString::from("x".repeat(MAX_REQUEST_BYTES))];
            assert_eq!(
                encoded_request(&arguments).unwrap_err().kind(),
                io::ErrorKind::InvalidInput
            );
        }
    }
}
