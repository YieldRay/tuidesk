//! Keyboard, mouse, and paste handling, routed by the active modal state.

use super::*;

pub(crate) fn handle_key_event(
    app: &mut ClientApp,
    key: KeyEvent,
    stream: &Arc<Stream>,
    write_lock: &Arc<Mutex<()>>,
    size: ratatui::layout::Size,
) -> Result<()> {
    if app.key_route() == KeyRoute::Dialog {
        let mut decided: Option<bool> = None;
        match key.code {
            KeyCode::Esc | KeyCode::Char('n') => decided = Some(false),
            KeyCode::Char('y') => decided = Some(true),
            KeyCode::Enter => {
                decided = app
                    .dialog
                    .as_ref()
                    .map(|d| d.selected == ConfirmDialog::CLOSE);
            }
            KeyCode::Up | KeyCode::Down | KeyCode::Tab | KeyCode::Left | KeyCode::Right => {
                if let Some(dialog) = &mut app.dialog {
                    dialog.selected = if dialog.selected == ConfirmDialog::CANCEL {
                        ConfirmDialog::CLOSE
                    } else {
                        ConfirmDialog::CANCEL
                    };
                }
            }
            _ => {}
        }
        match decided {
            Some(true) => {
                if let Some(dialog) = app.dialog.take()
                    && let Some(msg) = apply_confirm_target(app, dialog.target)
                {
                    send_msg(stream, write_lock, &msg)?;
                }
            }
            Some(false) => app.dialog = None,
            None => {}
        }
        return Ok(());
    }

    if app.key_route() == KeyRoute::Rename {
        let mut submit = false;
        let mut cancel = false;
        if let Some(prompt) = &mut app.rename {
            match key.code {
                KeyCode::Enter => submit = true,
                KeyCode::Esc => cancel = true,
                KeyCode::Backspace => {
                    prompt.buffer.pop();
                }
                KeyCode::Char(c)
                    if !key.modifiers.intersects(
                        KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER,
                    ) =>
                {
                    prompt.insert(c)
                }
                _ => {}
            }
        }
        if submit {
            if let Some(prompt) = app.rename.take() {
                send_msg(
                    stream,
                    write_lock,
                    &ClientMessage::RenameSpace {
                        id: prompt.space,
                        name: prompt.buffer,
                    },
                )?;
            }
        } else if cancel {
            app.rename = None;
        }
        return Ok(());
    }

    if app.key_route() == KeyRoute::Menu {
        // With the menu open, Ctrl+B dismisses it and forwards the prefix to the pane,
        // which keeps the old muscle memory available after opening the menu by mouse.
        if key.code == KeyCode::Char('b') && key.modifiers == KeyModifiers::CONTROL {
            app.close_menu();
            if let Some(win) = app.focused_window() {
                send_msg(
                    stream,
                    write_lock,
                    &ClientMessage::PtyInput {
                        id: win.id,
                        data: vec![0x02],
                    },
                )?;
            }
            return Ok(());
        }
        match key.code {
            KeyCode::Esc => {
                app.close_menu();
                return Ok(());
            }
            KeyCode::Up => {
                app.move_menu_selection(-1);
                return Ok(());
            }
            KeyCode::Down => {
                app.move_menu_selection(1);
                return Ok(());
            }
            KeyCode::Enter => {
                if let Some(action) = app.selected_action() {
                    dispatch_menu_action(app, action, size, stream, write_lock)?;
                } else {
                    app.close_menu();
                }
                return Ok(());
            }
            _ => {
                app.close_menu();
                return Ok(());
            }
        }
    }

    // Desktop focus: keystrokes drive the window list instead of a shell.
    if app.key_route() == KeyRoute::Desktop {
        let area = Rect::new(0, 0, size.width, size.height);
        if key.code == KeyCode::Char('b') && key.modifiers == KeyModifiers::CONTROL {
            app.open_main_menu(area);
            return Ok(());
        }
        if key.code == KeyCode::Char(' ') && key.modifiers.contains(KeyModifiers::ALT) {
            app.open_main_menu(area);
            return Ok(());
        }
        match key.code {
            KeyCode::Left => app.desktop_cycle_selection(-1),
            KeyCode::Right => app.desktop_cycle_selection(1),
            KeyCode::Enter => {
                if let Some(msg) = app.desktop_activate() {
                    send_msg(stream, write_lock, &msg)?;
                }
            }
            KeyCode::Tab => {
                if let Some(id) = app.topmost_in_active_space() {
                    send_msg(stream, write_lock, &ClientMessage::FocusWindow { id })?;
                }
            }
            KeyCode::Delete | KeyCode::Backspace => {
                if let Some(id) = app.desktop_selected {
                    request_close_window(app, id, area, stream, write_lock)?;
                }
            }
            KeyCode::Esc => app.desktop_selected = None,
            KeyCode::Char(c) if key.modifiers.is_empty() => match c {
                'n' => {
                    send_msg(
                        stream,
                        write_lock,
                        &ClientMessage::CreateWindow {
                            rect: None,
                            shell_path: None,
                            space: None,
                        },
                    )?;
                }
                'm' => app.open_main_menu(area),
                'q' => app.should_detach = true,
                'h' => app.desktop_cycle_selection(-1),
                'l' => app.desktop_cycle_selection(1),
                '[' => {
                    if let Some(id) = neighbouring_space(&app.snapshot, -1) {
                        send_msg(stream, write_lock, &ClientMessage::SwitchSpace { id })?;
                    }
                }
                ']' => {
                    if let Some(id) = neighbouring_space(&app.snapshot, 1) {
                        send_msg(stream, write_lock, &ClientMessage::SwitchSpace { id })?;
                    }
                }
                digit @ '1'..='9' => {
                    let index = digit as usize - '1' as usize;
                    if let Some(space) = app.snapshot.spaces.get(index) {
                        let id = space.id;
                        send_msg(stream, write_lock, &ClientMessage::SwitchSpace { id })?;
                    }
                }
                _ => {}
            },
            _ => {}
        }
        return Ok(());
    }

    // A focused window owns the keyboard: every key is encoded for its terminal.
    if let Some(win) = app.focused_window() {
        let bytes = encode_key_event(key, &win.modes);
        if !bytes.is_empty() {
            send_msg(
                stream,
                write_lock,
                &ClientMessage::PtyInput {
                    id: win.id,
                    data: bytes,
                },
            )?;
        }
    }
    Ok(())
}

