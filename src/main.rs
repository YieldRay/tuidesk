mod client;
mod daemon;
mod endpoint;
mod platform;
mod protocol;
mod terminal_encoding;

use anyhow::Result;
use clap::{Parser, Subcommand};
use endpoint::{
    SessionEndpoint, discover_active_sessions, probe_stream_snapshot_with_timeout,
    query_running_session,
};
use protocol::{ClientMessage, write_frame};
use std::io::{BufRead, IsTerminal, Write};
use std::time::{Duration, Instant};

#[derive(Debug, Parser)]
#[command(
    name = "tuidesk",
    version,
    about = "A persistent terminal desktop: floating PTY windows, a dock, and sessions that survive detaching"
)]
struct Cli {
    /// Internal flag used to start the background session daemon
    #[arg(long, hide = true, value_name = "SESSION")]
    daemon: Option<String>,

    /// Window shortcut prefix key (e.g. ctrl-b, ctrl-a, none)
    #[arg(long, global = true, value_name = "KEY")]
    prefix: Option<client::PrefixSetting>,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Attach to or create a session (default when no subcommand is given)
    Attach {
        /// Session name
        #[arg(default_value = "default")]
        session: String,
    },
    /// List active windows in a session
    List {
        /// Session name
        #[arg(default_value = "default")]
        session: String,
    },
    /// List all active sessions
    Sessions,
    /// Stop a session daemon and terminate all its terminal processes
    Kill {
        /// Session name
        #[arg(default_value = "default")]
        session: String,
        /// Skip the confirmation prompt
        #[arg(short, long)]
        yes: bool,
    },
}

/// Window count used by the kill prompt; returns `None` when unavailable (e.g. protocol mismatch
/// or a wedged daemon that does not respond promptly).
fn session_window_count(endpoint: &SessionEndpoint) -> Option<usize> {
    let stream = endpoint.try_connect().ok()?;
    let snap = probe_stream_snapshot_with_timeout(stream, Duration::from_millis(500)).ok()??;
    Some(snap.windows.len())
}

fn wait_until_stopped(endpoint: &SessionEndpoint, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if endpoint.try_connect().is_err() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    endpoint.try_connect().is_err()
}

fn resolve_prefix(cli_prefix: Option<client::PrefixSetting>) -> Result<Option<client::PrefixKey>> {
    if let Some(setting) = cli_prefix {
        return Ok(setting.into_key());
    }
    if let Ok(env_val) = std::env::var("TUIDESK_PREFIX")
        && !env_val.trim().is_empty()
    {
        return env_val
            .parse::<client::PrefixSetting>()
            .map(client::PrefixSetting::into_key)
            .map_err(anyhow::Error::msg);
    }
    Ok(Some(client::PrefixKey::DEFAULT))
}

