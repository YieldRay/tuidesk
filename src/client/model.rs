//! UI model types: hit regions, menus, dialogs, resize edges, and keyboard-routing states.

use crate::client::text::{display_width, single_line, truncate_display_width, wrapped_line_count};
use crate::protocol::{DOCK_HEIGHT, RectDto, SnapSlot, SpaceId, WindowId, WindowSnapshot};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;
use std::str::FromStr;

/// Configurable tmux/screen-style prefix key for window shortcuts (`--prefix`).
///
/// Always stores an ASCII control letter (`'a'..='z'`), e.g. `Ctrl+B` or `Ctrl+A`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PrefixKey(char);

impl PrefixKey {
    pub const DEFAULT: Self = Self('b');

    pub(crate) fn matches(self, key: KeyEvent) -> bool {
        key.modifiers == KeyModifiers::CONTROL
            && matches!(key.code, KeyCode::Char(c) if c.to_ascii_lowercase() == self.0)
    }

    /// Raw control byte (`0x01..=0x1a`) forwarded when the user presses the prefix twice.
    pub(crate) fn control_byte(self) -> u8 {
        (self.0 as u8) - b'a' + 1
    }

    /// Compact dock label such as `^B`.
    pub(crate) fn caret_label(self) -> String {
        format!("^{}", self.0.to_ascii_uppercase())
    }

    /// Human-readable menu label such as `Ctrl+B`.
    pub(crate) fn display_label(self) -> String {
        format!("Ctrl+{}", self.0.to_ascii_uppercase())
    }
}

impl Default for PrefixKey {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl FromStr for PrefixKey {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let normalized = s.trim().to_ascii_lowercase();
        let rest = normalized
            .strip_prefix("ctrl-")
            .or_else(|| normalized.strip_prefix("ctrl+"))
            .or_else(|| normalized.strip_prefix("c-"))
            .or_else(|| normalized.strip_prefix('^'));
        if let Some(rest) = rest {
            let mut chars = rest.chars();
            if let (Some(c), None) = (chars.next(), chars.next())
                && c.is_ascii_lowercase()
            {
                return Ok(Self(c));
            }
        }
        Err(format!(
            "invalid prefix '{s}': expected 'ctrl-a'..'ctrl-z' (or '^b', 'c-a') or 'none'"
        ))
    }
}

/// Parsed `--prefix` CLI/env setting: either a specific control key or disabled (`none`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrefixSetting {
    Key(PrefixKey),
    None,
}

impl PrefixSetting {
    pub fn into_key(self) -> Option<PrefixKey> {
        match self {
            Self::Key(key) => Some(key),
            Self::None => None,
        }
    }
}

impl FromStr for PrefixSetting {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let normalized = s.trim().to_ascii_lowercase();
        if normalized == "none" || normalized == "off" {
            return Ok(Self::None);
        }
        PrefixKey::from_str(&normalized).map(Self::Key)
    }
}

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

/// Title text a window displays, sanitized to a single line with any exit annotation.
pub(crate) fn window_display_title(win: &WindowSnapshot) -> String {
    let clean = single_line(&win.title);
    if win.exited {
        match win.exit_code {
            Some(code) if code != 0 => format!("{clean} [exit {code}]"),
            _ => format!("{clean} [exited]"),
        }
    } else {
        clean
    }
}

/// Resolved layout of a window's top-border title pill, shared by rendering, hover detection,
/// and hover-reveal tooltips so their hit-boxes and truncation thresholds never drift.
pub(crate) struct WindowTitlePill {
    pub(crate) pill_x: u16,
    pub(crate) pill_end: u16,
    pub(crate) body: String,
    pub(crate) body_len: u16,
    pub(crate) full_title: String,
    pub(crate) clipped: bool,
}

