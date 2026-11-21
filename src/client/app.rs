//! `ClientApp`: client-side state, snapshot reconciliation, and optimistic drag geometry.

use super::*;

#[derive(Debug, Clone)]
pub(crate) enum DragState {
    Move {
        id: WindowId,
        start_mouse_x: u16,
        start_mouse_y: u16,
        orig_rect: RectDto,
        moved: bool,
    },
    Resize {
        id: WindowId,
        start_mouse_x: u16,
        start_mouse_y: u16,
        orig_rect: RectDto,
        left: bool,
        right: bool,
        top: bool,
        bottom: bool,
        moved: bool,
    },
}

impl DragState {
    pub(crate) fn id(&self) -> WindowId {
        match self {
            Self::Move { id, .. } | Self::Resize { id, .. } => *id,
        }
    }

    pub(crate) fn moved(&self) -> bool {
        match self {
            Self::Move { moved, .. } | Self::Resize { moved, .. } => *moved,
        }
    }
}

/// Local geometry the daemon has not confirmed yet. Keeping it authoritative until the daemon
/// echoes it avoids the visible "snap back to old position" flash on mouse release.
#[derive(Debug, Clone)]
pub(crate) struct PendingRect {
    pub(crate) rect: RectDto,
    pub(crate) set_at: Instant,
}

pub struct ClientApp {
    pub snapshot: SessionSnapshot,
    pub(crate) drag: Option<DragState>,
    pub(crate) pending_rects: std::collections::HashMap<WindowId, PendingRect>,
    pub(crate) menu: Option<MenuState>,
    pub(crate) dialog: Option<ConfirmDialog>,
    pub(crate) rename: Option<RenamePrompt>,
    pub(crate) desktop_selected: Option<WindowId>,
    pub(crate) hover_point: Option<(u16, u16)>,
    pub(crate) last_click: Option<(ClickTarget, Instant)>,
    pub dock_items: Vec<DockItemBounds>,
    pub(crate) status_notice: Option<(String, Instant)>,
    pub(crate) should_detach: bool,
    pub(crate) quit_daemon: bool,
    pub(crate) last_live_resize: Option<Instant>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ClickTarget {
    TitleBar(WindowId),
    Desktop,
}

impl ClientApp {
    pub(crate) fn new(snapshot: SessionSnapshot) -> Self {
        Self {
            snapshot,
            drag: None,
            pending_rects: Default::default(),
            menu: None,
            dialog: None,
            rename: None,
            desktop_selected: None,
            hover_point: None,
            last_click: None,
            dock_items: Vec::new(),
            status_notice: None,
            should_detach: false,
            quit_daemon: false,
            last_live_resize: None,
        }
    }

    pub(crate) fn key_route(&self) -> KeyRoute {
        if self.dialog.is_some() {
            KeyRoute::Dialog
        } else if self.rename.is_some() {
            KeyRoute::Rename
        } else if self.menu.is_some() {
            KeyRoute::Menu
        } else if self.focused_window().is_some() {
            KeyRoute::Window
        } else {
            KeyRoute::Desktop
        }
    }

    pub(crate) fn focused_window(&self) -> Option<&WindowSnapshot> {
        self.snapshot
            .focused_window()
            .and_then(|id| self.snapshot.windows.iter().find(|w| w.id == id))
    }

    /// Windows that belong to the active space, in id order.
    pub(crate) fn space_windows(&self) -> Vec<&WindowSnapshot> {
        let active = self.snapshot.active_space;
        self.snapshot
            .windows
            .iter()
            .filter(|w| w.space == active)
            .collect()
    }

    /// Topmost window in the active space only (never another space).
    pub(crate) fn topmost_in_active_space(&self) -> Option<WindowId> {
        self.space_windows()
            .into_iter()
            .max_by_key(|w| w.z_order)
            .map(|w| w.id)
    }

