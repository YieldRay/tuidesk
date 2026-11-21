//! Session state: virtual spaces, managed windows, client subscriptions, and snapshot publishing.

use crate::daemon::shell::discover_system_shells;
use crate::daemon::window::{ManagedWindow, PtyOutputEvent};
use crate::protocol::{
    DOCK_HEIGHT, MIN_DESKTOP_COLS, MIN_DESKTOP_ROWS, MIN_WINDOW_HEIGHT, MIN_WINDOW_WIDTH, RectDto,
    ServerMessage, SessionSnapshot, ShellInfo, SpaceId, SpaceSnapshot, WindowId, WindowSnapshot,
};
use anyhow::Result;
use std::collections::HashMap;
use std::sync::mpsc::{Sender, SyncSender};
use std::time::{Duration, Instant};

pub(crate) struct ClientConnection {
    pub(crate) tx: Sender<ServerMessage>,
    pub(crate) attached: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct Space {
    pub(crate) id: SpaceId,
    pub(crate) name: String,
    pub(crate) focused_window: Option<WindowId>,
}

pub(crate) struct SessionState {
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
    pub(crate) dirty: bool,
    pub(crate) needs_full_broadcast: bool,
    pub(crate) shutdown: bool,
}

impl SessionState {
    pub(crate) fn new(desktop_cols: u16, desktop_rows: u16) -> Self {
        Self {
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
            needs_full_broadcast: true,
            shutdown: false,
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

    pub(crate) fn snapshot(&mut self, force_cells: bool) -> SessionSnapshot {
        let active = self.active_space;
        let mut windows: Vec<WindowSnapshot> = self
            .windows
            .iter_mut()
            .map(|w| {
                // Cells are only shipped for the visible space; the client keeps its
                // cached grid for everything else and a switch forces a full refresh.
                let visible = w.space == active;
                w.snapshot(if visible { force_cells } else { false }, visible)
            })
            .collect();
        windows.sort_by_key(|w| w.z_order);

        let spaces: Vec<SpaceSnapshot> = self
            .spaces
            .iter()
            .map(|space| {
                let mut window_count = 0u16;
                let mut busy_count = 0u16;
                for w in &windows {
                    if w.space == space.id {
                        window_count = window_count.saturating_add(1);
                        if w.busy {
                            busy_count = busy_count.saturating_add(1);
                        }
                    }
                }
                SpaceSnapshot {
                    id: space.id,
                    name: space.name.clone(),
                    focused_window: space.focused_window,
                    window_count,
                    busy_count,
                }
            })
            .collect();

        SessionSnapshot {
            desktop_cols: self.desktop_cols,
            desktop_rows: self.desktop_rows,
            active_space: active,
            spaces,
            available_shells: self.available_shells.clone(),
            windows,
        }
    }

    fn has_attached_clients(&self) -> bool {
        self.clients.values().any(|c| c.attached)
    }

    pub(crate) fn broadcast_snapshot(&mut self) {
        if !self.has_attached_clients() {
            self.dirty = false;
            return;
        }
        let force_cells = std::mem::take(&mut self.needs_full_broadcast);
        let snap = self.snapshot(force_cells);
        let mut dead = Vec::new();
        for (&cid, conn) in &self.clients {
            if !conn.attached {
                continue;
            }
            if conn.tx.send(ServerMessage::Snapshot(snap.clone())).is_err() {
                dead.push(cid);
            }
        }
        for cid in dead {
            self.clients.remove(&cid);
        }
        self.dirty = false;
    }

    pub(crate) fn send_snapshot_to_client(&mut self, client_id: u64) {
        // Force cells so the requester always gets a complete grid.
        let snap = self.snapshot(true);
        if let Some(conn) = self.clients.get(&client_id)
            && conn.tx.send(ServerMessage::Snapshot(snap)).is_err()
        {
            self.clients.remove(&client_id);
        }
    }

    pub(crate) fn create_window(
        &mut self,
        requested_rect: Option<RectDto>,
        shell_path: Option<String>,
        space: Option<SpaceId>,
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
            pty_tx,
            wake_tx,
        )?;
        self.windows.push(window);
        self.focus_in_space(target_space, Some(id));
        self.dirty = true;
        Ok(())
    }

    fn default_cascade_rect(&self, id: WindowId) -> RectDto {
        let usable_rows = self.desktop_rows.saturating_sub(DOCK_HEIGHT).max(8);
        let width = ((self.desktop_cols as u32 * 64) / 100).clamp(
            MIN_WINDOW_WIDTH as u32,
            self.desktop_cols.max(MIN_WINDOW_WIDTH) as u32,
        ) as u16;
        let height = ((usable_rows as u32 * 72) / 100).clamp(
            MIN_WINDOW_HEIGHT as u32,
            usable_rows.max(MIN_WINDOW_HEIGHT) as u32,
        ) as u16;
        let offset = ((id.saturating_sub(1)) % 6) as u16;
        let x = (2 + offset * 3).min(self.desktop_cols.saturating_sub(width));
        let y = (1 + offset * 2).min(usable_rows.saturating_sub(height));
        RectDto {
            x,
            y,
            width,
            height,
        }
    }

    pub(crate) fn focus_window(&mut self, id: WindowId) {
        let next_z = self.next_z_order;
        let Some(space_id) = self.window_mut(id).map(|win| {
            win.minimized = false;
            win.z_order = next_z;
            win.space
        }) else {
            return;
        };
        self.next_z_order += 1;
        // Focusing a window on another space brings that space forward.
        self.focus_in_space(space_id, Some(id));
        if self.active_space != space_id {
            self.switch_space(space_id);
        }
        self.dirty = true;
    }

    pub(crate) fn focus_in_space(&mut self, space: SpaceId, id: Option<WindowId>) {
        if let Some(target) = self.space_mut(space) {
            target.focused_window = id;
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
            win.terminate();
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
            win.terminate();
        }
    }

    fn after_removal(&mut self, space: SpaceId) {
        self.repair_focus(space);
        self.dirty = true;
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
        self.dirty = true;
    }

    pub(crate) fn rename_space(&mut self, id: SpaceId, name: &str) {
        let name = sanitize_space_name(name);
        if name.is_empty() {
            return;
        }
        if let Some(space) = self.space_mut(id) {
            space.name = name;
            self.dirty = true;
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
                win.terminate();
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
        self.dirty = true;
    }

    pub(crate) fn move_window_to_space(&mut self, id: WindowId, space: SpaceId) {
        if self.space(space).is_none() {
            return;
        }
        let Some(source) = self.window_mut(id).map(|win| {
            let source = win.space;
            win.space = space;
            win.minimized = false;
            source
        }) else {
            return;
        };
        if source == space {
            return;
        }
        self.repair_focus(source);
        self.repair_focus(space);
        self.dirty = true;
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
            let target = if win.maximized { max_rect } else { win.rect };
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
        self.needs_full_broadcast = true;
        self.dirty = true;
    }

    pub(crate) fn poll_children(&mut self) {
        let mut finished = Vec::new();
        for win in &mut self.windows {
            if !win.exited
                && let Ok(Some(status)) = win.child.try_wait()
            {
                win.exited = true;
                win.exit_code = Some(status.exit_code() as i32);
                win.exited_at = Some(Instant::now());
                self.dirty = true;
            }
            if let Some(at) = win.exited_at
                && at.elapsed() >= Duration::from_millis(200)
            {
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