/// Computes the exact rendered bounds and clipped state of `win`'s title pill within `[rect_x, right)`.
pub(crate) fn window_title_pill_layout(
    win: &WindowSnapshot,
    rect_x: u16,
    right: u16,
    width: u16,
    style: ButtonStyle,
) -> Option<WindowTitlePill> {
    let pill_left = rect_x
        + match style {
            ButtonStyle::Mac if width >= 12 => 8,
            _ => 2,
        };
    let pill_right = match style {
        ButtonStyle::Windows if width >= 12 => right.saturating_sub(8),
        _ => right.saturating_sub(2),
    };
    if pill_right <= pill_left + 7 {
        return None;
    }
    let available = pill_right - pill_left;
    let budget = available.saturating_sub(4) as usize;
    let full_title = window_display_title(win);
    let clipped = usize::from(display_width(&full_title)) > budget;
    let title = truncate_display_width(&full_title, budget);
    let body = format!(" {title} ");
    let body_len = display_width(&body);
    let total = body_len.saturating_add(2);
    let pill_x = match style {
        ButtonStyle::Mac => pill_right.saturating_sub(total).max(pill_left),
        ButtonStyle::Windows => pill_left,
    };
    let pill_end = pill_x.saturating_add(total).min(pill_right);
    Some(WindowTitlePill {
        pill_x,
        pill_end,
        body,
        body_len,
        full_title,
        clipped,
    })
}

/// Inclusive horizontal span `(start_col, end_col)` of the 3-button cluster on the top border
/// (buttons plus the 1-cell spaces between and around them).
pub(crate) fn button_cluster_span(rect: RectDto, style: ButtonStyle) -> Option<(u16, u16)> {
    let (min_col, max_col, close_col) = button_columns(rect, style)?;
    let first = min_col.min(max_col).min(close_col);
    let last = min_col.max(max_col).max(close_col);
    let left_bound = rect.x.saturating_add(1);
    let right_bound = rect.x.saturating_add(rect.width).saturating_sub(2);
    Some((
        first.saturating_sub(1).max(left_bound),
        last.saturating_add(1).min(right_bound),
    ))
}

/// Label and `(start_col, end_col_exclusive, row)` bounds of the bottom-right scrollback
/// badge when the window is scrolled into history, or `None` when at live output or too narrow.
pub(crate) fn scrollback_badge_layout(
    rect: RectDto,
    scrollback: usize,
    scrollback_len: usize,
    desktop_cols: u16,
    desktop_rows: u16,
) -> Option<(String, u16, u16, u16)> {
    if scrollback == 0 {
        return None;
    }
    let max_y = desktop_rows.saturating_sub(DOCK_HEIGHT);
    if rect.width < 6 || rect.height < 5 || rect.x >= desktop_cols || rect.y >= max_y {
        return None;
    }
    let right = rect.x.saturating_add(rect.width).min(desktop_cols);
    let bottom = rect.y.saturating_add(rect.height).min(max_y);
    let width = right.saturating_sub(rect.x);
    let height = bottom.saturating_sub(rect.y);
    if width < 4 || height < 4 {
        return None;
    }
    let label = if scrollback_len > 0 {
        format!(" ↑ {scrollback}/{scrollback_len} ")
    } else {
        format!(" ↑ {scrollback} ")
    };
    let label_width = display_width(&label);
    // Keep at least two border columns on the left and two on the right (corner + 1 cell).
    let inner_left = rect.x.saturating_add(2);
    let inner_right = right.saturating_sub(2);
    if inner_right.saturating_sub(inner_left) < label_width {
        return None;
    }
    let start_x = inner_right.saturating_sub(label_width);
    let badge_row = bottom.saturating_sub(1);
    Some((label, start_x, inner_right, badge_row))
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
    Dock(DockItemAction),
    WindowClose(WindowId),
    WindowMinimize(WindowId),
    WindowMaximize(WindowId),
    WindowScrollReset(WindowId),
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
    Dock(DockItemAction),
    WindowClose(WindowId),
    WindowMinimize(WindowId),
    WindowMaximize(WindowId),
    WindowControlCluster(WindowId),
    WindowScrollReset(WindowId),
    WindowResizeEdge(WindowId, ResizeEdges),
    WindowTitleText(WindowId),
    DesktopHint(HintAction),
}

