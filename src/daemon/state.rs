//! Session state: virtual spaces, managed windows, client subscriptions, and snapshot publishing.

use crate::daemon::shell::discover_system_shells;
use crate::daemon::window::{ManagedWindow, PtyOutputEvent};
use crate::protocol::{
    DOCK_HEIGHT, MIN_DESKTOP_COLS, MIN_DESKTOP_ROWS, MIN_WINDOW_HEIGHT, RectDto, ServerMessage,
    SessionSnapshot, ShellInfo, SnapSlot, SpaceId, SpaceSnapshot, WindowId, WindowSnapshot,
};
use anyhow::Result;
use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::{Sender, SyncSender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

#[derive(Default)]
struct OutboxInner {
    control: VecDeque<ServerMessage>,
    latest_snapshot: Option<SessionSnapshot>,
    closed: bool,
}

/// Per-client outbound queue that delivers control messages in order while coalescing
/// `ServerMessage::Snapshot` frames so a slow terminal never builds up stale frame latency.
#[derive(Clone)]
pub(crate) struct ClientOutbox {
    inner: Arc<(Mutex<OutboxInner>, Condvar)>,
}

impl ClientOutbox {
    pub(crate) fn new() -> Self {
        Self {
            inner: Arc::new((Mutex::new(OutboxInner::default()), Condvar::new())),
        }
    }

    pub(crate) fn send(&self, msg: ServerMessage) -> bool {
        let (lock, cvar) = &*self.inner;
        let Ok(mut state) = lock.lock() else {
            return false;
        };
        if state.closed {
            return false;
        }
        match msg {
            ServerMessage::Snapshot(mut incoming) => {
                // If an older unsent snapshot is being replaced, carry over any non-empty cell
                // grids that the newer snapshot elided as unchanged — only for windows on the
                // active space (inactive spaces intentionally omit their grids).
                if let Some(prev) = state.latest_snapshot.take() {
                    let active = incoming.active_space;
                    for win in &mut incoming.windows {
                        if win.space == active
                            && win.cells.is_empty()
                            && let Some(old) = prev.windows.iter().find(|w| w.id == win.id)
                            && old.rows == win.rows
                            && old.cols == win.cols
                            && !old.cells.is_empty()
                        {
                            win.cells = old.cells.clone();
                        }
                    }
                }
                state.latest_snapshot = Some(incoming);
            }
            other => state.control.push_back(other),
        }
        cvar.notify_one();
        true
    }

    pub(crate) fn recv(&self) -> Option<ServerMessage> {
        let (lock, cvar) = &*self.inner;
        let mut state = lock.lock().ok()?;
        loop {
            if let Some(msg) = state.control.pop_front() {
                return Some(msg);
            }
            if let Some(snap) = state.latest_snapshot.take() {
                return Some(ServerMessage::Snapshot(snap));
            }
            if state.closed {
                return None;
            }
            state = cvar.wait(state).ok()?;
        }
    }

    pub(crate) fn close(&self) {
        let (lock, cvar) = &*self.inner;
        if let Ok(mut state) = lock.lock() {
            state.closed = true;
            cvar.notify_all();
        }
    }
}

pub(crate) struct ClientConnection {
    pub(crate) tx: ClientOutbox,
    pub(crate) attached: bool,
    pub(crate) cwd: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct Space {
    pub(crate) id: SpaceId,
    pub(crate) name: String,
    pub(crate) focused_window: Option<WindowId>,
}

pub(crate) struct SessionState {
    pub(crate) session_name: String,
    pub(crate) desktop_cols: u16,
    pub(crate) desktop_rows: u16,
    next_window_id: WindowId,
    next_space_id: SpaceId,
    next_z_order: u64,
    pub(crate) spaces: Vec<Space>,
    pub(crate) active_space: SpaceId,
    pub(crate) available_shells: Vec<ShellInfo>,
    pub(crate) windows: Vec<ManagedWindow>,
    pub(crate) clients: HashMap<u64, ClientConnection>,
    /// True when PTY output arrived and needs screen diffing/broadcasting.
    pub(crate) dirty: bool,
    /// True when non-cell session state (layout, spaces, focus, titles, alerts, exits) changed,
    /// forcing a snapshot broadcast even if terminal cell grids are unchanged.
    pub(crate) metadata_dirty: bool,
    pub(crate) needs_full_broadcast: bool,
    pub(crate) shutdown: bool,
    #[cfg(windows)]
    last_busy_poll: Option<Instant>,
}

impl SessionState {
    pub(crate) fn new(session_name: String, desktop_cols: u16, desktop_rows: u16) -> Self {
        Self {
            session_name,
            desktop_cols: desktop_cols.max(MIN_DESKTOP_COLS),
            desktop_rows: desktop_rows.max(MIN_DESKTOP_ROWS),
            next_window_id: 1,
            next_space_id: 2,
            next_z_order: 1,
            spaces: vec![Space {
                id: 1,
                name: "1".to_string(),
                focused_window: None,
            }],
            active_space: 1,
            available_shells: discover_system_shells(),
            windows: Vec::new(),
            clients: HashMap::new(),
            dirty: false,
            metadata_dirty: true,
            needs_full_broadcast: true,
            shutdown: false,
            #[cfg(windows)]
            last_busy_poll: None,
        }
    }

    pub(crate) fn space(&self, id: SpaceId) -> Option<&Space> {
        self.spaces.iter().find(|space| space.id == id)
    }

    pub(crate) fn space_mut(&mut self, id: SpaceId) -> Option<&mut Space> {
        self.spaces.iter_mut().find(|space| space.id == id)
    }

    pub(crate) fn window_mut(&mut self, id: WindowId) -> Option<&mut ManagedWindow> {
        self.windows.iter_mut().find(|win| win.id == id)
    }

    pub(crate) fn allocate_z_order(&mut self) -> u64 {
        let z = self.next_z_order;
        self.next_z_order += 1;
        z
    }

    pub(crate) fn usable_desktop_rows(&self) -> u16 {
        self.desktop_rows
            .saturating_sub(DOCK_HEIGHT)
            .max(MIN_WINDOW_HEIGHT)
    }

    pub(crate) fn maximized_rect(&self) -> RectDto {
        RectDto {
            x: 0,
            y: 0,
            width: self.desktop_cols,
            height: self.usable_desktop_rows(),
        }
    }

    pub(crate) fn mark_metadata_dirty(&mut self) {
        self.dirty = true;
        self.metadata_dirty = true;
    }

    pub(crate) fn any_visible_sync_update_active(&self) -> bool {
        let active = self.active_space;
        self.windows
            .iter()
            .any(|w| w.space == active && !w.minimized && w.sync_update_active())
    }

    pub(crate) fn snapshot(&mut self, force_cells: bool) -> (SessionSnapshot, bool) {
        let active = self.active_space;
        let mut any_visual_changed = false;
        let mut windows: Vec<WindowSnapshot> = self
            .windows
            .iter_mut()
            .map(|w| {
                // Cells are only shipped for the visible space; the client keeps its
                // cached grid for everything else and a switch forces a full refresh.
                let visible = w.space == active;
                let (win_snap, visual_changed) =
                    w.snapshot(if visible { force_cells } else { false }, visible);
                if visual_changed {
                    any_visual_changed = true;
                }
                win_snap
            })
            .collect();
        windows.sort_by_key(|w| w.z_order);

        let spaces: Vec<SpaceSnapshot> = self
            .spaces
            .iter()
            .map(|space| {
                let mut window_count = 0u16;
                let mut busy_count = 0u16;
                let mut alert_count = 0u16;
                for w in &windows {
                    if w.space == space.id {
                        window_count = window_count.saturating_add(1);
                        if w.busy {
                            busy_count = busy_count.saturating_add(1);
                        }
                        if w.has_alert {
                            alert_count = alert_count.saturating_add(1);
                        }
                    }
                }
                SpaceSnapshot {
                    id: space.id,
                    name: space.name.clone(),
                    focused_window: space.focused_window,
                    window_count,
                    busy_count,
                    alert_count,
                }
            })
            .collect();

        (
            SessionSnapshot {
                session_name: self.session_name.clone(),
                desktop_cols: self.desktop_cols,
                desktop_rows: self.desktop_rows,
                active_space: active,
                spaces,
                available_shells: self.available_shells.clone(),
                windows,
            },
            any_visual_changed,
        )
    }

    pub(crate) fn has_attached_clients(&self) -> bool {
        self.clients.values().any(|c| c.attached)
    }

    pub(crate) fn has_pending_auto_close(&self) -> bool {
        self.windows.iter().any(|w| {
            (w.exited && w.exit_code == Some(0)) || (!w.exited && w.pty_closed_at.is_some())
        })
    }

    pub(crate) fn broadcast_snapshot(&mut self) {
        if !self.has_attached_clients() {
            self.dirty = false;
            self.metadata_dirty = false;
            return;
        }
        let force_cells = std::mem::take(&mut self.needs_full_broadcast);
        let metadata_changed = std::mem::take(&mut self.metadata_dirty);
        let (snap, visual_changed) = self.snapshot(force_cells);
        self.dirty = false;
        // Skip empty IPC broadcasts when PTY output rewrote identical cells (e.g. a game HUD
        // redrawing unchanged digits at 30 FPS) so clients do not burn empty terminal frames.
        if !force_cells && !metadata_changed && !visual_changed {
            return;
        }
        let attached_ids: Vec<u64> = self
            .clients
            .iter()
            .filter_map(|(&cid, conn)| conn.attached.then_some(cid))
            .collect();
        let mut dead = Vec::new();
        let last_idx = attached_ids.len().saturating_sub(1);
        let mut snap = Some(snap);
        for (idx, cid) in attached_ids.into_iter().enumerate() {
            let Some(conn) = self.clients.get(&cid) else {
                continue;
            };
            let payload = if idx == last_idx {
                snap.take().expect("snapshot available for last client")
            } else {
                snap.as_ref().expect("snapshot available").clone()
            };
            if !conn.tx.send(ServerMessage::Snapshot(payload)) {
                dead.push(cid);
            }
        }
        for cid in dead {
            self.clients.remove(&cid);
        }
    }

    pub(crate) fn send_snapshot_to_client(&mut self, client_id: u64) {
        // Force cells so the requester always gets a complete grid.
        let (snap, _) = self.snapshot(true);
        if let Some(conn) = self.clients.get(&client_id)
            && !conn.tx.send(ServerMessage::Snapshot(snap))
        {
            self.clients.remove(&client_id);
        }
    }

    pub(crate) fn broadcast_clipboard(&mut self, target: String, data: String) {
        let mut dead = Vec::new();
        for (&client_id, conn) in &self.clients {
            if !conn.attached {
                continue;
            }
            if !conn.tx.send(ServerMessage::CopyToClipboard {
                target: target.clone(),
                data: data.clone(),
            }) {
                dead.push(client_id);
            }
        }
        for id in dead {
            self.clients.remove(&id);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn create_window(
        &mut self,
        requested_rect: Option<RectDto>,
        shell_path: Option<String>,
        space: Option<SpaceId>,
        cwd: Option<String>,
        pty_tx: &SyncSender<PtyOutputEvent>,
        wake_tx: &Sender<()>,
    ) -> Result<()> {
        let id = self.next_window_id;
        self.next_window_id += 1;
        let target_space = space
            .filter(|id| self.space(*id).is_some())
            .unwrap_or(self.active_space);

        let rect = requested_rect
            .unwrap_or_else(|| self.default_cascade_rect(id))
            .clamp_to_desktop(self.desktop_cols, self.desktop_rows);
        let z_order = self.allocate_z_order();

        let window = ManagedWindow::spawn(
            id,
            target_space,
            rect,
            z_order,
            shell_path.as_deref(),
            &self.available_shells,
            cwd.as_deref(),
            pty_tx,
            wake_tx,
        )?;
        self.windows.push(window);
        self.focus_in_space(target_space, Some(id));
        self.mark_metadata_dirty();
        Ok(())
    }

    fn default_cascade_rect(&self, id: WindowId) -> RectDto {
        let step = ((id.saturating_sub(1)) % 6) as u16;
        RectDto::cascade_step(step, self.desktop_cols, self.desktop_rows)
    }

    /// Returns the window currently receiving keyboard focus on the active space, if visible.
    pub(crate) fn active_focused_window_id(&self) -> Option<WindowId> {
        let focused = self.space(self.active_space)?.focused_window?;
        self.windows
            .iter()
            .any(|w| w.id == focused && w.space == self.active_space && !w.minimized)
            .then_some(focused)
    }

    /// Clears `has_alert` on whichever window is currently focused on the active space.
    pub(crate) fn clear_active_focused_alert(&mut self) {
        if let Some(id) = self.active_focused_window_id()
            && let Some(win) = self.window_mut(id)
            && win.has_alert
        {
            win.has_alert = false;
            self.mark_metadata_dirty();
        }
    }

    pub(crate) fn focus_window(&mut self, id: WindowId) {
        let next_z = self.allocate_z_order();
        let Some(space_id) = self.window_mut(id).map(|win| {
            win.minimized = false;
            win.has_alert = false;
            win.z_order = next_z;
            win.space
        }) else {
            return;
        };
        self.activate_window_space(space_id, id);
    }

    pub(crate) fn move_resize_window(&mut self, id: WindowId, rect: RectDto) {
        let dcols = self.desktop_cols;
        let drows = self.desktop_rows;
        if let Some(win) = self.window_mut(id) {
            win.maximized = false;
            win.snap = None;
            win.restore_rect = None;
            win.resize_pty(rect, dcols, drows);
            self.mark_metadata_dirty();
        }
    }

    pub(crate) fn snap_window(
        &mut self,
        id: WindowId,
        slot: SnapSlot,
        desktop_cols: u16,
        desktop_rows: u16,
    ) {
        self.set_desktop_size(desktop_cols, desktop_rows);
        let dcols = self.desktop_cols;
        let drows = self.desktop_rows;
        let target = slot.rect(dcols, drows);
        let next_z = self.allocate_z_order();
        let Some(space) = self.window_mut(id).map(|win| {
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
        self.activate_window_space(space, id);
    }

    pub(crate) fn set_minimized(&mut self, id: WindowId, minimized: bool) {
        let next_z = if minimized {
            0
        } else {
            self.allocate_z_order()
        };
        let Some(space) = self.window_mut(id).map(|win| {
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
            self.activate_window_space(space, id);
        } else {
            self.repair_focus(space);
            self.mark_metadata_dirty();
        }
    }

    pub(crate) fn toggle_maximize(&mut self, id: WindowId, desktop_cols: u16, desktop_rows: u16) {
        self.set_desktop_size(desktop_cols, desktop_rows);
        let max_rect = self.maximized_rect();
        let dcols = self.desktop_cols;
        let drows = self.desktop_rows;
        let (default_w, default_h) = RectDto::default_restore_size(dcols, drows);
        let next_z = self.allocate_z_order();
        let Some(space) = self.window_mut(id).map(|win| {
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
        self.activate_window_space(space, id);
    }

    pub(crate) fn set_desktop_size(&mut self, desktop_cols: u16, desktop_rows: u16) {
        self.desktop_cols = desktop_cols.max(MIN_DESKTOP_COLS);
        self.desktop_rows = desktop_rows.max(MIN_DESKTOP_ROWS);
    }

    fn activate_window_space(&mut self, space: SpaceId, id: WindowId) {
        self.focus_in_space(space, Some(id));
        if self.active_space != space {
            self.switch_space(space);
        }
        self.mark_metadata_dirty();
    }

    pub(crate) fn focus_in_space(&mut self, space: SpaceId, id: Option<WindowId>) {
        if let Some(target) = self.space_mut(space) {
            target.focused_window = id;
        }
        if space == self.active_space
            && let Some(win_id) = id
            && let Some(win) = self.window_mut(win_id)
            && !win.minimized
        {
            win.has_alert = false;
        }
    }

    /// Picks the topmost visible window of a space as its focus target.
    fn topmost_visible(&self, space: SpaceId) -> Option<WindowId> {
        self.windows
            .iter()
            .filter(|w| w.space == space && !w.minimized)
            .max_by_key(|w| w.z_order)
            .map(|w| w.id)
    }

    pub(crate) fn repair_focus(&mut self, space: SpaceId) {
        let current = self.space(space).and_then(|s| s.focused_window);
        let valid = current.is_some_and(|id| {
            self.windows
                .iter()
                .any(|w| w.id == id && w.space == space && !w.minimized)
        });
        if !valid {
            let next = self.topmost_visible(space);
            self.focus_in_space(space, next);
        }
    }

    pub(crate) fn close_window(&mut self, id: WindowId) {
        if let Some(pos) = self.windows.iter().position(|w| w.id == id) {
            let win = self.windows.remove(pos);
            let space = win.space;
            win.terminate_async();
            self.after_removal(space);
        }
    }

    /// Drops a window whose process already exited and reaps its child handle so no zombie lingers.
    pub(crate) fn remove_exited_window(&mut self, id: WindowId) {
        if let Some(pos) = self.windows.iter().position(|w| w.id == id) {
            let win = self.windows.remove(pos);
            let space = win.space;
            win.reap_exited();
            self.after_removal(space);
        }
    }

    /// Terminates and reaps all remaining window processes when the session daemon shuts down.
    pub(crate) fn terminate_all_windows(&mut self) {
        for win in self.windows.drain(..) {
            win.terminate_sync();
        }
    }

    fn after_removal(&mut self, space: SpaceId) {
        self.repair_focus(space);
        self.mark_metadata_dirty();
    }

    // -- spaces -------------------------------------------------------------

    fn next_space_name(&self) -> String {
        let mut index = 1u32;
        loop {
            let candidate = index.to_string();
            if !self.spaces.iter().any(|s| s.name == candidate) {
                return candidate;
            }
            index += 1;
        }
    }

    pub(crate) fn create_space(&mut self, name: Option<String>) {
        let id = self.next_space_id;
        self.next_space_id += 1;
        let name = name
            .map(|n| sanitize_space_name(&n))
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| self.next_space_name());
        self.spaces.push(Space {
            id,
            name,
            focused_window: None,
        });
        self.switch_space(id);
        self.mark_metadata_dirty();
    }

    pub(crate) fn rename_space(&mut self, id: SpaceId, name: &str) {
        let name = sanitize_space_name(name);
        if name.is_empty() {
            return;
        }
        if let Some(space) = self.space_mut(id) {
            space.name = name;
            self.mark_metadata_dirty();
        }
    }

    pub(crate) fn close_space(&mut self, id: SpaceId) {
        if self.spaces.len() <= 1 {
            return;
        }
        let Some(index) = self.spaces.iter().position(|s| s.id == id) else {
            return;
        };
        // Closing a space terminates everything it holds; the client confirms first.
        let mut remaining = Vec::with_capacity(self.windows.len());
        for win in self.windows.drain(..) {
            if win.space == id {
                win.terminate_async();
            } else {
                remaining.push(win);
            }
        }
        self.windows = remaining;
        self.spaces.remove(index);
        if self.active_space == id {
            let next = index.min(self.spaces.len() - 1);
            let next_id = self.spaces[next].id;
            self.switch_space(next_id);
        }
        self.mark_metadata_dirty();
    }

    pub(crate) fn move_window_to_space(&mut self, id: WindowId, space: SpaceId) {
        if self.space(space).is_none() {
            return;
        }
        let Some(win) = self.window_mut(id) else {
            return;
        };
        let source = win.space;
        if source == space {
            return;
        }
        win.space = space;
        win.minimized = false;
        self.repair_focus(source);
        self.repair_focus(space);
        self.mark_metadata_dirty();
    }

    pub(crate) fn fit_windows_to_desktop(&mut self, space_filter: Option<SpaceId>) {
        let dcols = self.desktop_cols;
        let drows = self.desktop_rows;
        let max_rect = self.maximized_rect();
        for win in &mut self.windows {
            if let Some(space) = space_filter
                && win.space != space
            {
                continue;
            }
            let target = if win.maximized {
                max_rect
            } else if let Some(slot) = win.snap {
                slot.rect(dcols, drows)
            } else {
                win.rect
            };
            win.resize_pty(target, dcols, drows);
        }
    }

    pub(crate) fn switch_space(&mut self, id: SpaceId) {
        if self.space(id).is_none() || self.active_space == id {
            return;
        }
        self.active_space = id;
        // The newly visible space may hold windows sized for a different terminal.
        self.fit_windows_to_desktop(Some(id));
        self.repair_focus(id);
        self.clear_active_focused_alert();
        self.needs_full_broadcast = true;
        self.mark_metadata_dirty();
    }

    /// Handles PTY reader EOF for a window without blindly dropping non-zero failures.
    pub(crate) fn handle_pty_closed(&mut self, id: WindowId) {
        let Some(win) = self.window_mut(id) else {
            return;
        };
        let newly_exited = win.check_child_exit();
        if win.pty_closed_at.is_none() {
            win.pty_closed_at = Some(Instant::now());
        }
        if newly_exited {
            self.mark_metadata_dirty();
        }
    }

    pub(crate) fn poll_children(&mut self) {
        const AUTO_CLOSE_DELAY: Duration = Duration::from_millis(200);
        let active_focused = self.active_focused_window_id();

        #[cfg(windows)]
        let windows_parents = {
            const BUSY_POLL_INTERVAL: Duration = Duration::from_millis(200);
            let now = Instant::now();
            let due = self
                .last_busy_poll
                .is_none_or(|prev| now.duration_since(prev) >= BUSY_POLL_INTERVAL);
            if due && self.windows.iter().any(|w| !w.exited) {
                self.last_busy_poll = Some(now);
                Some(crate::platform::windows_parent_pids_with_children())
            } else {
                None
            }
        };

        let mut finished = Vec::new();
        for win in &mut self.windows {
            if win.check_child_exit() {
                self.dirty = true;
                self.metadata_dirty = true;
            }
            let is_active_focused = active_focused == Some(win.id);
            #[cfg(windows)]
            let busy_changed = match &windows_parents {
                Some(parents) => {
                    let busy = !win.exited && win.probe_foreground_job_with_parents(parents);
                    win.apply_busy_state(busy, is_active_focused)
                }
                None => false,
            };
            #[cfg(not(windows))]
            let busy_changed = {
                let busy = !win.exited && win.probe_foreground_job();
                win.apply_busy_state(busy, is_active_focused)
            };
            if busy_changed {
                self.dirty = true;
                self.metadata_dirty = true;
            }

            if win.exited {
                // Clean exits (`0`) auto-close after a brief grace period; non-zero exits stay
                // open so the user can inspect the error output before closing manually.
                if win.exit_code == Some(0)
                    && let Some(at) = win.exited_at
                    && at.elapsed() >= AUTO_CLOSE_DELAY
                {
                    finished.push(win.id);
                }
            } else if let Some(closed_at) = win.pty_closed_at
                && closed_at.elapsed() >= AUTO_CLOSE_DELAY
            {
                // PTY hit EOF and the child still hasn't reported an exit status after waiting;
                // close normally rather than stranding a dead PTY window.
                finished.push(win.id);
            }
        }
        for id in finished {
            self.remove_exited_window(id);
        }
    }
}

/// Trims a space name and caps it so dock chips stay compact.
fn sanitize_space_name(name: &str) -> String {
    let trimmed = name.trim();
    trimmed.chars().take(12).collect()
}
