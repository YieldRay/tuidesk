//! The client's main event loop, terminal setup/teardown, and IPC send path.

use crate::client::app::ClientApp;
use crate::client::model::{MessageSink, PrefixKey};
use crate::client::render::{place_cursor, render_desktop};
use crate::endpoint::{SessionEndpoint, connect_or_spawn_daemon};
use crate::protocol::{
    ClientMessage, CursorStyle, ServerMessage, SessionSnapshot, SpaceSnapshot, read_frame,
    write_frame,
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

    fn clear(&self) {
        if let Ok(mut buf) = self.buf.lock() {
            buf.clear();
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
        let res = stdout.write_all(&buf).and_then(|()| stdout.flush());
        buf.clear();
        res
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

/// Thread-safe socket sender wrapping a local IPC stream.
struct DaemonSender {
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
        // Construct the guard right after entering raw mode so a failure in `execute!`
        // still runs `Drop` and restores the terminal cleanly.
        let guard = Self;
        let mut stdout = io::stdout();
        execute!(
            stdout,
            EnterAlternateScreen,
            EnableMouseCapture,
            EnableBracketedPaste,
            cursor::Hide
        )?;
        Ok(guard)
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let mut stdout: Stdout = io::stdout();
        let _ = execute!(
            stdout,
            EndSynchronizedUpdate,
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

    let mut early_clipboard = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(3);
    let initial_snapshot = loop {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            break empty_fallback();
        };
        match loop_rx.recv_timeout(remaining) {
            Ok(LoopEvent::DaemonMessage(ServerMessage::Snapshot(snap))) => break snap,
            Ok(LoopEvent::DaemonMessage(ServerMessage::CopyToClipboard { target, data })) => {
                early_clipboard.push((target, data));
            }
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
            | Err(mpsc::RecvTimeoutError::Timeout) => break empty_fallback(),
        }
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
    for (target, data) in early_clipboard {
        app.queue_clipboard(target, data);
    }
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

        {
            let mut stdout = io::stdout();
            app.flush_clipboard(&mut stdout);
        }

        if app.should_detach() {
            break;
        }

        if app.clear_expired_notice() {
            needs_redraw = true;
        }

        let area = Rect::new(0, 0, last_reported_size.0, last_reported_size.1);
        if app.refresh_hover_tooltip(area, Instant::now()) {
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
            .next_wakeup_timeout()
            .map_or(SIZE_RECONCILE_INTERVAL, |t| t.min(SIZE_RECONCILE_INTERVAL));
        let first_event = match loop_rx.recv_timeout(wait_timeout) {
            Ok(ev) => Some(ev),
            Err(mpsc::RecvTimeoutError::Timeout) => None,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                app.request_detach();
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
                    app.queue_clipboard(target, data);
                }
                LoopEvent::DaemonMessage(ServerMessage::Error(msg)) => {
                    app.set_status_notice(msg, Duration::from_secs(4));
                    needs_redraw = true;
                }
                LoopEvent::DaemonMessage(ServerMessage::ShuttingDown) | LoopEvent::DaemonClosed => {
                    app.request_detach();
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
                        let sz = Size::new(last_reported_size.0, last_reported_size.1);
                        if app.handle_key_event(key, &sender, sz)? {
                            needs_redraw = true;
                        }
                    }
                    Event::Mouse(mouse) => {
                        let area = Rect::new(0, 0, last_reported_size.0, last_reported_size.1);
                        if app.handle_mouse_event(mouse, area, &sender)? {
                            needs_redraw = true;
                        }
                    }
                    Event::Paste(text) => {
                        if app.handle_paste(&text, &sender)? {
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
            if app.should_detach() {
                break;
            }
            processed += 1;
            if processed >= MAX_EVENTS_PER_TICK {
                break;
            }
            next_event = loop_rx.try_recv().ok();
        }
    }

    if app.should_quit_daemon() {
        sender.send(&ClientMessage::ShutdownDaemon)?;
    }

    Ok(())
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
    if let Err(err) = terminal.draw(|frame| {
        let area = frame.area();
        let view = app.prepare_render(area);
        render_desktop(frame.buffer_mut(), area, &view);
        place_cursor(frame, &view);
    }) {
        frame_out.clear();
        return Err(err.into());
    }
    let next_style = app.desired_cursor_style();
    if next_style != *active_cursor_style {
        let _ = crossterm::queue!(terminal.backend_mut(), map_cursor_style(next_style));
        *active_cursor_style = next_style;
    }
    let _ = crossterm::queue!(terminal.backend_mut(), EndSynchronizedUpdate);
    frame_out.flush_frame()?;
    Ok(())
}
