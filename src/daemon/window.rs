//! Managed PTY window: terminal emulation, I/O threads, snapshots, and child process lifecycle.

use crate::daemon::shell::build_shell_command;
use crate::protocol::{
    CellColor, CellSnapshot, CursorStyle, MouseEncoding, MouseMode, RectDto, ShellInfo, SnapSlot,
    SpaceId, TerminalModes, WindowId, WindowSnapshot,
};
use anyhow::Result;
use portable_pty::{Child, MasterPty, PtySize, native_pty_system};
use std::io::{Read, Write};
use std::num::NonZeroU16;
use std::sync::mpsc::{self, Sender, SyncSender, TrySendError};
use std::thread;
use std::time::{Duration, Instant};

const SCROLLBACK_CAPACITY: usize = 2000;
/// Per-window PTY input writer queue capacity (~4 MiB split into 16 KiB chunks).
const PTY_INPUT_QUEUE_CAPACITY: usize = 256;
const PTY_INPUT_CHUNK_SIZE: usize = 16 * 1024;
/// Per-window bounded PTY output channel capacity (64 * 8 KiB = 512 KiB per window) so one
/// flooding pane applies backpressure only to itself without starving other windows.
const PTY_OUTPUT_WINDOW_QUEUE: usize = 64;
/// Upper bound on terminal query replies queued from a single output chunk so a query storm
/// cannot fill the input queue and drop user keystrokes (`Ctrl+C`).
const MAX_PENDING_RESPONSES: usize = 64;
/// Upper bound on a single OSC 52 payload forwarded over IPC (2 MiB base64 ≈ 1.5 MiB text).
const MAX_OSC52_BYTES: usize = 2 * 1024 * 1024;
/// Synchronized update (`CSI ? 2026 h`) auto-expires after this duration if an application crashes
/// or resets the terminal without sending `CSI ? 2026 l`.
const SYNC_UPDATE_STALE_AFTER: Duration = Duration::from_millis(250);

enum PtyChunk {
    Output(Vec<u8>),
    Closed,
}

pub(crate) struct OutputDrain {
    pub(crate) bytes: usize,
    pub(crate) hit_budget: bool,
    pub(crate) metadata_changed: bool,
    pub(crate) clipboard: Vec<(String, String)>,
}

pub(crate) struct VtCallbacks {
    pub(crate) title: Option<String>,
    pub(crate) pending_responses: Vec<Vec<u8>>,
    pub(crate) pending_clipboard: Vec<(String, String)>,
    pub(crate) bell_rung: bool,
    pub(crate) sync_update_since: Option<Instant>,
}

impl vt100::Callbacks for VtCallbacks {
    fn audible_bell(&mut self, _: &mut vt100::Screen) {
        self.bell_rung = true;
    }

    fn copy_to_clipboard(&mut self, _: &mut vt100::Screen, ty: &[u8], data: &[u8]) {
        if data.len() > MAX_OSC52_BYTES {
            return;
        }
        if let (Ok(target), Ok(payload)) = (std::str::from_utf8(ty), std::str::from_utf8(data)) {
            let target = if target.is_empty() { "c" } else { target };
            self.pending_clipboard
                .push((target.to_string(), payload.to_string()));
        }
    }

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
        i2: Option<u8>,
        params: &[&[u16]],
        c: char,
    ) {
        if i1 == Some(b'?') && i2.is_none() && (c == 'h' || c == 'l') {
            for param in params {
                if param.first().copied() == Some(2026) {
                    self.sync_update_since = (c == 'h').then(Instant::now);
                }
            }
        } else if c == 'n' && i1.is_none() && i2.is_none() {
            let code = params.first().and_then(|p| p.first()).copied().unwrap_or(0);
            if self.pending_responses.len() < MAX_PENDING_RESPONSES {
                if code == 5 {
                    self.pending_responses.push(b"\x1b[0n".to_vec());
                } else if code == 6 {
                    let (row, col) = screen.cursor_position();
                    let resp = format!("\x1b[{};{}R", row + 1, col + 1);
                    self.pending_responses.push(resp.into_bytes());
                }
            }
        } else if c == 'c'
            && i1.is_none()
            && i2.is_none()
            && (params.is_empty() || params == [&[0u16][..]])
            && self.pending_responses.len() < MAX_PENDING_RESPONSES
        {
            self.pending_responses.push(b"\x1b[?1;2c".to_vec());
        }
    }
}

