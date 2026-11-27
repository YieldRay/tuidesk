//! Daemon event loop and local IPC accept/client threads.

use crate::daemon::state::{ClientOutbox, SessionState};
use crate::endpoint::SessionEndpoint;
use crate::platform::verify_peer_credentials;
use crate::protocol::{ClientMessage, read_frame, write_frame};
use interprocess::local_socket::prelude::*;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

/// Maximum PTY output bytes processed per event-loop turn before checking timers and broadcasting.
const MAX_PTY_BYTES_PER_TICK: usize = 256 * 1024;
const BROADCAST_INTERVAL: Duration = Duration::from_millis(16);
/// Brief quiet-window coalescer for multi-chunk PTY frame writes (e.g. macOS 1 KiB PTY pipes
/// delivering a 30-50 KiB full-screen TUI frame across ~30 reads over ~1ms). Waiting for a short
/// lull ensures complete frames are broadcast atomically instead of tearing across two snapshots.
const PTY_COALESCE_QUIET: Duration = Duration::from_millis(2);
/// Upper bound on burst coalescing so continuous stdout floods still broadcast at 60 Hz.
const PTY_COALESCE_MAX: Duration = Duration::from_millis(6);
/// Upper bound on holding a broadcast while a child has DECSET 2026 synchronized output active.
const SYNC_UPDATE_MAX_HOLD: Duration = Duration::from_millis(32);
const ACTIVE_POLL_INTERVAL: Duration = Duration::from_millis(50);
const DETACHED_POLL_INTERVAL: Duration = Duration::from_millis(250);

static SIGNAL_SHUTDOWN: AtomicBool = AtomicBool::new(false);

/// Installs async-signal-safe `SIGTERM`/`SIGINT` handlers so terminating the daemon process
/// still runs `shutdown_all()` and removes its socket cleanly.
#[cfg(unix)]
pub fn install_signal_handlers() {
    extern "C" fn handle_termination_signal(_sig: libc::c_int) {
        SIGNAL_SHUTDOWN.store(true, Ordering::Relaxed);
    }

    unsafe {
        let mut sa: libc::sigaction = std::mem::zeroed();
        sa.sa_sigaction = handle_termination_signal as *const () as usize;
        libc::sigemptyset(&mut sa.sa_mask);
        sa.sa_flags = 0;
        libc::sigaction(libc::SIGTERM, &sa, std::ptr::null_mut());
        libc::sigaction(libc::SIGINT, &sa, std::ptr::null_mut());
    }
}

#[cfg(not(unix))]
pub fn install_signal_handlers() {}

pub(crate) enum ClientEvent {
    Command { client_id: u64, msg: ClientMessage },
    Connected { client_id: u64, tx: ClientOutbox },
    Disconnected { client_id: u64 },
}

/// Channels wiring the daemon's control plane (IPC) and loop wakeups together.
pub(crate) struct DaemonChannels {
    pub(crate) wake_rx: Receiver<()>,
    pub(crate) event_rx: Receiver<ClientEvent>,
    pub(crate) event_tx: Sender<ClientEvent>,
    pub(crate) wake_tx: Sender<()>,
}

pub(crate) struct SessionDaemon {
    state: SessionState,
    running: Arc<AtomicBool>,
}

impl SessionDaemon {
    pub(crate) fn new(session_name: String) -> Self {
        Self {
            state: SessionState::new(session_name, 120, 36),
            running: Arc::new(AtomicBool::new(true)),
        }
    }

