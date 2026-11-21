use crate::endpoint::{SessionEndpoint, bind_session_listener};
use crate::platform::verify_peer_credentials;
use crate::protocol::{
    CellColor, CellSnapshot, ClientMessage, DOCK_HEIGHT, MIN_DESKTOP_COLS, MIN_DESKTOP_ROWS,
    MouseEncoding, MouseMode, RectDto, ServerMessage, SessionSnapshot, ShellInfo, SpaceId,
    SpaceSnapshot, TerminalModes, WindowId, WindowSnapshot, read_frame, write_frame,
};
use anyhow::Result;
use interprocess::local_socket::prelude::*;
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::num::NonZeroU16;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const MIN_WINDOW_WIDTH: u16 = 22;
const MIN_WINDOW_HEIGHT: u16 = 5;
const SCROLLBACK_CAPACITY: usize = 2000;
/// Bounded PTY output channel capacity (512 * 8 KiB = 4 MiB max queued output across windows).
const PTY_OUTPUT_QUEUE_CAPACITY: usize = 512;
/// Maximum PTY output bytes processed per event-loop turn before checking timers and broadcasting.
const MAX_PTY_BYTES_PER_TICK: usize = 256 * 1024;
/// Per-window PTY input writer queue capacity (~4 MiB split into 16 KiB chunks).
const PTY_INPUT_QUEUE_CAPACITY: usize = 256;
const PTY_INPUT_CHUNK_SIZE: usize = 16 * 1024;

mod event_loop;

struct VtCallbacks {
    title: Option<String>,
    pending_responses: Vec<Vec<u8>>,
}

impl vt100::Callbacks for VtCallbacks {
    fn set_window_icon_name(&mut self, _: &mut vt100::Screen, icon_name: &[u8]) {
        if let Ok(text) = std::str::from_utf8(icon_name)
            && !text.trim().is_empty()
        {
            self.title = Some(text.to_string());
        }
    }

    fn set_window_title(&mut self, _: &mut vt100::Screen, title: &[u8]) {
        if let Ok(text) = std::str::from_utf8(title)
            && !text.trim().is_empty()
        {
            self.title = Some(text.to_string());
        }
    }

    fn unhandled_csi(
        &mut self,
        screen: &mut vt100::Screen,
        i1: Option<u8>,
        _i2: Option<u8>,
        params: &[&[u16]],
        c: char,
    ) {
        if c == 'n' && i1.is_none() {
            let code = params.first().and_then(|p| p.first()).copied().unwrap_or(0);
            if code == 5 {
                self.pending_responses.push(b"\x1b[0n".to_vec());
            } else if code == 6 {
                let (row, col) = screen.cursor_position();
                let resp = format!("\x1b[{};{}R", row + 1, col + 1);
                self.pending_responses.push(resp.into_bytes());
            }
        } else if c == 'c' && i1.is_none() {
            self.pending_responses.push(b"\x1b[?1;2c".to_vec());
        }
    }
}

struct ManagedWindow {
    id: WindowId,
    space: SpaceId,
    title: String,
    rect: RectDto,
    restore_rect: Option<RectDto>,
    minimized: bool,
    maximized: bool,
    z_order: u64,
    exited: bool,
    exit_code: Option<i32>,
    exited_at: Option<Instant>,
    parser: vt100::Parser<VtCallbacks>,
    master: Box<dyn MasterPty + Send>,
    input_tx: SyncSender<Vec<u8>>,
    child: Box<dyn Child + Send + Sync>,
    last_screen_hash: Option<u64>,
    #[cfg(windows)]
    cached_busy: (bool, Instant),
}

impl ManagedWindow {
    /// True while a foreground job (editor, pager, long command) owns the terminal.
    #[cfg(unix)]
    fn has_foreground_job(&mut self) -> bool {
        match (self.master.process_group_leader(), self.child.process_id()) {
            (Some(pgid), Some(shell_pid)) => pgid as u32 != shell_pid,
            _ => false,
        }
    }

    #[cfg(windows)]
    fn has_foreground_job(&mut self) -> bool {
        let now = Instant::now();
        if now.duration_since(self.cached_busy.1) < Duration::from_millis(200) {
            return self.cached_busy.0;
        }
        let busy = self
            .child
            .process_id()
            .is_some_and(crate::platform::windows_process_has_children);
        self.cached_busy = (busy, now);
        busy
    }

    #[cfg(not(any(unix, windows)))]
    fn has_foreground_job(&mut self) -> bool {
        false
    }

