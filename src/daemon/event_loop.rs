//! Daemon event loop and IPC client command dispatch.

use crate::daemon::shell::discover_system_shells;
use crate::daemon::state::{ClientConnection, ClientOutbox, SessionState};
use crate::daemon::window::PtyOutputEvent;
use crate::platform::verify_peer_credentials;
use crate::protocol::{
    ClientMessage, MIN_DESKTOP_COLS, MIN_DESKTOP_ROWS, RectDto, ServerMessage, WindowId,
    read_frame, write_frame,
};
use interprocess::local_socket::prelude::*;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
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

pub(crate) enum ClientEvent {
    Command { client_id: u64, msg: ClientMessage },
    Connected { client_id: u64, tx: ClientOutbox },
    Disconnected { client_id: u64 },
}

/// Channels wiring the daemon's control plane (IPC), PTY output, and loop wakeups together.
pub(crate) struct DaemonChannels {
    pub(crate) wake_rx: Receiver<()>,
    pub(crate) event_rx: Receiver<ClientEvent>,
    pub(crate) pty_rx: Receiver<PtyOutputEvent>,
    pub(crate) event_tx: Sender<ClientEvent>,
    pub(crate) pty_tx: SyncSender<PtyOutputEvent>,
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
        listener: interprocess::local_socket::Listener,
        channels: DaemonChannels,
    ) {
        let DaemonChannels {
            wake_rx,
            event_rx,
            pty_rx,
            event_tx,
            pty_tx,
            wake_tx,
        } = channels;
        spawn_accept_loop(
            listener,
            event_tx.clone(),
            wake_tx.clone(),
            Arc::clone(&self.running),
        );

        let mut last_broadcast = Instant::now();
        let mut pty_burst_started: Option<Instant> = None;
        let mut pty_last_output: Option<Instant> = None;

        while self.running.load(Ordering::Relaxed) {
            let now = Instant::now();
            let poll_interval = if self.state.dirty && self.state.has_attached_clients() {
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

            // Control-plane IPC events always take priority so high-speed PTY output can never
            // starve window creation, close confirmations, or daemon shutdown.
            let mut ui_control_changed = false;
            while let Ok(ev) = event_rx.try_recv() {
                let is_ui_cmd = matches!(
                    &ev,
                    ClientEvent::Command { msg, .. }
                        if !matches!(msg, ClientMessage::PtyInput { .. })
                );
                self.handle_client_event(ev, &pty_tx, &wake_tx);
                if is_ui_cmd {
                    ui_control_changed = true;
                }
                if self.state.shutdown {
                    break;
                }
            }

            let mut pty_bytes_this_tick = 0usize;
            let mut pending_closed: Vec<WindowId> = Vec::new();
            while let Ok(out_ev) = pty_rx.try_recv() {
                match out_ev {
                    PtyOutputEvent::Output { id, bytes } => {
                        let bytes_len = bytes.len();
                        self.handle_pty_output(id, &bytes);
                        pty_bytes_this_tick += bytes_len;
                    }
                    PtyOutputEvent::Closed { id } => {
                        pending_closed.push(id);
                    }
                }
                if pty_bytes_this_tick >= MAX_PTY_BYTES_PER_TICK {
                    // Yield to timers/broadcasts, but immediately schedule another turn so
                    // remaining queued PTY bytes do not wait for the next poll timeout.
                    let _ = wake_tx.send(());
                    break;
                }
            }
            if pty_bytes_this_tick > 0 {
                let ts = Instant::now();
                pty_burst_started.get_or_insert(ts);
                pty_last_output = Some(ts);
            }
            for id in pending_closed {
                self.state.handle_pty_closed(id);
            }

            self.state.poll_children();

            if self.state.shutdown {
                break;
            }

            if self.state.dirty {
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

        self.shutdown_clients_and_windows();
    }

    fn shutdown_clients_and_windows(&mut self) {
        for (_, conn) in self.state.clients.drain() {
            let _ = conn.tx.send(ServerMessage::ShuttingDown);
            conn.tx.close();
        }
        self.state.terminate_all_windows();
    }

    fn handle_pty_output(&mut self, id: WindowId, bytes: &[u8]) {
        let is_active_focused = self.state.active_focused_window_id() == Some(id);
        let mut clipboard_events = Vec::new();
        if let Some(win) = self.state.window_mut(id) {
            let (bell_rung, title_changed, clipboard) = win.process_output(bytes);
            if bell_rung && !is_active_focused {
                win.has_alert = true;
                self.state.metadata_dirty = true;
            }
            if title_changed {
                self.state.metadata_dirty = true;
            }
            clipboard_events = clipboard;
            self.state.dirty = true;
        }
        for (target, data) in clipboard_events {
            self.state.broadcast_clipboard(target, data);
        }
    }

    fn handle_client_event(
        &mut self,
        ev: ClientEvent,
        pty_tx: &SyncSender<PtyOutputEvent>,
        wake_tx: &Sender<()>,
    ) {
        match ev {
            ClientEvent::Connected { client_id, tx } => {
                self.state.clients.insert(
                    client_id,
                    ClientConnection {
                        tx,
                        attached: false,
                        cwd: None,
                    },
                );
            }
            ClientEvent::Disconnected { client_id } => {
                if let Some(conn) = self.state.clients.remove(&client_id) {
                    conn.tx.close();
                }
            }
            ClientEvent::Command { client_id, msg } => {
                self.handle_client_command(client_id, msg, pty_tx, wake_tx);
            }
        }
    }

    fn handle_client_command(
        &mut self,
        client_id: u64,
        msg: ClientMessage,
        pty_tx: &SyncSender<PtyOutputEvent>,
        wake_tx: &Sender<()>,
    ) {
        let state = &mut self.state;
        match msg {
            ClientMessage::Attach {
                desktop_cols,
                desktop_rows,
                cwd,
            } => {
                state.desktop_cols = desktop_cols.max(MIN_DESKTOP_COLS);
                state.desktop_rows = desktop_rows.max(MIN_DESKTOP_ROWS);
                state.available_shells = discover_system_shells();
                if let Some(conn) = state.clients.get_mut(&client_id) {
                    conn.attached = true;
                    conn.cwd = cwd.clone();
                }
                if state.windows.is_empty() {
                    let _ = state.create_window(None, None, None, cwd, pty_tx, wake_tx);
                } else {
                    let active = state.active_space;
                    state.fit_windows_to_desktop(Some(active));
                }
                state.needs_full_broadcast = true;
                state.mark_metadata_dirty();
                state.broadcast_snapshot();
            }
            ClientMessage::DesktopResize {
                desktop_cols,
                desktop_rows,
            } => {
                state.desktop_cols = desktop_cols.max(MIN_DESKTOP_COLS);
                state.desktop_rows = desktop_rows.max(MIN_DESKTOP_ROWS);
                state.fit_windows_to_desktop(None);
                state.mark_metadata_dirty();
            }
            ClientMessage::CreateWindow {
                rect,
                shell_path,
                space,
                cwd,
            } => {
                let effective_cwd = cwd.or_else(|| {
                    state
                        .clients
                        .get(&client_id)
                        .and_then(|conn| conn.cwd.clone())
                });
                if let Err(err) =
                    state.create_window(rect, shell_path, space, effective_cwd, pty_tx, wake_tx)
                    && let Some(conn) = state.clients.get(&client_id)
                {
                    let _ = conn.tx.send(ServerMessage::Error(format!(
                        "Failed to create terminal window: {err}"
                    )));
                }
            }
            ClientMessage::CloseWindow { id } => state.close_window(id),
            ClientMessage::FocusWindow { id } => state.focus_window(id),
            ClientMessage::FocusDesktop => {
                let active = state.active_space;
                state.focus_in_space(active, None);
                state.mark_metadata_dirty();
            }
            ClientMessage::MoveResizeWindow { id, rect } => {
                let dcols = state.desktop_cols;
                let drows = state.desktop_rows;
                if let Some(win) = state.window_mut(id) {
                    win.maximized = false;
                    win.snap = None;
                    win.restore_rect = None;
                    win.resize_pty(rect, dcols, drows);
                    state.mark_metadata_dirty();
                }
            }
            ClientMessage::SnapWindow {
                id,
                slot,
                desktop_cols,
                desktop_rows,
            } => {
                state.desktop_cols = desktop_cols.max(MIN_DESKTOP_COLS);
                state.desktop_rows = desktop_rows.max(MIN_DESKTOP_ROWS);
                let dcols = state.desktop_cols;
                let drows = state.desktop_rows;
                let target = slot.rect(dcols, drows);
                let next_z = state.allocate_z_order();
                let Some(space) = state.window_mut(id).map(|win| {
                    // Keep the original floating rect if moving directly between snap/maximize states.
                    if !win.maximized && win.snap.is_none() {
                        win.restore_rect = Some(win.rect);
                    }
                    win.minimized = false;
                    win.maximized = false;
                    win.snap = Some(slot);
                    win.has_alert = false;
                    win.z_order = next_z;
                    win.resize_pty(target, dcols, drows);
                    win.space
                }) else {
                    return;
                };
                state.focus_in_space(space, Some(id));
                if state.active_space != space {
                    state.switch_space(space);
                }
                state.mark_metadata_dirty();
            }
            ClientMessage::SetMinimized { id, minimized } => {
                let next_z = if minimized {
                    0
                } else {
                    state.allocate_z_order()
                };
                let Some(space) = state.window_mut(id).map(|win| {
                    win.minimized = minimized;
                    if !minimized {
                        win.has_alert = false;
                        win.z_order = next_z;
                    }
                    win.space
                }) else {
                    return;
                };
                if !minimized {
                    state.focus_in_space(space, Some(id));
                    state.switch_space(space);
                } else {
                    state.repair_focus(space);
                }
                state.mark_metadata_dirty();
            }
            ClientMessage::ToggleMaximize {
                id,
                desktop_cols,
                desktop_rows,
            } => {
                state.desktop_cols = desktop_cols.max(MIN_DESKTOP_COLS);
                state.desktop_rows = desktop_rows.max(MIN_DESKTOP_ROWS);
                let max_rect = state.maximized_rect();
                let dcols = state.desktop_cols;
                let drows = state.desktop_rows;
                let (default_w, default_h) = RectDto::default_restore_size(dcols, drows);
                let next_z = state.allocate_z_order();
                let Some(space) = state.window_mut(id).map(|win| {
                    win.minimized = false;
                    win.has_alert = false;
                    if win.maximized {
                        win.maximized = false;
                        win.snap = None;
                        let target = win.restore_rect.take().unwrap_or(RectDto {
                            x: 4,
                            y: 2,
                            width: default_w,
                            height: default_h,
                        });
                        win.resize_pty(target, dcols, drows);
                    } else {
                        if win.snap.is_none() {
                            win.restore_rect = Some(win.rect);
                        }
                        win.snap = None;
                        win.maximized = true;
                        win.resize_pty(max_rect, dcols, drows);
                    }
                    win.z_order = next_z;
                    win.space
                }) else {
                    return;
                };
                state.focus_in_space(space, Some(id));
                if state.active_space != space {
                    state.switch_space(space);
                }
                state.mark_metadata_dirty();
            }
            ClientMessage::HideAllWindows => {
                let active = state.active_space;
                for win in &mut state.windows {
                    if win.space == active {
                        win.minimized = true;
                    }
                }
                state.focus_in_space(active, None);
                state.mark_metadata_dirty();
            }
            ClientMessage::ShowAllWindows => {
                let active = state.active_space;
                for win in &mut state.windows {
                    if win.space == active {
                        win.minimized = false;
                    }
                }
                state.repair_focus(active);
                state.mark_metadata_dirty();
            }
            ClientMessage::SwitchSpace { id } => state.switch_space(id),
            ClientMessage::CreateSpace { name } => state.create_space(name),
            ClientMessage::RenameSpace { id, name } => state.rename_space(id, &name),
            ClientMessage::CloseSpace { id } => state.close_space(id),
            ClientMessage::MoveWindowToSpace { id, space } => state.move_window_to_space(id, space),
            ClientMessage::PtyInput { id, data } => {
                let mut dirtied = false;
                if let Some(win) = state.window_mut(id)
                    && !win.exited
                {
                    if win.parser.screen().scrollback() > 0 {
                        win.parser.screen_mut().set_scrollback(0);
                        dirtied = true;
                    }
                    if !win.enqueue_input(&data) {
                        dirtied = true;
                    }
                }
                if dirtied {
                    state.mark_metadata_dirty();
                }
            }
            ClientMessage::ScrollWindow { id, delta } => {
                if let Some(win) = state.window_mut(id) {
                    let cur = win.parser.screen().scrollback() as i32;
                    let next = (cur + delta).max(0) as usize;
                    win.parser.screen_mut().set_scrollback(next);
                    state.mark_metadata_dirty();
                }
            }
            ClientMessage::ResetScroll { id } => {
                if let Some(win) = state.window_mut(id)
                    && win.parser.screen().scrollback() != 0
                {
                    win.parser.screen_mut().set_scrollback(0);
                    state.mark_metadata_dirty();
                }
            }
            ClientMessage::RequestSnapshot => {
                let no_other_attached = !state
                    .clients
                    .iter()
                    .any(|(&id, c)| id != client_id && c.attached);
                if no_other_attached {
                    state.needs_full_broadcast = true;
                }
                state.send_snapshot_to_client(client_id);
            }
            ClientMessage::ShutdownDaemon => {
                state.shutdown = true;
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
) {
    thread::spawn(move || {
        let mut next_client_id = 1u64;
        for conn in listener.incoming() {
            if !running.load(Ordering::Relaxed) {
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
    });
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
    thread::spawn(move || {
        let mut w: &interprocess::local_socket::Stream = &write_stream;
        while let Some(msg) = writer_outbox.recv() {
            if write_frame(&mut w, &msg).is_err() {
                writer_outbox.close();
                break;
            }
        }
    });

    thread::spawn(move || {
        let mut r: &interprocess::local_socket::Stream = &stream;
        loop {
            match read_frame::<_, ClientMessage>(&mut r) {
                Ok(Some(msg)) => {
                    if event_tx
                        .send(ClientEvent::Command { client_id, msg })
                        .is_err()
                    {
                        break;
                    }
                    let _ = wake_tx.send(());
                }
                Ok(None) | Err(_) => {
                    outbox.close();
                    let _ = event_tx.send(ClientEvent::Disconnected { client_id });
                    let _ = wake_tx.send(());
                    break;
                }
            }
        }
    });
}
