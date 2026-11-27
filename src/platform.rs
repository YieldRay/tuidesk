use anyhow::{Context, Result};
use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Exclusive cross-process file lock held during daemon startup/binding.
pub struct FileLock {
    file: File,
}

impl FileLock {
    /// Opens or creates `path` and acquires an exclusive advisory lock, waiting up to `timeout`.
    pub fn acquire(path: &Path, timeout: Duration) -> Result<Self> {
        let file = open_lock_file(path)?;
        let deadline = Instant::now() + timeout;
        loop {
            match try_lock_exclusive(&file) {
                Ok(true) => return Ok(Self { file }),
                Ok(false) => {
                    if Instant::now() >= deadline {
                        anyhow::bail!("timed out acquiring session lock {}", path.display());
                    }
                    std::thread::sleep(Duration::from_millis(15));
                }
                Err(err) => {
                    return Err(err)
                        .with_context(|| format!("lock session file {}", path.display()));
                }
            }
        }
    }

    /// Tries to acquire an exclusive non-blocking lock immediately.
    pub fn try_acquire(path: &Path) -> Result<Option<Self>> {
        let file = open_lock_file(path)?;
        match try_lock_exclusive(&file) {
            Ok(true) => Ok(Some(Self { file })),
            Ok(false) => Ok(None),
            Err(err) => Err(err).with_context(|| format!("lock session file {}", path.display())),
        }
    }

    /// Writes the current process ID into the locked file so `kill` can stop a daemon even if
    /// its IPC wire format differs from the current client build or it is unresponsive.
    pub fn write_pid(&mut self) -> Result<()> {
        use std::io::{Seek, SeekFrom, Write};
        self.file.set_len(0)?;
        self.file.seek(SeekFrom::Start(0))?;
        write!(self.file, "{}", std::process::id())?;
        self.file.flush()?;
        Ok(())
    }
}

/// Terminates a daemon process by PID when IPC shutdown cannot be delivered.
#[cfg(unix)]
pub fn terminate_process(pid: u32) -> std::io::Result<()> {
    if pid <= 1 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "refusing to signal pid <= 1",
        ));
    }
    let pid_t = libc::pid_t::try_from(pid)
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid pid"))?;
    let rc = unsafe { libc::kill(pid_t, libc::SIGTERM) };
    if rc == 0 {
        return Ok(());
    }
    let err = std::io::Error::last_os_error();
    if err.raw_os_error() == Some(libc::ESRCH) {
        return Ok(());
    }
    Err(err)
}

/// Terminates a daemon process by PID when IPC shutdown cannot be delivered.
#[cfg(windows)]
pub fn terminate_process(pid: u32) -> std::io::Result<()> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess};
    let handle = unsafe { OpenProcess(PROCESS_TERMINATE, 0, pid) };
    if handle.is_null() {
        return Err(std::io::Error::last_os_error());
    }
    let ok = unsafe { TerminateProcess(handle, 1) };
    let err = std::io::Error::last_os_error();
    unsafe {
        let _ = CloseHandle(handle);
    }
    if ok != 0 { Ok(()) } else { Err(err) }
}

impl Drop for FileLock {
    fn drop(&mut self) {
        let _ = unlock_file(&self.file);
    }
}

fn open_lock_file(path: &Path) -> Result<File> {
    let mut opts = OpenOptions::new();
    opts.create(true).read(true).write(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    opts.open(path)
        .with_context(|| format!("open lock file {}", path.display()))
}

#[cfg(unix)]
fn try_lock_exclusive(file: &File) -> std::io::Result<bool> {
    use std::os::fd::AsRawFd;
    loop {
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc == 0 {
            return Ok(true);
        }
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::EINTR) {
            continue;
        }
        if err.kind() == std::io::ErrorKind::WouldBlock
            || err.raw_os_error() == Some(libc::EWOULDBLOCK)
            || err.raw_os_error() == Some(libc::EAGAIN)
        {
            return Ok(false);
        }
        return Err(err);
    }
}

#[cfg(unix)]
fn unlock_file(file: &File) -> std::io::Result<()> {
    use std::os::fd::AsRawFd;
    loop {
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_UN) };
        if rc == 0 {
            return Ok(());
        }
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::EINTR) {
            continue;
        }
        return Err(err);
    }
}

/// Byte offset locked on Windows so mandatory byte-range locking never blocks reading the PID
/// text written at offset 0.
#[cfg(windows)]
const WINDOWS_LOCK_OFFSET: u32 = 0x1000;