pub(crate) struct ManagedWindow {
    id: WindowId,
    space: SpaceId,
    title: String,
    rect: RectDto,
    restore_rect: Option<RectDto>,
    snap: Option<SnapSlot>,
    minimized: bool,
    maximized: bool,
    z_order: u64,
    exited: bool,
    exit_code: Option<i32>,
    exited_at: Option<Instant>,
    pty_closed_at: Option<Instant>,
    has_alert: bool,
    busy: bool,
    parser: vt100::Parser<VtCallbacks>,
    master: Box<dyn MasterPty + Send>,
    input_tx: SyncSender<Vec<u8>>,
    output_rx: mpsc::Receiver<PtyChunk>,
    child: Box<dyn Child + Send + Sync>,
    last_screen_hash: Option<u64>,
    last_modes: Option<TerminalModes>,
}

impl ManagedWindow {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn spawn(
        id: WindowId,
        space: SpaceId,
        rect: RectDto,
        z_order: u64,
        shell_path: Option<&str>,
        available_shells: &[ShellInfo],
        cwd: Option<&str>,
        wake_tx: &Sender<()>,
    ) -> Result<Self> {
        let (rows, cols) = rect.inner_size();
        let pty_system = native_pty_system();
        let pair = pty_system.openpty(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        })?;

        // Acquire master reader/writer before spawning so a failure here cannot leak a child.
        let reader = pair.master.try_clone_reader()?;
        let writer = pair.master.take_writer()?;

        let (shell_cmd, title) = build_shell_command(shell_path, available_shells, cwd);
        let child = pair.slave.spawn_command(shell_cmd)?;
        drop(pair.slave);

        let input_tx = spawn_pty_writer(writer);
        let (output_tx, output_rx) = mpsc::sync_channel::<PtyChunk>(PTY_OUTPUT_WINDOW_QUEUE);
        spawn_pty_reader(reader, output_tx, wake_tx.clone());

        let callbacks = VtCallbacks {
            title: None,
            pending_responses: Vec::new(),
            pending_clipboard: Vec::new(),
            bell_rung: false,
            sync_update_since: None,
        };
        let nz_rows = NonZeroU16::new(rows.max(1)).unwrap_or(NonZeroU16::MIN);
        let nz_cols = NonZeroU16::new(cols.max(1)).unwrap_or(NonZeroU16::MIN);
        let parser =
            vt100::Parser::new_with_callbacks(nz_rows, nz_cols, SCROLLBACK_CAPACITY, callbacks);