    pub(crate) fn visible_space_windows(&self) -> Vec<&WindowSnapshot> {
        let mut windows: Vec<&WindowSnapshot> = self
            .space_windows()
            .into_iter()
            .filter(|w| !w.minimized)
            .collect();
        windows.sort_by_key(|w| w.z_order);
        windows
    }

    pub(crate) fn window(&self, id: WindowId) -> Option<&WindowSnapshot> {
        self.snapshot.windows.iter().find(|w| w.id == id)
    }

    pub(crate) fn apply_snapshot(&mut self, mut snap: SessionSnapshot) {
        let now = Instant::now();
        // Resolve pending geometry against the daemon's rect *before* overriding it; comparing
        // against the patched rect would clear protection on the first stale frame and let the
        // next stale frame revert the drag.
        self.pending_rects.retain(|id, pending| {
            match snap.windows.iter().find(|w| w.id == *id) {
                Some(w) if w.rect == pending.rect => false, // daemon echoed our geometry
                Some(_) => now.duration_since(pending.set_at) <= PENDING_GRACE,
                None => false,
            }
        });
        for win in &mut snap.windows {
            // The daemon elides unchanged grids; keep the cells we already have.
            if win.cells.is_empty()
                && win.rows > 0
                && win.cols > 0
                && let Some(prev) = self.snapshot.windows.iter().find(|w| w.id == win.id)
                && !prev.cells.is_empty()
            {
                win.cells = prev.cells.clone();
            }
            if let Some(pending) = self.pending_rects.get(&win.id) {
                win.rect = pending.rect;
            }
        }
        let space_changed = snap.active_space != self.snapshot.active_space;
        self.snapshot = snap;
        if space_changed {
            self.desktop_selected = None;
            self.menu = None;
            self.dialog = None;
            self.rename = None;
            self.drag = None;
        }
        if self.menu.as_ref().is_some_and(|m| self.menu_window_gone(m)) {
            self.menu = None;
        }
        if let Some(dialog) = &self.dialog {
            let target_alive = match dialog.target {
                ConfirmTarget::Window(id) => self.snapshot.windows.iter().any(|w| w.id == id),
                ConfirmTarget::Space(id) => self.snapshot.spaces.iter().any(|s| s.id == id),
                ConfirmTarget::QuitAll => true,
            };
            if !target_alive {
                self.dialog = None;
            }
        }
        if let Some(id) = self.desktop_selected
            && !self
                .snapshot
                .windows
                .iter()
                .any(|w| w.id == id && w.space == self.snapshot.active_space)
        {
            self.desktop_selected = None;
        }
        if let Some(prompt) = &self.rename
            && !self
                .snapshot
                .spaces
                .iter()
                .any(|space| space.id == prompt.space)
        {
            self.rename = None;
        }
    }

    pub(crate) fn menu_window_gone(&self, menu: &MenuState) -> bool {
        let id = match menu.kind {
            MenuKind::Main | MenuKind::Desktop => return false,
            MenuKind::SpaceChip(id) => {
                return !self.snapshot.spaces.iter().any(|space| space.id == id);
            }
            MenuKind::WindowPill(id) | MenuKind::WindowTitle(id) => id,
        };
        !self.snapshot.windows.iter().any(|w| w.id == id)
    }

    pub(crate) fn set_local_rect(&mut self, id: WindowId, rect: RectDto) {
        if let Some(win) = self.snapshot.windows.iter_mut().find(|w| w.id == id) {
            win.rect = rect;
        }
        self.pending_rects.insert(
            id,
            PendingRect {
                rect,
                set_at: Instant::now(),
            },
        );
    }

