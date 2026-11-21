//! `ClientApp`: client-side state, snapshot reconciliation, hit-testing, and optimistic drag geometry.

use crate::client::clipboard::PaneSelection;
use crate::client::geometry::{
    LinkedNeighbor, clamp_linked_resize_delta, compute_resized_rect, compute_unmaximized_drag_rect,
    detect_snap_slot,
};
use crate::client::model::{
    ButtonStyle, ConfirmDialog, ConfirmTarget, DockItemAction, DockItemBounds, HintCard, HitRegion,
    KeyRoute, MenuKind, MenuState, NATIVE_BUTTON_STYLE, PrefixKey, RenamePrompt, ResizeEdges,
    button_columns, scrollback_badge_layout,
};
use crate::client::render::layout_hint_card;
use crate::client::{CHROME_TOP, PENDING_GRACE};
use crate::protocol::{
    ClientMessage, DOCK_HEIGHT, RectDto, SessionSnapshot, SnapSlot, SpaceId, SpaceSnapshot,
    WindowId, WindowSnapshot,
};
use ratatui::layout::Rect;
use std::collections::HashMap;
use std::time::Instant;

#[derive(Debug, Clone)]
pub(crate) enum DragState {
    Move {
        id: WindowId,
        start_mouse_x: u16,
        start_mouse_y: u16,
        orig_rect: RectDto,
        was_snapped_or_maximized: bool,
        restore_rect: Option<RectDto>,
        moved: bool,
    },
    Resize {
        id: WindowId,
        start_mouse_x: u16,
        start_mouse_y: u16,
        orig_rect: RectDto,
        edges: ResizeEdges,
        linked: Vec<LinkedNeighbor>,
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

    pub(crate) fn is_resizing(&self) -> bool {
        matches!(self, Self::Resize { .. })
    }

    pub(crate) fn start_point(&self) -> (u16, u16) {
        match self {
            Self::Move {
                start_mouse_x,
                start_mouse_y,
                ..
            }
            | Self::Resize {
                start_mouse_x,
                start_mouse_y,
                ..
            } => (*start_mouse_x, *start_mouse_y),
        }
    }

    pub(crate) fn mark_moved_if(
        &mut self,
        mouse_x: u16,
        mouse_y: u16,
        desktop_cols: u16,
        desktop_rows: u16,
    ) -> bool {
        let (sx, sy) = self.start_point();
        let moved = self.moved() || mouse_x != sx || mouse_y != sy;
        match self {
            Self::Move {
                start_mouse_x,
                start_mouse_y,
                orig_rect,
                was_snapped_or_maximized,
                restore_rect,
                moved: m,
                ..
            } => {
                if moved && *was_snapped_or_maximized {
                    // Restore to pre-maximize/pre-snap size anchored under the pointer on first motion.
                    *orig_rect = compute_unmaximized_drag_rect(
                        *restore_rect,
                        mouse_x,
                        mouse_y,
                        desktop_cols,
                        desktop_rows,
                    );
                    *start_mouse_x = mouse_x;
                    *start_mouse_y = mouse_y;
                    *was_snapped_or_maximized = false;
                }
                *m = moved;
            }
            Self::Resize { moved: m, .. } => *m = moved,
        }
        moved
    }
}

/// Local geometry the daemon has not confirmed yet. Keeping it authoritative until the daemon
/// echoes it avoids the visible "snap back to old position" flash on mouse release.
#[derive(Debug, Clone)]
pub(crate) struct PendingRect {
    pub(crate) rect: RectDto,
    pub(crate) set_at: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ClickTarget {
    TitleBar(WindowId),
    Desktop,
    Pane(WindowId),
}

pub struct ClientApp {
    pub snapshot: SessionSnapshot,
    pub(crate) cwd: Option<String>,
    pub(crate) drag: Option<DragState>,
    pub(crate) selection: Option<PaneSelection>,
    pub(crate) pending_clipboard: Vec<(String, String)>,
    pub(crate) pending_rects: HashMap<WindowId, PendingRect>,
    pub(crate) menu: Option<MenuState>,
    pub(crate) dialog: Option<ConfirmDialog>,
    pub(crate) rename: Option<RenamePrompt>,
    pub(crate) desktop_selected: Option<WindowId>,
    pub(crate) hover_point: Option<(u16, u16)>,
    pub(crate) last_click: Option<(ClickTarget, (u16, u16), Instant)>,
    pub(crate) dock_items: Vec<DockItemBounds>,
    pub(crate) status_notice: Option<(String, Instant)>,
    pub(crate) prefix_key: PrefixKey,
    pub(crate) prefix_enabled: bool,
    pub(crate) prefix_armed: bool,
    pub(crate) should_detach: bool,
    pub(crate) quit_daemon: bool,
    pub(crate) last_live_resize: Option<Instant>,
}

impl ClientApp {
    #[cfg(test)]
    pub(crate) fn new(snapshot: SessionSnapshot) -> Self {
        Self::with_options(snapshot, None, Some(PrefixKey::DEFAULT))
    }