/// Full text for a clipped chrome label, anchored to the element that clipped it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Tooltip {
    pub(crate) text: String,
    pub(crate) anchor: Rect,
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

/// Shortcuts the desktop actually honours in each empty-desktop state.
pub(crate) fn desktop_hint_entries(
    no_windows: bool,
    has_selection: bool,
) -> Vec<(&'static str, &'static str, HintAction)> {
    if no_windows {
        vec![
            ("n", "New window", HintAction::NewWindow),
            ("m", "Menu", HintAction::OpenMenu),
            ("q", "Detach", HintAction::Detach),
        ]
    } else {
        let mut entries = vec![
            ("← →", "Select window", HintAction::SelectWindow),
            ("Enter", "Focus / restore", HintAction::ActivateWindow),
        ];
        if has_selection {
            entries.push(("Delete", "Close selected", HintAction::CloseSelected));
        }
        entries.push(("n", "New window", HintAction::NewWindow));
        entries.push(("m", "Menu", HintAction::OpenMenu));
        entries.push(("q", "Detach", HintAction::Detach));
        entries
    }
}

/// Centered top-left `(x, y)` for a popup box of `(width, height)` above the dock.
fn centered_origin(area: Rect, width: u16, height: u16) -> (u16, u16) {
    let desktop_h = area.height.saturating_sub(DOCK_HEIGHT);
    (
        area.width.saturating_sub(width) / 2,
        desktop_h.saturating_sub(height) / 2,
    )
}

pub(crate) fn layout_hint_card(
    no_windows: bool,
    has_selection: bool,
    area: Rect,
) -> Option<HintCard> {
    let entries = desktop_hint_entries(no_windows, has_selection);

    let key_width = entries
        .iter()
        .map(|(key, _, _)| display_width(key))
        .max()
        .unwrap_or(0);
    let text_width = entries
        .iter()
        .map(|(_, label, _)| display_width(label))
        .max()
        .unwrap_or(0);
    let width = (key_width + text_width + 6)
        .max(24)
        .min(area.width.saturating_sub(2));
    let height = entries.len() as u16 + 2;
    let desktop_h = area.height.saturating_sub(DOCK_HEIGHT);
    if height >= desktop_h || width < 12 {
        return None;
    }

    let (x, y) = centered_origin(area, width, height);
    Some(HintCard {
        x,
        y,
        width,
        height,
        key_width,
        rows: entries
            .iter()
            .enumerate()
            .map(|(index, (key, label, action))| HintRow {
                y: y + 1 + index as u16,
                key,
                label,
                action: *action,
            })
            .collect(),
    })
}

/// Outbound command transport from the client UI to the daemon.
pub(crate) trait MessageSink {
    fn send(&self, msg: &crate::protocol::ClientMessage) -> anyhow::Result<()>;
}

/// Prefix shortcut indicator shown on the right side of the dock when armed or in raw mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PrefixBadge {
    Armed(String),
    Raw,
}

/// Single active modal overlay owned by `ClientApp`, making overlapping modals impossible.
#[derive(Debug, Clone)]
pub(crate) enum Modal {
    Menu(MenuState),
    Dialog(ConfirmDialog),
    Rename(RenamePrompt),
}

/// Read-only view of `ClientApp` consumed by the renderer so drawing never reaches into
/// controller/input internals.
pub(crate) struct RenderView<'a> {
    pub(crate) snapshot: &'a crate::protocol::SessionSnapshot,
    pub(crate) dock_items: &'a [DockItemBounds],
    pub(crate) hover_point: Option<(u16, u16)>,
    pub(crate) desktop_selected: Option<WindowId>,
    pub(crate) status_notice: Option<&'a str>,
    pub(crate) prefix_badge: Option<PrefixBadge>,
    pub(crate) modal: Option<&'a Modal>,
    pub(crate) tooltip: Option<Tooltip>,
    pub(crate) hint_card: Option<HintCard>,
    pub(crate) snap_preview: Option<RectDto>,
    pub(crate) hovered_resize: Option<(WindowId, ResizeEdges)>,
    pub(crate) windows: Vec<RenderWindowView<'a>>,
    pub(crate) cursor_pos: Option<(u16, u16)>,
}

