use super::*;

/// Channels wiring the daemon's control plane (IPC), PTY output, and loop wakeups together.
pub struct DaemonChannels {
    pub wake_rx: Receiver<()>,
    pub event_rx: Receiver<DaemonEvent>,
    pub pty_rx: Receiver<PtyOutputEvent>,
    pub event_tx: Sender<DaemonEvent>,
    pub pty_tx: SyncSender<PtyOutputEvent>,
    pub wake_tx: Sender<()>,
}

pub struct SessionDaemon {
    state: ServerState,
    running: Arc<AtomicBool>,
}

impl SessionDaemon {
    pub fn new() -> Self {
        Self {
            state: ServerState::new(120, 36),
            running: Arc::new(AtomicBool::new(true)),
        }
    }

    pub fn run(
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
        let accept_tx = event_tx.clone();
        let accept_running = Arc::clone(&self.running);
        thread::spawn(move || {
            let mut next_client_id = 1u64;
            for conn in listener.incoming() {
                if !accept_running.load(Ordering::Relaxed) {
                    break;
                }
                let stream = match conn {
                    Ok(s) => s,
                    Err(_) => continue,
                };
                if verify_peer_credentials(&stream).is_err() {
                    continue;
                }
                let client_id = next_client_id;
                next_client_id += 1;
                handle_client_stream(client_id, stream, accept_tx.clone());
            }
        });

        let mut last_broadcast = Instant::now();
        let mut last_wake = Instant::now() - Duration::from_secs(1);

        while self.running.load(Ordering::Relaxed) {
            if Instant::now().duration_since(last_wake) >= Duration::from_millis(16) {
                let _ = wake_tx.send(());
                last_wake = Instant::now();
            }

            match wake_rx.recv_timeout(Duration::from_millis(20)) {
                Ok(()) | Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }

            // Control-plane IPC events always take priority so high-speed PTY output can never
            // starve window creation, close confirmations, or daemon shutdown.
            while let Ok(ev) = event_rx.try_recv() {
                self.handle_control_event(ev, &pty_tx, &wake_tx);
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
                    break;
                }
            }
            for id in pending_closed {
                self.state.remove_window(id);
            }

            self.state.poll_children();

            if self.state.shutdown {
                break;
            }

            if self.state.dirty && last_broadcast.elapsed() >= Duration::from_millis(24) {
                self.state.broadcast_snapshot();
                last_broadcast = Instant::now();
            }
        }