        Ok(Self {
            id,
            space,
            title,
            rect,
            restore_rect: None,
            snap: None,
            minimized: false,
            maximized: false,
            z_order,
            exited: false,
            exit_code: None,
            exited_at: None,
            pty_closed_at: None,
            has_alert: false,
            busy: false,
            parser,
            master: pair.master,
            input_tx,
            output_rx,
            child,
            last_screen_hash: None,
            last_modes: None,
        })
    }

    pub(crate) fn id(&self) -> WindowId {
        self.id
    }

    pub(crate) fn space(&self) -> SpaceId {
        self.space
    }

    pub(crate) fn z_order(&self) -> u64 {
        self.z_order
    }

    pub(crate) fn is_visible_in(&self, space: SpaceId) -> bool {
        self.space == space && !self.minimized
    }

    pub(crate) fn is_exited(&self) -> bool {
        self.exited
    }

    pub(crate) fn is_running(&self) -> bool {
        !self.exited
    }

    pub(crate) fn has_pending_auto_close(&self) -> bool {
        (self.exited && self.exit_code == Some(0)) || (!self.exited && self.pty_closed_at.is_some())
    }

    pub(crate) fn ready_for_auto_close(&self, delay: Duration) -> bool {
        if self.exited {
            self.exit_code == Some(0) && self.exited_at.is_some_and(|at| at.elapsed() >= delay)
        } else {
            // Give a process that closed its PTY slightly longer to exit so non-zero failures
            // are observed before closing the window.
            self.pty_closed_at
                .is_some_and(|at| at.elapsed() >= delay.saturating_mul(2))
        }
    }

    pub(crate) fn raise_and_show(&mut self, z_order: u64) -> SpaceId {
        self.minimized = false;
        self.has_alert = false;
        self.z_order = z_order;
        self.space
    }

    pub(crate) fn set_minimized_state(&mut self, minimized: bool, z_order: Option<u64>) -> SpaceId {
        self.minimized = minimized;
        if !minimized {
            self.has_alert = false;
            if let Some(z) = z_order {
                self.z_order = z;
            }
        }
        self.space
    }

    pub(crate) fn move_to_space(&mut self, space: SpaceId) -> Option<SpaceId> {
        if self.space == space {
            return None;
        }
        let prev = self.space;
        self.space = space;
        self.minimized = false;
        Some(prev)
    }

    pub(crate) fn move_resize(&mut self, rect: RectDto, desktop_cols: u16, desktop_rows: u16) {
        self.maximized = false;
        self.snap = None;
        self.restore_rect = None;
        self.resize_pty(rect, desktop_cols, desktop_rows);
    }

    pub(crate) fn apply_snap(
        &mut self,
        slot: SnapSlot,
        z_order: u64,
        desktop_cols: u16,
        desktop_rows: u16,
    ) -> SpaceId {
        // Keep the original floating rect if moving directly between snap/maximize states.
        if !self.maximized && self.snap.is_none() {
            self.restore_rect = Some(self.rect);
        }
        self.minimized = false;
        self.maximized = false;
        self.snap = Some(slot);
        self.has_alert = false;
        self.z_order = z_order;
        let target = slot.rect(desktop_cols, desktop_rows);
        self.resize_pty(target, desktop_cols, desktop_rows);
        self.space
    }

    pub(crate) fn toggle_maximize_state(
        &mut self,
        max_rect: RectDto,
        z_order: u64,
        desktop_cols: u16,
        desktop_rows: u16,
    ) -> SpaceId {
        let (default_w, default_h) = RectDto::default_restore_size(desktop_cols, desktop_rows);
        self.minimized = false;
        self.has_alert = false;
        if self.maximized {
            self.maximized = false;
            self.snap = None;
            let target = self.restore_rect.take().unwrap_or(RectDto {
                x: 4,
                y: 2,
                width: default_w,
                height: default_h,
            });
            self.resize_pty(target, desktop_cols, desktop_rows);
        } else {
            if self.snap.is_none() {
                self.restore_rect = Some(self.rect);
            }
            self.snap = None;
            self.maximized = true;
            self.resize_pty(max_rect, desktop_cols, desktop_rows);
        }
        self.z_order = z_order;
        self.space
    }

    pub(crate) fn fit_to_desktop(
        &mut self,
        max_rect: RectDto,
        desktop_cols: u16,
        desktop_rows: u16,
    ) {
        let target = if self.maximized {
            max_rect
        } else if let Some(slot) = self.snap {
            slot.rect(desktop_cols, desktop_rows)
        } else {
            self.rect
        };
        self.resize_pty(target, desktop_cols, desktop_rows);
    }

    pub(crate) fn send_user_input(&mut self, data: &[u8]) -> bool {
        if self.exited {
            return false;
        }
        let mut dirtied = false;
        if self.parser.screen().scrollback() > 0 {
            self.parser.screen_mut().set_scrollback(0);
            dirtied = true;
        }
        if !self.enqueue_input(data) {
            dirtied = true;
        }
        dirtied
    }

    pub(crate) fn scroll_by(&mut self, delta: i32) {
        let cur = self.parser.screen().scrollback();
        let next = if delta >= 0 {
            cur.saturating_add(delta as usize)
        } else {
            cur.saturating_sub(delta.unsigned_abs() as usize)
        };
        self.parser.screen_mut().set_scrollback(next);
    }

    pub(crate) fn reset_scroll(&mut self) -> bool {
        if self.parser.screen().scrollback() == 0 {
            return false;
        }
        self.parser.screen_mut().set_scrollback(0);
        true
    }

    fn mark_pty_closed(&mut self) -> bool {
        let newly_exited = self.check_child_exit();
        if self.pty_closed_at.is_none() {
            self.pty_closed_at = Some(Instant::now());
        }
        newly_exited
    }

    pub(crate) fn poll_status(
        &mut self,
        is_active_focused: bool,
        #[cfg(not(windows))] probe_busy: bool,
        #[cfg(windows)] windows_parents: Option<&std::collections::HashSet<u32>>,
    ) -> bool {
        let mut changed = self.check_child_exit();
        #[cfg(windows)]
        let busy_changed = match windows_parents {
            Some(parents) => {
                let busy = !self.exited && self.probe_foreground_job_with_parents(parents);
                self.apply_busy_state(busy, is_active_focused)
            }
            None => false,
        };
        #[cfg(not(windows))]
        let busy_changed = if probe_busy {
            let busy = !self.exited && self.probe_foreground_job();
            self.apply_busy_state(busy, is_active_focused)
        } else {
            false
        };
        if busy_changed {
            changed = true;
        }
        changed
    }

    /// Drains up to `max_bytes` from this window's private PTY output queue so one noisy pane
    /// can never starve or block other windows.
    pub(crate) fn drain_output(
        &mut self,
        max_bytes: usize,
        is_active_focused: bool,
    ) -> OutputDrain {
        let mut bytes = 0usize;
        let mut hit_budget = false;
        let mut metadata_changed = false;
        let mut clipboard = Vec::new();
        let mut closed = false;

        while let Ok(chunk) = self.output_rx.try_recv() {
            match chunk {
                PtyChunk::Output(data) => {
                    bytes = bytes.saturating_add(data.len());
                    let (meta, mut clip) = self.process_output(&data, is_active_focused);
                    metadata_changed |= meta;
                    clipboard.append(&mut clip);
                    if bytes >= max_bytes {
                        hit_budget = true;
                        break;
                    }
                }
                PtyChunk::Closed => {
                    closed = true;
                }
            }
        }
        if closed && self.mark_pty_closed() {
            metadata_changed = true;
        }
        OutputDrain {
            bytes,
            hit_budget,
            metadata_changed,
            clipboard,
        }
    }

    /// Processes incoming PTY bytes, sends back any terminal query responses (DSR/DA), raises an
    /// alert if the bell rang while unfocused, and returns `(metadata_changed, osc52_payloads)`.
    fn process_output(
        &mut self,
        bytes: &[u8],
        is_active_focused: bool,
    ) -> (bool, Vec<(String, String)>) {
        self.parser.process(bytes);
        let cb = self.parser.callbacks_mut();
        let mut metadata_changed = false;
        if let Some(new_title) = cb.title.take()
            && self.title != new_title
        {
            self.title = new_title;
            metadata_changed = true;
        }
        let bell_rung = std::mem::take(&mut cb.bell_rung);
        let clipboard = std::mem::take(&mut cb.pending_clipboard);
        let responses: Vec<Vec<u8>> = std::mem::take(&mut cb.pending_responses);
        if bell_rung && !is_active_focused && !self.has_alert {
            self.has_alert = true;
            metadata_changed = true;
        }
        for resp in responses {
            let _ = self.enqueue_input(&resp);
        }
        (metadata_changed, clipboard)
    }

    pub(crate) fn sync_update_active(&self) -> bool {
        !self.exited
            && self
                .parser
                .callbacks()
                .sync_update_since
                .is_some_and(|since| since.elapsed() < SYNC_UPDATE_STALE_AFTER)
    }

    /// Applies the newly probed foreground-job state, raising an alert when an unfocused window
    /// transitions from busy to idle. Returns `true` if `busy` or `has_alert` changed.
    fn apply_busy_state(&mut self, new_busy: bool, is_active_focused: bool) -> bool {
        let busy = !self.exited && new_busy;
        let finished_job = self.busy && !busy;
        let state_changed = self.busy != busy;
        self.busy = busy;
        if finished_job && !is_active_focused && !self.has_alert {
            self.has_alert = true;
            return true;
        }
        state_changed
    }

    /// Marks the child exited if `try_wait()` reports a status. Returns `true` if newly exited.
    fn check_child_exit(&mut self) -> bool {
        if self.exited {
            return false;
        }
        if let Ok(Some(status)) = self.child.try_wait() {
            self.exited = true;
            self.busy = false;
            self.exit_code = Some(status.exit_code() as i32);
            self.exited_at = Some(Instant::now());
            self.parser.callbacks_mut().sync_update_since = None;
            return true;
        }
        false
    }

    /// True while a foreground job (editor, pager, long command) owns the terminal.
    #[cfg(unix)]
    fn probe_foreground_job(&mut self) -> bool {
        match (self.master.process_group_leader(), self.child.process_id()) {
            (Some(pgid), Some(shell_pid)) => pgid as u32 != shell_pid,
            _ => false,
        }
    }

    #[cfg(windows)]
    fn probe_foreground_job_with_parents(
        &self,
        parent_pids: &std::collections::HashSet<u32>,
    ) -> bool {
        self.child
            .process_id()
            .is_some_and(|pid| parent_pids.contains(&pid))
    }

    #[cfg(not(any(unix, windows)))]
    fn probe_foreground_job(&mut self) -> bool {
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

    fn extract_modes(screen: &vt100::Screen) -> TerminalModes {
        let (cursor_row, cursor_col) = screen.cursor_position();
        TerminalModes {
            cursor_row,
            cursor_col,
            cursor_style: match screen.cursor_style() {
                vt100::CursorStyle::Default => CursorStyle::Default,
                vt100::CursorStyle::BlinkBlock => CursorStyle::BlinkBlock,
                vt100::CursorStyle::SteadyBlock => CursorStyle::SteadyBlock,
                vt100::CursorStyle::BlinkUnderline => CursorStyle::BlinkUnderline,
                vt100::CursorStyle::SteadyUnderline => CursorStyle::SteadyUnderline,
                vt100::CursorStyle::BlinkVerticalBar => CursorStyle::BlinkBar,
                vt100::CursorStyle::SteadyVerticalBar => CursorStyle::SteadyBar,
            },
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
        }
    }

    fn build_snapshot(
        &self,
        rows: u16,
        cols: u16,
        cells: Vec<CellSnapshot>,
        modes: TerminalModes,
    ) -> WindowSnapshot {
        WindowSnapshot {
            id: self.id,
            space: self.space,
            title: self.title.clone(),
            rect: self.rect,
            restore_rect: self.restore_rect,
            snap: self.snap,
            minimized: self.minimized,
            maximized: self.maximized,
            z_order: self.z_order,
            exited: self.exited,
            exit_code: self.exit_code,
            busy: self.busy,
            has_alert: self.has_alert,
            rows,
            cols,
            cells,
            modes,
        }
    }

    /// Builds a read-only snapshot without mutating delta-elision hashes or alert flags.
    /// Used for one-off `RequestSnapshot` probes so they never drop updates for attached clients.
    pub(crate) fn readonly_snapshot(&self, include_cells: bool) -> WindowSnapshot {
        let screen = self.parser.screen();
        let (rows_nz, cols_nz) = screen.size();
        let rows = rows_nz.get();
        let cols = cols_nz.get();
        let modes = Self::extract_modes(screen);
        let cells = if include_cells {
            extract_screen_cells(rows, cols, screen)
        } else {
            Vec::new()
        };
        self.build_snapshot(rows, cols, cells, modes)
    }

    /// Builds a snapshot and returns `(snapshot, visual_changed)`. `force_cells` includes the
    /// terminal grid even when the screen is unchanged since the previous broadcast.
    pub(crate) fn snapshot(
        &mut self,
        force_cells: bool,
        include_cells: bool,
        is_active_focused: bool,
    ) -> (WindowSnapshot, bool) {
        if is_active_focused && !self.minimized && self.has_alert {
            self.has_alert = false;
        }
        let screen = self.parser.screen();
        let (rows_nz, cols_nz) = screen.size();
        let rows = rows_nz.get();
        let cols = cols_nz.get();
        let modes = Self::extract_modes(screen);

        let modes_changed = include_cells && self.last_modes.as_ref() != Some(&modes);
        self.last_modes = Some(modes.clone());

        let (cells, screen_changed) = if include_cells {
            let hash = hash_screen(rows, cols, screen);
            let changed = self.last_screen_hash != Some(hash);
            self.last_screen_hash = Some(hash);
            if force_cells || changed {
                (extract_screen_cells(rows, cols, screen), changed)
            } else {
                (Vec::new(), false)
            }
        } else {
            // Reset so the next activation always produces a complete grid.
            self.last_screen_hash = None;
            (Vec::new(), false)
        };

        (
            self.build_snapshot(rows, cols, cells, modes),
            screen_changed || modes_changed,
        )
    }

    pub(crate) fn resize_pty(&mut self, rect: RectDto, desktop_cols: u16, desktop_rows: u16) {
        let clamped = rect.clamp_to_desktop(desktop_cols, desktop_rows);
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

    /// Terminates the child process group synchronously (used during daemon shutdown so children
    /// are reaped before the daemon exits).
    pub(crate) fn terminate_sync(mut self) {
        drop(self.input_tx);
        drop(self.output_rx);
        drop(self.master);
        terminate_child(&mut self.child);
    }

    /// Closes PTY handles immediately and escalates signals on a background thread so closing
    /// busy windows or populated spaces never stalls the daemon event loop.
    pub(crate) fn terminate_async(self) -> Option<thread::JoinHandle<()>> {
        drop(self.input_tx);
        drop(self.output_rx);
        drop(self.master);
        let mut child = self.child;
        if let Ok(Some(_)) = child.try_wait() {
            return None;
        }
        Some(thread::spawn(move || {
            terminate_child(&mut child);
        }))
    }

    /// Closes PTY handles and reaps a child that already exited cleanly.
    pub(crate) fn reap_exited(self) -> Option<thread::JoinHandle<()>> {
        drop(self.input_tx);
        drop(self.output_rx);
        drop(self.master);
        reap_exited_child(self.child)
    }
}

fn spawn_pty_writer(mut writer: Box<dyn Write + Send>) -> SyncSender<Vec<u8>> {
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
    input_tx
}

fn spawn_pty_reader(
    mut reader: Box<dyn Read + Send>,
    out_tx: SyncSender<PtyChunk>,
    wake_tx: Sender<()>,
) {
    thread::spawn(move || {
        let mut buf = [0u8; 8192];
        loop {
            match reader.read(&mut buf) {
                Ok(0) => {
                    let _ = out_tx.send(PtyChunk::Closed);
                    let _ = wake_tx.send(());
                    break;
                }
                Ok(n) => {
                    // Per-window bounded `sync_channel` applies backpressure only to this
                    // window's PTY slave when it floods stdout (`yes`).
                    if out_tx.send(PtyChunk::Output(buf[..n].to_vec())).is_err() {
                        break;
                    }
                    let _ = wake_tx.send(());
                }
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => {
                    let _ = out_tx.send(PtyChunk::Closed);
                    let _ = wake_tx.send(());
                    break;
                }
            }
        }
    });
}

#[inline]
fn hash_mix(value: u64, hash: &mut u64) {
    *hash ^= value ^ (value >> 32);
    *hash = hash.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    *hash ^= *hash >> 30;
}

#[inline]
fn color_hash_key(color: CellColor) -> u64 {
    match color {
        CellColor::Default => 0u64,
        CellColor::Indexed(i) => (1 << 40) | u64::from(i),
        CellColor::Rgb(r, g, b) => {
            (2 << 40) | (u64::from(r) << 16) | (u64::from(g) << 8) | u64::from(b)
        }
    }
}

#[inline]
#[allow(clippy::too_many_arguments)]
fn hash_cell_fields(
    hash: &mut u64,
    text: &str,
    fg: CellColor,
    bg: CellColor,
    bold: bool,
    dim: bool,
    italic: bool,
    underline: bool,
    inverse: bool,
    wide_continuation: bool,
) {
    hash_mix(text.len() as u64, hash);
    for &byte in text.as_bytes() {
        hash_mix(u64::from(byte), hash);
    }
    hash_mix(color_hash_key(fg), hash);
    hash_mix(color_hash_key(bg), hash);
    let attrs = u64::from(bold)
        | u64::from(dim) << 1
        | u64::from(italic) << 2
        | u64::from(underline) << 3
        | u64::from(inverse) << 4
        | u64::from(wide_continuation) << 5;
    hash_mix(attrs, hash);
}

fn hash_screen(rows: u16, cols: u16, screen: &vt100::Screen) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    hash_mix(u64::from(rows), &mut hash);
    hash_mix(u64::from(cols), &mut hash);
    for r in 0..rows {
        for c in 0..cols {
            if let Some(cell) = screen.cell(r, c) {
                hash_cell_fields(
                    &mut hash,
                    cell.contents(),
                    map_vt_color(cell.fgcolor()),
                    map_vt_color(cell.bgcolor()),
                    cell.bold(),
                    cell.dim(),
                    cell.italic(),
                    cell.underline(),
                    cell.inverse(),
                    cell.is_wide_continuation(),
                );
            } else {
                hash_cell_fields(
                    &mut hash,
                    "",
                    CellColor::Default,
                    CellColor::Default,
                    false,
                    false,
                    false,
                    false,
                    false,
                    false,
                );
            }
        }
    }
    hash
}

