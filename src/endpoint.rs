use crate::platform::{FileLock, default_state_dir, ensure_private_dir};
use crate::protocol::{ClientMessage, ServerMessage, SessionSnapshot, read_frame, write_frame};
use anyhow::{Context, Result};
#[cfg(unix)]
use interprocess::local_socket::{GenericFilePath, ToFsName};
#[cfg(windows)]
use interprocess::local_socket::{GenericNamespaced, ToNsName};
use interprocess::local_socket::{ListenerOptions, Name, prelude::*};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct SessionEndpoint {
    /// Original user-visible session name (`"default"` when empty).
    pub session_name: String,
    /// Bijective filesystem/pipe-safe key derived from `session_name`.
    pub encoded_name: String,
    pub socket_display: String,
    pub lock_path: PathBuf,
}

impl SessionEndpoint {
    pub fn resolve(raw_session_name: &str) -> Result<Self> {
        let base_dir = session_state_dir()?;
        Self::resolve_in_dir(raw_session_name, &base_dir)
    }

    pub fn resolve_in_dir(raw_session_name: &str, base_dir: &std::path::Path) -> Result<Self> {
        if raw_session_name.chars().any(char::is_control) {
            anyhow::bail!("session name must not contain control characters");
        }
        let session_name = if raw_session_name.is_empty() {
            "default".to_string()
        } else {
            raw_session_name.to_string()
        };
        let encoded_name = encode_session_key(&session_name);

        ensure_private_dir(base_dir)?;

        let lock_path = base_dir.join(format!("{encoded_name}.lock"));

        #[cfg(unix)]
        let socket_display = {
            let candidate = base_dir.join(format!("{encoded_name}.sock"));
            let rendered = candidate.to_string_lossy().into_owned();
            // `sockaddr_un.sun_path` is 104 bytes on macOS/BSD and 108 on Linux.
            if rendered.len() >= 100 {
                anyhow::bail!(
                    "session socket path is too long ({} bytes): {}",
                    rendered.len(),
                    rendered
                );
            }
            rendered
        };

        #[cfg(windows)]
        let socket_display = {
            let user_scope = crate::platform::current_user_sid_string()
                .unwrap_or_else(|_| std::env::var("USERNAME").unwrap_or_else(|_| "user".into()));
            format!("tuidesk-{user_scope}-{encoded_name}")
        };

        Ok(Self {
            session_name,
            encoded_name,
            socket_display,
            lock_path,
        })
    }

