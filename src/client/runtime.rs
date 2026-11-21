//! The client's main event loop, terminal setup/teardown, and IPC send path.

use crate::client::app::ClientApp;
use crate::client::clipboard::write_osc52;
use crate::client::dock::layout_dock_items;
use crate::client::keyboard::{handle_key_event, handle_paste};
use crate::client::model::ConfirmTarget;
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
use ratatui::layout::Rect;
use std::io::{self, Stdout};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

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

pub fn run_client(endpoint: &SessionEndpoint) -> Result<()> {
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

    enum DaemonFrame {
        Message(ServerMessage),
        Error(String),
    }

    let (msg_tx, msg_rx): (mpsc::Sender<DaemonFrame>, Receiver<DaemonFrame>) = mpsc::channel();
    let read_stream = Arc::clone(&stream);
    thread::spawn(move || {
        let mut r: &Stream = &read_stream;
        loop {
            match read_frame::<_, ServerMessage>(&mut r) {
                Ok(Some(msg)) => {
                    if msg_tx.send(DaemonFrame::Message(msg)).is_err() {
                        break;
                    }
                }
                Ok(None) => break,
                Err(err) => {
                    let _ =
                        msg_tx.send(DaemonFrame::Error(format!("IPC error from daemon: {err}")));
                    break;
                }
            }
        }
    });

    let initial_snapshot = match msg_rx.recv_timeout(Duration::from_secs(3)) {
        Ok(DaemonFrame::Message(ServerMessage::Snapshot(snap))) => snap,
        Ok(DaemonFrame::Message(ServerMessage::CopyToClipboard { .. })) => SessionSnapshot {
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
        },
        Ok(DaemonFrame::Message(ServerMessage::Error(e))) => anyhow::bail!(e),
        Ok(DaemonFrame::Message(ServerMessage::ShuttingDown)) => return Ok(()),
        Ok(DaemonFrame::Error(e)) => anyhow::bail!(
            "{e} (restart session '{}' with `tuidesk kill {}` if a daemon from an older build is running)",
            endpoint.session_name,
            endpoint.session_name
        ),
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            anyhow::bail!(
                "daemon for session '{}' disconnected before sending an initial snapshot",
                endpoint.session_name
            );
        }
        Err(mpsc::RecvTimeoutError::Timeout) => SessionSnapshot {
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
        },
    };

    let _guard = TerminalGuard::enter()?;
    let backend = CrosstermBackend::new(io::stdout());
    let mut terminal = Terminal::new(backend).context("initialize ratatui terminal")?;

    let mut app = ClientApp::with_cwd(initial_snapshot, client_cwd);
    let mut needs_redraw = true;
    let mut active_cursor_style = CursorStyle::Default;

    loop {
        loop {
            match msg_rx.try_recv() {
                Ok(DaemonFrame::Message(ServerMessage::Snapshot(snap))) => {
                    app.apply_snapshot(snap);
                    needs_redraw = true;
                }
                Ok(DaemonFrame::Message(ServerMessage::CopyToClipboard { target, data })) => {
                    app.pending_clipboard.push((target, data));
                }
                Ok(DaemonFrame::Message(ServerMessage::Error(msg))) => {
                    app.status_notice = Some((msg, Instant::now() + Duration::from_secs(4)));
                    needs_redraw = true;
                }
                Ok(DaemonFrame::Message(ServerMessage::ShuttingDown)) => {
                    app.should_detach = true;
                    break;
                }
                Ok(DaemonFrame::Error(err)) => {
                    drop(terminal);
                    drop(_guard);
                    anyhow::bail!("{err}");
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    app.should_detach = true;
                    break;
                }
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
            draw_frame(&mut terminal, &mut app, &mut active_cursor_style)?;
            needs_redraw = false;
        }

        if event::poll(Duration::from_millis(10))? {
            match event::read()? {
                Event::Key(key) if key.kind != KeyEventKind::Release => {
                    handle_key_event(&mut app, key, &sender, terminal.size()?)?;
                    needs_redraw = true;
                }
                Event::Mouse(mouse) => {
                    let sz = terminal.size()?;
                    let area = Rect::new(0, 0, sz.width, sz.height);
                    if handle_mouse_event(&mut app, mouse, area, &sender)? {
                        needs_redraw = true;
                    }
                }
                Event::Paste(text) => {
                    handle_paste(&mut app, &text, &sender)?;
                    needs_redraw = true;
                }
                Event::Resize(w, h) => {
                    sender.send(&ClientMessage::DesktopResize {
                        desktop_cols: w,
                        desktop_rows: h,
                    })?;
                    needs_redraw = true;
                }
                _ => {}
            }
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
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    app: &mut ClientApp,
    active_cursor_style: &mut CursorStyle,
) -> Result<()> {
    let mut stdout = io::stdout();
    // Synchronized update keeps terminals from painting a half-composited frame, which prevents
    // visible flicker while dragging windows.
    let _ = execute!(stdout, BeginSynchronizedUpdate);
    terminal.draw(|frame| {
        let area = frame.area();
        app.dock_items = layout_dock_items(&app.snapshot, area);
        render_desktop(frame.buffer_mut(), area, app);
        place_cursor(frame, area, app);
    })?;
    let next_style = desired_cursor_style(app);
    if next_style != *active_cursor_style {
        let _ = execute!(stdout, map_cursor_style(next_style));
        *active_cursor_style = next_style;
    }
    let _ = execute!(stdout, EndSynchronizedUpdate);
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