fn extract_screen_cells(rows: u16, cols: u16, screen: &vt100::Screen) -> Vec<CellSnapshot> {
    let mut cells = Vec::with_capacity(rows as usize * cols as usize);
    for r in 0..rows {
        for c in 0..cols {
            let cell = match screen.cell(r, c) {
                Some(cell) => CellSnapshot {
                    text: cell.contents().to_string(),
                    fg: map_vt_color(cell.fgcolor()),
                    bg: map_vt_color(cell.bgcolor()),
                    bold: cell.bold(),
                    dim: cell.dim(),
                    italic: cell.italic(),
                    underline: cell.underline(),
                    inverse: cell.inverse(),
                    wide_continuation: cell.is_wide_continuation(),
                },
                None => CellSnapshot::default(),
            };
            cells.push(cell);
        }
    }
    cells
}

#[cfg(test)]
pub(crate) fn hash_cells(rows: u16, cols: u16, cells: &[CellSnapshot]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    hash_mix(u64::from(rows), &mut hash);
    hash_mix(u64::from(cols), &mut hash);
    for cell in cells {
        hash_cell_fields(
            &mut hash,
            &cell.text,
            cell.fg,
            cell.bg,
            cell.bold,
            cell.dim,
            cell.italic,
            cell.underline,
            cell.inverse,
            cell.wide_continuation,
        );
    }
    hash
}