    pub(crate) fn effective_rect(&self, win: &WindowSnapshot) -> RectDto {
        if let Some(drag) = &self.drag
            && drag.id() == win.id
            && let Some((mx, my)) = self.hover_point
        {
            match *drag {
                DragState::Move {
                    start_mouse_x,
                    start_mouse_y,
                    orig_rect,
                    ..
                } => {
                    let dx = mx as i32 - start_mouse_x as i32;
                    let dy = my as i32 - start_mouse_y as i32;
                    return clamp_client_rect(
                        RectDto {
                            x: (orig_rect.x as i32 + dx).max(0) as u16,
                            y: (orig_rect.y as i32 + dy).max(0) as u16,
                            width: orig_rect.width,
                            height: orig_rect.height,
                        },
                        self.snapshot.desktop_cols,
                        self.snapshot.desktop_rows,
                    );
                }
                DragState::Resize {
                    start_mouse_x,
                    start_mouse_y,
                    orig_rect,
                    left,
                    right,
                    top,
                    bottom,
                    ..
                } => {
                    return compute_resized_rect(
                        orig_rect,
                        mx as i32 - start_mouse_x as i32,
                        my as i32 - start_mouse_y as i32,
                        left,
                        right,
                        top,
                        bottom,
                        self.snapshot.desktop_cols,
                        self.snapshot.desktop_rows,
                    );
                }
            }
        }
        win.rect
    }

    pub(crate) fn hint_card(&self, area: Rect) -> Option<HintCard> {
        let windows = self.space_windows();
        if windows.iter().any(|w| !w.minimized) {
            return None;
        }
        layout_hint_card(windows.is_empty(), self.snapshot.spaces.len() > 1, area)
    }

    pub(crate) fn hit_test(&self, col: u16, row: u16, area: Rect) -> HitRegion {
        self.hit_test_with_style(col, row, area, NATIVE_BUTTON_STYLE)
    }

    pub(crate) fn hit_test_with_style(
        &self,
        col: u16,
        row: u16,
        area: Rect,
        style: ButtonStyle,
    ) -> HitRegion {
        let dock_y = area.height.saturating_sub(DOCK_HEIGHT);
        if row >= dock_y {
            for item in &self.dock_items {
                if col >= item.x && col < item.x.saturating_add(item.width) {
                    return match item.action {
                        DockItemAction::Menu => HitRegion::DockMenuButton,
                        DockItemAction::Space(id) => HitRegion::DockSpaceChip(id),
                        DockItemAction::NewSpace => HitRegion::DockNewSpace,
                        DockItemAction::Window(id) => HitRegion::DockWindowItem(id),
                    };
                }
            }
            return HitRegion::DesktopBackground;
        }

        if let Some(card) = self.hint_card(area)
            && let Some(action) = card.action_at(col, row)
        {
            return HitRegion::DesktopHint(action);
        }

        let mut visible = self.visible_space_windows();
        visible.sort_by_key(|a| std::cmp::Reverse(a.z_order));

        for win in visible {
            let r = self.effective_rect(win);
            if col < r.x
                || row < r.y
                || col >= r.x.saturating_add(r.width)
                || row >= r.y.saturating_add(r.height)
            {
                continue;
            }

            let rx = col - r.x;
            let ry = row - r.y;
            let on_left = rx == 0;
            let on_right = col + 1 == r.x.saturating_add(r.width);
            let on_bottom = row + 1 == r.y.saturating_add(r.height);

            let on_top = ry == 0;
            if on_top && (on_left || on_right) {
                return HitRegion::WindowResizeEdge {
                    id: win.id,
                    left: on_left,
                    right: on_right,
                    top: true,
                    bottom: false,
                };
            }
            if on_left || on_right || on_bottom {
                return HitRegion::WindowResizeEdge {
                    id: win.id,
                    left: on_left,
                    right: on_right,
                    top: false,
                    bottom: on_bottom,
                };
            }
            if on_top {
                if let Some((min_col, max_col, close_col)) = button_columns(r, style) {
                    if col == close_col {
                        return HitRegion::WindowClose(win.id);
                    }
                    if col == min_col {
                        return HitRegion::WindowMinimize(win.id);
                    }
                    if col == max_col {
                        return HitRegion::WindowMaximize(win.id);
                    }
                }
                return HitRegion::WindowTitleBar(win.id);
            }

            return HitRegion::WindowClient {
                id: win.id,
                local_col: rx.saturating_sub(1),
                local_row: ry.saturating_sub(CHROME_TOP),
            };
        }

        HitRegion::DesktopBackground
    }

