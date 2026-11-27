//! Shell discovery and PTY command construction.

use crate::protocol::ShellInfo;
use portable_pty::CommandBuilder;
use std::collections::HashSet;
use std::path::Path;

pub(crate) fn discover_system_shells() -> Vec<ShellInfo> {
    let mut shells = Vec::new();
    let mut seen_paths = HashSet::new();

    let mut add_shell = |path_str: String| {
        let trimmed = path_str.trim();
        if trimmed.is_empty() {
            return;
        }
        let path = Path::new(trimmed);
        if !path.is_file() || !is_executable_file(path) {
            return;
        }
        let canonical = std::fs::canonicalize(path)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|_| trimmed.to_string());
        if !seen_paths.insert(canonical) {
            return;
        }
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(trimmed)
            .to_string();
        shells.push(ShellInfo {
            name,
            path: trimmed.to_string(),
        });
    };

    #[cfg(unix)]
    {
        if let Ok(default_shell) = std::env::var("SHELL") {
            add_shell(default_shell);
        }
        if let Ok(etc_shells) = std::fs::read_to_string("/etc/shells") {
            for line in etc_shells.lines() {
                let line = line.trim();
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                let lower = line.to_ascii_lowercase();
                if lower.ends_with("nologin") || lower.ends_with("/false") {
                    continue;
                }
                add_shell(line.to_string());
            }
        }
        for fallback in [
            "/bin/zsh",
            "/bin/bash",
            "/opt/homebrew/bin/fish",
            "/usr/local/bin/fish",
            "/usr/bin/fish",
            "/bin/sh",
        ] {
            add_shell(fallback.to_string());
        }
    }

    #[cfg(windows)]
    {
        for bin in [
            "pwsh.exe",
            "powershell.exe",
            "cmd.exe",
            "bash.exe",
            "wsl.exe",
        ] {
            if let Some(found) = find_on_path(bin) {
                add_shell(found);
            }
        }
        if let Ok(comspec) = std::env::var("COMSPEC") {
            add_shell(comspec);
        }
    }

    if shells.is_empty() {
        #[cfg(unix)]
        shells.push(ShellInfo {
            name: "sh".to_string(),
            path: "/bin/sh".to_string(),
        });
        #[cfg(windows)]
        shells.push(ShellInfo {
            name: "cmd.exe".to_string(),
            path: std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".to_string()),
        });
    }

    shells
}

pub(crate) fn build_shell_command(
    requested_shell: Option<&str>,
    available: &[ShellInfo],
    requested_cwd: Option<&str>,
) -> (CommandBuilder, String) {
    let chosen = requested_shell
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(|| available.first().map(|s| s.path.clone()))
        .unwrap_or_else(|| {
            #[cfg(unix)]
            {
                std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".to_string())
            }
            #[cfg(windows)]
            {
                std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".to_string())
            }
        });

    let title = Path::new(&chosen)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("shell")
        .to_string();

    let mut cmd = CommandBuilder::new(&chosen);
    let cwd = requested_cwd
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(Path::new)
        .filter(|p| p.is_dir())
        .map(Path::to_path_buf)
        .or_else(|| std::env::current_dir().ok().filter(|p| p.is_dir()))
        .or_else(user_home_dir);
    if let Some(dir) = cwd {
        cmd.cwd(dir);
    }
    cmd.env("TERM", "xterm-256color");
    cmd.env("COLORTERM", "truecolor");
    (cmd, title)
}

#[cfg(unix)]
fn is_executable_file(path: &Path) -> bool {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let Ok(c_path) = CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    unsafe { libc::access(c_path.as_ptr(), libc::X_OK) == 0 }
}

#[cfg(not(unix))]
fn is_executable_file(_path: &Path) -> bool {
    true
}

fn user_home_dir() -> Option<std::path::PathBuf> {
    #[cfg(unix)]
    let var = "HOME";
    #[cfg(not(unix))]
    let var = "USERPROFILE";
    std::env::var_os(var)
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_dir())
}

#[cfg(windows)]
fn find_on_path(bin: &str) -> Option<String> {
    let path_var = std::env::var("PATH").ok()?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(bin);
        if candidate.is_file() {
            return Some(candidate.to_string_lossy().into_owned());
        }
    }
    None
}