pub(crate) struct RenderWindowView<'a> {
    pub(crate) snapshot: &'a crate::protocol::WindowSnapshot,
    pub(crate) rect: RectDto,
    pub(crate) focused: bool,
    pub(crate) dragging: bool,
    pub(crate) resizing: bool,
    pub(crate) selection: Option<crate::client::clipboard::PaneSelection>,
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
    SpaceOverflow(usize),
    NewSpace,
    Window(WindowId),
    WindowOverflow(usize),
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
    /// Space picker opened from the dock space overflow pill.
    SpaceOverflow,
    /// Window picker opened from the dock overflow pill.
    WindowOverflow,
    /// Scrollable keyboard-shortcut reference opened from `Prefix ?` or the session menu.
    Help,
}

impl MenuKind {
    pub(crate) fn min_width(self) -> u16 {
        match self {
            Self::Help => 46,
            Self::Main | Self::Desktop | Self::SpaceChip(_) => 26,
            Self::WindowPill(_) | Self::WindowOverflow => 24,
            Self::SpaceOverflow => 22,
            Self::WindowTitle(_) => 20,
        }
    }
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
    TileWindow(WindowId, SnapSlot),
    CloseWindow(WindowId),
    TileMasterStack,
    TileGrid,
    CascadeWindows,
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
    TogglePrefixShortcuts,
    ShowShortcutsHelp,
    Detach,
    QuitAll,
}

/// Discriminated role of a row inside a popup menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum MenuItemKind {
    /// Accent section heading (non-interactive).
    Header,
    /// Plain informational row such as a shortcut reference entry (non-interactive).
    Info,
    /// Interactive command row.
    Action { action: MenuAction, danger: bool },
}

#[derive(Debug, Clone)]
pub(crate) struct MenuItem {
    pub(crate) label: String,
    pub(crate) kind: MenuItemKind,
    pub(crate) separator_before: bool,
}

impl MenuItem {
    pub(crate) fn action(label: impl Into<String>, action: MenuAction) -> Self {
        Self {
            label: label.into(),
            kind: MenuItemKind::Action {
                action,
                danger: false,
            },
            separator_before: false,
        }
    }

    pub(crate) fn danger(mut self) -> Self {
        if let MenuItemKind::Action { danger, .. } = &mut self.kind {
            *danger = true;
        }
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
            kind: MenuItemKind::Header,
            separator_before: false,
        }
    }

    /// Non-interactive informational row (rendered in normal text, unlike accent section headers).
    pub(crate) fn info(label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            kind: MenuItemKind::Info,
            separator_before: false,
        }
    }

    pub(crate) fn action_ref(&self) -> Option<&MenuAction> {
        match &self.kind {
            MenuItemKind::Action { action, .. } => Some(action),
            MenuItemKind::Header | MenuItemKind::Info => None,
        }
    }

    pub(crate) fn is_action(&self) -> bool {
        matches!(self.kind, MenuItemKind::Action { .. })
    }

    pub(crate) fn is_header(&self) -> bool {
        matches!(self.kind, MenuItemKind::Header)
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
    /// A focused window receives keystrokes (with optional prefix chords).
    Window,
}

/// Inline editor for renaming a space.
#[derive(Debug, Clone)]
pub(crate) struct RenamePrompt {
    pub(crate) space: SpaceId,
    pub(crate) buffer: String,
    /// True until the user edits or moves inside the initial name; the first typed character or
    /// paste replaces the pre-filled buffer instead of appending to it.
    pub(crate) pristine: bool,
}