    // -- menus ---------------------------------------------------------------

    pub(crate) fn session_menu_items(&self) -> Vec<MenuItem> {
        let shells = self.snapshot.available_shells.clone();
        let default_shell = std::env::var("SHELL").ok();
        let mut items = vec![MenuItem::header("New Window")];
        for (idx, shell) in shells.iter().enumerate() {
            let is_default = idx == 0
                && default_shell
                    .as_deref()
                    .map(|s| s.trim() == shell.path || s.trim().is_empty())
                    .unwrap_or(true);
            let label = if is_default {
                format!("  {}  (default)", shell.name)
            } else {
                format!("  {}", shell.name)
            };
            items.push(MenuItem::action(
                label,
                MenuAction::NewWindowWithShell(shell.path.clone()),
            ));
        }
        if shells.is_empty() {
            items.push(MenuItem::action(
                "  Default shell",
                MenuAction::NewWindowDefault,
            ));
        }
        items.push(MenuItem::header("Spaces"));
        items.push(MenuItem::action("  New space", MenuAction::NewSpace));
        if self.snapshot.spaces.len() > 1 {
            items.push(MenuItem::action("  Next space", MenuAction::NextSpace));
            items.push(MenuItem::action("  Previous space", MenuAction::PreviousSpace).separator());
        }
        if let Some(focused) = self.snapshot.focused_window()
            && let Some(win) = self.window(focused)
        {
            let others: Vec<&SpaceSnapshot> = self
                .snapshot
                .spaces
                .iter()
                .filter(|space| space.id != win.space)
                .take(5)
                .collect();
            for space in others {
                items.push(MenuItem::action(
                    format!("  Move window to {}", truncate_chars(&space.name, 10)),
                    MenuAction::MoveWindowToSpace(focused, space.id),
                ));
            }
        }
        items.push(MenuItem::header("Windows"));
        items.push(MenuItem::action("  Show all windows", MenuAction::ShowAllWindows).separator());
        items.push(MenuItem::action(
            "  Hide all windows",
            MenuAction::HideAllWindows,
        ));
        items.push(MenuItem::action(
            "  Focus desktop",
            MenuAction::FocusDesktop,
        ));
        items.push(MenuItem::header("Session"));
        items.push(MenuItem::action(
            "  Detach (keep running)",
            MenuAction::Detach,
        ));
        items.push(
            MenuItem::action("  Quit and close all", MenuAction::QuitAll)
                .danger()
                .separator(),
        );
        items
    }

    pub(crate) fn open_menu(
        &mut self,
        kind: MenuKind,
        items: Vec<MenuItem>,
        anchor: (u16, u16),
        area: Rect,
    ) {
        let width = menu_width(&items, 26)
            .min(area.width.saturating_sub(2))
            .max(12);
        let height = items.len() as u16 + 2;
        let max_x = area.width.saturating_sub(width);
        let max_y = area
            .height
            .saturating_sub(DOCK_HEIGHT)
            .saturating_sub(height);
        self.menu = Some(MenuState {
            kind,
            x: anchor.0.min(max_x),
            y: anchor.1.min(max_y),
            width,
            items,
            selected: None,
        });
    }

    pub(crate) fn open_main_menu(&mut self, area: Rect) {
        let items = self.session_menu_items();
        let height = items.len() as u16 + 2;
        let anchor = (1, area.height.saturating_sub(DOCK_HEIGHT + height));
        self.open_menu(MenuKind::Main, items, anchor, area);
    }

    pub(crate) fn open_desktop_menu(&mut self, area: Rect, at: (u16, u16)) {
        let items = self.session_menu_items();
        self.open_menu(MenuKind::Desktop, items, at, area);
    }

    pub(crate) fn space_by_id(&self, id: SpaceId) -> Option<&SpaceSnapshot> {
        self.snapshot.spaces.iter().find(|space| space.id == id)
    }

