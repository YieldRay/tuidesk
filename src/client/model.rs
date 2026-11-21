//! UI model types: hit regions, menus, dialogs, resize edges, and keyboard-routing states.

use crate::client::text::display_width;
use crate::protocol::{DOCK_HEIGHT, RectDto, SpaceId, WindowId};
use ratatui::layout::Rect;

/// Window control placement follows the host platform's desktop convention.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonStyle {
    /// macOS: red/yellow/green circles on the left, ordered close/minimize/maximize.
    Mac,
    /// Windows: minimize/maximize/close glyphs on the right.
    Windows,
}

pub const NATIVE_BUTTON_STYLE: ButtonStyle = if cfg!(windows) {
    ButtonStyle::Windows
} else {
    ButtonStyle::Mac
};

/// Screen columns of the `(minimize, maximize, close)` buttons, or `None` when the
/// window is too narrow to host them.
pub fn button_columns(rect: RectDto, style: ButtonStyle) -> Option<(u16, u16, u16)> {
    if rect.width < 12 {
        return None;
    }
    let right = rect.x.saturating_add(rect.width).saturating_sub(1);
    Some(match style {
        ButtonStyle::Mac => (rect.x + 4, rect.x + 6, rect.x + 2),
        ButtonStyle::Windows => (right - 6, right - 4, right - 2),
    })
}

/// Which edges of a window are being dragged during a resize operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ResizeEdges {
    pub(crate) left: bool,
    pub(crate) right: bool,
    pub(crate) top: bool,
    pub(crate) bottom: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HitRegion {
    DockMenuButton,
    DockSpaceChip(SpaceId),
    DockNewSpace,
    DockWindowItem(WindowId),
    WindowClose(WindowId),
    WindowMinimize(WindowId),
    WindowMaximize(WindowId),
    WindowTitleBar(WindowId),
    WindowResizeEdge {
        id: WindowId,
        edges: ResizeEdges,
    },
    WindowClient {
        id: WindowId,
        local_col: u16,
        local_row: u16,
    },
    DesktopHint(HintAction),
    DesktopBackground,
}

/// Identifies a hoverable UI chrome element so mouse motion only triggers a redraw on transitions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChromeHoverTarget {
    WindowClose(WindowId),
    WindowMinimize(WindowId),
    WindowMaximize(WindowId),
    DockMenu,
    DockSpace(SpaceId),
    DockNewSpace,
    DockWindow(WindowId),
    DesktopHint(HintAction),
}

/// Clickable actions offered by the empty-desktop keyboard card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HintAction {
    NewWindow,
    OpenMenu,
    Detach,
    SelectWindow,
    ActivateWindow,
    CloseSelected,
    NextSpace,
}

#[derive(Debug, Clone)]
pub(crate) struct HintRow {
    pub(crate) y: u16,
    pub(crate) key: &'static str,
    pub(crate) label: &'static str,
    pub(crate) action: HintAction,
}

#[derive(Debug, Clone)]
pub(crate) struct HintCard {
    pub(crate) x: u16,
    pub(crate) y: u16,
    pub(crate) width: u16,
    pub(crate) height: u16,
    pub(crate) footer: &'static str,
    pub(crate) key_width: u16,
    pub(crate) rows: Vec<HintRow>,
}