    pub fn to_socket_name(&self) -> std::io::Result<Name<'_>> {
        #[cfg(unix)]
        {
            self.socket_display.as_str().to_fs_name::<GenericFilePath>()
        }
        #[cfg(windows)]
        {
            self.socket_display
                .as_str()
                .to_ns_name::<GenericNamespaced>()
        }
    }

    pub fn try_connect(&self) -> std::io::Result<LocalSocketStream> {
        let name = self.to_socket_name()?;
        LocalSocketStream::connect(name)
    }

    /// Acquires an exclusive lock serializing daemon startup and stale-socket cleanup.
    pub fn acquire_startup_lock(&self, timeout: Duration) -> Result<FileLock> {
        FileLock::acquire(&self.lock_path, timeout)
    }

    pub fn daemon_lock_path(&self) -> PathBuf {
        self.lock_path
            .with_file_name(format!("{}.daemon.lock", self.encoded_name))
    }

    /// Tries to acquire an exclusive per-daemon instance lock without blocking.
    pub fn try_acquire_instance_lock(&self) -> Result<Option<FileLock>> {
        FileLock::try_acquire(&self.daemon_lock_path())
    }

    /// Reads the PID recorded in the daemon instance lock file, if present and valid.
    pub fn read_daemon_pid(&self) -> Option<u32> {
        std::fs::read_to_string(self.daemon_lock_path())
            .ok()?
            .trim()
            .parse::<u32>()
            .ok()
            .filter(|&pid| pid > 0)
    }

    /// Removes the socket file on Unix **only** if no live listener accepts connections on it.
    /// Callers must hold the per-session startup lock (`acquire_startup_lock`) when cleaning up
    /// before binding.
    #[cfg(unix)]
    pub fn cleanup_dead_socket(&self) -> Result<()> {
        let path = PathBuf::from(&self.socket_display);
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            return Ok(());
        };
        match self.try_connect() {
            Ok(_alive) => {
                anyhow::bail!(
                    "session '{}' is already running at {}",
                    self.session_name,
                    self.socket_display
                );
            }
            Err(err)
                if matches!(
                    err.kind(),
                    std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::NotFound
                ) =>
            {
                let _ = std::fs::remove_file(&path);
                Ok(())
            }
            Err(err) => {
                // If it's a leftover non-listening socket file that fails with another error
                // (e.g. SocketNotConnected / InvalidInput on some BSDs), verify it's a socket
                // owned by us before unlinking.
                use std::os::unix::fs::{FileTypeExt, MetadataExt};
                if meta.file_type().is_socket() && meta.uid() == crate::platform::current_uid() {
                    let _ = std::fs::remove_file(&path);
                    return Ok(());
                }
                Err(err).with_context(|| {
                    format!("probe existing session socket {}", self.socket_display)
                })
            }
        }
    }

    #[cfg(windows)]
    pub fn cleanup_dead_socket(&self) -> Result<()> {
        Ok(())
    }

    #[cfg(unix)]
    pub fn remove_own_socket(&self, expected_inode: Option<u64>) {
        use std::os::unix::fs::MetadataExt;
        let path = PathBuf::from(&self.socket_display);
        if let Ok(meta) = std::fs::symlink_metadata(&path) {
            if let Some(ino) = expected_inode
                && meta.ino() != ino
            {
                return;
            }
            let _ = std::fs::remove_file(&path);
        }
    }

    #[cfg(windows)]
    pub fn remove_own_socket(&self, _expected_inode: Option<u64>) {}
}

/// Bijective filesystem/pipe-safe encoding for session names:
/// - `[A-Za-z0-9_-]` pass through verbatim (`_` is not an escape prefix, so simple names stay readable).
/// - Every other UTF-8 byte becomes `~XX` (lowercase hex), so distinct names never collide.
/// - Names encoding to > 48 chars are compacted with FNV-1a-128 to keep socket paths under `SUN_LEN`.
pub fn encode_session_key(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for &b in name.as_bytes() {
        if b.is_ascii_alphanumeric() || b == b'-' || b == b'_' {
            out.push(b as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(&mut out, "~{b:02x}");
        }
    }
    if out.len() <= 48 {
        out
    } else {
        let prefix = &out[..24];
        let hash = fnv1a_128(name.as_bytes());
        format!("{prefix}~h{hash:032x}")
    }
}

fn fnv1a_128(bytes: &[u8]) -> u128 {
    let mut hash: u128 = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;
    for &b in bytes {
        hash ^= u128::from(b);
        hash = hash.wrapping_mul(0x0000_0000_0100_0000_0000_0000_0000_013b);
    }
    hash
}

#[cfg(unix)]
fn apply_socket_permissions(socket_path: &str) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(socket_path, std::fs::Permissions::from_mode(0o600));
}

