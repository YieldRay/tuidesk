//! Keyboard, paste, and menu-action dispatch routed by the active modal state.

use super::{ClientApp, neighbouring_space};
use crate::client::geometry::{
    cascade_rects, ordered_window_ids, tile_grid_rects, tile_master_stack_rects,
};
use crate::client::model::{ConfirmDialog, KeyRoute, MenuAction, MessageSink, Modal};
use crate::protocol::{ClientMessage, SnapSlot};
use crate::terminal_encoding::encode_key_event;
use anyhow::Result;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Rect, Size};

impl ClientApp {
    /// Processes a non-release key event and returns `true` when local UI state changed immediately
    /// (requiring a redraw without waiting for a daemon snapshot).
    pub(crate) fn handle_key_event(
        &mut self,
        key: KeyEvent,
        sink: &impl MessageSink,
        size: Size,
    ) -> Result<bool> {
        let was_window_route = self.key_route() == KeyRoute::Window;
        let had_selection = self.selection.is_some();
        let dismissed_tooltip = self.dismiss_hover_tooltip();
        let prev_prefix = (self.prefix_enabled, self.prefix_armed);
        let area = Rect::new(0, 0, size.width, size.height);
        match self.key_route() {
            KeyRoute::Dialog => self.handle_dialog_key(key, sink)?,
            KeyRoute::Rename => self.handle_rename_key(key, sink)?,
            KeyRoute::Menu => self.handle_menu_key(key, sink, area)?,
            KeyRoute::Desktop => self.handle_desktop_key(key, sink, area)?,
            KeyRoute::Window => self.handle_window_key(key, sink, area)?,
        }
        Ok(!was_window_route
            || self.key_route() != KeyRoute::Window
            || had_selection
            || dismissed_tooltip
            || (self.prefix_enabled, self.prefix_armed) != prev_prefix)
    }

