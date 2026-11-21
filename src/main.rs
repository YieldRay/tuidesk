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
    /// Session name to attach to or create (processes persist per session when TUI exits)
    #[arg(short, long, default_value = "default")]
    session: String,

    /// Internal flag used to start the background session daemon
    #[arg(long, hide = true)]
    daemon: bool,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// List active windows in the session
    List,
    /// List all active sessions
    Sessions,
    /// Stop the background daemon and terminate all terminal processes in the session
    Kill {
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

    if cli.daemon {
        let endpoint = SessionEndpoint::resolve(&cli.session)?;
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
        Some(Commands::List) => {
            let endpoint = SessionEndpoint::resolve(&cli.session)?;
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
        Some(Commands::Kill { yes }) => {
            let endpoint = SessionEndpoint::resolve(&cli.session)?;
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
            }

            write_frame(&mut stream, &ClientMessage::ShutdownDaemon)?;
            println!("Shut down session '{}'.", endpoint.session_name);
            Ok(())
        }
        None => {
            let endpoint = SessionEndpoint::resolve(&cli.session)?;
            client::run_client(&endpoint)
        }
    }
}
