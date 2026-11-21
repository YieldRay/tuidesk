//! The client's main event loop, terminal setup/teardown, and IPC send path.

use crate::client::app::ClientApp;
use crate::client::clipboard::write_osc52;
use crate::client::dock::layout_dock_items;
use crate::client::keyboard::{handle_key_event, handle_paste};
use crate::client::model::{ConfirmTarget, KeyRoute, PrefixKey};
use crate::client::mouse::handle_mouse_event;
use crate::client::render::{place_cursor, render_desktop};
use crate::endpoint::{SessionEndpoint, connect_or_spawn_daemon};
use crate::protocol::{
    ClientMessage, CursorStyle, ServerMessage, SessionSnapshot, SpaceId, SpaceSnapshot, WindowId,
    WindowSnapshot, read_frame, write_frame,
};
use anyhow::{Context, Result};
use crossterm::cursor::SetCursorStyle;
use crossterm::event::{
    self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
    Event, KeyEventKind,
};
use crossterm::terminal::{
    BeginSynchronizedUpdate, EndSynchronizedUpdate, EnterAlternateScreen, LeaveAlternateScreen,
    disable_raw_mode, enable_raw_mode,
};
use crossterm::{cursor, execute};
use interprocess::local_socket::Stream;
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Rect, Size};
use std::io::{self, Stdout, Write};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// Accumulates an entire frame (`BeginSynchronizedUpdate` .. diff .. cursor style ..
/// `EndSynchronizedUpdate`) in memory so `ratatui::Terminal::draw`'s internal `flush()` never
/// splits a synchronized update, and flushes the whole frame to stdout in one write.
#[derive(Clone)]
struct FrameStdout {
    buf: Arc<Mutex<Vec<u8>>>,
}

impl FrameStdout {
    fn new() -> Self {
        Self {
            buf: Arc::new(Mutex::new(Vec::with_capacity(64 * 1024))),
        }
    }

    fn flush_frame(&self) -> io::Result<()> {
        let mut buf = self
            .buf
            .lock()
            .map_err(|_| io::Error::other("frame buffer lock poisoned"))?;
        if buf.is_empty() {
            return Ok(());
        }
        let mut stdout = io::stdout().lock();
        stdout.write_all(&buf)?;
        stdout.flush()?;
        buf.clear();
        Ok(())
    }
}

impl Write for FrameStdout {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let mut buf = self
            .buf
            .lock()
            .map_err(|_| io::Error::other("frame buffer lock poisoned"))?;
        buf.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        // Deferred until `flush_frame()` after `EndSynchronizedUpdate`.
        Ok(())
    }
}

/// Outbound command transport from the client UI to the daemon.
pub(crate) trait MessageSink {
    fn send(&self, msg: &ClientMessage) -> Result<()>;
}

/// Thread-safe socket sender wrapping a local IPC stream.
pub(crate) struct DaemonSender {
    stream: Arc<Stream>,
    write_lock: Mutex<()>,
}

impl DaemonSender {
    fn new(stream: Arc<Stream>) -> Self {
        Self {
            stream,
            write_lock: Mutex::new(()),
        }
    }
}

impl MessageSink for DaemonSender {
    fn send(&self, msg: &ClientMessage) -> Result<()> {
        let _guard = self.write_lock.lock();
        let mut w: &Stream = self.stream.as_ref();
        write_frame(&mut w, msg).context("send command to daemon")
    }
}

struct TerminalGuard;

impl TerminalGuard {
    fn enter() -> Result<Self> {
        enable_raw_mode()?;
        let mut stdout = io::stdout();
        execute!(
            stdout,
            EnterAlternateScreen,
            EnableMouseCapture,
            EnableBracketedPaste,
            cursor::Hide
        )?;
        Ok(Self)
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let mut stdout: Stdout = io::stdout();
        let _ = execute!(
            stdout,
            SetCursorStyle::DefaultUserShape,
            cursor::Show,
            DisableBracketedPaste,
            DisableMouseCapture,
            LeaveAlternateScreen
        );
        let _ = disable_raw_mode();
    }
}