#[cfg(windows)]
fn windows_lock_overlapped() -> windows_sys::Win32::System::IO::OVERLAPPED {
    let mut overlapped: windows_sys::Win32::System::IO::OVERLAPPED = unsafe { std::mem::zeroed() };
    overlapped.Anonymous.Anonymous.Offset = WINDOWS_LOCK_OFFSET;
    overlapped
}

#[cfg(windows)]
fn try_lock_exclusive(file: &File) -> std::io::Result<bool> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::ERROR_LOCK_VIOLATION;
    use windows_sys::Win32::Storage::FileSystem::{
        LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY, LockFileEx,
    };

    let mut overlapped = windows_lock_overlapped();
    let ok = unsafe {
        LockFileEx(
            file.as_raw_handle(),
            LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
            0,
            1,
            0,
            &mut overlapped,
        )
    };
    if ok != 0 {
        return Ok(true);
    }
    let err = std::io::Error::last_os_error();
    if err.raw_os_error() == Some(ERROR_LOCK_VIOLATION as i32) {
        Ok(false)
    } else {
        Err(err)
    }
}

#[cfg(windows)]
fn unlock_file(file: &File) -> std::io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::UnlockFileEx;

    let mut overlapped = windows_lock_overlapped();
    let ok = unsafe { UnlockFileEx(file.as_raw_handle(), 0, 1, 0, &mut overlapped) };
    if ok != 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

/// Ensures `dir` exists as a private per-user directory (`0700`, owned by the current UID on Unix).
pub fn ensure_private_dir(dir: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};

        if let Some(parent) = dir.parent()
            && !parent.as_os_str().is_empty()
            && !parent.exists()
        {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("create parent directory {}", parent.display()))?;
        }

        let mut builder = std::fs::DirBuilder::new();
        builder.mode(0o700);
        match builder.create(dir) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(err) => {
                return Err(err)
                    .with_context(|| format!("create session directory {}", dir.display()));
            }
        }

        let meta = std::fs::symlink_metadata(dir)
            .with_context(|| format!("inspect session directory {}", dir.display()))?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            anyhow::bail!(
                "session directory {} must be a real directory, not a symlink or file",
                dir.display()
            );
        }
        let uid = current_uid();
        if meta.uid() != uid {
            anyhow::bail!(
                "session directory {} is owned by uid {}, expected current uid {}",
                dir.display(),
                meta.uid(),
                uid
            );
        }
        let mode = meta.permissions().mode() & 0o777;
        if mode & 0o077 != 0 {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).with_context(
                || format!("tighten permissions on session directory {}", dir.display()),
            )?;
        }
        Ok(())
    }

    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir)
            .with_context(|| format!("create session directory {}", dir.display()))?;
        Ok(())
    }
}

#[cfg(unix)]
pub fn current_uid() -> u32 {
    unsafe { libc::geteuid() }
}

/// Default per-user runtime directory when `TUIDESK_STATE_DIR` is not set.
pub fn default_state_dir() -> PathBuf {
    #[cfg(unix)]
    {
        let uid = current_uid();
        if let Ok(xdg) = std::env::var("XDG_RUNTIME_DIR") {
            let trimmed = xdg.trim();
            if !trimmed.is_empty() {
                let candidate = PathBuf::from(trimmed).join("tuidesk");
                // Encoded session keys are capped at 48 bytes (`encode_session_key`), plus
                // `/` and `.sock` (6 bytes), leaving 45 bytes max to stay strictly under 100.
                if candidate.to_string_lossy().len() <= 45
                    && std::fs::symlink_metadata(trimmed).is_ok_and(|m| {
                        m.is_dir() && {
                            use std::os::unix::fs::MetadataExt;
                            m.uid() == uid
                        }
                    })
                {
                    return candidate;
                }
            }
        }
        PathBuf::from(format!("/tmp/tuidesk-{uid}"))
    }

    #[cfg(not(unix))]
    {
        if let Some(proj) = directories::ProjectDirs::from("fun", "yieldray", "tuidesk") {
            return proj.data_local_dir().to_path_buf();
        }
        std::env::temp_dir().join("tuidesk")
    }
}

