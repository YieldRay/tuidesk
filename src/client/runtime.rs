//! The client's main event loop, terminal setup/teardown, and IPC send path.

use super::*;

pub fn run_client(endpoint: &SessionEndpoint) -> Result<()> {
    let stream = Arc::new(connect_or_spawn_daemon(endpoint)?);
    let write_lock = Arc::new(Mutex::new(()));
    let (cols, rows) = crossterm::terminal::size().unwrap_or((120, 36));

    send_msg(
        &stream,
        &write_lock,
        &ClientMessage::Attach {
            desktop_cols: cols,
            desktop_rows: rows,
        },
    )?;

    let (msg_tx, msg_rx): (mpsc::Sender<ServerMessage>, Receiver<ServerMessage>) = mpsc::channel();
    let read_stream = Arc::clone(&stream);
    thread::spawn(move || {
        let mut r: &Stream = &read_stream;
        while let Ok(Some(msg)) = read_frame::<_, ServerMessage>(&mut r) {
            if msg_tx.send(msg).is_err() {
                break;
            }
        }
    });

    let initial_snapshot = match msg_rx.recv_timeout(Duration::from_secs(3)) {
        Ok(ServerMessage::Snapshot(snap)) => snap,
        Ok(ServerMessage::Error(e)) => anyhow::bail!(e),
        Ok(ServerMessage::ShuttingDown) => return Ok(()),
        Err(_) => SessionSnapshot {
            desktop_cols: cols,
            desktop_rows: rows,
            active_space: 1,
            spaces: vec![crate::protocol::SpaceSnapshot {
                id: 1,
                name: "1".to_string(),
                focused_window: None,
                window_count: 0,
                busy_count: 0,
            }],
            available_shells: Vec::new(),
            windows: Vec::new(),
        },
    };

    let _guard = TerminalGuard::enter()?;
    let backend = CrosstermBackend::new(io::stdout());
    let mut terminal = Terminal::new(backend).context("initialize ratatui terminal")?;

    let mut app = ClientApp::new(initial_snapshot);
    let mut needs_redraw = true;

    loop {
        while let Ok(server_msg) = msg_rx.try_recv() {
            match server_msg {
                ServerMessage::Snapshot(snap) => {
                    app.apply_snapshot(snap);
                    needs_redraw = true;
                }
                ServerMessage::Error(msg) => {
                    app.status_notice = Some((msg, Instant::now() + Duration::from_secs(4)));
                    needs_redraw = true;
                }
                ServerMessage::ShuttingDown => app.should_detach = true,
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

        // Keep the drag preview fresh even when the daemon is idle.
        if app.drag.is_some() {
            needs_redraw = true;
        }

        if needs_redraw {
            draw_frame(&mut terminal, &mut app)?;
            needs_redraw = false;
        }

        if event::poll(Duration::from_millis(10))? {
            match event::read()? {
                Event::Key(key) if key.kind != KeyEventKind::Release => {
                    handle_key_event(&mut app, key, &stream, &write_lock, terminal.size()?)?;
                    needs_redraw = true;
                }
                Event::Mouse(mouse) => {
                    let sz = terminal.size()?;
                    let area = Rect::new(0, 0, sz.width, sz.height);
                    if handle_mouse_event(&mut app, mouse, area, &stream, &write_lock)? {
                        needs_redraw = true;
                    }
                }
                Event::Paste(text) => {
                    handle_paste(&mut app, &text, &stream, &write_lock)?;
                }
                Event::Resize(w, h) => {
                    send_msg(
                        &stream,
                        &write_lock,
                        &ClientMessage::DesktopResize {
                            desktop_cols: w,
                            desktop_rows: h,
                        },
                    )?;
                    needs_redraw = true;
                }
                _ => {}
            }
        }
    }

    if app.quit_daemon {
        send_msg(&stream, &write_lock, &ClientMessage::ShutdownDaemon)?;
    }

    Ok(())
}

pub(crate) fn draw_frame(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    app: &mut ClientApp,
) -> Result<()> {
    let mut stdout = io::stdout();
    // Synchronized update keeps terminals from painting a half-composited frame, which is
    // what caused the visible flicker while dragging windows.
    let _ = execute!(stdout, BeginSynchronizedUpdate);
    terminal.draw(|frame| {
        let area = frame.area();
        app.dock_items = layout_dock_items(&app.snapshot, area);
        render_desktop(frame.buffer_mut(), area, app);
        place_cursor(frame, area, app);
    })?;
    let _ = execute!(stdout, EndSynchronizedUpdate);
    Ok(())
}

pub(crate) fn send_msg(
    stream: &Arc<Stream>,
    write_lock: &Arc<Mutex<()>>,
    msg: &ClientMessage,
) -> Result<()> {
    let _guard = write_lock.lock();
    let mut w: &Stream = stream.as_ref();
    write_frame(&mut w, msg).context("send command to daemon")
}

/// Routes a paste through the active modal state so text never leaks into the shell underneath a
/// dialog/menu. Only the focused-window route forwards to the PTY; rename prompts accept
/// single-line text, and every other modal state swallows the paste.
pub(crate) fn handle_paste(
    app: &mut ClientApp,
    text: &str,
    stream: &Arc<Stream>,
    write_lock: &Arc<Mutex<()>>,
) -> Result<()> {
    match app.key_route() {
        KeyRoute::Window => {
            if let Some(win) = app.focused_window() {
                let data = if win.modes.bracketed_paste {
                    let mut buf = Vec::with_capacity(text.len() + 12);
                    buf.extend_from_slice(b"\x1b[200~");
                    buf.extend_from_slice(text.as_bytes());
                    buf.extend_from_slice(b"\x1b[201~");
                    buf
                } else {
                    text.as_bytes().to_vec()
                };
                send_msg(
                    stream,
                    write_lock,
                    &ClientMessage::PtyInput { id: win.id, data },
                )?;
            }
        }
        KeyRoute::Rename => {
            if let Some(prompt) = &mut app.rename {
                for c in text.chars().filter(|c| !matches!(c, '\n' | '\r' | '\t')) {
                    prompt.insert(c);
                }
            }
        }
        KeyRoute::Dialog | KeyRoute::Menu | KeyRoute::Desktop => {}
    }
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
    stream: &Arc<Stream>,
    write_lock: &Arc<Mutex<()>>,
) -> Result<()> {
    let Some(space) = app.snapshot.spaces.iter().find(|space| space.id == id) else {
        return Ok(());
    };
    if space.window_count == 0 {
        send_msg(stream, write_lock, &ClientMessage::CloseSpace { id })?;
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
    stream: &Arc<Stream>,
    write_lock: &Arc<Mutex<()>>,
) -> Result<()> {
    let needs_confirmation = app.window(id).is_some_and(close_needs_confirmation);
    if needs_confirmation {
        app.open_confirm_dialog(id, area);
    } else {
        send_msg(stream, write_lock, &ClientMessage::CloseWindow { id })?;
    }
    Ok(())
}