pub fn bind_session_listener(
    endpoint: &SessionEndpoint,
) -> Result<(interprocess::local_socket::Listener, FileLock, Option<u64>)> {
    let Some(mut instance_lock) = endpoint.try_acquire_instance_lock()? else {
        anyhow::bail!(
            "session '{}' daemon is already running",
            endpoint.session_name
        );
    };
    let _ = instance_lock.write_pid();

    endpoint.cleanup_dead_socket()?;

    let create_listener = || -> std::io::Result<interprocess::local_socket::Listener> {
        let name = endpoint.to_socket_name()?;
        let opts = ListenerOptions::new().name(name).reclaim_name(false);
        #[cfg(windows)]
        let opts = {
            use interprocess::os::windows::local_socket::ListenerOptionsExt;
            let sd = crate::platform::owner_only_pipe_security_descriptor()?;
            opts.security_descriptor(sd)
        };
        opts.create_sync()
    };

    let listener = create_listener()
        .with_context(|| format!("bind daemon socket {}", endpoint.socket_display))?;

    #[cfg(unix)]
    let socket_inode = {
        use std::os::unix::fs::MetadataExt;
        apply_socket_permissions(&endpoint.socket_display);
        std::fs::symlink_metadata(&endpoint.socket_display)
            .ok()
            .map(|m| m.ino())
    };
    #[cfg(not(unix))]
    let socket_inode = None;

    Ok((listener, instance_lock, socket_inode))
}

pub fn session_state_dir() -> Result<PathBuf> {
    if let Ok(override_dir) = std::env::var("TUIDESK_STATE_DIR")
        && !override_dir.trim().is_empty()
    {
        return Ok(PathBuf::from(override_dir.trim()));
    }
    Ok(default_state_dir())
}

/// Summary of an active session discovered in the state directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredSession {
    pub session_name: String,
    pub space_count: usize,
    pub window_count: usize,
    pub busy_count: usize,
}

/// Probes a live daemon stream for a snapshot and returns its session summary.
fn probe_stream_snapshot(stream: &mut LocalSocketStream) -> Option<SessionSnapshot> {
    #[cfg(unix)]
    {
        let _ = stream.set_recv_timeout(Some(Duration::from_millis(500)));
    }
    write_frame(stream, &ClientMessage::RequestSnapshot).ok()?;
    match read_frame::<_, ServerMessage>(stream).ok()? {
        Some(ServerMessage::Snapshot(snap)) => Some(snap),
        _ => None,
    }
}

/// Connects to an endpoint if a daemon is running and fetches a snapshot without spawning one.
pub fn query_running_session(endpoint: &SessionEndpoint) -> Result<Option<SessionSnapshot>> {
    let Ok(mut stream) = endpoint.try_connect() else {
        return Ok(None);
    };
    #[cfg(unix)]
    {
        let _ = stream.set_recv_timeout(Some(Duration::from_secs(2)));
    }
    write_frame(&mut stream, &ClientMessage::RequestSnapshot)?;
    match read_frame::<_, ServerMessage>(&mut stream)? {
        Some(ServerMessage::Snapshot(snap)) => Ok(Some(snap)),
        _ => Ok(None),
    }
}

/// Discovers active sessions inside `dir` by probing live sockets (Unix) or named pipes (Windows).
pub fn discover_active_sessions_in_dir(dir: &Path) -> Result<Vec<DiscoveredSession>> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Ok(Vec::new());
    };

    let mut sessions = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(mut stream) = connect_candidate_entry(&path) else {
            continue;
        };
        if let Some(snap) = probe_stream_snapshot(&mut stream) {
            let busy_count = snap.windows.iter().filter(|w| w.busy).count();
            sessions.push(DiscoveredSession {
                session_name: snap.session_name,
                space_count: snap.spaces.len(),
                window_count: snap.windows.len(),
                busy_count,
            });
        }
    }
    sessions.sort_by(|a, b| a.session_name.cmp(&b.session_name));
    Ok(sessions)
}

#[cfg(unix)]
fn connect_candidate_entry(path: &Path) -> Option<LocalSocketStream> {
    if path.extension().and_then(|ext| ext.to_str()) != Some("sock") {
        return None;
    }
    let rendered = path.to_str()?;
    let name = rendered.to_fs_name::<GenericFilePath>().ok()?;
    LocalSocketStream::connect(name).ok()
}

