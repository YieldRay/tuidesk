//! Mouse hit-testing, drag/resize gestures, context menus, and pane mouse forwarding.

use super::{ClickTarget, ClientApp, DragState};
use crate::client::clipboard::{
    PaneSelection, base64_encode, extract_selected_text, word_bounds_at,
};
use crate::client::geometry::{detect_snap_slot, find_linked_neighbors};
use crate::client::model::{
    ChromeHoverTarget, ConfirmDialog, DockItemAction, HintAction, HitRegion, MenuKind, MessageSink,
    Modal, NATIVE_BUTTON_STYLE, RenamePrompt, button_cluster_span, window_title_pill_layout,
};
use crate::client::{CHROME_TOP, DOUBLE_CLICK_MS};
use crate::protocol::{ClientMessage, DOCK_HEIGHT, MouseMode, RectDto};
use crate::terminal_encoding::encode_mouse_for_pane;
use anyhow::Result;
use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Rect;
use std::time::{Duration, Instant};

const LIVE_RESIZE_INTERVAL: Duration = Duration::from_millis(60);

impl ClientApp {
    pub(crate) fn handle_mouse_event(
        &mut self,
        mouse: MouseEvent,
        area: Rect,
        sink: &impl MessageSink,
    ) -> Result<bool> {
        let previous_hover = self.hover_point;
        self.hover_point = Some((mouse.column, mouse.row));
        let dismissed_tooltip = if matches!(mouse.kind, MouseEventKind::Moved) {
            self.track_hover_reveal(area);
            false
        } else if matches!(
            mouse.kind,
            MouseEventKind::Down(_)
                | MouseEventKind::ScrollUp
                | MouseEventKind::ScrollDown
                | MouseEventKind::Drag(_)
        ) {
            self.dismiss_hover_tooltip()
        } else {
            false
        };
        let disarmed = matches!(mouse.kind, MouseEventKind::Down(_)) && self.disarm_prefix();

        match &self.modal {
            Some(Modal::Rename(_)) => {
                if matches!(mouse.kind, MouseEventKind::Down(_))
                    && !RenamePrompt::contains(area, mouse.column, mouse.row)
                {
                    self.modal = None;
                    return Ok(true);
                }
                return Ok(disarmed || dismissed_tooltip);
            }
            Some(Modal::Dialog(_)) => {
                return Ok(self.handle_dialog_mouse(mouse, area, sink)?
                    || disarmed
                    || dismissed_tooltip);
            }
            Some(Modal::Menu(_)) => {
                return Ok(self.handle_menu_mouse(mouse, area, sink)?
                    || disarmed
                    || dismissed_tooltip);
            }
            None => {}
        }

        let changed = match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => self.handle_left_down(mouse, area, sink)?,
            MouseEventKind::Down(MouseButton::Middle) => {
                self.handle_middle_down(mouse, area, sink)?
            }
            MouseEventKind::Down(MouseButton::Right) => {
                self.handle_right_down(mouse, area, sink)?
            }
            MouseEventKind::Drag(MouseButton::Left) => self.handle_left_drag(mouse, area, sink)?,
            MouseEventKind::Up(MouseButton::Left) => self.handle_left_up(mouse, area, sink)?,
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                self.handle_vertical_scroll(mouse, area, sink)?
            }
            MouseEventKind::Moved => {
                self.forward_mouse_to_pane(mouse, area, sink)?;
                // Moving inside one pane only changes pane-side hover state, which the pane
                // repaints itself; only chrome hover changes need a host redraw.
                let before = self.chrome_hover_target(area, previous_hover);
                let after = self.chrome_hover_target(area, Some((mouse.column, mouse.row)));
                before != after
            }
            MouseEventKind::Drag(_)
            | MouseEventKind::Up(_)
            | MouseEventKind::ScrollLeft
            | MouseEventKind::ScrollRight => {
                self.forward_mouse_to_pane(mouse, area, sink)?;
                false
            }
        };
        Ok(changed || disarmed || dismissed_tooltip)
    }

    fn handle_dialog_mouse(
        &mut self,
        mouse: MouseEvent,
        area: Rect,
        sink: &impl MessageSink,
    ) -> Result<bool> {
        if let Some(Modal::Dialog(dialog)) = &mut self.modal {
            dialog.relayout(area);
        }
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                let action = match &self.modal {
                    Some(Modal::Dialog(d)) => d.action_at(mouse.column, mouse.row),
                    _ => None,
                };
                match action {
                    Some(ConfirmDialog::CONFIRM) => {
                        if let Some(Modal::Dialog(dialog)) = self.modal.take()
                            && let Some(msg) = self.apply_confirm_target(dialog.target)
                        {
                            sink.send(&msg)?;
                        }
                    }
                    Some(_) | None => self.modal = None,
                }
                Ok(true)
            }
            MouseEventKind::Moved | MouseEventKind::Drag(_) => {
                if let Some(Modal::Dialog(dialog)) = &mut self.modal
                    && let Some(index) = dialog.action_at(mouse.column, mouse.row)
                    && dialog.selected != index
                {
                    dialog.selected = index;
                    return Ok(true);
                }
                Ok(false)
            }
            MouseEventKind::Down(_) => {
                self.modal = None;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    fn handle_menu_mouse(
        &mut self,
        mouse: MouseEvent,
        area: Rect,
        sink: &impl MessageSink,
    ) -> Result<bool> {
        if let Some(menu) = self.modal_menu_mut() {
            menu.relayout(area);
        }
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                let inside = self
                    .modal_menu()
                    .is_some_and(|m| m.contains(mouse.column, mouse.row));
                if let Some(action) = self
                    .modal_menu()
                    .and_then(|m| m.action_at(mouse.column, mouse.row))
                {
                    self.dispatch_menu_action(action, area, sink)?;
                } else if !inside {
                    let prev_kind = self.modal_menu().map(|m| m.kind);
                    self.close_menu();
                    // Clicking a different dock trigger switches directly instead of requiring two clicks.
                    match self.hit_test(mouse.column, mouse.row, area) {
                        HitRegion::Dock(DockItemAction::Menu)
                            if prev_kind != Some(MenuKind::Main) =>
                        {
                            self.open_main_menu(area);
                        }
                        HitRegion::Dock(action @ DockItemAction::SpaceOverflow(_))
                            if prev_kind != Some(MenuKind::SpaceOverflow) =>
                        {
                            let anchor = self.dock_anchor_x(action);
                            self.open_space_overflow_menu(area, anchor);
                        }
                        HitRegion::Dock(action @ DockItemAction::WindowOverflow(_))
                            if prev_kind != Some(MenuKind::WindowOverflow) =>
                        {
                            let anchor = self.dock_anchor_x(action);
                            self.open_window_overflow_menu(area, anchor);
                        }
                        HitRegion::Dock(
                            DockItemAction::Space(_)
                            | DockItemAction::NewSpace
                            | DockItemAction::Window(_),
                        ) => {
                            return self.handle_left_down(mouse, area, sink);
                        }
                        _ => {}
                    }
                }
                Ok(true)
            }
            MouseEventKind::Down(MouseButton::Right) => {
                let inside = self
                    .modal_menu()
                    .is_some_and(|m| m.contains(mouse.column, mouse.row));
                if !inside {
                    self.close_menu();
                    return self.handle_right_down(mouse, area, sink);
                }
                Ok(false)
            }
            MouseEventKind::Moved | MouseEventKind::Drag(_) => {
                if let Some(menu) = self.modal_menu_mut() {
                    let next = menu
                        .item_at(mouse.column, mouse.row)
                        .filter(|&idx| menu.items[idx].is_action());
                    if menu.selected != next {
                        menu.selected = next;
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            MouseEventKind::ScrollUp => {
                if let Some(menu) = self.modal_menu_mut()
                    && menu.contains(mouse.column, mouse.row)
                {
                    menu.scroll_by(-1);
                    return Ok(true);
                }
                Ok(false)
            }
            MouseEventKind::ScrollDown => {
                if let Some(menu) = self.modal_menu_mut()
                    && menu.contains(mouse.column, mouse.row)
                {
                    menu.scroll_by(1);
                    return Ok(true);
                }
                Ok(false)
            }
            MouseEventKind::Down(_) => {
                let inside = self
                    .modal_menu()
                    .is_some_and(|m| m.contains(mouse.column, mouse.row));
                if !inside {
                    self.close_menu();
                }
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    fn handle_left_down(
        &mut self,
        mouse: MouseEvent,
        area: Rect,
        sink: &impl MessageSink,
    ) -> Result<bool> {
        let had_selection = self.selection.take().is_some();
        match self.hit_test(mouse.column, mouse.row, area) {
            HitRegion::Dock(DockItemAction::Menu) => self.open_main_menu(area),
            HitRegion::Dock(DockItemAction::Space(id)) => {
                self.desktop_selected = None;
                sink.send(&ClientMessage::SwitchSpace { id })?;
            }
            HitRegion::Dock(action @ DockItemAction::SpaceOverflow(_)) => {
                let anchor = self.dock_anchor_x(action);
                self.open_space_overflow_menu(area, anchor);
            }
            HitRegion::Dock(DockItemAction::NewSpace) => {
                self.desktop_selected = None;
                sink.send(&ClientMessage::CreateSpace { name: None })?;
            }
            HitRegion::Dock(DockItemAction::Window(id)) => {
                if let Some(win) = self.window(id) {
                    if win.minimized {
                        sink.send(&ClientMessage::SetMinimized {
                            id,
                            minimized: false,
                        })?;
                    } else if self.snapshot.focused_window() == Some(id) {
                        sink.send(&ClientMessage::SetMinimized {
                            id,
                            minimized: true,
                        })?;
                    } else {
                        sink.send(&ClientMessage::FocusWindow { id })?;
                    }
                }
            }
            HitRegion::Dock(action @ DockItemAction::WindowOverflow(_)) => {
                let anchor = self.dock_anchor_x(action);
                self.open_window_overflow_menu(area, anchor);
            }
            HitRegion::WindowClose(id) => {
                self.request_close_window(id, area, sink)?;
            }
            HitRegion::WindowMinimize(id) => {
                sink.send(&ClientMessage::SetMinimized {
                    id,
                    minimized: true,
                })?;
            }
            HitRegion::WindowMaximize(id) => {
                sink.send(&ClientMessage::ToggleMaximize {
                    id,
                    desktop_cols: area.width,
                    desktop_rows: area.height,
                })?;
            }
            HitRegion::WindowScrollReset(id) => {
                sink.send(&ClientMessage::FocusWindow { id })?;
                sink.send(&ClientMessage::ResetScroll { id })?;
            }
            HitRegion::WindowTitleBar(id) => {
                if self.register_double_click(ClickTarget::TitleBar(id), (mouse.column, mouse.row))
                {
                    sink.send(&ClientMessage::ToggleMaximize {
                        id,
                        desktop_cols: area.width,
                        desktop_rows: area.height,
                    })?;
                } else {
                    sink.send(&ClientMessage::FocusWindow { id })?;
                    self.close_menu();
                    self.last_live_resize = None;
                    if let Some(win) = self.window(id) {
                        self.drag = Some(DragState::Move {
                            id,
                            start_mouse_x: mouse.column,
                            start_mouse_y: mouse.row,
                            orig_rect: win.rect,
                            was_snapped_or_maximized: win.maximized || win.snap.is_some(),
                            restore_rect: win.restore_rect,
                            moved: false,
                        });
                    }
                }
            }
            HitRegion::WindowResizeEdge { id, edges } => {
                sink.send(&ClientMessage::FocusWindow { id })?;
                self.close_menu();
                self.last_live_resize = None;
                if let Some(win) = self.window(id) {
                    let orig_rect = win.rect;
                    let linked =
                        find_linked_neighbors(id, orig_rect, edges, &self.visible_space_windows());
                    self.drag = Some(DragState::Resize {
                        id,
                        start_mouse_x: mouse.column,
                        start_mouse_y: mouse.row,
                        orig_rect,
                        edges,
                        linked,
                        moved: false,
                    });
                }
            }
            HitRegion::WindowClient {
                id,
                local_col,
                local_row,
            } => {
                let mut changed = had_selection;
                if self.snapshot.focused_window() != Some(id) {
                    sink.send(&ClientMessage::FocusWindow { id })?;
                    changed = true;
                }
                let mouse_capture = self
                    .window(id)
                    .map(|w| !matches!(w.modes.mouse_mode, MouseMode::None))
                    .unwrap_or(false);
                if mouse_capture {
                    if let Some(win) = self.window(id)
                        && let Some(bytes) =
                            encode_mouse_for_pane(mouse, local_col, local_row, &win.modes)
                    {
                        sink.send(&ClientMessage::PtyInput { id, data: bytes })?;
                    }
                    return Ok(changed);
                } else if self.window(id).is_some() {
                    if self.register_double_click(ClickTarget::Pane(id), (mouse.column, mouse.row))
                    {
                        if let Some(win) = self.window(id)
                            && let Some((start_col, end_col)) =
                                word_bounds_at(win, local_col, local_row)
                        {
                            let sel = PaneSelection {
                                window_id: id,
                                anchor: (start_col, local_row),
                                head: (end_col, local_row),
                                active: false,
                            };
                            let text = extract_selected_text(win, sel);
                            if !text.is_empty() {
                                self.pending_clipboard
                                    .push(("c".to_string(), base64_encode(text.as_bytes())));
                            }
                            self.selection = Some(sel);
                        }
                    } else {
                        self.selection = Some(PaneSelection {
                            window_id: id,
                            anchor: (local_col, local_row),
                            head: (local_col, local_row),
                            active: true,
                        });
                    }
                }
            }
            HitRegion::DesktopHint(action) => self.handle_hint_click(action, area, sink)?,
            HitRegion::DesktopBackground => {
                if mouse.row < area.height.saturating_sub(DOCK_HEIGHT) {
                    if self.snapshot.focused_window().is_some() {
                        sink.send(&ClientMessage::FocusDesktop)?;
                        self.desktop_selected = None;
                    }
                    if self.register_double_click(ClickTarget::Desktop, (mouse.column, mouse.row)) {
                        let (w, h) = RectDto::default_restore_size(area.width, area.height);
                        let rect = RectDto {
                            x: mouse.column.saturating_sub(w / 2),
                            y: mouse.row.saturating_sub(1),
                            width: w,
                            height: h,
                        }
                        .clamp_to_desktop(area.width, area.height);
                        sink.send(&ClientMessage::CreateWindow {
                            rect: Some(rect),
                            shell_path: None,
                            space: None,
                            cwd: self.cwd.clone(),
                        })?;
                    }
                }
            }
        }
        Ok(true)
    }

    fn handle_hint_click(
        &mut self,
        action: HintAction,
        area: Rect,
        sink: &impl MessageSink,
    ) -> Result<()> {
        match action {
            HintAction::NewWindow => sink.send(&ClientMessage::CreateWindow {
                rect: None,
                shell_path: None,
                space: None,
                cwd: self.cwd.clone(),
            })?,
            HintAction::OpenMenu => self.open_main_menu(area),
            HintAction::Detach => self.should_detach = true,
            HintAction::SelectWindow => self.desktop_cycle_selection(1),
            HintAction::ActivateWindow => {
                if let Some(msg) = self.desktop_activate() {
                    sink.send(&msg)?;
                }
            }
            HintAction::CloseSelected => {
                if let Some(id) = self
                    .desktop_selected
                    .filter(|id| self.space_windows().iter().any(|w| w.id == *id))
                {
                    self.request_close_window(id, area, sink)?;
                }
            }
        }
        Ok(())
    }

    fn handle_middle_down(
        &mut self,
        mouse: MouseEvent,
        area: Rect,
        sink: &impl MessageSink,
    ) -> Result<bool> {
        match self.hit_test(mouse.column, mouse.row, area) {
            HitRegion::Dock(DockItemAction::Window(id)) => {
                self.request_close_window(id, area, sink)?;
                Ok(true)
            }
            HitRegion::Dock(DockItemAction::Space(id)) => {
                if self.snapshot.spaces.len() > 1 {
                    self.request_close_space(id, area, sink)?;
                    return Ok(true);
                }
                Ok(false)
            }
            HitRegion::WindowClient { .. } => {
                self.forward_mouse_to_pane(mouse, area, sink)?;
                Ok(false)
            }
            _ => Ok(false),
        }
    }

    fn handle_right_down(
        &mut self,
        mouse: MouseEvent,
        area: Rect,
        sink: &impl MessageSink,
    ) -> Result<bool> {
        match self.hit_test(mouse.column, mouse.row, area) {
            HitRegion::Dock(action @ DockItemAction::Space(id)) => {
                let anchor = self.dock_anchor_x(action);
                self.open_space_menu(id, area, anchor);
            }
            HitRegion::Dock(action @ DockItemAction::SpaceOverflow(_)) => {
                let anchor = self.dock_anchor_x(action);
                self.open_space_overflow_menu(area, anchor);
            }
            HitRegion::Dock(action @ DockItemAction::Window(id)) => {
                let anchor = self.dock_anchor_x(action);
                self.open_pill_menu(id, area, anchor);
            }
            HitRegion::Dock(action @ DockItemAction::WindowOverflow(_)) => {
                let anchor = self.dock_anchor_x(action);
                self.open_window_overflow_menu(area, anchor);
            }
            HitRegion::WindowTitleBar(id) => {
                if self.window(id).is_some() {
                    self.open_title_menu(id, area, (mouse.column, mouse.row));
                }
            }
            HitRegion::WindowClient {
                id,
                local_col,
                local_row,
            } => {
                let mut changed = false;
                if self.snapshot.focused_window() != Some(id) {
                    sink.send(&ClientMessage::FocusWindow { id })?;
                    changed = true;
                }
                if let Some(win) = self.window(id)
                    && let Some(bytes) =
                        encode_mouse_for_pane(mouse, local_col, local_row, &win.modes)
                {
                    sink.send(&ClientMessage::PtyInput { id, data: bytes })?;
                }
                return Ok(changed);
            }
            HitRegion::DesktopHint(_) | HitRegion::DesktopBackground => {
                self.open_desktop_menu(area, (mouse.column, mouse.row));
            }
            _ => {}
        }
        Ok(true)
    }

    fn handle_left_drag(
        &mut self,
        mouse: MouseEvent,
        area: Rect,
        sink: &impl MessageSink,
    ) -> Result<bool> {
        let (desktop_cols, desktop_rows) = self.effective_desktop_size(area);
        if let Some(drag) = &mut self.drag {
            let moved = drag.mark_moved_if(mouse.column, mouse.row, desktop_cols, desktop_rows);
            if moved {
                let is_resize = drag.is_resizing();
                let updates = self.collect_drag_rect_updates(area);
                let now = Instant::now();
                let due = self
                    .last_live_resize
                    .is_none_or(|last| now.duration_since(last) >= LIVE_RESIZE_INTERVAL);
                if is_resize && due {
                    self.last_live_resize = Some(now);
                }
                for (win_id, rect) in updates {
                    self.set_local_rect(win_id, rect);
                    if is_resize && due {
                        sink.send(&ClientMessage::MoveResizeWindow { id: win_id, rect })?;
                    }
                }
            }
            return Ok(true);
        }
        if let Some(mut sel) = self.selection
            && sel.active
            && let Some(win) = self.window(sel.window_id)
        {
            let rect = self.effective_rect(win, area);
            let (rows, cols) = rect.inner_size();
            let local_col = mouse
                .column
                .saturating_sub(rect.x.saturating_add(1))
                .min(cols.saturating_sub(1));
            let local_row = mouse
                .row
                .saturating_sub(rect.y.saturating_add(CHROME_TOP))
                .min(rows.saturating_sub(1));
            if sel.head != (local_col, local_row) {
                sel.head = (local_col, local_row);
                self.selection = Some(sel);
                return Ok(true);
            }
            return Ok(false);
        }
        self.forward_mouse_to_pane(mouse, area, sink)?;
        Ok(false)
    }

    fn handle_left_up(
        &mut self,
        mouse: MouseEvent,
        area: Rect,
        sink: &impl MessageSink,
    ) -> Result<bool> {
        if let Some(drag) = self.drag.as_ref() {
            if drag.moved() {
                let (desktop_cols, desktop_rows) = self.effective_desktop_size(area);
                match drag {
                    DragState::Move { id, .. } => {
                        let id = *id;
                        if let Some(slot) =
                            detect_snap_slot(mouse.column, mouse.row, desktop_cols, desktop_rows)
                        {
                            let snap_rect = slot.rect(desktop_cols, desktop_rows);
                            self.drag = None;
                            self.set_local_rect(id, snap_rect);
                            sink.send(&ClientMessage::SnapWindow {
                                id,
                                slot,
                                desktop_cols,
                                desktop_rows,
                            })?;
                        } else {
                            let new_rect = self.window(id).map(|w| self.effective_rect(w, area));
                            self.drag = None;
                            if let Some(new_rect) = new_rect {
                                self.set_local_rect(id, new_rect);
                                sink.send(&ClientMessage::MoveResizeWindow { id, rect: new_rect })?;
                            }
                        }
                    }
                    DragState::Resize { .. } => {
                        let updates = self.collect_drag_rect_updates(area);
                        self.drag = None;
                        for (win_id, rect) in updates {
                            self.set_local_rect(win_id, rect);
                            sink.send(&ClientMessage::MoveResizeWindow { id: win_id, rect })?;
                        }
                    }
                }
            } else {
                self.drag = None;
            }
            return Ok(true);
        }
        if let Some(mut sel) = self.selection
            && sel.active
        {
            sel.active = false;
            if sel.anchor == sel.head {
                self.selection = None;
            } else {
                if let Some(win) = self.window(sel.window_id) {
                    let text = extract_selected_text(win, sel);
                    if !text.is_empty() {
                        self.pending_clipboard
                            .push(("c".to_string(), base64_encode(text.as_bytes())));
                    }
                }
                self.selection = Some(sel);
            }
            return Ok(true);
        }
        self.forward_mouse_to_pane(mouse, area, sink)?;
        Ok(false)
    }

    fn handle_vertical_scroll(
        &mut self,
        mouse: MouseEvent,
        area: Rect,
        sink: &impl MessageSink,
    ) -> Result<bool> {
        if let HitRegion::WindowClient {
            id,
            local_col,
            local_row,
        } = self.hit_test(mouse.column, mouse.row, area)
            && let Some(win) = self.window(id)
        {
            if !matches!(win.modes.mouse_mode, MouseMode::None) {
                if let Some(bytes) = encode_mouse_for_pane(mouse, local_col, local_row, &win.modes)
                {
                    sink.send(&ClientMessage::PtyInput { id, data: bytes })?;
                }
            } else {
                let had_selection = self.selection.take().is_some();
                let delta = if matches!(mouse.kind, MouseEventKind::ScrollUp) {
                    3
                } else {
                    -3
                };
                sink.send(&ClientMessage::ScrollWindow { id, delta })?;
                return Ok(had_selection);
            }
        }
        Ok(false)
    }

    fn forward_mouse_to_pane(
        &self,
        mouse: MouseEvent,
        area: Rect,
        sink: &impl MessageSink,
    ) -> Result<()> {
        if let HitRegion::WindowClient {
            id,
            local_col,
            local_row,
        } = self.hit_test(mouse.column, mouse.row, area)
        {
            // Only stream passive hover motion (`DECSET 1003`) to the focused window so moving across
            // an unfocused pane never leaks stray SGR mouse coordinates into a background window.
            if matches!(mouse.kind, MouseEventKind::Moved)
                && self.snapshot.focused_window() != Some(id)
            {
                return Ok(());
            }
            if let Some(win) = self.window(id)
                && let Some(bytes) = encode_mouse_for_pane(mouse, local_col, local_row, &win.modes)
            {
                sink.send(&ClientMessage::PtyInput { id, data: bytes })?;
            }
        }
        Ok(())
    }

    fn register_double_click(&mut self, target: ClickTarget, point: (u16, u16)) -> bool {
        let now = Instant::now();
        let is_double = self.last_click.is_some_and(|(prev, (px, py), t)| {
            prev == target
                && point.0.abs_diff(px) <= 1
                && point.1.abs_diff(py) <= 1
                && now.duration_since(t) < Duration::from_millis(DOUBLE_CLICK_MS)
        });
        self.last_click = if is_double {
            None
        } else {
            Some((target, point, now))
        };
        is_double
    }

    /// Computes effective rects for the active dragged window plus any linked resize neighbors.
    fn collect_drag_rect_updates(&self, area: Rect) -> Vec<(crate::protocol::WindowId, RectDto)> {
        let Some(drag) = self.drag.as_ref() else {
            return Vec::new();
        };
        let primary_id = drag.id();
        let linked_ids: Vec<_> = match drag {
            DragState::Resize { linked, .. } => linked.iter().map(|n| n.id).collect(),
            DragState::Move { .. } => Vec::new(),
        };
        let mut updates = Vec::with_capacity(1 + linked_ids.len());
        if let Some(win) = self.window(primary_id) {
            updates.push((primary_id, self.effective_rect(win, area)));
        }
        for neighbor_id in linked_ids {
            if let Some(win) = self.window(neighbor_id) {
                updates.push((neighbor_id, self.effective_rect(win, area)));
            }
        }
        updates
    }

    fn dock_anchor_x(&self, action: DockItemAction) -> u16 {
        self.dock_items
            .iter()
            .find(|i| i.action == action)
            .map(|i| i.x)
            .unwrap_or(1)
    }

    /// Identifies the chrome element under a point so hover redraws only when it changes.
    pub(crate) fn chrome_hover_target(
        &self,
        area: Rect,
        point: Option<(u16, u16)>,
    ) -> Option<ChromeHoverTarget> {
        let (x, y) = point?;
        if x >= area.width || y >= area.height {
            return None;
        }
        match self.hit_test(x, y, area) {
            HitRegion::Dock(action) => Some(ChromeHoverTarget::Dock(action)),
            HitRegion::WindowClose(id) => Some(ChromeHoverTarget::WindowClose(id)),
            HitRegion::WindowMinimize(id) => Some(ChromeHoverTarget::WindowMinimize(id)),
            HitRegion::WindowMaximize(id) => Some(ChromeHoverTarget::WindowMaximize(id)),
            HitRegion::WindowTitleBar(id) => self.window(id).and_then(|win| {
                let rect = self.effective_rect(win, area);
                let right = rect.x.saturating_add(rect.width).min(area.width);
                let width = right.saturating_sub(rect.x);
                let clipped = RectDto { width, ..rect };
                if let Some((start, end)) = button_cluster_span(clipped, NATIVE_BUTTON_STYLE)
                    && y == rect.y
                    && x >= start
                    && x <= end
                {
                    return Some(ChromeHoverTarget::WindowControlCluster(id));
                }
                let pill =
                    window_title_pill_layout(win, rect.x, right, width, NATIVE_BUTTON_STYLE)?;
                (y == rect.y && x >= pill.pill_x && x < pill.pill_end)
                    .then_some(ChromeHoverTarget::WindowTitleText(id))
            }),
            HitRegion::WindowScrollReset(id) => Some(ChromeHoverTarget::WindowScrollReset(id)),
            HitRegion::WindowResizeEdge { id, edges } => {
                Some(ChromeHoverTarget::WindowResizeEdge(id, edges))
            }
            HitRegion::DesktopHint(action) => Some(ChromeHoverTarget::DesktopHint(action)),
            HitRegion::WindowClient { .. } | HitRegion::DesktopBackground => None,
        }
    }
}