    pub(crate) fn focused_on_other_space(&self, space: SpaceId) -> Option<WindowId> {
        let focused = self.snapshot.focused_window()?;
        let win = self.window(focused)?;
        (win.space != space).then_some(focused)
    }

    pub(crate) fn open_space_menu(&mut self, id: SpaceId, area: Rect, anchor_x: u16) {
        let Some(space) = self.space_by_id(id) else {
            return;
        };
        let active = self.snapshot.active_space == id;
        let mut items = vec![MenuItem::header(truncate_chars(&space.name, 12))];
        if !active {
            items.push(MenuItem::action(
                "  Switch to this space",
                MenuAction::SwitchSpace(id),
            ));
        }
        items.push(MenuItem::action("  Rename…", MenuAction::RenameSpace(id)));
        if self.focused_on_other_space(id).is_some() {
            items.push(MenuItem::action(
                "  Move focused window here",
                MenuAction::MoveFocusedWindowToSpace(id),
            ));
        }
        let closable = self.snapshot.spaces.len() > 1;
        let close_item = MenuItem::action(
            if !closable {
                "  Close space (last one)".to_string()
            } else if space.window_count > 0 {
                format!("  Close space ({} windows)…", space.window_count)
            } else {
                "  Close space".to_string()
            },
            MenuAction::CloseSpace(id),
        )
        .danger()
        .separator();
        items.push(if closable {
            close_item
        } else {
            close_item.disabled()
        });

        let width = menu_width(&items, 26)
            .min(area.width.saturating_sub(2))
            .max(12);
        let height = items.len() as u16 + 2;
        let x = anchor_x.min(area.width.saturating_sub(width + 1));
        let y = area.height.saturating_sub(DOCK_HEIGHT + height);
        self.menu = Some(MenuState {
            kind: MenuKind::SpaceChip(id),
            x,
            y,
            width,
            items,
            selected: None,
        });
    }

    pub(crate) fn open_rename_prompt(&mut self, id: SpaceId) {
        let Some(space) = self.space_by_id(id) else {
            return;
        };
        self.rename = Some(RenamePrompt {
            space: id,
            buffer: space.name.clone(),
        });
        self.menu = None;
    }

    pub(crate) fn open_pill_menu(&mut self, id: WindowId, area: Rect, anchor_x: u16) {
        let Some(win) = self.snapshot.windows.iter().find(|w| w.id == id) else {
            return;
        };
        let mut items = vec![MenuItem::header(truncate_chars(&win.title, 24))];
        items.push(MenuItem::action("Focus", MenuAction::FocusWindow(id)));
        if win.minimized {
            items.push(MenuItem::action("Show", MenuAction::ShowWindow(id)));
        } else {
            items.push(MenuItem::action("Hide", MenuAction::HideWindow(id)));
        }
        if win.maximized {
            items.push(MenuItem::action("Restore", MenuAction::RestoreWindow(id)));
        } else {
            items.push(MenuItem::action("Maximize", MenuAction::MaximizeWindow(id)));
        }
        let other_spaces: Vec<&SpaceSnapshot> = self
            .snapshot
            .spaces
            .iter()
            .filter(|space| space.id != win.space)
            .collect();
        if !other_spaces.is_empty() {
            items.push(MenuItem::header("Move to space"));
            for space in other_spaces {
                items.push(MenuItem::action(
                    format!("  {}", truncate_chars(&space.name, 10)),
                    MenuAction::MoveWindowToSpace(id, space.id),
                ));
            }
        }
        items.push(
            MenuItem::action("Close", MenuAction::CloseWindow(id))
                .danger()
                .separator(),
        );

        let width = menu_width(&items, 24)
            .min(area.width.saturating_sub(2))
            .max(12);
        let height = items.len() as u16 + 2;
        let x = anchor_x.min(area.width.saturating_sub(width + 1));
        let y = area.height.saturating_sub(DOCK_HEIGHT + height);
        self.menu = Some(MenuState {
            kind: MenuKind::WindowPill(id),
            x,
            y,
            width,
            items,
            selected: None,
        });
    }