    fn handle_dialog_key(&mut self, key: KeyEvent, sink: &impl MessageSink) -> Result<()> {
        let plain_char = !key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER);
        let mut decided: Option<bool> = None;
        if let Some(Modal::Dialog(dialog)) = &mut self.modal {
            match key.code {
                KeyCode::Esc => decided = Some(false),
                KeyCode::Char('n' | 'N') if plain_char => decided = Some(false),
                KeyCode::Char('y' | 'Y') if plain_char => decided = Some(true),
                KeyCode::Enter => decided = Some(dialog.selected == ConfirmDialog::CONFIRM),
                KeyCode::Up | KeyCode::Down | KeyCode::Tab | KeyCode::Left | KeyCode::Right => {
                    dialog.selected = if dialog.selected == ConfirmDialog::CANCEL {
                        ConfirmDialog::CONFIRM
                    } else {
                        ConfirmDialog::CANCEL
                    };
                }
                _ => {}
            }
        }
        match decided {
            Some(true) => {
                if let Some(Modal::Dialog(dialog)) = self.modal.take()
                    && let Some(msg) = self.apply_confirm_target(dialog.target)
                {
                    sink.send(&msg)?;
                }
            }
            Some(false) => self.modal = None,
            None => {}
        }
        Ok(())
    }

    fn handle_rename_key(&mut self, key: KeyEvent, sink: &impl MessageSink) -> Result<()> {
        let mut submit = false;
        let mut cancel = false;
        if let Some(Modal::Rename(prompt)) = &mut self.modal {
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
            if let Some(Modal::Rename(prompt)) = self.modal.take() {
                sink.send(&ClientMessage::RenameSpace {
                    id: prompt.space,
                    name: prompt.buffer,
                })?;
            }
        } else if cancel {
            self.modal = None;
        }
        Ok(())
    }

    fn handle_menu_key(
        &mut self,
        key: KeyEvent,
        sink: &impl MessageSink,
        area: Rect,
    ) -> Result<()> {
        if let Some(menu) = self.modal_menu_mut() {
            menu.relayout(area);
        }
        let plain_char = !key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER);
        match key.code {
            KeyCode::Esc => self.close_menu(),
            KeyCode::Up => self.move_menu_selection(-1),
            KeyCode::Down => self.move_menu_selection(1),
            KeyCode::Char('k') if plain_char => self.move_menu_selection(-1),
            KeyCode::Char('j') if plain_char => self.move_menu_selection(1),
            KeyCode::PageUp => {
                let step = self
                    .modal_menu()
                    .map(|m| m.viewport_rows().max(1) as isize)
                    .unwrap_or(1);
                self.scroll_menu(-step);
            }
            KeyCode::PageDown => {
                let step = self
                    .modal_menu()
                    .map(|m| m.viewport_rows().max(1) as isize)
                    .unwrap_or(1);
                self.scroll_menu(step);
            }
            KeyCode::Home => self.select_menu_edge(true),
            KeyCode::End => self.select_menu_edge(false),
            KeyCode::Enter => {
                if let Some(action) = self.selected_action() {
                    self.dispatch_menu_action(action, area, sink)?;
                } else {
                    self.close_menu();
                }
            }
            _ => self.close_menu(),
        }
        Ok(())
    }

    fn handle_desktop_key(
        &mut self,
        key: KeyEvent,
        sink: &impl MessageSink,
        area: Rect,
    ) -> Result<()> {
        if key.code == KeyCode::Char(' ') && key.modifiers.contains(KeyModifiers::ALT) {
            self.open_main_menu(area);
            return Ok(());
        }
        match key.code {
            KeyCode::Left => self.desktop_cycle_selection(-1),
            KeyCode::Right => self.desktop_cycle_selection(1),
            KeyCode::Enter => {
                if let Some(msg) = self.desktop_activate() {
                    sink.send(&msg)?;
                }
            }
            KeyCode::Tab => {
                if let Some(id) = self.topmost_in_active_space() {
                    sink.send(&ClientMessage::FocusWindow { id })?;
                }
            }
            KeyCode::Delete | KeyCode::Backspace => {
                if let Some(id) = self.desktop_selected {
                    self.request_close_window(id, area, sink)?;
                }
            }
            KeyCode::Esc => self.desktop_selected = None,
            KeyCode::Char(c)
                if !key.modifiers.intersects(
                    KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER,
                ) =>
            {
                match c {
                    'n' => self.create_window(None, sink)?,
                    'm' => self.open_main_menu(area),
                    '?' => self.open_shortcuts_help(area),
                    'q' => self.should_detach = true,
                    'h' => self.desktop_cycle_selection(-1),
                    'l' => self.desktop_cycle_selection(1),
                    '[' | ']' | '1'..='9' => self.dispatch_space_shortcut(c, sink)?,
                    _ => {}
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn handle_window_key(
        &mut self,
        key: KeyEvent,
        sink: &impl MessageSink,
        area: Rect,
    ) -> Result<()> {
        self.selection = None;
        let Some(win) = self.focused_window() else {
            self.prefix_armed = false;
            return Ok(());
        };
        let win_id = win.id;
        let win_exited = win.exited;
        let win_modes = win.modes.clone();

        if self.prefix_enabled {
            if self.prefix_armed {
                self.prefix_armed = false;
                return self.handle_window_prefix_command(win_id, win_exited, key, sink, area);
            }
            if self.prefix_key.matches(key) {
                self.prefix_armed = true;
                return Ok(());
            }
        }

        // If the shell has already exited, pressing Enter/Esc/q dismisses it immediately.
        if win_exited {
            if matches!(key.code, KeyCode::Enter | KeyCode::Esc | KeyCode::Char('q')) {
                sink.send(&ClientMessage::CloseWindow { id: win_id })?;
            }
            return Ok(());
        }

        let bytes = encode_key_event(key, &win_modes);
        if !bytes.is_empty() {
            sink.send(&ClientMessage::PtyInput {
                id: win_id,
                data: bytes,
            })?;
        }
        Ok(())
    }

    /// Dispatches the second key of a tmux/screen-style prefix chord while a window is focused.
    fn handle_window_prefix_command(
        &mut self,
        win_id: crate::protocol::WindowId,
        win_exited: bool,
        key: KeyEvent,
        sink: &impl MessageSink,
        area: Rect,
    ) -> Result<()> {
        // Pressing the prefix twice forwards the literal control byte to the focused window.
        if self.prefix_key.matches(key) {
            if !win_exited {
                sink.send(&ClientMessage::PtyInput {
                    id: win_id,
                    data: vec![self.prefix_key.control_byte()],
                })?;
            }
            return Ok(());
        }

        match key.code {
            KeyCode::Esc => {}
            KeyCode::Tab => self.cycle_space_window(win_id, 1, sink)?,
            KeyCode::BackTab => self.cycle_space_window(win_id, -1, sink)?,
            KeyCode::Left => self.snap_window(win_id, SnapSlot::Left, area, sink)?,
            KeyCode::Right => self.snap_window(win_id, SnapSlot::Right, area, sink)?,
            KeyCode::Up => self.snap_window(win_id, SnapSlot::Top, area, sink)?,
            KeyCode::Down => self.snap_window(win_id, SnapSlot::Bottom, area, sink)?,
            KeyCode::Char(c)
                if !key.modifiers.intersects(
                    KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER,
                ) =>
            {
                match c {
                    'c' => self.create_window(None, sink)?,
                    'x' => self.request_close_window(win_id, area, sink)?,
                    'z' => sink.send(&ClientMessage::ToggleMaximize {
                        id: win_id,
                        desktop_cols: area.width,
                        desktop_rows: area.height,
                    })?,
                    'n' => self.cycle_space_window(win_id, 1, sink)?,
                    'p' => self.cycle_space_window(win_id, -1, sink)?,
                    '[' | ']' | '1'..='9' => self.dispatch_space_shortcut(c, sink)?,
                    't' => self.apply_window_layout(area, sink, true, tile_master_stack_rects)?,
                    'g' => self.apply_window_layout(area, sink, false, tile_grid_rects)?,
                    'm' => self.open_main_menu(area),
                    'f' => sink.send(&ClientMessage::FocusDesktop)?,
                    'd' => self.should_detach = true,
                    'P' => self.toggle_prefix_shortcuts(),
                    '?' => self.open_shortcuts_help(area),
                    _ => {}
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn create_window(&self, shell_path: Option<String>, sink: &impl MessageSink) -> Result<()> {
        sink.send(&ClientMessage::CreateWindow {
            rect: None,
            shell_path,
            space: None,
            cwd: self.cwd.clone(),
        })
    }

    fn dispatch_space_shortcut(&self, key: char, sink: &impl MessageSink) -> Result<()> {
        let target = match key {
            '[' => neighbouring_space(&self.snapshot, -1),
            ']' => neighbouring_space(&self.snapshot, 1),
            digit @ '1'..='9' => self
                .snapshot
                .spaces
                .get(digit as usize - '1' as usize)
                .map(|s| s.id),
            _ => None,
        };
        if let Some(id) = target {
            sink.send(&ClientMessage::SwitchSpace { id })?;
        }
        Ok(())
    }

    fn snap_window(
        &mut self,
        id: crate::protocol::WindowId,
        slot: SnapSlot,
        area: Rect,
        sink: &impl MessageSink,
    ) -> Result<()> {
        let rect = slot.rect(area.width, area.height);
        self.set_local_rect(id, rect);
        sink.send(&ClientMessage::SnapWindow {
            id,
            slot,
            desktop_cols: area.width,
            desktop_rows: area.height,
        })
    }

    fn cycle_space_window(
        &self,
        current_id: crate::protocol::WindowId,
        delta: isize,
        sink: &impl MessageSink,
    ) -> Result<()> {
        let mut windows = self.space_windows();
        windows.sort_by_key(|w| w.id);
        if windows.len() <= 1 {
            return Ok(());
        }
        let pos = windows.iter().position(|w| w.id == current_id).unwrap_or(0);
        let len = windows.len() as isize;
        let next = (pos as isize + delta).rem_euclid(len) as usize;
        let target = windows[next].id;
        if target != current_id {
            sink.send(&ClientMessage::FocusWindow { id: target })?;
        }
        Ok(())
    }

    /// Routes a paste through the active modal state so text never leaks into the shell underneath
    /// a dialog or menu. Returns `true` when local UI state changed immediately.
    pub(crate) fn handle_paste(&mut self, text: &str, sink: &impl MessageSink) -> Result<bool> {
        let was_window_route = self.key_route() == KeyRoute::Window;
        let had_selection = self.selection.is_some();
        let dismissed_tooltip = self.dismiss_hover_tooltip();
        let was_armed = self.disarm_prefix();
        match self.key_route() {
            KeyRoute::Window => {
                self.selection = None;
                if let Some(win) = self.focused_window() {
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
                if let Some(Modal::Rename(prompt)) = &mut self.modal {
                    prompt.paste(text);
                }
            }
            KeyRoute::Dialog | KeyRoute::Menu | KeyRoute::Desktop => {}
        }
        Ok(!was_window_route || had_selection || dismissed_tooltip || was_armed)
    }

    pub(crate) fn dispatch_menu_action(
        &mut self,
        action: MenuAction,
        area: Rect,
        sink: &impl MessageSink,
    ) -> Result<()> {
        self.close_menu();
        match action {
            MenuAction::NewWindowWithShell(path) => self.create_window(Some(path), sink)?,
            MenuAction::NewWindowDefault => self.create_window(None, sink)?,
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
            MenuAction::TileWindow(id, slot) => self.snap_window(id, slot, area, sink)?,
            MenuAction::TileMasterStack => {
                self.apply_window_layout(area, sink, true, tile_master_stack_rects)?;
            }
            MenuAction::TileGrid => {
                self.apply_window_layout(area, sink, false, tile_grid_rects)?;
            }
            MenuAction::CascadeWindows => {
                self.apply_window_layout(area, sink, false, cascade_rects)?;
            }
            MenuAction::CloseWindow(id) => self.request_close_window(id, area, sink)?,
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
                if let Some(id) = neighbouring_space(&self.snapshot, delta) {
                    sink.send(&ClientMessage::SwitchSpace { id })?;
                }
            }
            MenuAction::SwitchSpace(id) => {
                self.desktop_selected = None;
                sink.send(&ClientMessage::SwitchSpace { id })?;
            }
            MenuAction::MoveFocusedWindowToSpace(space) => {
                if let Some(id) = self.snapshot.focused_window() {
                    sink.send(&ClientMessage::MoveWindowToSpace { id, space })?;
                }
            }
            MenuAction::MoveWindowToSpace(id, space) => {
                sink.send(&ClientMessage::MoveWindowToSpace { id, space })?;
            }
            MenuAction::RenameSpace(id) => self.open_rename_prompt(id),
            MenuAction::CloseSpace(id) => self.request_close_space(id, area, sink)?,
            MenuAction::TogglePrefixShortcuts => self.toggle_prefix_shortcuts(),
            MenuAction::ShowShortcutsHelp => self.open_shortcuts_help(area),
            MenuAction::Detach => self.should_detach = true,
            MenuAction::QuitAll => {
                if self.snapshot.windows.is_empty() {
                    self.quit_daemon = true;
                    self.should_detach = true;
                } else {
                    self.open_quit_dialog(area);
                }
            }
        }
        Ok(())
    }

    /// Synchronizes the daemon's desktop size with the live client viewport, then applies a computed
    /// window layout across all visible windows on the active space.
    fn apply_window_layout(
        &mut self,
        area: Rect,
        sink: &impl MessageSink,
        promote_focused: bool,
        compute_rects: fn(usize, u16, u16) -> Vec<crate::protocol::RectDto>,
    ) -> Result<()> {
        if area.width > 0
            && area.height > 0
            && (self.snapshot.desktop_cols != area.width
                || self.snapshot.desktop_rows != area.height)
        {
            sink.send(&ClientMessage::DesktopResize {
                desktop_cols: area.width,
                desktop_rows: area.height,
            })?;
        }
        let visible = self.visible_space_windows();
        let ids = ordered_window_ids(&visible, self.snapshot.focused_window(), promote_focused);
        let rects = compute_rects(ids.len(), area.width, area.height);
        for (id, rect) in ids.into_iter().zip(rects) {
            self.set_local_rect(id, rect);
            sink.send(&ClientMessage::MoveResizeWindow { id, rect })?;
        }
        Ok(())
    }
}