    #[cfg(test)]
    pub(crate) fn with_cwd(snapshot: SessionSnapshot, cwd: Option<String>) -> Self {
        Self::with_options(snapshot, cwd, Some(PrefixKey::DEFAULT))
    }

    pub(crate) fn with_options(
        snapshot: SessionSnapshot,
        cwd: Option<String>,
        prefix: Option<PrefixKey>,
    ) -> Self {
        Self {
            snapshot,
            cwd,
            drag: None,
            selection: None,
            pending_clipboard: Vec::new(),
            pending_rects: HashMap::new(),
            menu: None,
            dialog: None,
            rename: None,
            desktop_selected: None,
            hover_point: None,
            last_click: None,
            dock_items: Vec::new(),
            status_notice: None,
            prefix_key: prefix.unwrap_or(PrefixKey::DEFAULT),
            prefix_enabled: prefix.is_some(),
            prefix_armed: false,
            should_detach: false,
            quit_daemon: false,
            last_live_resize: None,
        }
    }

    pub(crate) fn toggle_prefix_shortcuts(&mut self) {
        self.prefix_enabled = !self.prefix_enabled;
        self.prefix_armed = false;
    }

    pub(crate) fn disarm_prefix(&mut self) -> bool {
        std::mem::take(&mut self.prefix_armed)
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
            .and_then(|id| self.window(id))
    }

    /// Windows that belong to the active space, in snapshot order.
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

    pub(crate) fn space_by_id(&self, id: SpaceId) -> Option<&SpaceSnapshot> {
        self.snapshot.spaces.iter().find(|space| space.id == id)
    }

