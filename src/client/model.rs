//! UI model types: hit regions, menus, dialogs, and keyboard-routing states.

use super::*;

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

/// Screen columns of the (minimize, maximize, close) buttons, or `None` when the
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
        left: bool,
        right: bool,
        top: bool,
        bottom: bool,
    },
    WindowClient {
        id: WindowId,
        local_col: u16,
        local_row: u16,
    },
    DesktopHint(HintAction),
    DesktopBackground,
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
    pub y: u16,
    pub key: &'static str,
    pub label: &'static str,
    pub action: HintAction,
}

#[derive(Debug, Clone)]
pub(crate) struct HintCard {
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
    pub footer: &'static str,
    pub key_width: u16,
    pub rows: Vec<HintRow>,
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
    pub x: u16,
    pub width: u16,
    pub action: DockItemAction,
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
    /// macOS-style context menu for a window pill in the dock.
    WindowPill(WindowId),
    /// macOS-style context menu for a window title bar.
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
    pub label: String,
    pub action: Option<MenuAction>,
    pub enabled: bool,
    pub danger: bool,
    pub separator_after: bool,
}

impl MenuItem {
    pub(crate) fn action(label: impl Into<String>, action: MenuAction) -> Self {
        Self {
            label: label.into(),
            action: Some(action),
            enabled: true,
            danger: false,
            separator_after: false,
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

    pub(crate) fn separator(mut self) -> Self {
        self.separator_after = true;
        self
    }

    pub(crate) fn header(label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            action: None,
            enabled: false,
            danger: false,
            separator_after: false,
        }
    }
}

/// Modal confirmation shown before terminating a window with a running process.
/// Who owns the keyboard for the current UI state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KeyRoute {
    /// The close-confirmation dialog is modal.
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
    pub(crate) const CLOSE: usize = 1;
    pub(crate) const HEIGHT: u16 = 9;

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
        } else if y == self.item_row(Self::CLOSE) {
            Some(Self::CLOSE)
        } else {
            None
        }
    }

    /// Re-fits the dialog into the current terminal area so a shrink while the dialog is open can
    /// never leave body text / buttons pointing outside the buffer.
    pub(crate) fn relayout(&mut self, area: Rect) {
        let desktop_h = area.height.saturating_sub(DOCK_HEIGHT);
        self.width = self
            .width
            .min(area.width.saturating_sub(2))
            .max(12.min(area.width));
        self.height = Self::HEIGHT.min(desktop_h.max(1));
        self.x = self.x.min(area.width.saturating_sub(self.width));
        self.y = self.y.min(desktop_h.saturating_sub(self.height));
        if area.width >= self.width {
            self.x = area.width.saturating_sub(self.width) / 2;
        }
        if desktop_h >= self.height {
            self.y = desktop_h.saturating_sub(self.height) / 2;
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct MenuState {
    pub kind: MenuKind,
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub items: Vec<MenuItem>,
    pub selected: Option<usize>,
}

impl MenuState {
    pub(crate) fn height(&self) -> u16 {
        self.items.len() as u16 + 2
    }

    pub(crate) fn row_y(&self, index: usize) -> u16 {
        self.y + 1 + index as u16
    }

    pub(crate) fn action_at(&self, col: u16, row: u16) -> Option<MenuAction> {
        if col < self.x || col >= self.x + self.width || row < self.y {
            return None;
        }
        let rel = row.checked_sub(self.y + 1)? as usize;
        let item = self.items.get(rel)?;
        if !item.enabled {
            return None;
        }
        item.action.clone()
    }

    pub(crate) fn contains(&self, col: u16, row: u16) -> bool {
        col >= self.x
            && col < self.x.saturating_add(self.width)
            && row >= self.y
            && row < self.y.saturating_add(self.height())
    }

    pub(crate) fn item_at(&self, col: u16, row: u16) -> Option<usize> {
        if col < self.x || col >= self.x + self.width || row < self.y + 1 {
            return None;
        }
        let idx = (row - self.y - 1) as usize;
        (idx < self.items.len()).then_some(idx)
    }
}