pub(crate) fn dispatch_menu_action(
    app: &mut ClientApp,
    action: MenuAction,
    size: ratatui::layout::Size,
    stream: &Arc<Stream>,
    write_lock: &Arc<Mutex<()>>,
) -> Result<()> {
    app.close_menu();
    match action {
        MenuAction::NewWindowWithShell(path) => send_msg(
            stream,
            write_lock,
            &ClientMessage::CreateWindow {
                rect: None,
                shell_path: Some(path),
                space: None,
            },
        )?,
        MenuAction::NewWindowDefault => send_msg(
            stream,
            write_lock,
            &ClientMessage::CreateWindow {
                rect: None,
                shell_path: None,
                space: None,
            },
        )?,
        MenuAction::FocusWindow(id) => {
            send_msg(stream, write_lock, &ClientMessage::FocusWindow { id })?
        }
        MenuAction::HideWindow(id) => send_msg(
            stream,
            write_lock,
            &ClientMessage::SetMinimized {
                id,
                minimized: true,
            },
        )?,
        MenuAction::ShowWindow(id) => send_msg(
            stream,
            write_lock,
            &ClientMessage::SetMinimized {
                id,
                minimized: false,
            },
        )?,
        MenuAction::MaximizeWindow(id) | MenuAction::RestoreWindow(id) => send_msg(
            stream,
            write_lock,
            &ClientMessage::ToggleMaximize {
                id,
                desktop_cols: size.width,
                desktop_rows: size.height,
            },
        )?,
        MenuAction::CloseWindow(id) => request_close_window(
            app,
            id,
            Rect::new(0, 0, size.width, size.height),
            stream,
            write_lock,
        )?,
        MenuAction::HideAllWindows => send_msg(stream, write_lock, &ClientMessage::HideAllWindows)?,
        MenuAction::ShowAllWindows => send_msg(stream, write_lock, &ClientMessage::ShowAllWindows)?,
        MenuAction::FocusDesktop => send_msg(stream, write_lock, &ClientMessage::FocusDesktop)?,
        MenuAction::NewSpace => send_msg(
            stream,
            write_lock,
            &ClientMessage::CreateSpace { name: None },
        )?,
        MenuAction::NextSpace | MenuAction::PreviousSpace => {
            if let Some(target) = neighbouring_space(
                &app.snapshot,
                if matches!(action, MenuAction::NextSpace) {
                    1
                } else {
                    -1
                },
            ) {
                send_msg(
                    stream,
                    write_lock,
                    &ClientMessage::SwitchSpace { id: target },
                )?;
            }
        }
        MenuAction::SwitchSpace(id) => {
            app.desktop_selected = None;
            send_msg(stream, write_lock, &ClientMessage::SwitchSpace { id })?;
        }
        MenuAction::MoveFocusedWindowToSpace(space) => {
            if let Some(id) = app.snapshot.focused_window() {
                send_msg(
                    stream,
                    write_lock,
                    &ClientMessage::MoveWindowToSpace { id, space },
                )?;
            }
        }
        MenuAction::MoveWindowToSpace(id, space) => {
            send_msg(
                stream,
                write_lock,
                &ClientMessage::MoveWindowToSpace { id, space },
            )?;
        }
        MenuAction::RenameSpace(id) => app.open_rename_prompt(id),
        MenuAction::CloseSpace(id) => request_close_space(
            app,
            id,
            Rect::new(0, 0, size.width, size.height),
            stream,
            write_lock,
        )?,
        MenuAction::Detach => app.should_detach = true,
        MenuAction::QuitAll => app.open_quit_dialog(Rect::new(0, 0, size.width, size.height)),
    }
    Ok(())
}