fn main() -> Result<()> {
    let cli = Cli::parse();

    if let Some(session) = cli.daemon {
        daemon::install_signal_handlers();
        let endpoint = SessionEndpoint::resolve(&session)?;
        return daemon::run_daemon(&endpoint);
    }

    match cli.command {
        Some(Commands::Sessions) => {
            let sessions = discover_active_sessions()?;
            if sessions.is_empty() {
                println!("No active sessions.");
            } else {
                for s in sessions {
                    println!(
                        "{}: {} space{}, {} window{}, {} busy",
                        s.session_name,
                        s.space_count,
                        if s.space_count == 1 { "" } else { "s" },
                        s.window_count,
                        if s.window_count == 1 { "" } else { "s" },
                        s.busy_count
                    );
                }
            }
            Ok(())
        }
        Some(Commands::List { session }) => {
            let endpoint = SessionEndpoint::resolve(&session)?;
            let Some(snap) = query_running_session(&endpoint)? else {
                println!("Session '{}' is not running.", endpoint.session_name);
                return Ok(());
            };
            println!(
                "Session '{}' ({} window{}, {} space{}):",
                snap.session_name,
                snap.windows.len(),
                if snap.windows.len() == 1 { "" } else { "s" },
                snap.spaces.len(),
                if snap.spaces.len() == 1 { "" } else { "s" },
            );
            for space in &snap.spaces {
                let active = if space.id == snap.active_space {
                    " *"
                } else {
                    ""
                };
                println!(
                    "  space {} \"{}\"{} — {} window{}",
                    space.id,
                    space.name,
                    active,
                    space.window_count,
                    if space.window_count == 1 { "" } else { "s" },
                );
                for win in snap.windows.iter().filter(|w| w.space == space.id) {
                    println!(
                        "    #{} [{}] {}x{}+{}+{} {}",
                        win.id,
                        if win.minimized { "hidden" } else { "visible" },
                        win.rect.width,
                        win.rect.height,
                        win.rect.x,
                        win.rect.y,
                        win.title
                    );
                }
            }
            Ok(())
        }
        Some(Commands::Kill { session, yes }) => {
            let endpoint = SessionEndpoint::resolve(&session)?;
            let Ok(mut stream) = endpoint.try_connect() else {
                println!("Session '{}' is not running.", endpoint.session_name);
                return Ok(());
            };

            // Killing a session destroys every process it holds, so an interactive
            // shell gets one chance to back out. Pipes and `--yes` proceed directly.
            let interactive = std::io::stdin().is_terminal();
            if !yes && interactive {
                drop(stream);
                match session_window_count(&endpoint) {
                    Some(windows) => print!(
                        "Terminate {} window{} in session '{}'? [y/N] ",
                        windows,
                        if windows == 1 { "" } else { "s" },
                        endpoint.session_name
                    ),
                    None => print!("Terminate session '{}'? [y/N] ", endpoint.session_name),
                }
                std::io::stdout().flush()?;
                let mut answer = String::new();
                std::io::stdin().lock().read_line(&mut answer)?;
                if !matches!(answer.trim(), "y" | "Y" | "yes" | "YES" | "Yes") {
                    println!("Cancelled.");
                    return Ok(());
                }
                let Ok(fresh) = endpoint.try_connect() else {
                    println!("Session '{}' is not running.", endpoint.session_name);
                    return Ok(());
                };
                stream = fresh;
            }

            // Send graceful shutdown over IPC first, waiting long enough for the daemon to
            // close its listener and terminate child PTYs before falling back to its live PID.
            let ipc_sent = write_frame(&mut stream, &ClientMessage::ShutdownDaemon).is_ok();
            drop(stream);
            let stopped = ipc_sent && wait_until_stopped(&endpoint, Duration::from_secs(3));
            if stopped {
                println!("Shut down session '{}'.", endpoint.session_name);
                return Ok(());
            }

            if let Some(pid) = endpoint.read_live_daemon_pid()
                && platform::terminate_process(pid).is_ok()
                && wait_until_stopped(&endpoint, Duration::from_secs(2))
            {
                let _ = endpoint.cleanup_dead_socket();
                println!(
                    "Shut down session '{}' (PID {}).",
                    endpoint.session_name, pid
                );
                return Ok(());
            }

            anyhow::bail!(
                "failed to stop session '{}'; terminate its daemon process manually",
                endpoint.session_name
            );
        }
        Some(Commands::Attach { session }) => {
            let prefix = resolve_prefix(cli.prefix)?;
            let endpoint = SessionEndpoint::resolve(&session)?;
            client::run_client(&endpoint, prefix)
        }
        None => {
            let prefix = resolve_prefix(cli.prefix)?;
            let endpoint = SessionEndpoint::resolve("default")?;
            client::run_client(&endpoint, prefix)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_subcommands_take_positional_session_and_reject_session_flag() {
        let bare = Cli::try_parse_from(["tuidesk"]).unwrap();
        assert!(bare.daemon.is_none());
        assert!(bare.command.is_none());

        let attach_default = Cli::try_parse_from(["tuidesk", "attach"]).unwrap();
        assert!(matches!(
            attach_default.command,
            Some(Commands::Attach { ref session }) if session == "default"
        ));

        let attach_named = Cli::try_parse_from(["tuidesk", "attach", "work"]).unwrap();
        assert!(matches!(
            attach_named.command,
            Some(Commands::Attach { ref session }) if session == "work"
        ));

        let list_named = Cli::try_parse_from(["tuidesk", "list", "work"]).unwrap();
        assert!(matches!(
            list_named.command,
            Some(Commands::List { ref session }) if session == "work"
        ));

        let kill_named = Cli::try_parse_from(["tuidesk", "kill", "work", "-y"]).unwrap();
        assert!(matches!(
            kill_named.command,
            Some(Commands::Kill { ref session, yes: true }) if session == "work"
        ));

        let daemon_hyphen = Cli::try_parse_from(["tuidesk", "--daemon=-work"]).unwrap();
        assert_eq!(daemon_hyphen.daemon.as_deref(), Some("-work"));

        assert!(Cli::try_parse_from(["tuidesk", "--session", "work"]).is_err());

        // Default prefix is Ctrl+B; `--prefix` supports custom ctrl keys and `none`.
        assert_eq!(bare.prefix, None);
        assert_eq!(
            resolve_prefix(bare.prefix).unwrap(),
            Some(client::PrefixKey::DEFAULT)
        );
        let ctrl_a = Cli::try_parse_from(["tuidesk", "--prefix", "ctrl-a"]).unwrap();
        assert_eq!(
            ctrl_a.prefix,
            Some(client::PrefixSetting::Key("ctrl-a".parse().unwrap()))
        );
        let caret = Cli::try_parse_from(["tuidesk", "attach", "work", "--prefix", "^g"]).unwrap();
        assert_eq!(
            caret.prefix,
            Some(client::PrefixSetting::Key("^g".parse().unwrap()))
        );
        let disabled = Cli::try_parse_from(["tuidesk", "--prefix", "none"]).unwrap();
        assert_eq!(disabled.prefix, Some(client::PrefixSetting::None));
        assert!(Cli::try_parse_from(["tuidesk", "--prefix", "alt-b"]).is_err());
    }
}