impl HintCard {
    pub(crate) fn action_at(&self, col: u16, row: u16) -> Option<HintAction> {
        if col <= self.x
            || col >= self.x.saturating_add(self.width).saturating_sub(1)
            || row <= self.y
            || row >= self.y.saturating_add(self.height).saturating_sub(1)
        {
            return None;
        }
        self.rows
            .iter()
            .find(|entry| entry.y == row)
            .map(|entry| entry.action)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DockItemBounds {
    pub(crate) x: u16,
    pub(crate) width: u16,
    pub(crate) action: DockItemAction,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DockItemAction {
    Menu,
    Space(SpaceId),
    NewSpace,
    Window(WindowId),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MenuKind {
    /// Menu opened from the bottom-left dock button.
    Main,
    /// Context menu for empty desktop space (right click).
    Desktop,
    /// Context menu for a window pill in the dock.
    WindowPill(WindowId),
    /// Context menu for a window title bar.
    WindowTitle(WindowId),
    /// Context menu for a space chip in the dock.
    SpaceChip(SpaceId),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum MenuAction {
    NewWindowWithShell(String),
    NewWindowDefault,
    FocusWindow(WindowId),
    HideWindow(WindowId),
    ShowWindow(WindowId),
    MaximizeWindow(WindowId),
    RestoreWindow(WindowId),
    CloseWindow(WindowId),
    HideAllWindows,
    ShowAllWindows,
    FocusDesktop,
    NewSpace,
    NextSpace,
    PreviousSpace,
    SwitchSpace(SpaceId),
    MoveFocusedWindowToSpace(SpaceId),
    MoveWindowToSpace(WindowId, SpaceId),
    RenameSpace(SpaceId),
    CloseSpace(SpaceId),
    Detach,
    QuitAll,
}

#[derive(Debug, Clone)]
pub(crate) struct MenuItem {
    pub(crate) label: String,
    pub(crate) action: Option<MenuAction>,
    pub(crate) enabled: bool,
    pub(crate) danger: bool,
    pub(crate) separator_before: bool,
}

impl MenuItem {
    pub(crate) fn action(label: impl Into<String>, action: MenuAction) -> Self {
        Self {
            label: label.into(),
            action: Some(action),
            enabled: true,
            danger: false,
            separator_before: false,
        }
    }

    pub(crate) fn danger(mut self) -> Self {
        self.danger = true;
        self
    }

    pub(crate) fn disabled(mut self) -> Self {
        self.enabled = false;
        self
    }

    /// Inserts a horizontal divider line directly above this menu item.
    pub(crate) fn separator_before(mut self) -> Self {
        self.separator_before = true;
        self
    }

    pub(crate) fn header(label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            action: None,
            enabled: false,
            danger: false,
            separator_before: false,
        }
    }
}

/// Who owns the keyboard for the current UI state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KeyRoute {
    /// A confirmation dialog is modal.
    Dialog,
    /// An open menu consumes navigation keys.
    Menu,
    /// The space rename prompt is modal.
    Rename,
    /// No window is focused, so keys drive the desktop.
    Desktop,
    /// A focused window owns every keystroke.
    Window,
}

/// Inline editor for renaming a space.
#[derive(Debug, Clone)]
pub(crate) struct RenamePrompt {
    pub(crate) space: SpaceId,
    pub(crate) buffer: String,
}

impl RenamePrompt {
    pub(crate) fn insert(&mut self, c: char) {
        if self.buffer.chars().count() >= 12 {
            return;
        }
        self.buffer.push(c);
    }
}

/// What a confirmation dialog will terminate when accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ConfirmTarget {
    Window(WindowId),
    Space(SpaceId),
    /// Shut the daemon down, terminating every window in every space.
    QuitAll,
}

#[derive(Debug, Clone)]
pub(crate) struct ConfirmDialog {
    pub(crate) target: ConfirmTarget,
    pub(crate) heading: String,
    pub(crate) line_one: String,
    pub(crate) line_two: String,
    pub(crate) confirm_label: &'static str,
    pub(crate) x: u16,
    pub(crate) y: u16,
    pub(crate) width: u16,
    pub(crate) height: u16,
    pub(crate) selected: usize,
}

impl ConfirmDialog {
    pub(crate) const CANCEL: usize = 0;
    pub(crate) const CONFIRM: usize = 1;
    pub(crate) const HEIGHT: u16 = 9;

    pub(crate) fn centered(
        target: ConfirmTarget,
        heading: String,
        line_one: String,
        line_two: String,
        confirm_label: &'static str,
        preferred_width: u16,
        area: Rect,
    ) -> Self {
        let width = preferred_width.min(area.width.saturating_sub(4)).max(28);
        let desktop_h = area.height.saturating_sub(DOCK_HEIGHT);
        let x = area.width.saturating_sub(width) / 2;
        let y = desktop_h.saturating_sub(Self::HEIGHT) / 2;
        Self {
            target,
            heading,
            line_one,
            line_two,
            confirm_label,
            x,
            y,
            width,
            height: Self::HEIGHT,
            selected: Self::CANCEL,
        }
    }

    pub(crate) fn item_row(&self, index: usize) -> u16 {
        self.y + if index == Self::CANCEL { 6 } else { 7 }
    }

    pub(crate) fn contains(&self, x: u16, y: u16) -> bool {
        x >= self.x
            && x < self.x.saturating_add(self.width)
            && y >= self.y
            && y < self.y.saturating_add(self.height)
    }

    pub(crate) fn action_at(&self, x: u16, y: u16) -> Option<usize> {
        if !self.contains(x, y) {
            return None;
        }
        if y == self.item_row(Self::CANCEL) {
            Some(Self::CANCEL)
        } else if y == self.item_row(Self::CONFIRM) {
            Some(Self::CONFIRM)
        } else {
            None
        }
    }

    /// Re-fits the dialog into the current terminal area so a shrink while the dialog is open can
    /// never leave body text or buttons pointing outside the buffer.
    pub(crate) fn relayout(&mut self, area: Rect) {
        let desktop_h = area.height.saturating_sub(DOCK_HEIGHT);
        self.width = self
            .width
            .min(area.width.saturating_sub(2))
            .max(12.min(area.width));
        self.height = Self::HEIGHT.min(desktop_h.max(1));
        self.x = area.width.saturating_sub(self.width) / 2;
        self.y = desktop_h.saturating_sub(self.height) / 2;
    }
}

#[derive(Debug, Clone)]
pub(crate) struct MenuState {
    pub(crate) kind: MenuKind,
    pub(crate) x: u16,
    pub(crate) y: u16,
    pub(crate) width: u16,
    /// Outer height of the menu box including top and bottom borders.
    pub(crate) height: u16,
    /// First visible logical row index inside the menu body.
    pub(crate) scroll_offset: usize,
    pub(crate) items: Vec<MenuItem>,
    pub(crate) selected: Option<usize>,
}

/// One logical row inside a menu's scrollable body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MenuRow {
    Separator,
    Item(usize),
}

impl MenuState {
    /// Suppresses separators whenever the menu already uses section headers, or on headers
    /// themselves, so headers act as the sole section dividers.
    fn has_separator_before(items: &[MenuItem], index: usize) -> bool {
        if index == 0 {
            return false;
        }
        let has_headers = items.iter().any(|item| item.action.is_none());
        if has_headers {
            return false;
        }
        let item = &items[index];
        item.separator_before && item.action.is_some()
    }