pub(crate) fn handle_mouse_event(
    app: &mut ClientApp,
    mouse: MouseEvent,
    area: Rect,
    stream: &Arc<Stream>,
    write_lock: &Arc<Mutex<()>>,
) -> Result<bool> {
    let previous_hover = app.hover_point;
    app.hover_point = Some((mouse.column, mouse.row));

    if app.rename.is_some() {
        if matches!(mouse.kind, MouseEventKind::Down(_)) {
            app.rename = None;
        }
        return Ok(true);
    }

    if app.dialog.is_some() {
        // Re-fit the dialog to the current area before hit-testing so a terminal shrink keeps the
        // action rows aligned with what is drawn.
        if let Some(dialog) = &mut app.dialog {
            dialog.relayout(area);
        }
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                let action = app
                    .dialog
                    .as_ref()
                    .and_then(|d| d.action_at(mouse.column, mouse.row));
                match action {
                    Some(ConfirmDialog::CLOSE) => {
                        if let Some(dialog) = app.dialog.take()
                            && let Some(msg) = apply_confirm_target(app, dialog.target)
                        {
                            send_msg(stream, write_lock, &msg)?;
                        }
                    }
                    Some(_) | None => app.dialog = None,
                }
                return Ok(true);
            }
            MouseEventKind::Moved | MouseEventKind::Drag(_) => {
                if let Some(dialog) = &mut app.dialog
                    && let Some(index) = dialog.action_at(mouse.column, mouse.row)
                {
                    dialog.selected = index;
                }
                return Ok(true);
            }
            MouseEventKind::Down(_) => {
                app.dialog = None;
                return Ok(true);
            }
            _ => return Ok(false),
        }
    }

    if app.menu.is_some() {
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                let inside = app
                    .menu
                    .as_ref()
                    .is_some_and(|m| m.contains(mouse.column, mouse.row));
                if let Some(action) = app
                    .menu
                    .as_ref()
                    .and_then(|m| m.action_at(mouse.column, mouse.row))
                {
                    dispatch_menu_action(
                        app,
                        action,
                        ratatui::layout::Size {
                            width: area.width,
                            height: area.height,
                        },
                        stream,
                        write_lock,
                    )?;
                } else if !inside {
                    app.close_menu();
                }
                return Ok(true);
            }
            MouseEventKind::Moved | MouseEventKind::Drag(_) => {
                if let Some(menu) = &mut app.menu
                    && let Some(idx) = menu.item_at(mouse.column, mouse.row)
                {
                    menu.selected = Some(idx);
                }
                return Ok(true);
            }
            MouseEventKind::Down(_) => {
                let inside = app
                    .menu
                    .as_ref()
                    .is_some_and(|m| m.contains(mouse.column, mouse.row));
                if !inside {
                    app.close_menu();
                }
                return Ok(true);
            }
            _ => return Ok(false),
        }
    }

    match mouse.kind {
        MouseEventKind::Down(MouseButton::Left) => {
            let hit = app.hit_test(mouse.column, mouse.row, area);
            match hit {
                HitRegion::DockMenuButton => app.open_main_menu(area),
                HitRegion::DockSpaceChip(id) => {
                    app.desktop_selected = None;
                    send_msg(stream, write_lock, &ClientMessage::SwitchSpace { id })?;
                }
                HitRegion::DockNewSpace => {
                    app.desktop_selected = None;
                    send_msg(
                        stream,
                        write_lock,
                        &ClientMessage::CreateSpace { name: None },
                    )?;
                }
                HitRegion::DockWindowItem(id) => {
                    if let Some(win) = app.window(id) {
                        if win.minimized {
                            send_msg(
                                stream,
                                write_lock,
                                &ClientMessage::SetMinimized {
                                    id,
                                    minimized: false,
                                },
                            )?;
                        } else if app.snapshot.focused_window() == Some(id) {
                            send_msg(
                                stream,
                                write_lock,
                                &ClientMessage::SetMinimized {
                                    id,
                                    minimized: true,
                                },
                            )?;
                        } else {
                            send_msg(stream, write_lock, &ClientMessage::FocusWindow { id })?;
                        }
                    }
                }
                HitRegion::WindowClose(id) => {
                    request_close_window(app, id, area, stream, write_lock)?;
                }
                HitRegion::WindowMinimize(id) => send_msg(
                    stream,
                    write_lock,
                    &ClientMessage::SetMinimized {
                        id,
                        minimized: true,
                    },
                )?,
                HitRegion::WindowMaximize(id) => send_msg(
                    stream,
                    write_lock,
                    &ClientMessage::ToggleMaximize {
                        id,
                        desktop_cols: area.width,
                        desktop_rows: area.height,
                    },
                )?,
                HitRegion::WindowTitleBar(id) => {
                    let now = Instant::now();
                    let is_double_click = app.last_click.is_some_and(|(target, t)| {
                        target == ClickTarget::TitleBar(id)
                            && now.duration_since(t) < Duration::from_millis(DOUBLE_CLICK_MS)
                    });
                    app.last_click = Some((ClickTarget::TitleBar(id), now));

                    if is_double_click {
                        send_msg(
                            stream,
                            write_lock,
                            &ClientMessage::ToggleMaximize {
                                id,
                                desktop_cols: area.width,
                                desktop_rows: area.height,
                            },
                        )?;
                    } else {
                        send_msg(stream, write_lock, &ClientMessage::FocusWindow { id })?;
                        app.close_menu();
                        app.last_live_resize = None;
                        if let Some(win) = app.window(id) {
                            app.drag = Some(DragState::Move {
                                id,
                                start_mouse_x: mouse.column,
                                start_mouse_y: mouse.row,
                                orig_rect: win.rect,
                                moved: false,
                            });
                        }
                    }
                }
                HitRegion::WindowResizeEdge {
                    id,
                    left,
                    right,
                    top,
                    bottom,
                } => {
                    send_msg(stream, write_lock, &ClientMessage::FocusWindow { id })?;
                    app.close_menu();
                    app.last_live_resize = None;
                    if let Some(win) = app.window(id) {
                        app.drag = Some(DragState::Resize {
                            id,
                            start_mouse_x: mouse.column,
                            start_mouse_y: mouse.row,
                            orig_rect: win.rect,
                            left,
                            right,
                            top,
                            bottom,
                            moved: false,
                        });
                    }
                }
                HitRegion::WindowClient {
                    id,
                    local_col,
                    local_row,
                } => {
                    if app.snapshot.focused_window() != Some(id) {
                        send_msg(stream, write_lock, &ClientMessage::FocusWindow { id })?;
                    }
                    if let Some(win) = app.window(id)
                        && let Some(bytes) =
                            encode_mouse_for_pane(mouse, local_col, local_row, &win.modes)
                    {
                        send_msg(
                            stream,
                            write_lock,
                            &ClientMessage::PtyInput { id, data: bytes },
                        )?;
                    }
                }
                HitRegion::DesktopHint(action) => match action {
                    HintAction::NewWindow => {
                        send_msg(
                            stream,
                            write_lock,
                            &ClientMessage::CreateWindow {
                                rect: None,
                                shell_path: None,
                                space: None,
                            },
                        )?;
                    }
                    HintAction::OpenMenu => app.open_main_menu(area),
                    HintAction::Detach => app.should_detach = true,
                    HintAction::SelectWindow => app.desktop_cycle_selection(1),
                    HintAction::ActivateWindow => {
                        if let Some(msg) = app.desktop_activate() {
                            send_msg(stream, write_lock, &msg)?;
                        }
                    }
                    HintAction::NextSpace => {
                        if let Some(id) = neighbouring_space(&app.snapshot, 1) {
                            app.desktop_selected = None;
                            send_msg(stream, write_lock, &ClientMessage::SwitchSpace { id })?;
                        }
                    }
                    HintAction::CloseSelected => {
                        let target = app
                            .desktop_selected
                            .filter(|id| app.space_windows().iter().any(|w| w.id == *id))
                            .or_else(|| app.topmost_in_active_space());
                        if let Some(id) = target {
                            request_close_window(app, id, area, stream, write_lock)?;
                        }
                    }
                },
                HitRegion::DesktopBackground => {
                    if mouse.row < area.height.saturating_sub(DOCK_HEIGHT) {
                        if app.snapshot.focused_window().is_some() {
                            send_msg(stream, write_lock, &ClientMessage::FocusDesktop)?;
                            app.desktop_selected = None;
                        }
                        let now = Instant::now();
                        let is_double_click = app.last_click.is_some_and(|(target, t)| {
                            target == ClickTarget::Desktop
                                && now.duration_since(t) < Duration::from_millis(DOUBLE_CLICK_MS)
                        });
                        app.last_click = Some((ClickTarget::Desktop, now));
                        if is_double_click {
                            let w = (area.width * 60 / 100).max(MIN_WIN_W);
                            let h =
                                (area.height.saturating_sub(DOCK_HEIGHT) * 65 / 100).max(MIN_WIN_H);
                            let rect = clamp_client_rect(
                                RectDto {
                                    x: mouse.column.saturating_sub(w / 2),
                                    y: mouse.row.saturating_sub(1),
                                    width: w,
                                    height: h,
                                },
                                area.width,
                                area.height,
                            );
                            send_msg(
                                stream,
                                write_lock,
                                &ClientMessage::CreateWindow {
                                    rect: Some(rect),
                                    shell_path: None,
                                    space: None,
                                },
                            )?;
                        }
                    }
                }
            }
            Ok(true)
        }
        MouseEventKind::Down(MouseButton::Right) => {
            match app.hit_test(mouse.column, mouse.row, area) {
                HitRegion::DockSpaceChip(id) => {
                    let anchor = app
                        .dock_items
                        .iter()
                        .find(|i| i.action == DockItemAction::Space(id))
                        .map(|i| i.x)
                        .unwrap_or(1);
                    app.open_space_menu(id, area, anchor);
                }
                HitRegion::DockWindowItem(id) => {
                    let anchor = app
                        .dock_items
                        .iter()
                        .find(|i| i.action == DockItemAction::Window(id))
                        .map(|i| i.x)
                        .unwrap_or(1);
                    app.open_pill_menu(id, area, anchor);
                }
                HitRegion::WindowTitleBar(id) => {
                    if app.window(id).is_some() {
                        app.open_title_menu(id, area, (mouse.column, mouse.row));
                    }
                }
                HitRegion::WindowClient {
                    id,
                    local_col,
                    local_row,
                } => {
                    if let Some(win) = app.window(id)
                        && let Some(bytes) =
                            encode_mouse_for_pane(mouse, local_col, local_row, &win.modes)
                    {
                        send_msg(
                            stream,
                            write_lock,
                            &ClientMessage::PtyInput { id, data: bytes },
                        )?;
                    }
                }
                HitRegion::DesktopHint(_) | HitRegion::DesktopBackground => {
                    app.open_desktop_menu(area, (mouse.column, mouse.row));
                }
                _ => {}
            }
            Ok(true)
        }
        MouseEventKind::Drag(MouseButton::Left) => {
            if let Some(drag) = &mut app.drag {
                let moved = drag.moved()
                    || mouse.column != drag_start_x(drag)
                    || mouse.row != drag_start_y(drag);
                match drag {
                    DragState::Move { moved: m, .. } | DragState::Resize { moved: m, .. } => {
                        *m = moved
                    }
                }
                if moved {
                    let id = drag.id();
                    let is_resize = matches!(drag, DragState::Resize { .. });
                    if let Some(win) = app.window(id) {
                        let rect = app.effective_rect(win);
                        app.set_local_rect(id, rect);
                        let now = Instant::now();
                        let due = app.last_live_resize.is_none_or(|last| {
                            now.duration_since(last) >= Duration::from_millis(60)
                        });
                        if is_resize && due {
                            app.last_live_resize = Some(now);
                            send_msg(
                                stream,
                                write_lock,
                                &ClientMessage::MoveResizeWindow { id, rect },
                            )?;
                        }
                    }
                }
                return Ok(true);
            }
            if let HitRegion::WindowClient {
                id,
                local_col,
                local_row,
            } = app.hit_test(mouse.column, mouse.row, area)
                && let Some(win) = app.window(id)
                && let Some(bytes) = encode_mouse_for_pane(mouse, local_col, local_row, &win.modes)
            {
                send_msg(
                    stream,
                    write_lock,
                    &ClientMessage::PtyInput { id, data: bytes },
                )?;
            }
            Ok(false)
        }
        MouseEventKind::Up(MouseButton::Left) => {
            if let Some(drag) = app.drag.take() {
                if drag.moved() {
                    let id = drag.id();
                    if let Some(win) = app.window(id) {
                        let new_rect = app.effective_rect(win);
                        app.set_local_rect(id, new_rect);
                        send_msg(
                            stream,
                            write_lock,
                            &ClientMessage::MoveResizeWindow { id, rect: new_rect },
                        )?;
                    }
                }
                return Ok(true);
            }

            if let HitRegion::WindowClient {
                id,
                local_col,
                local_row,
            } = app.hit_test(mouse.column, mouse.row, area)
                && let Some(win) = app.window(id)
                && let Some(bytes) = encode_mouse_for_pane(mouse, local_col, local_row, &win.modes)
            {
                send_msg(
                    stream,
                    write_lock,
                    &ClientMessage::PtyInput { id, data: bytes },
                )?;
            }
            Ok(false)
        }
        MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
            if let HitRegion::WindowClient {
                id,
                local_col,
                local_row,
            } = app.hit_test(mouse.column, mouse.row, area)
                && let Some(win) = app.window(id)
            {
                if !matches!(win.modes.mouse_mode, MouseMode::None) {
                    if let Some(bytes) =
                        encode_mouse_for_pane(mouse, local_col, local_row, &win.modes)
                    {
                        send_msg(
                            stream,
                            write_lock,
                            &ClientMessage::PtyInput { id, data: bytes },
                        )?;
                    }
                } else {
                    let delta = if matches!(mouse.kind, MouseEventKind::ScrollUp) {
                        3
                    } else {
                        -3
                    };
                    send_msg(
                        stream,
                        write_lock,
                        &ClientMessage::ScrollWindow { id, delta },
                    )?;
                }
            }
            Ok(false)
        }
        MouseEventKind::Moved => {
            if let HitRegion::WindowClient {
                id,
                local_col,
                local_row,
            } = app.hit_test(mouse.column, mouse.row, area)
                && let Some(win) = app.window(id)
                && let Some(bytes) = encode_mouse_for_pane(mouse, local_col, local_row, &win.modes)
            {
                send_msg(
                    stream,
                    write_lock,
                    &ClientMessage::PtyInput { id, data: bytes },
                )?;
            }
            // Moving inside one target only changes pane-side hover state, which the pane
            // repaints itself; only chrome hover changes need a host redraw.
            let before = chrome_hover_target(app, area, previous_hover);
            let after = chrome_hover_target(app, area, Some((mouse.column, mouse.row)));
            Ok(before != after)
        }
        MouseEventKind::Down(_)
        | MouseEventKind::Drag(_)
        | MouseEventKind::Up(_)
        | MouseEventKind::ScrollLeft
        | MouseEventKind::ScrollRight => {
            if let HitRegion::WindowClient {
                id,
                local_col,
                local_row,
            } = app.hit_test(mouse.column, mouse.row, area)
                && let Some(win) = app.window(id)
                && let Some(bytes) = encode_mouse_for_pane(mouse, local_col, local_row, &win.modes)
            {
                send_msg(
                    stream,
                    write_lock,
                    &ClientMessage::PtyInput { id, data: bytes },
                )?;
            }
            Ok(false)
        }
    }
}