pub fn run_client(endpoint: &SessionEndpoint, prefix: Option<PrefixKey>) -> Result<()> {
    let stream = Arc::new(connect_or_spawn_daemon(endpoint)?);
    let sender = DaemonSender::new(Arc::clone(&stream));
    let (cols, rows) = crossterm::terminal::size().unwrap_or((120, 36));
    let client_cwd = std::env::current_dir()
        .ok()
        .map(|p| p.to_string_lossy().into_owned());

    sender.send(&ClientMessage::Attach {
        desktop_cols: cols,
        desktop_rows: rows,
        cwd: client_cwd.clone(),
    })?;

    enum LoopEvent {
        DaemonMessage(ServerMessage),
        DaemonError(String),
        DaemonClosed,
        Terminal(Event),
        TerminalError(String),
    }

    let (loop_tx, loop_rx): (mpsc::Sender<LoopEvent>, Receiver<LoopEvent>) = mpsc::channel();
    let ipc_tx = loop_tx.clone();
    let read_stream = Arc::clone(&stream);
    thread::spawn(move || {
        let mut r: &Stream = &read_stream;
        loop {
            match read_frame::<_, ServerMessage>(&mut r) {
                Ok(Some(msg)) => {
                    if ipc_tx.send(LoopEvent::DaemonMessage(msg)).is_err() {
                        break;
                    }
                }
                Ok(None) => {
                    let _ = ipc_tx.send(LoopEvent::DaemonClosed);
                    break;
                }
                Err(err) => {
                    let _ = ipc_tx.send(LoopEvent::DaemonError(format!(
                        "IPC error from daemon: {err}"
                    )));
                    break;
                }
            }
        }
    });

    let empty_fallback = || SessionSnapshot {
        session_name: endpoint.session_name.clone(),
        desktop_cols: cols,
        desktop_rows: rows,
        active_space: 1,
        spaces: vec![SpaceSnapshot {
            id: 1,
            name: "1".to_string(),
            focused_window: None,
            window_count: 0,
            busy_count: 0,
            alert_count: 0,
        }],
        available_shells: Vec::new(),
        windows: Vec::new(),
    };

    let initial_snapshot = match loop_rx.recv_timeout(Duration::from_secs(3)) {
        Ok(LoopEvent::DaemonMessage(ServerMessage::Snapshot(snap))) => snap,
        Ok(LoopEvent::DaemonMessage(ServerMessage::CopyToClipboard { .. })) => empty_fallback(),
        Ok(LoopEvent::DaemonMessage(ServerMessage::Error(e))) => anyhow::bail!(e),
        Ok(LoopEvent::DaemonMessage(ServerMessage::ShuttingDown)) => return Ok(()),
        Ok(LoopEvent::DaemonError(e)) => anyhow::bail!(
            "{e} (restart session '{}' with `tuidesk kill {}` if a daemon from an older build is running)",
            endpoint.session_name,
            endpoint.session_name
        ),
        Ok(LoopEvent::DaemonClosed) | Err(mpsc::RecvTimeoutError::Disconnected) => {
            anyhow::bail!(
                "daemon for session '{}' disconnected before sending an initial snapshot",
                endpoint.session_name
            );
        }
        Ok(LoopEvent::Terminal(_))
        | Ok(LoopEvent::TerminalError(_))
        | Err(mpsc::RecvTimeoutError::Timeout) => empty_fallback(),
    };

    let _guard = TerminalGuard::enter()?;
    // Spawn the terminal input reader only after entering raw mode so both IPC snapshots and
    // keyboard/mouse events wake the main loop immediately with zero polling jitter.
    let input_tx = loop_tx;
    thread::spawn(move || {
        loop {
            match event::read() {
                Ok(ev) => {
                    if input_tx.send(LoopEvent::Terminal(ev)).is_err() {
                        break;
                    }
                }
                Err(err) => {
                    let _ = input_tx.send(LoopEvent::TerminalError(err.to_string()));
                    break;
                }
            }
        }
    });

    let frame_out = FrameStdout::new();
    let backend = CrosstermBackend::new(frame_out.clone());
    let mut terminal = Terminal::new(backend).context("initialize ratatui terminal")?;

    let mut app = ClientApp::with_options(initial_snapshot, client_cwd, prefix);
    let mut needs_redraw = true;
    let mut active_cursor_style = CursorStyle::Default;
    let mut last_reported_size = (cols, rows);
    let mut last_size_check = Instant::now();
    const SIZE_RECONCILE_INTERVAL: Duration = Duration::from_millis(250);

    loop {
        if last_size_check.elapsed() >= SIZE_RECONCILE_INTERVAL {
            last_size_check = Instant::now();
            // Reconcile terminal size even if a SIGWINCH / Resize event was missed (e.g. a
            // scrollbar toggling in the host terminal or a resize during startup).
            if let Ok(sz) = terminal.size()
                && (sz.width, sz.height) != last_reported_size
            {
                last_reported_size = (sz.width, sz.height);
                sender.send(&ClientMessage::DesktopResize {
                    desktop_cols: sz.width,
                    desktop_rows: sz.height,
                })?;
                needs_redraw = true;
            }
        }

        if !app.pending_clipboard.is_empty() {
            let mut stdout = io::stdout();
            for (target, data) in app.pending_clipboard.drain(..) {
                let _ = write_osc52(&mut stdout, &target, &data);
            }
        }

        if app.should_detach {
            break;
        }

        if let Some((_, expires)) = &app.status_notice
            && Instant::now() >= *expires
        {
            app.status_notice = None;
            needs_redraw = true;
        }

        if needs_redraw {
            draw_frame(
                &mut terminal,
                &frame_out,
                &mut app,
                &mut active_cursor_style,
            )?;
            needs_redraw = false;
        }

        // Block until either a daemon snapshot or terminal input arrives (or the next housekeeping
        // timer fires), then drain every immediately queued event before painting one clean frame.
        let wait_timeout = app
            .status_notice
            .as_ref()
            .map(|(_, exp)| exp.saturating_duration_since(Instant::now()))
            .map_or(SIZE_RECONCILE_INTERVAL, |t| t.min(SIZE_RECONCILE_INTERVAL));
        let first_event = match loop_rx.recv_timeout(wait_timeout) {
            Ok(ev) => Some(ev),
            Err(mpsc::RecvTimeoutError::Timeout) => None,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                app.should_detach = true;
                None
            }
        };

        let mut next_event = first_event;
        const MAX_EVENTS_PER_TICK: usize = 128;
        let mut processed = 0usize;
        while let Some(ev) = next_event {
            match ev {
                LoopEvent::DaemonMessage(ServerMessage::Snapshot(snap)) => {
                    app.apply_snapshot(snap);
                    needs_redraw = true;
                }
                LoopEvent::DaemonMessage(ServerMessage::CopyToClipboard { target, data }) => {
                    app.pending_clipboard.push((target, data));
                }
                LoopEvent::DaemonMessage(ServerMessage::Error(msg)) => {
                    app.status_notice = Some((msg, Instant::now() + Duration::from_secs(4)));
                    needs_redraw = true;
                }
                LoopEvent::DaemonMessage(ServerMessage::ShuttingDown) | LoopEvent::DaemonClosed => {
                    app.should_detach = true;
                    break;
                }
                LoopEvent::DaemonError(err) => {
                    drop(terminal);
                    drop(_guard);
                    anyhow::bail!("{err}");
                }
                LoopEvent::TerminalError(err) => {
                    drop(terminal);
                    drop(_guard);
                    anyhow::bail!("terminal input error: {err}");
                }
                LoopEvent::Terminal(term_ev) => match term_ev {
                    Event::Key(key) if key.kind != KeyEventKind::Release => {
                        let was_window_route = app.key_route() == KeyRoute::Window;
                        let had_selection = app.selection.is_some();
                        let prev_prefix = (app.prefix_enabled, app.prefix_armed);
                        let sz = Size::new(last_reported_size.0, last_reported_size.1);
                        handle_key_event(&mut app, key, &sender, sz)?;
                        // Forwarded PTY keys repaint when the daemon sends back the updated screen;
                        // only redraw immediately if local UI chrome, selection, or prefix state changed.
                        if !was_window_route
                            || app.key_route() != KeyRoute::Window
                            || had_selection
                            || (app.prefix_enabled, app.prefix_armed) != prev_prefix
                        {
                            needs_redraw = true;
                        }
                    }
                    Event::Mouse(mouse) => {
                        let area = Rect::new(0, 0, last_reported_size.0, last_reported_size.1);
                        if handle_mouse_event(&mut app, mouse, area, &sender)? {
                            needs_redraw = true;
                        }
                    }
                    Event::Paste(text) => {
                        let was_window_route = app.key_route() == KeyRoute::Window;
                        let had_selection = app.selection.is_some();
                        let was_armed = app.prefix_armed;
                        handle_paste(&mut app, &text, &sender)?;
                        if !was_window_route || had_selection || was_armed {
                            needs_redraw = true;
                        }
                    }
                    Event::Resize(w, h) => {
                        last_reported_size = (w, h);
                        last_size_check = Instant::now();
                        sender.send(&ClientMessage::DesktopResize {
                            desktop_cols: w,
                            desktop_rows: h,
                        })?;
                        needs_redraw = true;
                    }
                    _ => {}
                },
            }
            if app.should_detach {
                break;
            }
            processed += 1;
            if processed >= MAX_EVENTS_PER_TICK {
                break;
            }
            next_event = loop_rx.try_recv().ok();
        }
    }

    if app.quit_daemon {
        sender.send(&ClientMessage::ShutdownDaemon)?;
    }

    Ok(())
}

