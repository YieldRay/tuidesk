//! Background session daemon managing PTYs, virtual spaces, and client IPC connections.

mod event_loop;
mod shell;
mod state;
mod window;

#[cfg(test)]
mod tests;

use crate::endpoint::{SessionEndpoint, bind_session_listener};
use anyhow::Result;
use event_loop::{ClientEvent, DaemonChannels, SessionDaemon};
use std::sync::mpsc;
use window::PtyOutputEvent;

/// Bounded PTY output channel capacity (512 * 8 KiB = 4 MiB max queued output across windows).
const PTY_OUTPUT_QUEUE_CAPACITY: usize = 512;

pub fn run_daemon(endpoint: &SessionEndpoint) -> Result<()> {
    let (listener, _instance_lock, socket_inode) = bind_session_listener(endpoint)?;

    let (event_tx, event_rx) = mpsc::channel::<ClientEvent>();
    let (pty_tx, pty_rx) = mpsc::sync_channel::<PtyOutputEvent>(PTY_OUTPUT_QUEUE_CAPACITY);
    let (wake_tx, wake_rx) = mpsc::channel::<()>();

    let channels = DaemonChannels {
        wake_rx,
        event_rx,
        pty_rx,
        event_tx,
        pty_tx,
        wake_tx,
    };

    let mut daemon = SessionDaemon::new(endpoint.session_name.clone());
    daemon.run(listener, channels);

    endpoint.remove_own_socket(socket_inode);
    Ok(())
}