    /// Opens the window menu at the click point, one row lower so it hangs just
    /// below the title border instead of covering it.
    pub(crate) fn open_title_menu(&mut self, id: WindowId, area: Rect, at: (u16, u16)) {
        let Some(win) = self.snapshot.windows.iter().find(|w| w.id == id) else {
            return;
        };
        let mut items = vec![
            MenuItem::action("Hide", MenuAction::HideWindow(id)),
            if win.maximized {
                MenuItem::action("Restore", MenuAction::RestoreWindow(id))
            } else {
                MenuItem::action("Maximize", MenuAction::MaximizeWindow(id))
            },
            MenuItem::action("Close", MenuAction::CloseWindow(id))
                .danger()
                .separator(),
        ];
        let width = menu_width(&items, 20)
            .min(area.width.saturating_sub(2))
            .max(12);
        let height = items.len() as u16 + 2;
        let x = at.0.min(area.width.saturating_sub(width));
        let max_y = area
            .height
            .saturating_sub(DOCK_HEIGHT)
            .saturating_sub(height);
        let y = at.1.saturating_add(1).min(max_y);
        items.shrink_to_fit();
        self.menu = Some(MenuState {
            kind: MenuKind::WindowTitle(id),
            x,
            y,
            width,
            items,
            selected: None,
        });
    }

    pub(crate) fn open_confirm_dialog(&mut self, id: WindowId, area: Rect) {
        let Some(win) = self.window(id) else {
            return;
        };
        let width = 46.min(area.width.saturating_sub(4)).max(28);
        let desktop_h = area.height.saturating_sub(DOCK_HEIGHT);
        let x = area.width.saturating_sub(width) / 2;
        let y = desktop_h.saturating_sub(ConfirmDialog::HEIGHT) / 2;
        self.dialog = Some(ConfirmDialog {
            target: ConfirmTarget::Window(id),
            heading: format!(
                "Close \"{}\"?",
                truncate_chars(&win.title, width as usize - 10)
            ),
            line_one: "A process is still running in it.".to_string(),
            line_two: "Closing the window terminates it.".to_string(),
            confirm_label: "Close Anyway",
            x,
            y,
            width,
            height: ConfirmDialog::HEIGHT,
            selected: ConfirmDialog::CANCEL,
        });
        self.menu = None;
    }

    pub(crate) fn open_close_space_dialog(&mut self, id: SpaceId, area: Rect) {
        let Some(space) = self.space_by_id(id) else {
            return;
        };
        let width = 46.min(area.width.saturating_sub(4)).max(28);
        let desktop_h = area.height.saturating_sub(DOCK_HEIGHT);
        let x = area.width.saturating_sub(width) / 2;
        let y = desktop_h.saturating_sub(ConfirmDialog::HEIGHT) / 2;
        let windows = space.window_count;
        self.dialog = Some(ConfirmDialog {
            target: ConfirmTarget::Space(id),
            heading: format!(
                "Close space \"{}\"?",
                truncate_chars(&space.name, width as usize - 16)
            ),
            line_one: format!(
                "It holds {windows} window{}.",
                if windows == 1 { "" } else { "s" }
            ),
            line_two: "Closing the space terminates all of them.".to_string(),
            confirm_label: "Close Anyway",
            x,
            y,
            width,
            height: ConfirmDialog::HEIGHT,
            selected: ConfirmDialog::CANCEL,
        });
        self.menu = None;
    }

