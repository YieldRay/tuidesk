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

pub use event_loop::install_signal_handlers;

pub fn run_daemon(endpoint: &SessionEndpoint) -> Result<()> {
    let (listener, _instance_lock, socket_identity) = bind_session_listener(endpoint)?;

    let (event_tx, event_rx) = mpsc::channel::<ClientEvent>();
    let (wake_tx, wake_rx) = mpsc::channel::<()>();

    let channels = DaemonChannels {
        wake_rx,
        event_rx,
        event_tx,
        wake_tx,
    };

    let mut daemon = SessionDaemon::new(endpoint.session_name.clone());
    daemon.run(endpoint, listener, channels);

    endpoint.remove_own_socket(socket_identity);
    Ok(())
}