#[cfg(windows)]
fn connect_candidate_entry(path: &Path) -> Option<LocalSocketStream> {
    let file_name = path.file_name()?.to_str()?;
    let encoded_name = file_name.strip_suffix(".daemon.lock")?;
    let user_scope = crate::platform::current_user_sid_string()
        .unwrap_or_else(|_| std::env::var("USERNAME").unwrap_or_else(|_| "user".into()));
    let pipe_name = format!("tuidesk-{user_scope}-{encoded_name}");
    let name = pipe_name.as_str().to_ns_name::<GenericNamespaced>().ok()?;
    LocalSocketStream::connect(name).ok()
}

/// Discovers active sessions in the default `session_state_dir()`.
pub fn discover_active_sessions() -> Result<Vec<DiscoveredSession>> {
    let dir = session_state_dir()?;
    discover_active_sessions_in_dir(&dir)
}

pub fn connect_or_spawn_daemon(endpoint: &SessionEndpoint) -> Result<LocalSocketStream> {
    if let Ok(stream) = endpoint.try_connect() {
        return Ok(stream);
    }

    // Hold the startup lock across spawn + first-connect so concurrent auto-starts of the same
    // session yield exactly one daemon, and later callers connect as soon as the lock is released.
    {
        let _startup_guard = endpoint.acquire_startup_lock(Duration::from_secs(6))?;

        if let Ok(stream) = endpoint.try_connect() {
            return Ok(stream);
        }

        spawn_detached_daemon(&endpoint.session_name)?;

        // Wait inside the lock until the new daemon listens, so the next caller connects instead
        // of spawning a duplicate daemon.
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Ok(stream) = endpoint.try_connect() {
                return Ok(stream);
            }
            if Instant::now() >= deadline {
                anyhow::bail!(
                    "timed out waiting for the tuidesk daemon '{}' at {}",
                    endpoint.session_name,
                    endpoint.socket_display
                );
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }
}

fn spawn_detached_daemon(session_name: &str) -> Result<()> {
    let exe = std::env::current_exe().context("locate current executable")?;
    let mut cmd = Command::new(exe);
    // Pass `--daemon=<name>` as a single argument so names starting with `-` (e.g. `-work`)
    // are not misinterpreted by clap as separate CLI flags.
    cmd.arg(format!("--daemon={session_name}"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
    }

    let mut child = cmd.spawn().context("spawn detached tuidesk daemon")?;
    // Reap the direct child in a helper thread if it exits early (e.g. lost a startup race),
    // avoiding a zombie in long-lived callers.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinct_session_names_never_collide() {
        let a = encode_session_key("prod/a");
        let b = encode_session_key("prod?a");
        let c = encode_session_key("prod_a");
        let d = encode_session_key("prod~2fa");
        assert_ne!(a, b);
        assert_ne!(a, c);
        assert_ne!(b, c);
        assert_ne!(a, d);
    }

    #[test]
    fn simple_session_names_remain_readable() {
        assert_eq!(encode_session_key("work"), "work");
        assert_eq!(encode_session_key("my-session_1"), "my-session_1");
        assert_eq!(encode_session_key("-work"), "-work");
    }

    #[test]
    fn control_chars_in_session_name_are_rejected() {
        let tmp = std::env::temp_dir().join(format!("td_sess_ctrl_{}", std::process::id()));
        let err = SessionEndpoint::resolve_in_dir("bad\nname", &tmp).unwrap_err();
        assert!(err.to_string().contains("control"));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[cfg(unix)]
    #[test]
    fn state_dir_is_created_with_0700_permissions_and_uid_scoped_fallback() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = std::env::temp_dir().join(format!("td_priv_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755)).unwrap();

        let ep = SessionEndpoint::resolve_in_dir("alpha", &tmp).unwrap();
        let mode = std::fs::metadata(&tmp).unwrap().permissions().mode() & 0o777;
        assert_eq!(
            mode, 0o700,
            "session directory permissions must be tightened to 0700"
        );
        assert_eq!(ep.session_name, "alpha");
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