    pub(crate) fn open_quit_dialog(&mut self, area: Rect) {
        let windows = self.snapshot.windows.len();
        let spaces = self.snapshot.spaces.len();
        let width = 52.min(area.width.saturating_sub(4)).max(28);
        let desktop_h = area.height.saturating_sub(DOCK_HEIGHT);
        let x = area.width.saturating_sub(width) / 2;
        let y = desktop_h.saturating_sub(ConfirmDialog::HEIGHT) / 2;
        self.dialog = Some(ConfirmDialog {
            target: ConfirmTarget::QuitAll,
            heading: "Quit tuidesk?".to_string(),
            line_one: format!(
                "{spaces} space{} and {windows} window{} will close.",
                if spaces == 1 { "" } else { "s" },
                if windows == 1 { "" } else { "s" }
            ),
            line_two: "Every process in the session is terminated.".to_string(),
            confirm_label: "Quit Anyway",
            x,
            y,
            width,
            height: ConfirmDialog::HEIGHT,
            selected: ConfirmDialog::CANCEL,
        });
        self.menu = None;
    }

    pub(crate) fn desktop_cycle_selection(&mut self, delta: i32) {
        let mut ids: Vec<WindowId> = self.space_windows().iter().map(|w| w.id).collect();
        ids.sort_unstable();
        if ids.is_empty() {
            self.desktop_selected = None;
            return;
        }
        let current = self
            .desktop_selected
            .and_then(|id| ids.iter().position(|&candidate| candidate == id));
        let next = match current {
            Some(pos) => (pos as i32 + delta).rem_euclid(ids.len() as i32) as usize,
            None if delta >= 0 => 0,
            None => ids.len() - 1,
        };
        self.desktop_selected = Some(ids[next]);
    }

    pub(crate) fn desktop_activate(&self) -> Option<ClientMessage> {
        let id = self.desktop_selected.or_else(|| {
            self.space_windows()
                .into_iter()
                .max_by_key(|w| w.z_order)
                .map(|w| w.id)
        })?;
        let win = self.window(id)?;
        if win.minimized {
            Some(ClientMessage::SetMinimized {
                id,
                minimized: false,
            })
        } else {
            Some(ClientMessage::FocusWindow { id })
        }
    }

    pub(crate) fn close_menu(&mut self) {
        self.menu = None;
    }

    pub(crate) fn move_menu_selection(&mut self, delta: i32) {
        let Some(menu) = &mut self.menu else { return };
        let actionable: Vec<usize> = menu
            .items
            .iter()
            .enumerate()
            .filter(|(_, i)| i.enabled && i.action.is_some())
            .map(|(idx, _)| idx)
            .collect();
        if actionable.is_empty() {
            return;
        }
        let current_pos = menu
            .selected
            .and_then(|sel| actionable.iter().position(|&idx| idx == sel))
            .unwrap_or(if delta > 0 {
                actionable.len().wrapping_sub(1)
            } else {
                0
            });
        let next = if delta > 0 {
            (current_pos + 1) % actionable.len()
        } else if current_pos == 0 {
            actionable.len() - 1
        } else {
            current_pos - 1
        };
        menu.selected = Some(actionable[next]);
    }

    pub(crate) fn selected_action(&self) -> Option<MenuAction> {
        let menu = self.menu.as_ref()?;
        let sel = menu.selected?;
        menu.items.get(sel).and_then(|i| i.action.clone())
    }
}

/// Space reached by moving `delta` positions in the dock strip, wrapping around.
pub(crate) fn neighbouring_space(snapshot: &SessionSnapshot, delta: i32) -> Option<SpaceId> {
    let count = snapshot.spaces.len();
    if count == 0 {
        return None;
    }
    let current = snapshot
        .spaces
        .iter()
        .position(|space| space.id == snapshot.active_space)
        .unwrap_or(0);
    let next = (current as i32 + delta).rem_euclid(count as i32) as usize;
    Some(snapshot.spaces[next].id)
}

pub(crate) fn menu_width(items: &[MenuItem], min: u16) -> u16 {
    let widest = items
        .iter()
        .map(|i| i.label.chars().count())
        .max()
        .unwrap_or(min as usize);
    (widest as u16 + 4).max(min)
}

pub(crate) fn truncate_chars(text: &str, max: usize) -> String {
    let mut out: String = text.chars().take(max).collect();
    if text.chars().count() > max {
        out.push('…');
    }
    out
}