fn desired_cursor_style(app: &ClientApp) -> CursorStyle {
    if app.rename.is_some() || app.dialog.is_some() || app.menu.is_some() {
        return CursorStyle::Default;
    }
    app.focused_window()
        .filter(|w| !w.minimized && !w.exited && !w.modes.hide_cursor && w.modes.scrollback == 0)
        .map(|w| w.modes.cursor_style)
        .unwrap_or(CursorStyle::Default)
}

fn map_cursor_style(style: CursorStyle) -> SetCursorStyle {
    match style {
        CursorStyle::Default => SetCursorStyle::DefaultUserShape,
        CursorStyle::BlinkBlock => SetCursorStyle::BlinkingBlock,
        CursorStyle::SteadyBlock => SetCursorStyle::SteadyBlock,
        CursorStyle::BlinkUnderline => SetCursorStyle::BlinkingUnderScore,
        CursorStyle::SteadyUnderline => SetCursorStyle::SteadyUnderScore,
        CursorStyle::BlinkBar => SetCursorStyle::BlinkingBar,
        CursorStyle::SteadyBar => SetCursorStyle::SteadyBar,
    }
}

fn draw_frame(
    terminal: &mut Terminal<CrosstermBackend<FrameStdout>>,
    frame_out: &FrameStdout,
    app: &mut ClientApp,
    active_cursor_style: &mut CursorStyle,
) -> Result<()> {
    // Synchronized update keeps terminals from painting a half-composited frame, and buffering
    // the entire frame inside `FrameStdout` ensures `[BSU ... diff ... cursor ... ESU]` flushes
    // to stdout in a single atomic write regardless of frame size.
    let _ = crossterm::queue!(terminal.backend_mut(), BeginSynchronizedUpdate);
    terminal.draw(|frame| {
        let area = frame.area();
        app.dock_items = layout_dock_items(&app.snapshot, area);
        render_desktop(frame.buffer_mut(), area, app);
        place_cursor(frame, area, app);
    })?;
    let next_style = desired_cursor_style(app);
    if next_style != *active_cursor_style {
        let _ = crossterm::queue!(terminal.backend_mut(), map_cursor_style(next_style));
        *active_cursor_style = next_style;
    }
    let _ = crossterm::queue!(terminal.backend_mut(), EndSynchronizedUpdate);
    frame_out.flush_frame()?;
    Ok(())
}