impl RenamePrompt {
    /// Bounding box `(x, y, width, height)` of the centered rename prompt, or `None` when the
    /// terminal is too small to display it cleanly.
    pub(crate) fn layout(area: Rect) -> Option<(u16, u16, u16, u16)> {
        let desktop_h = area.height.saturating_sub(DOCK_HEIGHT);
        let width = 44.min(area.width.saturating_sub(4)).max(24.min(area.width));
        let height = 5u16;
        if height >= desktop_h || width < 12 {
            return None;
        }
        let (x, y) = centered_origin(area, width, height);
        Some((x, y, width, height))
    }

    pub(crate) fn contains(area: Rect, col: u16, row: u16) -> bool {
        let Some((x, y, width, height)) = Self::layout(area) else {
            return false;
        };
        col >= x && col < x.saturating_add(width) && row >= y && row < y.saturating_add(height)
    }

    pub(crate) fn insert(&mut self, c: char) {
        if self.pristine {
            self.buffer.clear();
            self.pristine = false;
        }
        if self.buffer.chars().count() >= 12 {
            return;
        }
        self.buffer.push(c);
    }

    pub(crate) fn backspace(&mut self) {
        self.pristine = false;
        self.buffer.pop();
    }

    pub(crate) fn clear(&mut self) {
        self.pristine = false;
        self.buffer.clear();
    }

    pub(crate) fn delete_last_word(&mut self) {
        self.pristine = false;
        while self.buffer.chars().last().is_some_and(char::is_whitespace) {
            self.buffer.pop();
        }
        while self
            .buffer
            .chars()
            .last()
            .is_some_and(|ch| !ch.is_whitespace())
        {
            self.buffer.pop();
        }
    }