    pub(crate) fn run(
        &mut self,
        endpoint: &SessionEndpoint,
        listener: interprocess::local_socket::Listener,
        channels: DaemonChannels,
    ) {
        let DaemonChannels {
            wake_rx,
            event_rx,
            event_tx,
            wake_tx,
        } = channels;
        let accept_handle = spawn_accept_loop(
            listener,
            event_tx.clone(),
            wake_tx.clone(),
            Arc::clone(&self.running),
        );

        let mut last_broadcast = Instant::now();
        let mut pty_burst_started: Option<Instant> = None;
        let mut pty_last_output: Option<Instant> = None;

        while self.running.load(Ordering::Relaxed) && !SIGNAL_SHUTDOWN.load(Ordering::Relaxed) {
            let now = Instant::now();
            let poll_interval = if self.state.is_dirty() && self.state.has_attached_clients() {
                next_broadcast_delay(
                    now,
                    last_broadcast,
                    pty_burst_started,
                    pty_last_output,
                    self.state.any_visible_sync_update_active(),
                )
            } else if self.state.has_attached_clients() || self.state.has_pending_auto_close() {
                ACTIVE_POLL_INTERVAL
            } else {
                DETACHED_POLL_INTERVAL
            };
            match wake_rx.recv_timeout(poll_interval) {
                Ok(()) | Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
            // Coalesce burst wake signals so we run one clean tick per wakeup burst.
            while wake_rx.try_recv().is_ok() {}

            if SIGNAL_SHUTDOWN.load(Ordering::Relaxed) {
                break;
            }

            // Control-plane IPC events always take priority so high-speed PTY output can never
            // starve window creation, close confirmations, or daemon shutdown.
            let mut ui_control_changed = false;
            while let Ok(ev) = event_rx.try_recv() {
                let is_ui_cmd = matches!(
                    &ev,
                    ClientEvent::Command { msg, .. }
                        if !matches!(msg, ClientMessage::PtyInput { .. })
                );
                self.handle_client_event(ev, &wake_tx);
                if is_ui_cmd {
                    ui_control_changed = true;
                }
                if self.state.should_shutdown() {
                    break;
                }
            }

            if self.state.should_shutdown() {
                break;
            }

            let (pty_bytes_this_tick, more_pty_pending) =
                self.state.drain_pty_outputs(MAX_PTY_BYTES_PER_TICK);
            if more_pty_pending {
                // Yield to timers/broadcasts, but immediately schedule another turn so
                // remaining queued PTY bytes do not wait for the next poll timeout.
                let _ = wake_tx.send(());
            }
            if pty_bytes_this_tick > 0 {
                let ts = Instant::now();
                pty_burst_started.get_or_insert(ts);
                pty_last_output = Some(ts);
            }

            self.state.poll_children();

            if self.state.should_shutdown() || SIGNAL_SHUTDOWN.load(Ordering::Relaxed) {
                break;
            }

            if self.state.is_dirty() {
                let now = Instant::now();
                let sync_hold = self.state.any_visible_sync_update_active();
                let ready = ui_control_changed
                    || next_broadcast_delay(
                        now,
                        last_broadcast,
                        pty_burst_started,
                        pty_last_output,
                        sync_hold,
                    )
                    .is_zero();
                if ready {
                    self.state.broadcast_snapshot();
                    last_broadcast = now;
                    pty_burst_started = None;
                    pty_last_output = None;
                }
            } else {
                pty_burst_started = None;
                pty_last_output = None;
            }
        }

        self.running.store(false, Ordering::Release);
        // Unblock the accept thread so its listener fd closes cleanly (important in tests too).
        let _ = endpoint.try_connect();
        let _ = accept_handle.join();

        self.state.shutdown_all();
    }

    fn handle_client_event(&mut self, ev: ClientEvent, wake_tx: &Sender<()>) {
        match ev {
            ClientEvent::Connected { client_id, tx } => {
                self.state.connect_client(client_id, tx);
            }
            ClientEvent::Disconnected { client_id } => {
                self.state.disconnect_client(client_id);
            }
            ClientEvent::Command { client_id, msg } => {
                self.state.handle_client_command(client_id, msg, wake_tx);
            }
        }
    }
}

/// Computes how long to wait before publishing the next dirty snapshot.
///
/// Combines the 60 Hz cadence cap (`BROADCAST_INTERVAL`) with a short burst-quiet window
/// (`PTY_COALESCE_QUIET`, bounded by `PTY_COALESCE_MAX`) so a single multi-chunk PTY frame
/// finishes arriving before broadcasting, plus DECSET 2026 synchronized-output holding.
pub(crate) fn next_broadcast_delay(
    now: Instant,
    last_broadcast: Instant,
    pty_burst_started: Option<Instant>,
    pty_last_output: Option<Instant>,
    sync_update_active: bool,
) -> Duration {
    let min_interval_wait =
        BROADCAST_INTERVAL.saturating_sub(now.saturating_duration_since(last_broadcast));
    let burst_wait = match (pty_burst_started, pty_last_output) {
        (Some(started), Some(last)) => {
            if sync_update_active {
                SYNC_UPDATE_MAX_HOLD.saturating_sub(now.saturating_duration_since(started))
            } else {
                let quiet_wait =
                    PTY_COALESCE_QUIET.saturating_sub(now.saturating_duration_since(last));
                let max_wait =
                    PTY_COALESCE_MAX.saturating_sub(now.saturating_duration_since(started));
                quiet_wait.min(max_wait)
            }
        }
        _ => Duration::ZERO,
    };
    min_interval_wait.max(burst_wait)
}

fn spawn_accept_loop(
    listener: interprocess::local_socket::Listener,
    event_tx: Sender<ClientEvent>,
    wake_tx: Sender<()>,
    running: Arc<AtomicBool>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let mut next_client_id = 1u64;
        for conn in listener.incoming() {
            if !running.load(Ordering::Acquire) {
                break;
            }
            let Ok(stream) = conn else {
                continue;
            };
            if verify_peer_credentials(&stream).is_err() {
                continue;
            }
            let client_id = next_client_id;
            next_client_id += 1;
            handle_client_stream(client_id, stream, event_tx.clone(), wake_tx.clone());
        }
    })
}

fn handle_client_stream(
    client_id: u64,
    stream: interprocess::local_socket::Stream,
    event_tx: Sender<ClientEvent>,
    wake_tx: Sender<()>,
) {
    let stream = Arc::new(stream);
    let outbox = ClientOutbox::new();

    if event_tx
        .send(ClientEvent::Connected {
            client_id,
            tx: outbox.clone(),
        })
        .is_err()
    {
        return;
    }
    let _ = wake_tx.send(());

    let write_stream = Arc::clone(&stream);
    let writer_outbox = outbox.clone();
    let writer_event_tx = event_tx.clone();
    let writer_wake_tx = wake_tx.clone();
    thread::spawn(move || {
        let mut w: &interprocess::local_socket::Stream = &write_stream;
        while let Some(msg) = writer_outbox.recv() {
            if write_frame(&mut w, &msg).is_err() {
                writer_outbox.close();
                let _ = writer_event_tx.send(ClientEvent::Disconnected { client_id });
                let _ = writer_wake_tx.send(());
                break;
            }
        }
    });

    thread::spawn(move || {
        let mut r: &interprocess::local_socket::Stream = &stream;
        while let Ok(Some(msg)) = read_frame::<_, ClientMessage>(&mut r) {
            if event_tx
                .send(ClientEvent::Command { client_id, msg })
                .is_err()
            {
                break;
            }
            let _ = wake_tx.send(());
        }
        outbox.close();
        let _ = event_tx.send(ClientEvent::Disconnected { client_id });
        let _ = wake_tx.send(());
    });
}