/// Applies a confirmed dialog. Returns a message for the daemon, or `None` when the
/// action is handled locally (quitting sets the detach flags).
pub(crate) fn apply_confirm_target(
    app: &mut ClientApp,
    target: ConfirmTarget,
) -> Option<ClientMessage> {
    match target {
        ConfirmTarget::Window(id) => Some(ClientMessage::CloseWindow { id }),
        ConfirmTarget::Space(id) => Some(ClientMessage::CloseSpace { id }),
        ConfirmTarget::QuitAll => {
            app.quit_daemon = true;
            app.should_detach = true;
            None
        }
    }
}

pub(crate) fn close_needs_confirmation(win: &WindowSnapshot) -> bool {
    win.busy && !win.exited
}

/// Empty spaces close immediately; a space holding windows always asks first.
pub(crate) fn request_close_space(
    app: &mut ClientApp,
    id: SpaceId,
    area: Rect,
    sink: &impl MessageSink,
) -> Result<()> {
    let Some(space) = app.space_by_id(id) else {
        return Ok(());
    };
    if space.window_count == 0 {
        sink.send(&ClientMessage::CloseSpace { id })?;
    } else {
        app.open_close_space_dialog(id, area);
    }
    Ok(())
}

/// Idle shells close immediately; a foreground job prompts for confirmation first.
pub(crate) fn request_close_window(
    app: &mut ClientApp,
    id: WindowId,
    area: Rect,
    sink: &impl MessageSink,
) -> Result<()> {
    let needs_confirmation = app.window(id).is_some_and(close_needs_confirmation);
    if needs_confirmation {
        app.open_confirm_dialog(id, area);
    } else {
        sink.send(&ClientMessage::CloseWindow { id })?;
    }
    Ok(())
}