/// Returns a stable per-user token for scoping Windows named pipes.
#[cfg(windows)]
pub fn current_user_sid_string() -> std::io::Result<String> {
    use std::ffi::c_void;
    use widestring::U16CStr;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, LocalFree};
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows_sys::Win32::Security::{GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    let mut token: HANDLE = std::ptr::null_mut();
    let opened = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) };
    if opened == 0 {
        return Err(std::io::Error::last_os_error());
    }

    struct HandleGuard(HANDLE);
    impl Drop for HandleGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
    let _token_guard = HandleGuard(token);

    let mut needed = 0u32;
    unsafe {
        let _ = GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut needed);
    }
    if needed == 0 {
        return Err(std::io::Error::last_os_error());
    }

    let needed_bytes = needed as usize;
    if needed_bytes < std::mem::size_of::<TOKEN_USER>() {
        return Err(std::io::Error::other(
            "GetTokenInformation returned undersized TOKEN_USER buffer",
        ));
    }
    let mut words = vec![0usize; needed_bytes.div_ceil(std::mem::size_of::<usize>())];
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenUser,
            words.as_mut_ptr().cast::<c_void>(),
            needed,
            &mut needed,
        )
    };
    if ok == 0 {
        return Err(std::io::Error::last_os_error());
    }

    let token_user = unsafe { &*(words.as_ptr().cast::<TOKEN_USER>()) };
    let mut sid_wstr: *mut u16 = std::ptr::null_mut();
    let conv = unsafe { ConvertSidToStringSidW(token_user.User.Sid, &mut sid_wstr) };
    if conv == 0 || sid_wstr.is_null() {
        return Err(std::io::Error::last_os_error());
    }

    let result = unsafe { U16CStr::from_ptr_str(sid_wstr) }
        .to_string()
        .map_err(std::io::Error::other);
    unsafe {
        let _ = LocalFree(sid_wstr.cast());
    }
    result
}

/// Builds a Windows `SecurityDescriptor` granting pipe access exclusively to the current user SID
/// (plus `LOCAL SYSTEM`), blocking `Everyone` / other local accounts from reading snapshots.
#[cfg(windows)]
pub fn owner_only_pipe_security_descriptor()
-> std::io::Result<interprocess::os::windows::security_descriptor::SecurityDescriptor> {
    use interprocess::os::windows::security_descriptor::SecurityDescriptor;
    use widestring::U16CString;

    let sid = current_user_sid_string()?;
    // D:P = Protected DACL
    // (A;;GA;;;<user-sid>) = Allow Generic All to current user
    // (A;;GA;;;SY)         = Allow Generic All to Local System
    let sddl = format!("D:P(A;;GA;;;{sid})(A;;GA;;;SY)");
    let wide = U16CString::from_str(&sddl).map_err(std::io::Error::other)?;
    SecurityDescriptor::deserialize(&wide)
}

/// Collects all parent process IDs that currently own at least one non-ConPTY child process
/// using a single process-table snapshot.
#[cfg(windows)]
pub fn windows_parent_pids_with_children() -> std::collections::HashSet<u32> {
    use std::collections::HashSet;
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };

    let mut parents = HashSet::new();
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot.is_null() || snapshot == INVALID_HANDLE_VALUE {
        return parents;
    }

    let mut entry = PROCESSENTRY32W {
        dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };

    let mut has_entry = unsafe { Process32FirstW(snapshot, &mut entry) != 0 };
    while has_entry {
        if entry.th32ParentProcessID != 0 && entry.th32ProcessID != entry.th32ParentProcessID {
            // ConPTY helpers (conhost.exe / OpenConsole.exe) are normally parented to the daemon,
            // not the shell. Filtering them keeps an idle shell idle under unusual console configs.
            let len = entry
                .szExeFile
                .iter()
                .position(|&ch| ch == 0)
                .unwrap_or(entry.szExeFile.len());
            let exe = String::from_utf16_lossy(&entry.szExeFile[..len]).to_ascii_lowercase();
            if exe != "conhost.exe" && exe != "openconsole.exe" {
                parents.insert(entry.th32ParentProcessID);
            }
        }
        has_entry = unsafe { Process32NextW(snapshot, &mut entry) != 0 };
    }

    unsafe {
        let _ = CloseHandle(snapshot);
    }
    parents
}

/// Verifies that a connected Unix domain socket peer has the same effective UID as the daemon.
#[cfg(unix)]
pub fn verify_peer_credentials(stream: &interprocess::local_socket::Stream) -> std::io::Result<()> {
    use interprocess::local_socket::traits::StreamCommon;
    let creds = stream.peer_creds()?;
    let Some(peer_uid) = creds.euid() else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "rejected socket client: peer effective UID unavailable",
        ));
    };
    let my_uid = current_uid();
    if peer_uid != my_uid {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!("rejected socket client from uid {peer_uid} (expected {my_uid})"),
        ));
    }
    Ok(())
}

#[cfg(not(unix))]
pub fn verify_peer_credentials(
    _stream: &interprocess::local_socket::Stream,
) -> std::io::Result<()> {
    Ok(())
}