    pub(crate) fn paste(&mut self, text: &str) {
        let mut chars = text.chars().filter(|c| !c.is_control()).peekable();
        if chars.peek().is_none() {
            return;
        }
        if self.pristine {
            self.buffer.clear();
            self.pristine = false;
        }
        for c in chars {
            self.insert(c);
        }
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

impl ConfirmTarget {
    fn preferred_width(self) -> u16 {
        match self {
            Self::QuitAll => 52,
            Self::Window(_) | Self::Space(_) => 46,
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct ConfirmDialog {
    pub(crate) target: ConfirmTarget,
    pub(crate) heading: String,
    pub(crate) message: String,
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
    /// Fixed rows around the heading and message: borders, spacers, and two buttons.
    const CHROME_ROWS: u16 = 6;

    pub(crate) fn centered(
        target: ConfirmTarget,
        heading: String,
        message: String,
        confirm_label: &'static str,
        area: Rect,
    ) -> Self {
        let width = target
            .preferred_width()
            .min(area.width.saturating_sub(4))
            .max(28.min(area.width));
        let inner_width = width.saturating_sub(4);
        let heading_rows = wrapped_line_count(&heading, inner_width);
        let message_rows = wrapped_line_count(&message, inner_width);
        let desktop_h = area.height.saturating_sub(DOCK_HEIGHT);
        let height = Self::height_for(heading_rows, message_rows).min(desktop_h.max(1));
        let (x, y) = centered_origin(area, width, height);
        Self {
            target,
            heading,
            message,
            confirm_label,
            x,
            y,
            width,
            height,
            selected: Self::CANCEL,
        }
    }

    fn height_for(heading_rows: u16, message_rows: u16) -> u16 {
        heading_rows
            .saturating_add(message_rows)
            .saturating_add(Self::CHROME_ROWS)
    }

    pub(crate) fn heading_rows(&self) -> u16 {
        wrapped_line_count(&self.heading, self.width.saturating_sub(4))
    }

    /// Heading rows, clipped so buttons at the bottom remain reachable on short terminals.
    pub(crate) fn heading_area(&self) -> Rect {
        let max_rows = if self.height >= Self::CHROME_ROWS {
            self.height.saturating_sub(5)
        } else {
            self.height.saturating_sub(2)
        };
        let rows = self.heading_rows().min(max_rows);
        Rect::new(
            self.x.saturating_add(2),
            self.y.saturating_add(1),
            self.width.saturating_sub(4),
            rows,
        )
    }

    pub(crate) fn message_rows(&self) -> u16 {
        wrapped_line_count(&self.message, self.width.saturating_sub(4))
    }

    pub(crate) fn message_top(&self) -> u16 {
        self.y
            .saturating_add(1)
            .saturating_add(self.heading_area().height)
            .saturating_add(1)
    }

    /// Rows available for the message once the dialog is clipped to the terminal.
    pub(crate) fn message_area(&self) -> Rect {
        let heading_h = self.heading_area().height;
        let rows = self.message_rows().min(
            self.height
                .saturating_sub(heading_h.saturating_add(Self::CHROME_ROWS)),
        );
        Rect::new(
            self.x.saturating_add(2),
            self.message_top(),
            self.width.saturating_sub(4),
            rows,
        )
    }

    pub(crate) fn item_row(&self, index: usize) -> u16 {
        let msg_h = self.message_area().height;
        let natural_first = if msg_h > 0 {
            self.message_top().saturating_add(msg_h).saturating_add(1)
        } else {
            self.message_top()
        };
        let max_first = self.y.saturating_add(self.height.saturating_sub(3));
        natural_first.min(max_first).saturating_add(index as u16)
    }

    #[cfg(test)]
    pub(crate) fn contains(&self, x: u16, y: u16) -> bool {
        x >= self.x
            && x < self.x.saturating_add(self.width)
            && y >= self.y
            && y < self.y.saturating_add(self.height)
    }

    pub(crate) fn action_at(&self, x: u16, y: u16) -> Option<usize> {
        let right = self.x.saturating_add(self.width);
        let bottom = self.y.saturating_add(self.height);
        if x <= self.x
            || x >= right.saturating_sub(1)
            || y <= self.y
            || y >= bottom.saturating_sub(1)
        {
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
            .target
            .preferred_width()
            .min(area.width.saturating_sub(2))
            .max(12.min(area.width));
        self.height =
            Self::height_for(self.heading_rows(), self.message_rows()).min(desktop_h.max(1));
        (self.x, self.y) = centered_origin(area, self.width, self.height);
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
    /// Suppresses separators whenever the menu already uses section headers, or on non-action
    /// rows, so headers act as the sole section dividers.
    fn has_separator_before(items: &[MenuItem], index: usize) -> bool {
        if index == 0 {
            return false;
        }
        if items.iter().any(MenuItem::is_header) {
            return false;
        }
        let item = &items[index];
        item.separator_before && item.is_action()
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
        let widest = u16::try_from(widest).unwrap_or(u16::MAX);
        widest.saturating_add(4).max(min)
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
        self.items.get(idx)?.action_ref().cloned()
    }

    pub(crate) fn contains(&self, col: u16, row: u16) -> bool {
        col >= self.x
            && col < self.x.saturating_add(self.width)
            && row >= self.y
            && row < self.y.saturating_add(self.height)
    }

    pub(crate) fn item_at(&self, col: u16, row: u16) -> Option<usize> {
        let right = self.x.saturating_add(self.width);
        if col <= self.x || col >= right.saturating_sub(1) || row < self.y + 1 {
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
        let desired_w = Self::compute_width(&self.items, self.kind.min_width());
        self.width = desired_w
            .min(area.width.saturating_sub(2))
            .max(12.min(area.width));
        let desired_h = Self::content_height(&self.items);
        self.height = desired_h.min(max_y).max(3.min(max_y));
        if self.kind == MenuKind::Help {
            (self.x, self.y) = centered_origin(area, self.width, self.height);
        } else {
            self.x = self.x.min(area.width.saturating_sub(self.width));
            self.y = self.y.min(max_y.saturating_sub(self.height));
        }
        self.scroll_offset = self.scroll_offset.min(self.max_scroll());
        if let Some(sel) = self.selected {
            self.ensure_item_visible(sel);
        }
    }
}
