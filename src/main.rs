mod client;
mod daemon;
mod endpoint;
mod platform;
mod protocol;
mod terminal_encoding;

use anyhow::Result;
use clap::{Parser, Subcommand};
use endpoint::{SessionEndpoint, connect_or_spawn_daemon};
use interprocess::local_socket::Stream as LocalSocketStream;
use protocol::{ClientMessage, ServerMessage, read_frame, write_frame};
use std::io::{BufRead, IsTerminal, Write};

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
    /// Stop the background daemon and terminate all terminal processes in the session
    Kill {
        /// Skip the confirmation prompt
        #[arg(short, long)]
        yes: bool,
    },
}

/// Window count used by the kill prompt; falls back to zero when unavailable.
fn session_window_count(stream: &mut LocalSocketStream) -> Result<usize> {
    write_frame(stream, &ClientMessage::RequestSnapshot)?;
    match read_frame::<_, ServerMessage>(stream)? {
        Some(ServerMessage::Snapshot(snapshot)) => Ok(snapshot.windows.len()),
        _ => Ok(0),
    }
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let endpoint = SessionEndpoint::resolve(&cli.session)?;

    if cli.daemon {
        return daemon::run_daemon(&endpoint);
    }

    match cli.command {
        Some(Commands::List) => {
            let mut stream = connect_or_spawn_daemon(&endpoint)?;
            write_frame(&mut stream, &ClientMessage::RequestSnapshot)?;
            if let Some(ServerMessage::Snapshot(snap)) = read_frame(&mut stream)? {
                println!(
                    "Session '{}' ({} windows, {} spaces):",
                    endpoint.session_name,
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
            }
            Ok(())
        }
        Some(Commands::Kill { yes }) => {
            let Ok(mut stream) = endpoint.try_connect() else {
                println!("Session '{}' is not running.", endpoint.session_name);
                return Ok(());
            };

            // Killing a session destroys every process it holds, so an interactive
            // shell gets one chance to back out. Pipes and `--yes` proceed directly.
            let windows = session_window_count(&mut stream)?;
            let interactive = std::io::stdin().is_terminal();
            if !yes && interactive {
                print!(
                    "Terminate {} window{} in session '{}'? [y/N] ",
                    windows,
                    if windows == 1 { "" } else { "s" },
                    endpoint.session_name
                );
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
        None => client::run_client(&endpoint),
    }
}
