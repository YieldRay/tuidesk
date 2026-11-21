//! Keyboard, paste, and menu-action dispatch routed by the active modal state.

use crate::client::app::{ClientApp, neighbouring_space};
use crate::client::geometry::{
    cascade_rects, ordered_window_ids, tile_grid_rects, tile_master_stack_rects,
};
use crate::client::model::{ConfirmDialog, KeyRoute, MenuAction};
use crate::client::runtime::{
    MessageSink, apply_confirm_target, request_close_space, request_close_window,
};
use crate::protocol::ClientMessage;
use crate::terminal_encoding::encode_key_event;
use anyhow::Result;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Rect, Size};

pub(crate) fn handle_key_event(
    app: &mut ClientApp,
    key: KeyEvent,
    sink: &impl MessageSink,
    size: Size,
) -> Result<()> {
    let area = Rect::new(0, 0, size.width, size.height);
    match app.key_route() {
        KeyRoute::Dialog => handle_dialog_key(app, key, sink),
        KeyRoute::Rename => handle_rename_key(app, key, sink),
        KeyRoute::Menu => handle_menu_key(app, key, sink, area),
        KeyRoute::Desktop => handle_desktop_key(app, key, sink, area),
        KeyRoute::Window => handle_window_key(app, key, sink),
    }
}

fn handle_dialog_key(app: &mut ClientApp, key: KeyEvent, sink: &impl MessageSink) -> Result<()> {
    let mut decided: Option<bool> = None;
    match key.code {
        KeyCode::Esc | KeyCode::Char('n' | 'N') => decided = Some(false),
        KeyCode::Char('y' | 'Y') => decided = Some(true),
        KeyCode::Enter => {
            decided = app
                .dialog
                .as_ref()
                .map(|d| d.selected == ConfirmDialog::CONFIRM);
        }
        KeyCode::Up | KeyCode::Down | KeyCode::Tab | KeyCode::Left | KeyCode::Right => {
            if let Some(dialog) = &mut app.dialog {
                dialog.selected = if dialog.selected == ConfirmDialog::CANCEL {
                    ConfirmDialog::CONFIRM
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
                sink.send(&msg)?;
            }
        }
        Some(false) => app.dialog = None,
        None => {}
    }
    Ok(())
}

fn handle_rename_key(app: &mut ClientApp, key: KeyEvent, sink: &impl MessageSink) -> Result<()> {
    let mut submit = false;
    let mut cancel = false;
    if let Some(prompt) = &mut app.rename {
        match key.code {
            KeyCode::Enter => submit = true,
            KeyCode::Esc => cancel = true,
            KeyCode::Backspace => prompt.backspace(),
            KeyCode::Left | KeyCode::Right => {
                prompt.pristine = false;
            }
            KeyCode::Char('u' | 'U') if key.modifiers == KeyModifiers::CONTROL => {
                prompt.clear();
            }
            KeyCode::Char('w' | 'W') if key.modifiers == KeyModifiers::CONTROL => {
                prompt.delete_last_word();
            }
            KeyCode::Char(c)
                if !key.modifiers.intersects(
                    KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER,
                ) && !c.is_control() =>
            {
                prompt.insert(c);
            }
            _ => {}
        }
    }
    if submit {
        if let Some(prompt) = app.rename.take() {
            sink.send(&ClientMessage::RenameSpace {
                id: prompt.space,
                name: prompt.buffer,
            })?;
        }
    } else if cancel {
        app.rename = None;
    }
    Ok(())
}

fn handle_menu_key(
    app: &mut ClientApp,
    key: KeyEvent,
    sink: &impl MessageSink,
    area: Rect,
) -> Result<()> {
    // With the menu open, Ctrl+B dismisses it and forwards the prefix to the pane,
    // keeping nested/tmux muscle memory available after opening the menu by mouse.
    if key.code == KeyCode::Char('b') && key.modifiers == KeyModifiers::CONTROL {
        app.close_menu();
        if let Some(win) = app.focused_window() {
            sink.send(&ClientMessage::PtyInput {
                id: win.id,
                data: vec![0x02],
            })?;
        }
        return Ok(());
    }
    if let Some(menu) = &mut app.menu {
        menu.relayout(area);
    }
    match key.code {
        KeyCode::Esc => app.close_menu(),
        KeyCode::Up | KeyCode::Char('k') => app.move_menu_selection(-1),
        KeyCode::Down | KeyCode::Char('j') => app.move_menu_selection(1),
        KeyCode::PageUp => {
            let step = app
                .menu
                .as_ref()
                .map(|m| m.viewport_rows().max(1) as isize)
                .unwrap_or(1);
            app.scroll_menu(-step);
        }
        KeyCode::PageDown => {
            let step = app
                .menu
                .as_ref()
                .map(|m| m.viewport_rows().max(1) as isize)
                .unwrap_or(1);
            app.scroll_menu(step);
        }
        KeyCode::Home => app.select_menu_edge(true),
        KeyCode::End => app.select_menu_edge(false),
        KeyCode::Enter => {
            if let Some(action) = app.selected_action() {
                dispatch_menu_action(app, action, area, sink)?;
            } else {
                app.close_menu();
            }
        }
        _ => app.close_menu(),
    }
    Ok(())
}

fn handle_desktop_key(
    app: &mut ClientApp,
    key: KeyEvent,
    sink: &impl MessageSink,
    area: Rect,
) -> Result<()> {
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
                sink.send(&msg)?;
            }
        }
        KeyCode::Tab => {
            if let Some(id) = app.topmost_in_active_space() {
                sink.send(&ClientMessage::FocusWindow { id })?;
            }
        }
        KeyCode::Delete | KeyCode::Backspace => {
            if let Some(id) = app.desktop_selected {
                request_close_window(app, id, area, sink)?;
            }
        }
        KeyCode::Esc => app.desktop_selected = None,
        KeyCode::Char(c)
            if !key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER) =>
        {
            match c {
                'n' => sink.send(&ClientMessage::CreateWindow {
                    rect: None,
                    shell_path: None,
                    space: None,
                    cwd: app.cwd.clone(),
                })?,
                'm' => app.open_main_menu(area),
                'q' => app.should_detach = true,
                'h' => app.desktop_cycle_selection(-1),
                'l' => app.desktop_cycle_selection(1),
                '[' => {
                    if let Some(id) = neighbouring_space(&app.snapshot, -1) {
                        sink.send(&ClientMessage::SwitchSpace { id })?;
                    }
                }
                ']' => {
                    if let Some(id) = neighbouring_space(&app.snapshot, 1) {
                        sink.send(&ClientMessage::SwitchSpace { id })?;
                    }
                }
                digit @ '1'..='9' => {
                    let index = digit as usize - '1' as usize;
                    if let Some(space) = app.snapshot.spaces.get(index) {
                        let id = space.id;
                        sink.send(&ClientMessage::SwitchSpace { id })?;
                    }
                }
                _ => {}
            }
        }
        _ => {}
    }
    Ok(())
}