fn terminate_child(child: &mut Box<dyn Child + Send + Sync>) {
    if let Ok(Some(_)) = child.try_wait() {
        return;
    }
    #[cfg(unix)]
    let signaled_group = if let Some(pid) = child.process_id()
        && pid > 1
        && let Ok(pid_t) = libc::pid_t::try_from(pid)
    {
        let pgid = -pid_t;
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
        true
    } else {
        false
    };
    #[cfg(not(unix))]
    let signaled_group = false;

    if !signaled_group {
        let _ = child.kill();
    }
    let _ = child.wait();
}

/// Reaps a child whose PTY closed cleanly, avoiding zombie accumulation without blocking forever
/// if a background job still lingers briefly.
fn reap_exited_child(mut child: Box<dyn Child + Send + Sync>) -> Option<thread::JoinHandle<()>> {
    if let Ok(Some(_)) = child.try_wait() {
        return None;
    }
    Some(thread::spawn(move || {
        for _ in 0..25 {
            match child.try_wait() {
                Ok(Some(_)) | Err(_) => return,
                Ok(None) => thread::sleep(Duration::from_millis(10)),
            }
        }
        terminate_child(&mut child);
    }))
}

fn map_vt_color(color: vt100::Color) -> CellColor {
    match color {
        vt100::Color::Default => CellColor::Default,
        vt100::Color::Idx(i) => CellColor::Indexed(i),
        vt100::Color::Rgb(r, g, b) => CellColor::Rgb(r, g, b),
    }
}