/// Identifies the chrome element under a point, so hover redraws only when it changes.
pub(crate) fn chrome_hover_target(
    app: &ClientApp,
    area: Rect,
    point: Option<(u16, u16)>,
) -> Option<(u8, WindowId)> {
    let (x, y) = point?;
    if x >= area.width || y >= area.height {
        return None;
    }
    match app.hit_test(x, y, area) {
        HitRegion::WindowClose(id) => Some((0, id)),
        HitRegion::WindowMinimize(id) => Some((1, id)),
        HitRegion::WindowMaximize(id) => Some((2, id)),
        HitRegion::DockMenuButton => Some((3, 0)),
        HitRegion::DockSpaceChip(id) => Some((6, id)),
        HitRegion::DockNewSpace => Some((7, 0)),
        HitRegion::DockWindowItem(id) => Some((4, id)),
        HitRegion::DesktopHint(action) => Some((5, hint_action_id(action))),
        _ => None,
    }
}

pub(crate) fn hint_action_id(action: HintAction) -> u64 {
    match action {
        HintAction::NewWindow => 0,
        HintAction::OpenMenu => 1,
        HintAction::Detach => 2,
        HintAction::SelectWindow => 3,
        HintAction::ActivateWindow => 4,
        HintAction::CloseSelected => 5,
        HintAction::NextSpace => 6,
    }
}

pub(crate) fn drag_start_x(drag: &DragState) -> u16 {
    match drag {
        DragState::Move { start_mouse_x, .. } | DragState::Resize { start_mouse_x, .. } => {
            *start_mouse_x
        }
    }
}

pub(crate) fn drag_start_y(drag: &DragState) -> u16 {
    match drag {
        DragState::Move { start_mouse_y, .. } | DragState::Resize { start_mouse_y, .. } => {
            *start_mouse_y
        }
    }
}