fn handle_window_key(app: &mut ClientApp, key: KeyEvent, sink: &impl MessageSink) -> Result<()> {
    app.selection = None;
    // A focused window owns the keyboard: every key is encoded for its terminal.
    // If the shell has already exited, pressing Enter/Esc/q dismisses it immediately.
    if let Some(win) = app.focused_window() {
        if win.exited {
            if matches!(key.code, KeyCode::Enter | KeyCode::Esc | KeyCode::Char('q')) {
                sink.send(&ClientMessage::CloseWindow { id: win.id })?;
            }
            return Ok(());
        }
        let bytes = encode_key_event(key, &win.modes);
        if !bytes.is_empty() {
            sink.send(&ClientMessage::PtyInput {
                id: win.id,
                data: bytes,
            })?;
        }
    }
    Ok(())
}

/// Routes a paste through the active modal state so text never leaks into the shell underneath a
/// dialog or menu.
pub(crate) fn handle_paste(app: &mut ClientApp, text: &str, sink: &impl MessageSink) -> Result<()> {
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
                sink.send(&ClientMessage::PtyInput { id: win.id, data })?;
            }
        }
        KeyRoute::Rename => {
            if let Some(prompt) = &mut app.rename {
                prompt.paste(text);
            }
        }
        KeyRoute::Dialog | KeyRoute::Menu | KeyRoute::Desktop => {}
    }
    Ok(())
}