    pub(crate) fn rows_for(items: &[MenuItem]) -> Vec<MenuRow> {
        let mut rows = Vec::with_capacity(items.len());
        for idx in 0..items.len() {
            if Self::has_separator_before(items, idx) {
                rows.push(MenuRow::Separator);
            }
            rows.push(MenuRow::Item(idx));
        }
        rows
    }

    pub(crate) fn rows(&self) -> Vec<MenuRow> {
        Self::rows_for(&self.items)
    }

    pub(crate) fn content_height(items: &[MenuItem]) -> u16 {
        Self::rows_for(items).len() as u16 + 2
    }

    pub(crate) fn compute_width(items: &[MenuItem], min: u16) -> u16 {
        let widest = items
            .iter()
            .map(|i| usize::from(display_width(&i.label)))
            .max()
            .unwrap_or(min as usize);
        (widest as u16 + 4).max(min)
    }

    pub(crate) fn height(&self) -> u16 {
        self.height
    }

    /// Number of interior rows visible simultaneously between the top and bottom borders.
    pub(crate) fn viewport_rows(&self) -> usize {
        self.height.saturating_sub(2) as usize
    }

    pub(crate) fn max_scroll(&self) -> usize {
        self.rows().len().saturating_sub(self.viewport_rows())
    }