    /// Enqueues bytes for the dedicated PTY writer thread without blocking the daemon loop.
    /// Returns `false` if the input queue is saturated or the writer thread has closed.
    fn enqueue_input(&self, data: &[u8]) -> bool {
        if data.is_empty() {
            return true;
        }
        for chunk in data.chunks(PTY_INPUT_CHUNK_SIZE) {
            match self.input_tx.try_send(chunk.to_vec()) {
                Ok(()) => {}
                Err(TrySendError::Full(_)) | Err(TrySendError::Disconnected(_)) => return false,
            }
        }
        true
    }

    /// Builds a snapshot. `force_cells` includes the terminal grid even when the
    /// screen is unchanged since the previous broadcast, which new clients need.
    fn snapshot(&mut self, force_cells: bool, include_cells: bool) -> WindowSnapshot {
        let screen = self.parser.screen();
        let (rows_nz, cols_nz) = screen.size();
        let rows = rows_nz.get();
        let cols = cols_nz.get();
        let mut cells = Vec::with_capacity(rows as usize * cols as usize);

        for r in 0..rows {
            for c in 0..cols {
                if let Some(cell) = screen.cell(r, c) {
                    cells.push(CellSnapshot {
                        text: cell.contents().to_string(),
                        fg: map_vt_color(cell.fgcolor()),
                        bg: map_vt_color(cell.bgcolor()),
                        bold: cell.bold(),
                        dim: cell.dim(),
                        italic: cell.italic(),
                        underline: cell.underline(),
                        inverse: cell.inverse(),
                        wide_continuation: cell.is_wide_continuation(),
                    });
                } else {
                    cells.push(CellSnapshot {
                        text: String::new(),
                        fg: CellColor::Default,
                        bg: CellColor::Default,
                        bold: false,
                        dim: false,
                        italic: false,
                        underline: false,
                        inverse: false,
                        wide_continuation: false,
                    });
                }
            }
        }

        let (cursor_row, cursor_col) = screen.cursor_position();
        let modes = TerminalModes {
            cursor_row,
            cursor_col,
            hide_cursor: screen.hide_cursor(),
            application_cursor: screen.application_cursor(),
            application_keypad: screen.application_keypad(),
            bracketed_paste: screen.bracketed_paste(),
            mouse_mode: match screen.mouse_protocol_mode() {
                vt100::MouseProtocolMode::None => MouseMode::None,
                vt100::MouseProtocolMode::Press => MouseMode::Press,
                vt100::MouseProtocolMode::PressRelease => MouseMode::PressRelease,
                vt100::MouseProtocolMode::ButtonMotion => MouseMode::ButtonMotion,
                vt100::MouseProtocolMode::AnyMotion => MouseMode::AnyMotion,
            },
            mouse_encoding: match screen.mouse_protocol_encoding() {
                vt100::MouseProtocolEncoding::Default => MouseEncoding::Default,
                vt100::MouseProtocolEncoding::Utf8 => MouseEncoding::Utf8,
                vt100::MouseProtocolEncoding::Sgr => MouseEncoding::Sgr,
            },
            scrollback: screen.scrollback(),
            scrollback_len: screen.scrollback_len(),
        };

        let cells = if include_cells {
            let hash = hash_cells(&cells);
            let changed = self.last_screen_hash != Some(hash);
            self.last_screen_hash = Some(hash);
            if force_cells || changed {
                cells
            } else {
                Vec::new()
            }
        } else {
            // Reset so the next activation always produces a complete grid.
            self.last_screen_hash = None;
            Vec::new()
        };

        let busy = !self.exited && self.has_foreground_job();

        WindowSnapshot {
            id: self.id,
            space: self.space,
            title: self.title.clone(),
            rect: self.rect,
            restore_rect: self.restore_rect,
            minimized: self.minimized,
            maximized: self.maximized,
            z_order: self.z_order,
            exited: self.exited,
            exit_code: self.exit_code,
            busy,
            rows,
            cols,
            cells,
            modes,
        }
    }

    fn resize_pty(&mut self, rect: RectDto, desktop_cols: u16, desktop_rows: u16) {
        let clamped = clamp_rect(rect, desktop_cols, desktop_rows);
        self.rect = clamped;
        let (rows, cols) = clamped.inner_size();
        let nz_rows = NonZeroU16::new(rows.max(1)).unwrap_or(NonZeroU16::MIN);
        let nz_cols = NonZeroU16::new(cols.max(1)).unwrap_or(NonZeroU16::MIN);
        self.parser.screen_mut().set_size(nz_rows, nz_cols);
        let _ = self.master.resize(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        });
    }
}