pub(crate) fn dispatch_menu_action(
    app: &mut ClientApp,
    action: MenuAction,
    area: Rect,
    sink: &impl MessageSink,
) -> Result<()> {
    app.close_menu();
    match action {
        MenuAction::NewWindowWithShell(path) => sink.send(&ClientMessage::CreateWindow {
            rect: None,
            shell_path: Some(path),
            space: None,
            cwd: app.cwd.clone(),
        })?,
        MenuAction::NewWindowDefault => sink.send(&ClientMessage::CreateWindow {
            rect: None,
            shell_path: None,
            space: None,
            cwd: app.cwd.clone(),
        })?,
        MenuAction::FocusWindow(id) => sink.send(&ClientMessage::FocusWindow { id })?,
        MenuAction::HideWindow(id) => sink.send(&ClientMessage::SetMinimized {
            id,
            minimized: true,
        })?,
        MenuAction::ShowWindow(id) => sink.send(&ClientMessage::SetMinimized {
            id,
            minimized: false,
        })?,
        MenuAction::MaximizeWindow(id) | MenuAction::RestoreWindow(id) => {
            sink.send(&ClientMessage::ToggleMaximize {
                id,
                desktop_cols: area.width,
                desktop_rows: area.height,
            })?
        }
        MenuAction::TileWindow(id, slot) => {
            let rect = slot.rect(area.width, area.height);
            app.set_local_rect(id, rect);
            sink.send(&ClientMessage::SnapWindow {
                id,
                slot,
                desktop_cols: area.width,
                desktop_rows: area.height,
            })?;
        }
        MenuAction::TileMasterStack => {
            apply_window_layout(app, area, sink, true, tile_master_stack_rects)?;
        }
        MenuAction::TileGrid => {
            apply_window_layout(app, area, sink, false, tile_grid_rects)?;
        }
        MenuAction::CascadeWindows => {
            apply_window_layout(app, area, sink, false, cascade_rects)?;
        }
        MenuAction::CloseWindow(id) => request_close_window(app, id, area, sink)?,
        MenuAction::HideAllWindows => sink.send(&ClientMessage::HideAllWindows)?,
        MenuAction::ShowAllWindows => sink.send(&ClientMessage::ShowAllWindows)?,
        MenuAction::FocusDesktop => sink.send(&ClientMessage::FocusDesktop)?,
        MenuAction::NewSpace => sink.send(&ClientMessage::CreateSpace { name: None })?,
        MenuAction::NextSpace | MenuAction::PreviousSpace => {
            let delta = if matches!(action, MenuAction::NextSpace) {
                1
            } else {
                -1
            };
            if let Some(id) = neighbouring_space(&app.snapshot, delta) {
                sink.send(&ClientMessage::SwitchSpace { id })?;
            }
        }
        MenuAction::SwitchSpace(id) => {
            app.desktop_selected = None;
            sink.send(&ClientMessage::SwitchSpace { id })?;
        }
        MenuAction::MoveFocusedWindowToSpace(space) => {
            if let Some(id) = app.snapshot.focused_window() {
                sink.send(&ClientMessage::MoveWindowToSpace { id, space })?;
            }
        }
        MenuAction::MoveWindowToSpace(id, space) => {
            sink.send(&ClientMessage::MoveWindowToSpace { id, space })?;
        }
        MenuAction::RenameSpace(id) => app.open_rename_prompt(id),
        MenuAction::CloseSpace(id) => request_close_space(app, id, area, sink)?,
        MenuAction::Detach => app.should_detach = true,
        MenuAction::QuitAll => {
            if app.snapshot.windows.is_empty() {
                app.quit_daemon = true;
                app.should_detach = true;
            } else {
                app.open_quit_dialog(area);
            }
        }
    }
    Ok(())
}

/// Synchronizes the daemon's desktop size with the live client viewport, then applies a computed
/// window layout across all visible windows on the active space.
fn apply_window_layout(
    app: &mut ClientApp,
    area: Rect,
    sink: &impl MessageSink,
    promote_focused: bool,
    compute_rects: fn(usize, u16, u16) -> Vec<crate::protocol::RectDto>,
) -> Result<()> {
    if area.width > 0
        && area.height > 0
        && (app.snapshot.desktop_cols != area.width || app.snapshot.desktop_rows != area.height)
    {
        sink.send(&ClientMessage::DesktopResize {
            desktop_cols: area.width,
            desktop_rows: area.height,
        })?;
    }
    let visible = app.visible_space_windows();
    let ids = ordered_window_ids(&visible, app.snapshot.focused_window(), promote_focused);
    let rects = compute_rects(ids.len(), area.width, area.height);
    for (id, rect) in ids.into_iter().zip(rects) {
        app.set_local_rect(id, rect);
        sink.send(&ClientMessage::MoveResizeWindow { id, rect })?;
    }
    Ok(())
}