        self.shutdown_clients_and_windows();
    }

    fn shutdown_clients_and_windows(&mut self) {
        for (_, conn) in self.state.clients.drain() {
            let _ = conn.tx.send(ServerMessage::ShuttingDown);
        }
        self.state.terminate_all_windows();
    }

    fn handle_pty_output(&mut self, id: WindowId, bytes: &[u8]) {
        if let Some(win) = self.state.windows.iter_mut().find(|w| w.id == id) {
            win.parser.process(bytes);
            let cb = win.parser.callbacks_mut();
            if let Some(new_title) = cb.title.take() {
                win.title = new_title;
            }
            let responses: Vec<Vec<u8>> = std::mem::take(&mut cb.pending_responses);
            for resp in responses {
                let _ = win.enqueue_input(&resp);
            }
            self.state.dirty = true;
        }
    }

    fn handle_control_event(
        &mut self,
        ev: DaemonEvent,
        pty_tx: &SyncSender<PtyOutputEvent>,
        wake_tx: &Sender<()>,
    ) {
        match ev {
            DaemonEvent::ClientConnected { client_id, tx } => {
                self.state.clients.insert(
                    client_id,
                    ClientConn {
                        tx,
                        attached: false,
                    },
                );
            }
            DaemonEvent::ClientDisconnected { client_id } => {
                self.state.clients.remove(&client_id);
            }
            DaemonEvent::ClientCommand { client_id, msg } => {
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
            } => {
                state.desktop_cols = desktop_cols.max(MIN_DESKTOP_COLS);
                state.desktop_rows = desktop_rows.max(MIN_DESKTOP_ROWS);
                state.available_shells = discover_system_shells();
                if let Some(conn) = state.clients.get_mut(&client_id) {
                    conn.attached = true;
                }
                if state.windows.iter().all(|w| w.space != state.active_space) {
                    let _ = state.create_window(None, None, None, pty_tx, wake_tx);
                } else {
                    let active = state.active_space;
                    let dcols = state.desktop_cols;
                    let drows = state.desktop_rows;
                    let usable = drows.saturating_sub(DOCK_HEIGHT).max(MIN_WINDOW_HEIGHT);
                    for win in &mut state.windows {
                        if win.space != active {
                            continue;
                        }
                        let target = if win.maximized {
                            RectDto {
                                x: 0,
                                y: 0,
                                width: dcols,
                                height: usable,
                            }
                        } else {
                            win.rect
                        };
                        win.resize_pty(target, dcols, drows);
                    }
                }
                state.needs_full_broadcast = true;
                state.dirty = true;
                state.broadcast_snapshot();
            }
            ClientMessage::DesktopResize {
                desktop_cols,
                desktop_rows,
            } => {
                state.desktop_cols = desktop_cols.max(MIN_DESKTOP_COLS);
                state.desktop_rows = desktop_rows.max(MIN_DESKTOP_ROWS);
                let dcols = state.desktop_cols;
                let drows = state.desktop_rows;
                let usable = drows.saturating_sub(DOCK_HEIGHT).max(MIN_WINDOW_HEIGHT);
                for win in &mut state.windows {
                    let target = if win.maximized {
                        RectDto {
                            x: 0,
                            y: 0,
                            width: dcols,
                            height: usable,
                        }
                    } else {
                        win.rect
                    };
                    win.resize_pty(target, dcols, drows);
                }
                state.dirty = true;
            }
            ClientMessage::CreateWindow {
                rect,
                shell_path,
                space,
            } => {
                if let Err(err) = state.create_window(rect, shell_path, space, pty_tx, wake_tx)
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
                state.dirty = true;
            }
            ClientMessage::MoveResizeWindow { id, rect } => {
                let dcols = state.desktop_cols;
                let drows = state.desktop_rows;
                if let Some(win) = state.windows.iter_mut().find(|w| w.id == id) {
                    win.maximized = false;
                    win.restore_rect = None;
                    win.resize_pty(rect, dcols, drows);
                    state.dirty = true;
                }
            }
            ClientMessage::SetMinimized { id, minimized } => {
                let Some(space) = state.windows.iter_mut().find(|w| w.id == id).map(|win| {
                    win.minimized = minimized;
                    if !minimized {
                        win.z_order = state.next_z_order;
                    }
                    win.space
                }) else {
                    return;
                };
                if !minimized {
                    state.next_z_order += 1;
                    state.focus_in_space(space, Some(id));
                    state.switch_space(space);
                } else {
                    state.repair_focus(space);
                }
                state.dirty = true;
            }
            ClientMessage::ToggleMaximize {
                id,
                desktop_cols,
                desktop_rows,
            } => {
                state.desktop_cols = desktop_cols.max(MIN_DESKTOP_COLS);
                state.desktop_rows = desktop_rows.max(MIN_DESKTOP_ROWS);
                let usable_rows = state
                    .desktop_rows
                    .saturating_sub(DOCK_HEIGHT)
                    .max(MIN_WINDOW_HEIGHT);
                if let Some(win) = state.windows.iter_mut().find(|w| w.id == id) {
                    win.minimized = false;
                    if win.maximized {
                        win.maximized = false;
                        let target = win.restore_rect.take().unwrap_or(RectDto {
                            x: 4,
                            y: 2,
                            width: (state.desktop_cols * 2 / 3).max(MIN_WINDOW_WIDTH),
                            height: (usable_rows * 2 / 3).max(MIN_WINDOW_HEIGHT),
                        });
                        win.resize_pty(target, state.desktop_cols, state.desktop_rows);
                    } else {
                        win.restore_rect = Some(win.rect);
                        win.maximized = true;
                        win.resize_pty(
                            RectDto {
                                x: 0,
                                y: 0,
                                width: state.desktop_cols,
                                height: usable_rows,
                            },
                            state.desktop_cols,
                            state.desktop_rows,
                        );
                    }
                    win.z_order = state.next_z_order;
                    state.next_z_order += 1;
                    let space = win.space;
                    state.focus_in_space(space, Some(id));
                    state.dirty = true;
                }
            }
            ClientMessage::HideAllWindows => {
                let active = state.active_space;
                for win in &mut state.windows {
                    if win.space == active {
                        win.minimized = true;
                    }
                }
                state.focus_in_space(active, None);
                state.dirty = true;
            }
            ClientMessage::ShowAllWindows => {
                let active = state.active_space;
                for win in &mut state.windows {
                    if win.space == active {
                        win.minimized = false;
                    }
                }
                state.repair_focus(active);
                state.dirty = true;
            }
            ClientMessage::SwitchSpace { id } => state.switch_space(id),
            ClientMessage::CreateSpace { name } => state.create_space(name),
            ClientMessage::RenameSpace { id, name } => state.rename_space(id, &name),
            ClientMessage::CloseSpace { id } => state.close_space(id),
            ClientMessage::MoveWindowToSpace { id, space } => state.move_window_to_space(id, space),
            ClientMessage::PtyInput { id, data } => {
                if let Some(win) = state.windows.iter_mut().find(|w| w.id == id)
                    && !win.exited
                {
                    if win.parser.screen().scrollback() > 0 {
                        win.parser.screen_mut().set_scrollback(0);
                        state.dirty = true;
                    }
                    if !win.enqueue_input(&data) {
                        state.dirty = true;
                    }
                }
            }
            ClientMessage::ScrollWindow { id, delta } => {
                if let Some(win) = state.windows.iter_mut().find(|w| w.id == id) {
                    let cur = win.parser.screen().scrollback() as i32;
                    let next = (cur + delta).max(0) as usize;
                    win.parser.screen_mut().set_scrollback(next);
                    state.dirty = true;
                }
            }
            ClientMessage::ResetScroll { id } => {
                if let Some(win) = state.windows.iter_mut().find(|w| w.id == id)
                    && win.parser.screen().scrollback() != 0
                {
                    win.parser.screen_mut().set_scrollback(0);
                    state.dirty = true;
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

fn handle_client_stream(
    client_id: u64,
    stream: interprocess::local_socket::Stream,
    event_tx: Sender<DaemonEvent>,
) {
    let stream = Arc::new(stream);
    let (out_tx, out_rx): (Sender<ServerMessage>, Receiver<ServerMessage>) = mpsc::channel();

    if event_tx
        .send(DaemonEvent::ClientConnected {
            client_id,
            tx: out_tx,
        })
        .is_err()
    {
        return;
    }

    let write_stream = Arc::clone(&stream);
    let write_lock = Arc::new(Mutex::new(()));
    thread::spawn(move || {
        while let Ok(msg) = out_rx.recv() {
            let _guard = write_lock.lock();
            let mut w: &interprocess::local_socket::Stream = &write_stream;
            if write_frame(&mut w, &msg).is_err() {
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
                        .send(DaemonEvent::ClientCommand { client_id, msg })
                        .is_err()
                    {
                        break;
                    }
                }
                Ok(None) | Err(_) => {
                    let _ = event_tx.send(DaemonEvent::ClientDisconnected { client_id });
                    break;
                }
            }
        }
    });
}