    pub(crate) fn focused_on_other_space(&self, space: SpaceId) -> Option<WindowId> {
        let focused = self.snapshot.focused_window()?;
        let win = self.window(focused)?;
        (win.space != space).then_some(focused)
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
            // The daemon elides unchanged grids; keep cached cells only when dimensions match.
            if win.cells.is_empty()
                && win.rows > 0
                && win.cols > 0
                && let Some(prev) = self.snapshot.windows.iter().find(|w| w.id == win.id)
                && prev.rows == win.rows
                && prev.cols == win.cols
                && !prev.cells.is_empty()
            {
                win.cells = prev.cells.clone();
            }
            if let Some(pending) = self.pending_rects.get(&win.id) {
                win.rect = pending.rect;
            }
        }
        let space_changed = snap.active_space != self.snapshot.active_space;
        let prev_focus = self.snapshot.focused_window();
        self.snapshot = snap;
        if space_changed || self.snapshot.focused_window() != prev_focus {
            self.prefix_armed = false;
        }
        if space_changed {
            self.desktop_selected = None;
            self.menu = None;
            self.dialog = None;
            self.rename = None;
            self.drag = None;
            self.selection = None;
        }
        if let Some(sel) = self.selection
            && self
                .window(sel.window_id)
                .is_none_or(|w| w.minimized || w.space != self.snapshot.active_space)
        {
            self.selection = None;
        }
        if self.menu.as_ref().is_some_and(|m| self.menu_target_gone(m)) {
            self.menu = None;
        }
        if let Some(dialog) = &self.dialog {
            let target_alive = match dialog.target {
                ConfirmTarget::Window(id) => self.window(id).is_some(),
                ConfirmTarget::Space(id) => self.space_by_id(id).is_some(),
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
            && self.space_by_id(prompt.space).is_none()
        {
            self.rename = None;
        }
    }

    fn menu_target_gone(&self, menu: &MenuState) -> bool {
        match menu.kind {
            MenuKind::Main | MenuKind::Desktop | MenuKind::Help => false,
            MenuKind::SpaceOverflow => self.snapshot.spaces.is_empty(),
            MenuKind::WindowOverflow => self.space_windows().is_empty(),
            MenuKind::SpaceChip(id) => self.space_by_id(id).is_none(),
            MenuKind::WindowPill(id) | MenuKind::WindowTitle(id) => self.window(id).is_none(),
        }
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

    pub(crate) fn is_window_dragging(&self, id: WindowId) -> bool {
        match &self.drag {
            Some(DragState::Move { id: drag_id, .. }) => *drag_id == id,
            Some(DragState::Resize {
                id: drag_id,
                linked,
                ..
            }) => *drag_id == id || linked.iter().any(|n| n.id == id),
            None => false,
        }
    }

    pub(crate) fn is_window_resizing(&self, id: WindowId) -> bool {
        match &self.drag {
            Some(DragState::Resize {
                id: drag_id,
                linked,
                ..
            }) => *drag_id == id || linked.iter().any(|n| n.id == id),
            _ => false,
        }
    }

    /// Active drag-to-edge snap preview slot while moving a window title bar.
    pub(crate) fn active_snap_preview(&self, area: Rect) -> Option<SnapSlot> {
        let Some(DragState::Move { moved: true, .. }) = self.drag else {
            return None;
        };
        let (mx, my) = self.hover_point?;
        let (desktop_cols, desktop_rows) = self.effective_desktop_size(area);
        detect_snap_slot(mx, my, desktop_cols, desktop_rows)
    }

    pub(crate) fn effective_desktop_size(&self, area: Rect) -> (u16, u16) {
        if area.width > 0 && area.height > 0 {
            (area.width, area.height)
        } else {
            (
                area.width.max(self.snapshot.desktop_cols),
                area.height.max(self.snapshot.desktop_rows),
            )
        }
    }

    pub(crate) fn effective_rect(&self, win: &WindowSnapshot, area: Rect) -> RectDto {
        if let Some(drag) = &self.drag
            && let Some((mx, my)) = self.hover_point
        {
            let (desktop_cols, desktop_rows) = self.effective_desktop_size(area);
            match drag {
                DragState::Move {
                    id,
                    start_mouse_x,
                    start_mouse_y,
                    orig_rect,
                    ..
                } if *id == win.id => {
                    let dx = mx as i32 - *start_mouse_x as i32;
                    let dy = my as i32 - *start_mouse_y as i32;
                    return RectDto {
                        x: (orig_rect.x as i32 + dx).max(0) as u16,
                        y: (orig_rect.y as i32 + dy).max(0) as u16,
                        width: orig_rect.width,
                        height: orig_rect.height,
                    }
                    .clamp_to_desktop(desktop_cols, desktop_rows);
                }
                DragState::Resize {
                    id,
                    start_mouse_x,
                    start_mouse_y,
                    orig_rect,
                    edges,
                    linked,
                    ..
                } => {
                    let raw_dx = mx as i32 - *start_mouse_x as i32;
                    let raw_dy = my as i32 - *start_mouse_y as i32;
                    let (dx, dy) = clamp_linked_resize_delta(
                        *orig_rect,
                        *edges,
                        linked,
                        raw_dx,
                        raw_dy,
                        desktop_cols,
                        desktop_rows,
                    );
                    if *id == win.id {
                        return compute_resized_rect(
                            *orig_rect,
                            dx,
                            dy,
                            *edges,
                            desktop_cols,
                            desktop_rows,
                        );
                    }
                    if let Some(neighbor) = linked.iter().find(|n| n.id == win.id) {
                        return compute_resized_rect(
                            neighbor.orig_rect,
                            dx,
                            dy,
                            neighbor.edges,
                            desktop_cols,
                            desktop_rows,
                        );
                    }
                }
                _ => {}
            }
        }
        win.rect
    }

    pub(crate) fn hint_card(&self, area: Rect) -> Option<HintCard> {
        let windows = self.space_windows();
        if windows.iter().any(|w| !w.minimized) {
            return None;
        }
        layout_hint_card(windows.is_empty(), self.desktop_selected.is_some(), area)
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
                        DockItemAction::SpaceOverflow(_) => HitRegion::DockSpaceOverflow,
                        DockItemAction::NewSpace => HitRegion::DockNewSpace,
                        DockItemAction::Window(id) => HitRegion::DockWindowItem(id),
                        DockItemAction::WindowOverflow(_) => HitRegion::DockWindowOverflow,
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
            let r = self.effective_rect(win, area);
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
                    edges: ResizeEdges {
                        left: on_left,
                        right: on_right,
                        top: true,
                        bottom: false,
                    },
                };
            }
            if on_bottom
                && let Some((_, start_x, end_x, badge_row)) = scrollback_badge_layout(
                    r,
                    win.modes.scrollback,
                    win.modes.scrollback_len,
                    area.width,
                    area.height,
                )
                && row == badge_row
                && col >= start_x
                && col < end_x
            {
                return HitRegion::WindowScrollReset(win.id);
            }
            if on_left || on_right || on_bottom {
                return HitRegion::WindowResizeEdge {
                    id: win.id,
                    edges: ResizeEdges {
                        left: on_left,
                        right: on_right,
                        top: false,
                        bottom: on_bottom,
                    },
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
        let id = self
            .desktop_selected
            .or_else(|| self.topmost_in_active_space())?;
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