fn hash_cells(cells: &[CellSnapshot]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mix = |value: u64, hash: &mut u64| {
        *hash ^= value;
        *hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    };
    for cell in cells {
        for byte in cell.text.as_bytes() {
            mix(u64::from(*byte), &mut hash);
        }
        let color_key = |color: CellColor| match color {
            CellColor::Default => 0u64,
            CellColor::Indexed(i) => 1 << 40 | u64::from(i),
            CellColor::Rgb(r, g, b) => {
                2 << 40 | u64::from(r) << 16 | u64::from(g) << 8 | u64::from(b)
            }
        };
        mix(color_key(cell.fg), &mut hash);
        mix(color_key(cell.bg), &mut hash);
        let attrs = u64::from(cell.bold)
            | u64::from(cell.dim) << 1
            | u64::from(cell.italic) << 2
            | u64::from(cell.underline) << 3
            | u64::from(cell.inverse) << 4
            | u64::from(cell.wide_continuation) << 5;
        mix(attrs, &mut hash);
    }
    hash
}

fn terminate_child(child: &mut Box<dyn Child + Send + Sync>) {
    if let Ok(Some(_)) = child.try_wait() {
        return;
    }
    #[cfg(unix)]
    if let Some(pid) = child.process_id() {
        let pgid = -(pid as libc::pid_t);
        // portable-pty makes the child a session/process-group leader. Sending SIGHUP to `-pid`
        // reaches the whole process group; if anything traps HUP, follow up with SIGTERM/SIGKILL.
        unsafe {
            libc::kill(pgid, libc::SIGHUP);
        }
        for _ in 0..8 {
            match child.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) => thread::sleep(Duration::from_millis(10)),
                Err(_) => break,
            }
        }
        unsafe {
            libc::kill(pgid, libc::SIGTERM);
        }
        for _ in 0..6 {
            match child.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) => thread::sleep(Duration::from_millis(10)),
                Err(_) => break,
            }
        }
        unsafe {
            libc::kill(pgid, libc::SIGKILL);
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Reaps a child whose PTY closed cleanly, avoiding zombie accumulation without blocking forever
/// if a background job still lingers briefly.
fn reap_exited_child(mut child: Box<dyn Child + Send + Sync>) {
    if let Ok(Some(_)) = child.try_wait() {
        return;
    }
    thread::spawn(move || {
        for _ in 0..25 {
            match child.try_wait() {
                Ok(Some(_)) | Err(_) => return,
                Ok(None) => thread::sleep(Duration::from_millis(10)),
            }
        }
        let _ = child.wait();
    });
}

fn map_vt_color(color: vt100::Color) -> CellColor {
    match color {
        vt100::Color::Default => CellColor::Default,
        vt100::Color::Idx(i) => CellColor::Indexed(i),
        vt100::Color::Rgb(r, g, b) => CellColor::Rgb(r, g, b),
    }
}

enum PtyOutputEvent {
    Output { id: WindowId, bytes: Vec<u8> },
    Closed { id: WindowId },
}

#[allow(clippy::enum_variant_names)]
enum DaemonEvent {
    ClientCommand {
        client_id: u64,
        msg: ClientMessage,
    },
    ClientConnected {
        client_id: u64,
        tx: Sender<ServerMessage>,
    },
    ClientDisconnected {
        client_id: u64,
    },
}

struct ClientConn {
    tx: Sender<ServerMessage>,
    attached: bool,
}

#[derive(Debug, Clone)]
struct Space {
    id: SpaceId,
    name: String,
    focused_window: Option<WindowId>,
}

struct ServerState {
    desktop_cols: u16,
    desktop_rows: u16,
    next_window_id: WindowId,
    next_space_id: SpaceId,
    next_z_order: u64,
    spaces: Vec<Space>,
    active_space: SpaceId,
    available_shells: Vec<ShellInfo>,
    windows: Vec<ManagedWindow>,
    clients: HashMap<u64, ClientConn>,
    dirty: bool,
    needs_full_broadcast: bool,
    shutdown: bool,
}

impl ServerState {
    fn new(desktop_cols: u16, desktop_rows: u16) -> Self {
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

    fn space(&self, id: SpaceId) -> Option<&Space> {
        self.spaces.iter().find(|space| space.id == id)
    }

    fn space_mut(&mut self, id: SpaceId) -> Option<&mut Space> {
        self.spaces.iter_mut().find(|space| space.id == id)
    }

    fn snapshot(&mut self, force_cells: bool) -> SessionSnapshot {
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

    fn broadcast_snapshot(&mut self) {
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

    fn send_snapshot_to_client(&mut self, client_id: u64) {
        // Force cells so the requester always gets a complete grid.
        let snap = self.snapshot(true);
        if let Some(conn) = self.clients.get(&client_id)
            && conn.tx.send(ServerMessage::Snapshot(snap)).is_err()
        {
            self.clients.remove(&client_id);
        }
    }

    fn create_window(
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

        let default_rect = self.default_cascade_rect(id);
        let rect = clamp_rect(
            requested_rect.unwrap_or(default_rect),
            self.desktop_cols,
            self.desktop_rows,
        );
        let (rows, cols) = rect.inner_size();

        let pty_system = native_pty_system();
        let pair = pty_system.openpty(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        })?;

        let (shell_cmd, title) = build_shell_command(shell_path.as_deref(), &self.available_shells);
        let child = pair.slave.spawn_command(shell_cmd)?;
        drop(pair.slave);

        let mut reader = pair.master.try_clone_reader()?;
        let mut writer = pair.master.take_writer()?;

        let (input_tx, input_rx) = mpsc::sync_channel::<Vec<u8>>(PTY_INPUT_QUEUE_CAPACITY);
        thread::spawn(move || {
            while let Ok(chunk) = input_rx.recv() {
                if writer.write_all(&chunk).is_err() {
                    break;
                }
                // Drain any immediately queued chunks before flushing once.
                for more in input_rx.try_iter() {
                    if writer.write_all(&more).is_err() {
                        return;
                    }
                }
                let _ = writer.flush();
            }
        });

        let out_tx = pty_tx.clone();
        let wake = wake_tx.clone();
        thread::spawn(move || {
            let mut buf = [0u8; 8192];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) => {
                        let _ = out_tx.send(PtyOutputEvent::Closed { id });
                        let _ = wake.send(());
                        break;
                    }
                    Ok(n) => {
                        // Bounded `sync_channel` applies natural backpressure to the PTY slave when
                        // a child floods stdout (`yes`), preventing unbounded daemon memory growth.
                        if out_tx
                            .send(PtyOutputEvent::Output {
                                id,
                                bytes: buf[..n].to_vec(),
                            })
                            .is_err()
                        {
                            break;
                        }
                        let _ = wake.send(());
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => {
                        let _ = out_tx.send(PtyOutputEvent::Closed { id });
                        let _ = wake.send(());
                        break;
                    }
                }
            }
        });

        let callbacks = VtCallbacks {
            title: None,
            pending_responses: Vec::new(),
        };
        let nz_rows = NonZeroU16::new(rows.max(1)).unwrap_or(NonZeroU16::MIN);
        let nz_cols = NonZeroU16::new(cols.max(1)).unwrap_or(NonZeroU16::MIN);
        let parser =
            vt100::Parser::new_with_callbacks(nz_rows, nz_cols, SCROLLBACK_CAPACITY, callbacks);

        let z_order = self.next_z_order;
        self.next_z_order += 1;

        self.windows.push(ManagedWindow {
            id,
            space: target_space,
            title,
            rect,
            restore_rect: None,
            minimized: false,
            maximized: false,
            z_order,
            exited: false,
            exit_code: None,
            exited_at: None,
            parser,
            master: pair.master,
            input_tx,
            child,
            last_screen_hash: None,
            #[cfg(windows)]
            cached_busy: (false, Instant::now() - Duration::from_secs(1)),
        });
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

    fn focus_window(&mut self, id: WindowId) {
        let Some((space_id, z_order)) = self.windows.iter_mut().find(|w| w.id == id).map(|win| {
            win.minimized = false;
            win.z_order = self.next_z_order;
            (win.space, win.z_order)
        }) else {
            return;
        };
        self.next_z_order += 1;
        // Focusing a window on another space brings that space forward.
        if let Some(space) = self.space_mut(space_id) {
            space.focused_window = Some(id);
        }
        if self.active_space != space_id {
            self.switch_space(space_id);
        }
        let _ = z_order;
        self.dirty = true;
    }

    fn focus_in_space(&mut self, space: SpaceId, id: Option<WindowId>) {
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

    fn repair_focus(&mut self, space: SpaceId) {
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

    fn close_window(&mut self, id: WindowId) {
        if let Some(pos) = self.windows.iter().position(|w| w.id == id) {
            let mut win = self.windows.remove(pos);
            terminate_child(&mut win.child);
            self.after_removal(win.space);
        }
    }

    /// Drops a window whose process already exited and reaps its child handle so no zombie lingers.
    fn remove_window(&mut self, id: WindowId) {
        if let Some(pos) = self.windows.iter().position(|w| w.id == id) {
            let win = self.windows.remove(pos);
            let space = win.space;
            drop(win.input_tx);
            drop(win.master);
            reap_exited_child(win.child);
            self.after_removal(space);
        }
    }

    /// Terminates and reaps all remaining window processes when the session daemon shuts down.
    fn terminate_all_windows(&mut self) {
        for mut win in self.windows.drain(..) {
            drop(win.input_tx);
            terminate_child(&mut win.child);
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

    fn create_space(&mut self, name: Option<String>) {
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

    fn rename_space(&mut self, id: SpaceId, name: &str) {
        let name = sanitize_space_name(name);
        if name.is_empty() {
            return;
        }
        if let Some(space) = self.space_mut(id) {
            space.name = name;
            self.dirty = true;
        }
    }

    fn close_space(&mut self, id: SpaceId) {
        if self.spaces.len() <= 1 {
            return;
        }
        let Some(index) = self.spaces.iter().position(|s| s.id == id) else {
            return;
        };
        // Closing a space terminates everything it holds; the client confirms first.
        let doomed: Vec<WindowId> = self
            .windows
            .iter()
            .filter(|w| w.space == id)
            .map(|w| w.id)
            .collect();
        for window_id in doomed {
            if let Some(pos) = self.windows.iter().position(|w| w.id == window_id) {
                let mut win = self.windows.remove(pos);
                terminate_child(&mut win.child);
            }
        }
        self.spaces.remove(index);
        if self.active_space == id {
            let next = index.min(self.spaces.len() - 1);
            let next_id = self.spaces[next].id;
            self.switch_space(next_id);
        }
        self.dirty = true;
    }

    fn move_window_to_space(&mut self, id: WindowId, space: SpaceId) {
        if self.space(space).is_none() {
            return;
        }
        let Some(source) = self.windows.iter_mut().find(|w| w.id == id).map(|win| {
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

    fn switch_space(&mut self, id: SpaceId) {
        if self.space(id).is_none() || self.active_space == id {
            self.active_space = id;
            return;
        }
        self.active_space = id;
        // The newly visible space may hold windows sized for a different terminal.
        let rects: Vec<(WindowId, RectDto, bool)> = self
            .windows
            .iter()
            .filter(|w| w.space == id)
            .map(|w| (w.id, w.rect, w.maximized))
            .collect();
        let dcols = self.desktop_cols;
        let drows = self.desktop_rows;
        let usable = drows.saturating_sub(DOCK_HEIGHT).max(MIN_WINDOW_HEIGHT);
        for (window_id, rect, maximized) in rects {
            let target = if maximized {
                RectDto {
                    x: 0,
                    y: 0,
                    width: dcols,
                    height: usable,
                }
            } else {
                rect
            };
            if let Some(win) = self.windows.iter_mut().find(|w| w.id == window_id) {
                win.resize_pty(target, dcols, drows);
            }
        }
        self.repair_focus(id);
        self.needs_full_broadcast = true;
        self.dirty = true;
    }

    fn poll_children(&mut self) {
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
            self.remove_window(id);
        }
    }
}

/// Trims a space name and caps it so dock chips stay compact.
fn sanitize_space_name(name: &str) -> String {
    let trimmed = name.trim();
    trimmed.chars().take(12).collect()
}

pub fn discover_system_shells() -> Vec<ShellInfo> {
    let mut shells = Vec::new();
    let mut seen_paths = HashSet::new();

    let mut add_shell = |path_str: String| {
        let trimmed = path_str.trim();
        if trimmed.is_empty() {
            return;
        }
        let path = Path::new(trimmed);
        if !path.is_file() {
            return;
        }
        let canonical = std::fs::canonicalize(path)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|_| trimmed.to_string());
        if !seen_paths.insert(canonical) {
            return;
        }
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(trimmed)
            .to_string();
        shells.push(ShellInfo {
            name,
            path: trimmed.to_string(),
        });
    };

    #[cfg(unix)]
    {
        if let Ok(default_shell) = std::env::var("SHELL") {
            add_shell(default_shell);
        }
        if let Ok(etc_shells) = std::fs::read_to_string("/etc/shells") {
            for line in etc_shells.lines() {
                let line = line.trim();
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                let lower = line.to_ascii_lowercase();
                if lower.ends_with("nologin") || lower.ends_with("/false") {
                    continue;
                }
                add_shell(line.to_string());
            }
        }
        for fallback in [
            "/bin/zsh",
            "/bin/bash",
            "/opt/homebrew/bin/fish",
            "/usr/local/bin/fish",
            "/usr/bin/fish",
            "/bin/sh",
        ] {
            add_shell(fallback.to_string());
        }
    }

    #[cfg(windows)]
    {
        for bin in [
            "pwsh.exe",
            "powershell.exe",
            "cmd.exe",
            "bash.exe",
            "wsl.exe",
        ] {
            if let Some(found) = find_on_path(bin) {
                add_shell(found);
            }
        }
        if let Ok(comspec) = std::env::var("COMSPEC") {
            add_shell(comspec);
        }
    }

    if shells.is_empty() {
        #[cfg(unix)]
        shells.push(ShellInfo {
            name: "sh".to_string(),
            path: "/bin/sh".to_string(),
        });
        #[cfg(windows)]
        shells.push(ShellInfo {
            name: "cmd.exe".to_string(),
            path: std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".to_string()),
        });
    }

    shells
}

fn build_shell_command(
    requested_shell: Option<&str>,
    available: &[ShellInfo],
) -> (CommandBuilder, String) {
    let chosen = requested_shell
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(|| available.first().map(|s| s.path.clone()))
        .unwrap_or_else(|| {
            #[cfg(unix)]
            {
                std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".to_string())
            }
            #[cfg(windows)]
            {
                std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".to_string())
            }
        });

    let title = Path::new(&chosen)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("shell")
        .to_string();

    let mut cmd = CommandBuilder::new(&chosen);
    if let Ok(cwd) = std::env::current_dir() {
        cmd.cwd(cwd);
    }
    cmd.env("TERM", "xterm-256color");
    cmd.env("COLORTERM", "truecolor");
    (cmd, title)
}

#[cfg(windows)]
fn find_on_path(bin: &str) -> Option<String> {
    let path_var = std::env::var("PATH").ok()?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(bin);
        if candidate.is_file() {
            return Some(candidate.to_string_lossy().into_owned());
        }
    }
    None
}

pub fn clamp_rect(rect: RectDto, desktop_cols: u16, desktop_rows: u16) -> RectDto {
    rect.clamp_to_desktop(
        desktop_cols,
        desktop_rows,
        MIN_WINDOW_WIDTH,
        MIN_WINDOW_HEIGHT,
    )
}

pub fn run_daemon(endpoint: &SessionEndpoint) -> Result<()> {
    let (listener, _instance_lock, socket_inode) = bind_session_listener(endpoint)?;

    let (event_tx, event_rx) = mpsc::channel::<DaemonEvent>();
    let (pty_tx, pty_rx) = mpsc::sync_channel::<PtyOutputEvent>(PTY_OUTPUT_QUEUE_CAPACITY);
    let (wake_tx, wake_rx) = mpsc::channel::<()>();

    let channels = event_loop::DaemonChannels {
        wake_rx,
        event_rx,
        pty_rx,
        event_tx,
        pty_tx,
        wake_tx,
    };

    let mut daemon = event_loop::SessionDaemon::new();
    daemon.run(listener, channels);

    endpoint.remove_own_socket(socket_inode);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovers_at_least_one_system_shell() {
        let shells = discover_system_shells();
        assert!(!shells.is_empty());
        assert!(
            shells
                .iter()
                .all(|s| !s.name.is_empty() && !s.path.is_empty())
        );
    }

    #[test]
    fn shell_discovery_skips_nologin_and_deduplicates() {
        let shells = discover_system_shells();
        assert!(!shells.is_empty());
        for s in &shells {
            let lower = s.path.to_ascii_lowercase();
            assert!(!lower.ends_with("nologin"));
            assert!(!lower.ends_with("/false"));
        }
    }

    fn read_snapshot_with(
        client: &mut interprocess::local_socket::Stream,
        expected_windows: usize,
    ) -> SessionSnapshot {
        let deadline = Instant::now() + Duration::from_secs(4);
        loop {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for a snapshot with {expected_windows} windows"
            );
            match read_frame::<_, ServerMessage>(client).unwrap() {
                Some(ServerMessage::Snapshot(snapshot))
                    if snapshot.windows.len() == expected_windows =>
                {
                    return snapshot;
                }
                Some(ServerMessage::Snapshot(_)) => continue,
                Some(ServerMessage::Error(err)) => panic!("daemon error: {err}"),
                Some(ServerMessage::ShuttingDown) => panic!("daemon shut down unexpectedly"),
                None => panic!("daemon closed the connection"),
            }
        }
    }

    /// Reads snapshots until `predicate` matches, so tests never race a broadcast.
    fn read_snapshot_until(
        client: &mut interprocess::local_socket::Stream,
        mut predicate: impl FnMut(&SessionSnapshot) -> bool,
    ) -> SessionSnapshot {
        write_frame(client, &ClientMessage::RequestSnapshot).unwrap();
        let deadline = Instant::now() + Duration::from_secs(4);
        loop {
            assert!(Instant::now() < deadline, "timed out waiting for snapshot");
            match read_frame::<_, ServerMessage>(client).unwrap() {
                Some(ServerMessage::Snapshot(snapshot)) if predicate(&snapshot) => return snapshot,
                Some(ServerMessage::Snapshot(_)) => continue,
                Some(ServerMessage::Error(err)) => panic!("daemon error: {err}"),
                Some(ServerMessage::ShuttingDown) => panic!("daemon shut down unexpectedly"),
                None => panic!("daemon closed the connection"),
            }
        }
    }

    fn start_test_daemon(
        tag: &str,
    ) -> (
        SessionEndpoint,
        interprocess::local_socket::Stream,
        std::path::PathBuf,
    ) {
        let unique = format!(
            "{tag}_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
                % 1_000_000_000
        );
        let temp_state = std::env::temp_dir().join(format!("td_{unique}"));
        unsafe {
            std::env::set_var("TUIDESK_STATE_DIR", &temp_state);
        }
        let endpoint = SessionEndpoint::resolve(&unique).unwrap();
        let server_ep = endpoint.clone();
        thread::spawn(move || {
            run_daemon(&server_ep).unwrap();
        });
        let deadline = Instant::now() + Duration::from_secs(3);
        let client = loop {
            if let Ok(name) = endpoint.to_socket_name()
                && let Ok(stream) = interprocess::local_socket::Stream::connect(name)
            {
                break stream;
            }
            assert!(Instant::now() < deadline, "daemon listener did not start");
            thread::sleep(Duration::from_millis(20));
        };
        (endpoint, client, temp_state)
    }

    #[test]
    fn spaces_isolate_windows_and_remember_focus() {
        let (_endpoint, mut client, temp_state) = start_test_daemon("spaces");
        write_frame(
            &mut client,
            &ClientMessage::Attach {
                desktop_cols: 100,
                desktop_rows: 30,
            },
        )
        .unwrap();
        let first = read_snapshot_until(&mut client, |s| s.windows.len() == 1);
        assert_eq!(first.spaces.len(), 1);
        assert_eq!(first.active_space, first.spaces[0].id);
        let space_one = first.spaces[0].id;
        let first_window = first.windows[0].id;
        assert_eq!(first.windows[0].space, space_one);

        // A new space becomes active and stays empty until a window is created there.
        write_frame(&mut client, &ClientMessage::CreateSpace { name: None }).unwrap();
        let second = read_snapshot_until(&mut client, |s| s.spaces.len() == 2);
        let space_two = second.spaces.iter().find(|s| s.id != space_one).unwrap().id;
        assert_eq!(second.active_space, space_two);
        assert!(
            second
                .windows
                .iter()
                .find(|w| w.id == first_window)
                .is_some_and(|w| w.cells.is_empty()),
            "inactive spaces must not ship terminal grids"
        );

        write_frame(
            &mut client,
            &ClientMessage::CreateWindow {
                rect: None,
                shell_path: None,
                space: None,
            },
        )
        .unwrap();
        let two_windows = read_snapshot_until(&mut client, |s| s.windows.len() == 2);
        let second_window = two_windows
            .windows
            .iter()
            .find(|w| w.space == space_two)
            .map(|w| w.id)
            .unwrap();
        assert_eq!(two_windows.focused_window(), Some(second_window));

        // Switching back restores space one and its remembered focus.
        write_frame(&mut client, &ClientMessage::SwitchSpace { id: space_one }).unwrap();
        let back = read_snapshot_until(&mut client, |s| s.active_space == space_one);
        assert_eq!(back.focused_window(), Some(first_window));
        assert!(
            back.windows
                .iter()
                .find(|w| w.id == first_window)
                .is_some_and(|w| !w.cells.is_empty()),
            "activating a space refreshes its grids"
        );

        // Moving the last window off a space empties it and clears its focus.
        write_frame(
            &mut client,
            &ClientMessage::MoveWindowToSpace {
                id: first_window,
                space: space_two,
            },
        )
        .unwrap();
        let moved = read_snapshot_until(&mut client, |s| {
            s.windows.iter().all(|w| w.space == space_two)
        });
        assert_eq!(moved.focused_window(), None);
        assert_eq!(
            moved
                .spaces
                .iter()
                .find(|s| s.id == space_one)
                .unwrap()
                .window_count,
            0
        );

        // Rename, then close the empty space.
        write_frame(
            &mut client,
            &ClientMessage::RenameSpace {
                id: space_two,
                name: "  build  ".to_string(),
            },
        )
        .unwrap();
        let renamed = read_snapshot_until(&mut client, |s| {
            s.spaces.iter().any(|sp| sp.name == "build")
        });
        assert!(renamed.spaces.iter().any(|sp| sp.name == "build"));

        write_frame(&mut client, &ClientMessage::CloseSpace { id: space_one }).unwrap();
        let single = read_snapshot_until(&mut client, |s| s.spaces.len() == 1);
        assert_eq!(single.spaces[0].id, space_two);

        // A space holding windows can be closed too: its windows go with it.
        write_frame(&mut client, &ClientMessage::CreateSpace { name: None }).unwrap();
        let third = read_snapshot_until(&mut client, |s| s.spaces.len() == 2);
        let space_three = third.spaces.iter().find(|s| s.id != space_two).unwrap().id;
        write_frame(
            &mut client,
            &ClientMessage::CreateWindow {
                rect: None,
                shell_path: None,
                space: None,
            },
        )
        .unwrap();
        let populated = read_snapshot_until(&mut client, |s| s.windows.len() == 3);
        assert_eq!(populated.active_space, space_three);
        assert_eq!(
            populated
                .spaces
                .iter()
                .find(|s| s.id == space_three)
                .unwrap()
                .window_count,
            1
        );

        write_frame(&mut client, &ClientMessage::CloseSpace { id: space_three }).unwrap();
        let trimmed = read_snapshot_until(&mut client, |s| s.spaces.len() == 1);
        assert_eq!(trimmed.windows.len(), 2, "windows die with their space");
        assert_eq!(trimmed.spaces[0].id, space_two);

        // The last space always stays.
        write_frame(&mut client, &ClientMessage::CloseSpace { id: space_two }).unwrap();
        thread::sleep(Duration::from_millis(120));
        write_frame(&mut client, &ClientMessage::RequestSnapshot).unwrap();
        let last = read_snapshot_until(&mut client, |s| s.spaces.len() == 1);
        assert_eq!(last.spaces.len(), 1, "the last space stays");

        write_frame(&mut client, &ClientMessage::ShutdownDaemon).unwrap();
        let _ = std::fs::remove_dir_all(&temp_state);
    }

    #[test]
    fn pty_process_persists_across_client_disconnect_and_reconnect() {
        let unique = format!(
            "t_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
                % 1_000_000_000
        );
        let temp_state = std::env::temp_dir().join(format!("wt_{unique}"));
        unsafe {
            std::env::set_var("TUIDESK_STATE_DIR", &temp_state);
        }

        let endpoint = SessionEndpoint::resolve(&unique).unwrap();
        let server_ep = endpoint.clone();
        let server_thread = thread::spawn(move || {
            run_daemon(&server_ep).unwrap();
        });

        let deadline = Instant::now() + Duration::from_secs(3);
        let mut client1 = loop {
            if let Ok(name) = endpoint.to_socket_name()
                && let Ok(s) = interprocess::local_socket::Stream::connect(name)
            {
                break s;
            }
            assert!(Instant::now() < deadline, "daemon listener did not start");
            thread::sleep(Duration::from_millis(20));
        };
        write_frame(
            &mut client1,
            &ClientMessage::Attach {
                desktop_cols: 100,
                desktop_rows: 30,
            },
        )
        .unwrap();

        let snap1 = read_snapshot_with(&mut client1, 1);
        assert!(!snap1.available_shells.is_empty());
        let first_id = snap1.windows[0].id;

        write_frame(
            &mut client1,
            &ClientMessage::PtyInput {
                id: first_id,
                data: b"echo PERSIST_MARKER_42\n".to_vec(),
            },
        )
        .unwrap();

        let mut saw_marker = false;
        let deadline = Instant::now() + Duration::from_secs(4);
        while Instant::now() < deadline {
            if let Ok(Some(ServerMessage::Snapshot(s))) =
                read_frame::<_, ServerMessage>(&mut client1)
            {
                let text: String = s.windows[0]
                    .cells
                    .iter()
                    .map(|c| {
                        if c.text.is_empty() {
                            " "
                        } else {
                            c.text.as_str()
                        }
                    })
                    .collect();
                if text.contains("PERSIST_MARKER_42") {
                    saw_marker = true;
                    break;
                }
            }
        }
        assert!(saw_marker, "expected PTY echo output before disconnect");

        write_frame(
            &mut client1,
            &ClientMessage::CreateWindow {
                rect: None,
                shell_path: None,
                space: None,
            },
        )
        .unwrap();
        write_frame(
            &mut client1,
            &ClientMessage::SetMinimized {
                id: first_id,
                minimized: true,
            },
        )
        .unwrap();
        thread::sleep(Duration::from_millis(120));

        drop(client1);
        thread::sleep(Duration::from_millis(150));

        let mut client2 =
            interprocess::local_socket::Stream::connect(endpoint.to_socket_name().unwrap())
                .unwrap();
        write_frame(
            &mut client2,
            &ClientMessage::Attach {
                desktop_cols: 110,
                desktop_rows: 34,
            },
        )
        .unwrap();

        let snap2 = read_snapshot_with(&mut client2, 2);
        let resumed_first = snap2.windows.iter().find(|w| w.id == first_id).unwrap();
        assert!(resumed_first.minimized);
        assert!(!resumed_first.exited);
        let resumed_text: String = resumed_first
            .cells
            .iter()
            .map(|c| {
                if c.text.is_empty() {
                    " "
                } else {
                    c.text.as_str()
                }
            })
            .collect();
        assert!(resumed_text.contains("PERSIST_MARKER_42"));

        write_frame(&mut client2, &ClientMessage::ShutdownDaemon).unwrap();
        let _ = server_thread.join();
        let _ = std::fs::remove_dir_all(&temp_state);
    }
}