    pub(crate) fn can_scroll_up(&self) -> bool {
        self.scroll_offset > 0
    }

    pub(crate) fn can_scroll_down(&self) -> bool {
        self.scroll_offset < self.max_scroll()
    }

    pub(crate) fn scroll_by(&mut self, delta: isize) {
        let max = self.max_scroll();
        let next = if delta < 0 {
            self.scroll_offset.saturating_sub(delta.unsigned_abs())
        } else {
            self.scroll_offset.saturating_add(delta as usize)
        };
        self.scroll_offset = next.min(max);
    }

    /// Logical row index of item `index` within `self.rows()`.
    pub(crate) fn logical_row_of(&self, index: usize) -> Option<usize> {
        self.rows()
            .iter()
            .position(|row| *row == MenuRow::Item(index))
    }

    /// Screen row for item `index` if it is currently inside the visible viewport.
    #[cfg(test)]
    pub(crate) fn visible_row_y(&self, index: usize) -> Option<u16> {
        let logical = self.logical_row_of(index)?;
        let rel = logical.checked_sub(self.scroll_offset)?;
        (rel < self.viewport_rows()).then_some(self.y + 1 + rel as u16)
    }

    /// Adjusts `scroll_offset` so `index` is inside the visible viewport.
    pub(crate) fn ensure_item_visible(&mut self, index: usize) {
        let viewport = self.viewport_rows();
        if viewport == 0 {
            self.scroll_offset = 0;
            return;
        }
        let Some(row) = self.logical_row_of(index) else {
            return;
        };
        if row < self.scroll_offset {
            self.scroll_offset = row;
        } else if row >= self.scroll_offset + viewport {
            self.scroll_offset = row + 1 - viewport;
        }
        self.scroll_offset = self.scroll_offset.min(self.max_scroll());
    }

    pub(crate) fn action_at(&self, col: u16, row: u16) -> Option<MenuAction> {
        let idx = self.item_at(col, row)?;
        let item = self.items.get(idx)?;
        if !item.enabled {
            return None;
        }
        item.action.clone()
    }

    pub(crate) fn contains(&self, col: u16, row: u16) -> bool {
        col >= self.x
            && col < self.x.saturating_add(self.width)
            && row >= self.y
            && row < self.y.saturating_add(self.height)
    }

    pub(crate) fn item_at(&self, col: u16, row: u16) -> Option<usize> {
        if col < self.x || col >= self.x.saturating_add(self.width) || row < self.y + 1 {
            return None;
        }
        let rel = (row - (self.y + 1)) as usize;
        if rel >= self.viewport_rows() {
            return None;
        }
        match self.rows().get(self.scroll_offset + rel) {
            Some(MenuRow::Item(idx)) => Some(*idx),
            _ => None,
        }
    }

    /// Re-fits the menu within the current terminal area and clamps `scroll_offset`.
    pub(crate) fn relayout(&mut self, area: Rect) {
        let max_y = area.height.saturating_sub(DOCK_HEIGHT);
        self.width = self
            .width
            .min(area.width.saturating_sub(2))
            .max(12.min(area.width));
        let desired_h = Self::content_height(&self.items);
        self.height = desired_h.min(max_y).max(3.min(max_y));
        self.x = self.x.min(area.width.saturating_sub(self.width));
        self.y = self.y.min(max_y.saturating_sub(self.height));
        self.scroll_offset = self.scroll_offset.min(self.max_scroll());
        if let Some(sel) = self.selected {
            self.ensure_item_visible(sel);
        }
    }
}
