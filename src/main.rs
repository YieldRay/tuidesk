mod client;
mod daemon;
mod endpoint;
mod platform;
mod protocol;
mod terminal_encoding;

use anyhow::Result;
use clap::{Parser, Subcommand};
use endpoint::{SessionEndpoint, discover_active_sessions, query_running_session};
use interprocess::local_socket::Stream as LocalSocketStream;
use protocol::{ClientMessage, ServerMessage, read_frame, write_frame};
use std::io::{BufRead, IsTerminal, Write};
#[cfg(unix)]
use std::time::Duration;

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
fn session_window_count(stream: &mut LocalSocketStream) -> Option<usize> {
    #[cfg(unix)]
    {
        use interprocess::local_socket::prelude::*;
        let _ = stream.set_recv_timeout(Some(Duration::from_millis(500)));
    }
    write_frame(stream, &ClientMessage::RequestSnapshot).ok()?;
    match read_frame::<_, ServerMessage>(stream).ok()? {
        Some(ServerMessage::Snapshot(snapshot)) => Some(snapshot.windows.len()),
        _ => None,
    }
}

fn main() -> Result<()> {
    let cli = Cli::parse();

    if let Some(session) = cli.daemon {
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
                "Session '{}' ({} windows, {} spaces):",
                snap.session_name,
                snap.windows.len(),
                snap.spaces.len()
            );
            for space in &snap.spaces {
                let active = if space.id == snap.active_space {
                    " *"
                } else {
                    ""
                };
                println!(
                    "  space {} \"{}\"{} — {} windows",
                    space.id, space.name, active, space.window_count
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
                match session_window_count(&mut stream) {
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
                // Reconnect if the probe failed and the daemon closed the previous stream.
                if let Ok(fresh) = endpoint.try_connect() {
                    stream = fresh;
                }
            }

            // Reconnect if the probe closed the stream; if the daemon still ignores or rejects
            // the shutdown frame (e.g. different wire format), fall back to terminating its PID.
            let ipc_sent = write_frame(&mut stream, &ClientMessage::ShutdownDaemon).is_ok();
            let mut stopped = false;
            if ipc_sent {
                let deadline = std::time::Instant::now() + std::time::Duration::from_millis(800);
                while std::time::Instant::now() < deadline {
                    if endpoint.try_connect().is_err() {
                        stopped = true;
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(25));
                }
            }
            if !stopped {
                if let Some(pid) = endpoint.read_daemon_pid()
                    && platform::terminate_process(pid).is_ok()
                {
                    println!(
                        "Shut down session '{}' (PID {}).",
                        endpoint.session_name, pid
                    );
                    return Ok(());
                }
                if !ipc_sent {
                    anyhow::bail!(
                        "failed to stop session '{}'; terminate its daemon process manually",
                        endpoint.session_name
                    );
                }
            }
            println!("Shut down session '{}'.", endpoint.session_name);
            Ok(())
        }
        Some(Commands::Attach { session }) => {
            let endpoint = SessionEndpoint::resolve(&session)?;
            client::run_client(&endpoint)
        }
        None => {
            let endpoint = SessionEndpoint::resolve("default")?;
            client::run_client(&endpoint)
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
    }
}
