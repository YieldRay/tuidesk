//! `ClientApp`: client-side state machine owning modal routing, hit-testing, input, menus,
//! and producing a read-only `RenderView` for the renderer.

mod keyboard;
mod menus;
mod mouse;

use crate::client::clipboard::PaneSelection;
use crate::client::dock::{DOCK_SPACE_COLS, DOCK_TITLE_COLS, layout_dock_items};
use crate::client::geometry::{
    LinkedNeighbor, clamp_linked_resize_delta, compute_resized_rect, compute_unmaximized_drag_rect,
    detect_snap_slot,
};
#[cfg(test)]
use crate::client::model::ConfirmDialog;
use crate::client::model::{
    ButtonStyle, ChromeHoverTarget, ConfirmTarget, DockItemAction, DockItemBounds, HintCard,
    HitRegion, KeyRoute, MenuKind, MenuState, MessageSink, Modal, NATIVE_BUTTON_STYLE, PrefixBadge,
    PrefixKey, RenamePrompt, RenderView, RenderWindowView, ResizeEdges, Tooltip, button_columns,
    layout_hint_card, scrollback_badge_layout, window_title_pill_layout,
};
use crate::client::text::{display_width, single_line, truncate_display_width};
use crate::client::{CHROME_TOP, PENDING_GRACE};
use crate::protocol::{
    ClientMessage, CursorStyle, DOCK_HEIGHT, RectDto, SessionSnapshot, SnapSlot, SpaceId,
    SpaceSnapshot, WindowId, WindowSnapshot,
};
use anyhow::Result;
use ratatui::layout::Rect;
use std::collections::HashMap;
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub(super) enum DragState {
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
    pub(super) fn id(&self) -> WindowId {
        match self {
            Self::Move { id, .. } | Self::Resize { id, .. } => *id,
        }
    }

    pub(super) fn moved(&self) -> bool {
        match self {
            Self::Move { moved, .. } | Self::Resize { moved, .. } => *moved,
        }
    }

    pub(super) fn is_resizing(&self) -> bool {
        matches!(self, Self::Resize { .. })
    }

    pub(super) fn start_point(&self) -> (u16, u16) {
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

    pub(super) fn mark_moved_if(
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
pub(super) struct PendingRect {
    pub(super) rect: RectDto,
    pub(super) set_at: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ClickTarget {
    TitleBar(WindowId),
    Desktop,
    Pane(WindowId),
}

/// Dwell state for the hover tooltip that reveals clipped or icon-only chrome labels.
#[derive(Debug, Clone, Copy)]
struct HoverReveal {
    target: ChromeHoverTarget,
    since: Instant,
    ready: bool,
}

const HOVER_TOOLTIP_DELAY: Duration = Duration::from_millis(350);

pub struct ClientApp {
    pub(crate) snapshot: SessionSnapshot,
    cwd: Option<String>,
    drag: Option<DragState>,
    selection: Option<PaneSelection>,
    pending_clipboard: Vec<(String, String)>,
    pending_rects: HashMap<WindowId, PendingRect>,
    modal: Option<Modal>,
    desktop_selected: Option<WindowId>,
    hover_point: Option<(u16, u16)>,
    hover_reveal: Option<HoverReveal>,
    last_click: Option<(ClickTarget, (u16, u16), Instant)>,
    dock_items: Vec<DockItemBounds>,
    status_notice: Option<(String, Instant)>,
    prefix_key: PrefixKey,
    prefix_enabled: bool,
    prefix_armed: bool,
    should_detach: bool,
    quit_daemon: bool,
    last_live_resize: Option<Instant>,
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
            modal: None,
            desktop_selected: None,
            hover_point: None,
            hover_reveal: None,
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

    // -- narrow runtime interface -------------------------------------------

    pub(crate) fn should_detach(&self) -> bool {
        self.should_detach
    }

    pub(crate) fn should_quit_daemon(&self) -> bool {
        self.quit_daemon
    }

    pub(crate) fn request_detach(&mut self) {
        self.should_detach = true;
    }

    pub(crate) fn queue_clipboard(&mut self, target: String, data: String) {
        self.pending_clipboard.push((target, data));
    }

    pub(crate) fn flush_clipboard(&mut self, writer: &mut impl std::io::Write) {
        if self.pending_clipboard.is_empty() {
            return;
        }
        for (target, data) in self.pending_clipboard.drain(..) {
            let _ = crate::client::clipboard::write_osc52(writer, &target, &data);
        }
    }

    pub(crate) fn set_status_notice(&mut self, msg: String, ttl: Duration) {
        self.status_notice = Some((msg, Instant::now() + ttl));
    }

    pub(crate) fn clear_expired_notice(&mut self) -> bool {
        if let Some((_, expires)) = &self.status_notice
            && Instant::now() >= *expires
        {
            self.status_notice = None;
            return true;
        }
        false
    }

    pub(crate) fn next_wakeup_timeout(&self) -> Option<Duration> {
        let now = Instant::now();
        let notice = self
            .status_notice
            .as_ref()
            .map(|(_, exp)| exp.saturating_duration_since(now));
        let tooltip = self
            .hover_tooltip_deadline()
            .map(|deadline| deadline.saturating_duration_since(now));
        match (notice, tooltip) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    pub(crate) fn hover_tooltip_deadline(&self) -> Option<Instant> {
        self.hover_reveal
            .filter(|state| !state.ready)
            .map(|state| state.since + HOVER_TOOLTIP_DELAY)
    }

    fn hover_effects_allowed(&self) -> bool {
        self.modal.is_none() && self.drag.is_none()
    }

    fn current_reveal_target(&self, area: Rect) -> Option<ChromeHoverTarget> {
        if !self.hover_effects_allowed() {
            return None;
        }
        self.chrome_hover_target(area, self.hover_point)
            .filter(|target| self.reveal_tooltip(area, *target).is_some())
    }

    fn track_hover_reveal(&mut self, area: Rect) {
        let target = self.current_reveal_target(area);
        if self.hover_reveal.map(|state| state.target) == target {
            return;
        }
        self.hover_reveal = target.map(|target| HoverReveal {
            target,
            since: Instant::now(),
            ready: false,
        });
    }

    /// Drops a tooltip when the layout moves a different element under the pointer.
    fn revalidate_hover_reveal(&mut self, area: Rect) {
        let Some(state) = self.hover_reveal else {
            return;
        };
        if self.current_reveal_target(area) != Some(state.target) {
            self.hover_reveal = None;
        }
    }

    /// Makes the hover tooltip visible once its dwell delay has elapsed.
    pub(crate) fn refresh_hover_tooltip(&mut self, area: Rect, now: Instant) -> bool {
        if !self.hover_effects_allowed() {
            self.hover_reveal = None;
            return false;
        }
        let Some(state) = self.hover_reveal else {
            return false;
        };
        if state.ready || now.saturating_duration_since(state.since) < HOVER_TOOLTIP_DELAY {
            return false;
        }
        if self.reveal_tooltip(area, state.target).is_none() {
            self.hover_reveal = None;
            return false;
        }
        if let Some(state) = &mut self.hover_reveal {
            state.ready = true;
        }
        true
    }

    pub(super) fn dismiss_hover_tooltip(&mut self) -> bool {
        self.hover_reveal.take().is_some_and(|state| state.ready)
    }

    fn dock_tooltip(&self, dock_y: u16, action: DockItemAction, text: String) -> Option<Tooltip> {
        let item = self.dock_items.iter().find(|item| item.action == action)?;
        Some(Tooltip {
            text,
            anchor: Rect::new(item.x, dock_y, item.width, 1),
        })
    }

    fn reveal_tooltip(&self, area: Rect, target: ChromeHoverTarget) -> Option<Tooltip> {
        match target {
            ChromeHoverTarget::Dock(action) => {
                let dock_y = area.height.checked_sub(DOCK_HEIGHT)?;
                let text = match action {
                    DockItemAction::Window(id) => {
                        let text = single_line(&self.window(id)?.title);
                        (usize::from(display_width(&text)) > DOCK_TITLE_COLS).then_some(text)?
                    }
                    DockItemAction::Space(id) => {
                        let text = single_line(&self.space_by_id(id)?.name);
                        (usize::from(display_width(&text)) > DOCK_SPACE_COLS).then_some(text)?
                    }
                    DockItemAction::Menu => "Menu".into(),
                    DockItemAction::NewSpace => "New space".into(),
                    DockItemAction::SpaceOverflow(count) => {
                        format!("{count} more space{}", if count == 1 { "" } else { "s" })
                    }
                    DockItemAction::WindowOverflow(count) => {
                        format!("{count} more window{}", if count == 1 { "" } else { "s" })
                    }
                };
                self.dock_tooltip(dock_y, action, text)
            }
            ChromeHoverTarget::WindowTitleText(id) => {
                let win = self.window(id)?;
                let rect = self.effective_rect(win, area);
                let right = rect.x.saturating_add(rect.width).min(area.width);
                let width = right.saturating_sub(rect.x);
                let pill =
                    window_title_pill_layout(win, rect.x, right, width, NATIVE_BUTTON_STYLE)?;
                if !pill.clipped {
                    return None;
                }
                Some(Tooltip {
                    text: pill.full_title,
                    anchor: Rect::new(
                        pill.pill_x,
                        rect.y,
                        pill.pill_end.saturating_sub(pill.pill_x),
                        1,
                    ),
                })
            }
            _ => None,
        }
    }

    fn visible_tooltip(&self, area: Rect) -> Option<Tooltip> {
        if !self.hover_effects_allowed() {
            return None;
        }
        let state = self.hover_reveal?;
        if !state.ready {
            return None;
        }
        self.reveal_tooltip(area, state.target)
    }

    pub(crate) fn desired_cursor_style(&self) -> CursorStyle {
        if self.modal.is_some() {
            return CursorStyle::Default;
        }
        self.focused_window()
            .filter(|w| {
                !w.minimized && !w.exited && !w.modes.hide_cursor && w.modes.scrollback == 0
            })
            .map(|w| w.modes.cursor_style)
            .unwrap_or(CursorStyle::Default)
    }

    /// Updates cached dock hit boxes for `area` and constructs a read-only `RenderView` for
    /// the renderer.
    pub(crate) fn prepare_render(&mut self, area: Rect) -> RenderView<'_> {
        self.dock_items = layout_dock_items(&self.snapshot, area);
        self.revalidate_hover_reveal(area);
        self.render_view(area)
    }

    /// Builds a read-only `RenderView` using the currently cached dock layout.
    pub(crate) fn render_view(&self, area: Rect) -> RenderView<'_> {
        let visible = self.visible_space_windows();
        let no_visible_windows = visible.is_empty();
        let hovered_resize = if self.hover_effects_allowed() {
            match self.chrome_hover_target(area, self.hover_point) {
                Some(ChromeHoverTarget::WindowResizeEdge(id, edges)) => Some((id, edges)),
                _ => None,
            }
        } else {
            None
        };

        let focused_id = self.snapshot.focused_window();
        let windows = visible
            .into_iter()
            .map(|win| {
                let selection = self.selection.filter(|sel| {
                    sel.window_id == win.id && (sel.anchor != sel.head || !sel.active)
                });
                RenderWindowView {
                    snapshot: win,
                    rect: self.effective_rect(win, area),
                    focused: focused_id == Some(win.id),
                    dragging: self.is_window_dragging(win.id),
                    resizing: self.is_window_resizing(win.id),
                    selection,
                }
            })
            .collect();

        let snap_preview = self.active_snap_preview(area).map(|target| {
            let (desktop_cols, desktop_rows) = self.effective_desktop_size(area);
            target.rect(desktop_cols, desktop_rows)
        });
        let hint_card = if no_visible_windows
            && !matches!(self.modal, Some(Modal::Menu(_) | Modal::Dialog(_)))
        {
            self.hint_card(area)
        } else {
            None
        };
        let prefix_badge = if self.prefix_armed {
            Some(PrefixBadge::Armed(self.prefix_key.caret_label()))
        } else if !self.prefix_enabled {
            Some(PrefixBadge::Raw)
        } else {
            None
        };
        let cursor_pos = self.cursor_position(area);

        RenderView {
            snapshot: &self.snapshot,
            dock_items: &self.dock_items,
            hover_point: self.hover_point,
            desktop_selected: self.desktop_selected,
            status_notice: self.status_notice.as_ref().map(|(msg, _)| msg.as_str()),
            prefix_badge,
            modal: self.modal.as_ref(),
            tooltip: self.visible_tooltip(area),
            hint_card,
            snap_preview,
            hovered_resize,
            windows,
            cursor_pos,
        }
    }

    fn cursor_position(&self, area: Rect) -> Option<(u16, u16)> {
        match &self.modal {
            Some(Modal::Rename(prompt)) => {
                let (x, y, width, _) = RenamePrompt::layout(area)?;
                let desktop_h = area.height.saturating_sub(DOCK_HEIGHT);
                let text_budget = width.saturating_sub(6) as usize;
                let shown = truncate_display_width(&prompt.buffer, text_budget);
                let cx = x + 4 + display_width(&shown);
                return (cx < x + width - 1 && y + 2 < desktop_h).then_some((cx, y + 2));
            }
            Some(Modal::Dialog(_) | Modal::Menu(_)) => return None,
            None => {}
        }
        let win = self.focused_window()?;
        if win.minimized || win.exited || win.modes.hide_cursor || win.modes.scrollback > 0 {
            return None;
        }
        let rect = self.effective_rect(win, area);
        let inner_w = rect.width.saturating_sub(2);
        let inner_h = rect.height.saturating_sub(CHROME_TOP + 1);
        if win.modes.cursor_col >= inner_w || win.modes.cursor_row >= inner_h {
            return None;
        }
        let cx = rect.x + 1 + win.modes.cursor_col;
        let cy = rect.y + CHROME_TOP + win.modes.cursor_row;
        (cx < area.width && cy < area.height.saturating_sub(DOCK_HEIGHT)).then_some((cx, cy))
    }

    // -- modal & state helpers ----------------------------------------------

    pub(super) fn toggle_prefix_shortcuts(&mut self) {
        self.prefix_enabled = !self.prefix_enabled;
        self.prefix_armed = false;
    }

    pub(super) fn disarm_prefix(&mut self) -> bool {
        std::mem::take(&mut self.prefix_armed)
    }

    pub(super) fn set_modal(&mut self, modal: Modal) {
        self.hover_reveal = None;
        self.modal = Some(modal);
    }

    pub(super) fn modal_menu(&self) -> Option<&MenuState> {
        match &self.modal {
            Some(Modal::Menu(menu)) => Some(menu),
            _ => None,
        }
    }

    pub(super) fn modal_menu_mut(&mut self) -> Option<&mut MenuState> {
        match &mut self.modal {
            Some(Modal::Menu(menu)) => Some(menu),
            _ => None,
        }
    }

    pub(crate) fn key_route(&self) -> KeyRoute {
        match &self.modal {
            Some(Modal::Dialog(_)) => KeyRoute::Dialog,
            Some(Modal::Rename(_)) => KeyRoute::Rename,
            Some(Modal::Menu(_)) => KeyRoute::Menu,
            None if self.focused_window().is_some() => KeyRoute::Window,
            None => KeyRoute::Desktop,
        }
    }

    pub(super) fn focused_window(&self) -> Option<&WindowSnapshot> {
        let active = self.snapshot.active_space;
        self.snapshot
            .focused_window()
            .and_then(|id| self.window(id))
            .filter(|w| !w.minimized && w.space == active)
    }

    /// Windows that belong to the active space, in snapshot order.
    pub(super) fn space_windows(&self) -> Vec<&WindowSnapshot> {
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

    pub(super) fn visible_space_windows(&self) -> Vec<&WindowSnapshot> {
        let mut windows: Vec<&WindowSnapshot> = self
            .space_windows()
            .into_iter()
            .filter(|w| !w.minimized)
            .collect();
        windows.sort_by_key(|w| w.z_order);
        windows
    }

    pub(super) fn window(&self, id: WindowId) -> Option<&WindowSnapshot> {
        self.snapshot.windows.iter().find(|w| w.id == id)
    }

    pub(super) fn space_by_id(&self, id: SpaceId) -> Option<&SpaceSnapshot> {
        self.snapshot.spaces.iter().find(|space| space.id == id)
    }

    pub(super) fn focused_on_other_space(&self, space: SpaceId) -> Option<WindowId> {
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
            self.modal = None;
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
        if let Some(drag) = &self.drag
            && self
                .window(drag.id())
                .is_none_or(|w| w.minimized || w.space != self.snapshot.active_space)
        {
            self.drag = None;
        }
        if let Some(DragState::Resize { linked, .. }) = &mut self.drag {
            let active_space = self.snapshot.active_space;
            linked.retain(|n| {
                self.snapshot
                    .windows
                    .iter()
                    .any(|w| w.id == n.id && !w.minimized && w.space == active_space)
            });
        }
        let modal_stale = match &self.modal {
            Some(Modal::Menu(m)) => self.menu_target_gone(m),
            Some(Modal::Dialog(dialog)) => !match dialog.target {
                ConfirmTarget::Window(id) => self.window(id).is_some(),
                ConfirmTarget::Space(id) => self.space_by_id(id).is_some(),
                ConfirmTarget::QuitAll => true,
            },
            Some(Modal::Rename(prompt)) => self.space_by_id(prompt.space).is_none(),
            None => false,
        };
        if modal_stale {
            self.modal = None;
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

    pub(super) fn is_window_dragging(&self, id: WindowId) -> bool {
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

    pub(super) fn is_window_resizing(&self, id: WindowId) -> bool {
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

    pub(super) fn effective_desktop_size(&self, area: Rect) -> (u16, u16) {
        let desktop_cols = if area.width > 0 {
            area.width
        } else {
            self.snapshot.desktop_cols
        };
        let desktop_rows = if area.height > 0 {
            area.height
        } else {
            self.snapshot.desktop_rows
        };
        (desktop_cols, desktop_rows)
    }

    pub(crate) fn effective_rect(&self, win: &WindowSnapshot, area: Rect) -> RectDto {
        if let (Some(drag), Some((mx, my))) = (&self.drag, self.hover_point) {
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
                    return HitRegion::Dock(item.action);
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
            let full_r = self.effective_rect(win, area);
            let right = full_r.x.saturating_add(full_r.width).min(area.width);
            let bottom = full_r.y.saturating_add(full_r.height).min(dock_y);
            if col < full_r.x || row < full_r.y || col >= right || row >= bottom {
                continue;
            }
            let r = RectDto {
                x: full_r.x,
                y: full_r.y,
                width: right.saturating_sub(full_r.x),
                height: bottom.saturating_sub(full_r.y),
            };

            let rx = col - r.x;
            let ry = row - r.y;
            let on_left = rx == 0;
            let on_right = col + 1 == right;
            let on_bottom = row + 1 == bottom;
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
                    full_r,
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

    // -- confirmation helpers shared by keyboard and mouse ------------------

    pub(crate) fn apply_confirm_target(&mut self, target: ConfirmTarget) -> Option<ClientMessage> {
        match target {
            ConfirmTarget::Window(id) => Some(ClientMessage::CloseWindow { id }),
            ConfirmTarget::Space(id) => Some(ClientMessage::CloseSpace { id }),
            ConfirmTarget::QuitAll => {
                self.quit_daemon = true;
                self.should_detach = true;
                None
            }
        }
    }

    pub(super) fn request_close_space(
        &mut self,
        id: SpaceId,
        area: Rect,
        sink: &impl MessageSink,
    ) -> Result<()> {
        let Some(space) = self.space_by_id(id) else {
            return Ok(());
        };
        if space.window_count == 0 {
            sink.send(&ClientMessage::CloseSpace { id })?;
        } else {
            self.open_close_space_dialog(id, area);
        }
        Ok(())
    }

    pub(super) fn request_close_window(
        &mut self,
        id: WindowId,
        area: Rect,
        sink: &impl MessageSink,
    ) -> Result<()> {
        let needs_confirmation = self.window(id).is_some_and(close_needs_confirmation);
        if needs_confirmation {
            self.open_confirm_dialog(id, area);
        } else {
            sink.send(&ClientMessage::CloseWindow { id })?;
        }
        Ok(())
    }

    // -- test inspection helpers --------------------------------------------

    #[cfg(test)]
    pub(crate) fn dock_items(&self) -> &[DockItemBounds] {
        &self.dock_items
    }

    #[cfg(test)]
    pub(crate) fn set_dock_items(&mut self, items: Vec<DockItemBounds>) {
        self.dock_items = items;
    }

    #[cfg(test)]
    pub(crate) fn close_dialog(&mut self) {
        if matches!(self.modal, Some(Modal::Dialog(_))) {
            self.modal = None;
        }
    }

    #[cfg(test)]
    pub(crate) fn close_rename(&mut self) {
        if matches!(self.modal, Some(Modal::Rename(_))) {
            self.modal = None;
        }
    }

    #[cfg(test)]
    pub(crate) fn has_pending_rect(&self, id: WindowId) -> bool {
        self.pending_rects.contains_key(&id)
    }

    #[cfg(test)]
    pub(crate) fn set_desktop_selected(&mut self, id: Option<WindowId>) {
        self.desktop_selected = id;
    }

    #[cfg(test)]
    pub(crate) fn desktop_selected(&self) -> Option<WindowId> {
        self.desktop_selected
    }

    #[cfg(test)]
    pub(crate) fn menu(&self) -> Option<&MenuState> {
        self.modal_menu()
    }

    #[cfg(test)]
    pub(crate) fn dialog(&self) -> Option<&ConfirmDialog> {
        match &self.modal {
            Some(Modal::Dialog(dialog)) => Some(dialog),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn rename(&self) -> Option<&RenamePrompt> {
        match &self.modal {
            Some(Modal::Rename(prompt)) => Some(prompt),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn selection(&self) -> Option<PaneSelection> {
        self.selection
    }

    #[cfg(test)]
    pub(crate) fn has_pending_rects(&self) -> bool {
        !self.pending_rects.is_empty()
    }

    #[cfg(test)]
    pub(crate) fn prefix_enabled(&self) -> bool {
        self.prefix_enabled
    }

    #[cfg(test)]
    pub(crate) fn pending_clipboard(&self) -> &[(String, String)] {
        &self.pending_clipboard
    }

    #[cfg(test)]
    pub(crate) fn clear_pending_clipboard(&mut self) {
        self.pending_clipboard.clear();
    }

    #[cfg(test)]
    pub(crate) fn prefix_armed(&self) -> bool {
        self.prefix_armed
    }
}

pub(crate) fn close_needs_confirmation(win: &WindowSnapshot) -> bool {
    win.busy && !win.exited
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
