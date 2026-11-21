//! Menu, confirmation dialog, and rename prompt builders attached to `ClientApp`.

use crate::client::app::ClientApp;
use crate::client::dock::has_duplicate_titles;
use crate::client::model::{
    ConfirmDialog, ConfirmTarget, MenuAction, MenuItem, MenuKind, MenuState, RenamePrompt,
};
use crate::client::text::{display_width, truncate_display_width};
use crate::protocol::{DOCK_HEIGHT, SnapSlot, SpaceId, SpaceSnapshot, WindowId};
use ratatui::layout::Rect;

impl ClientApp {
    pub(crate) fn session_menu_items(&self) -> Vec<MenuItem> {
        let shells = &self.snapshot.available_shells;
        let mut items = vec![MenuItem::header("New window")];
        for (idx, shell) in shells.iter().enumerate() {
            let label = if idx == 0 {
                format!("  {} (default)", shell.name)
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
        let space_count = self.snapshot.spaces.len();
        if space_count == 2 {
            items.push(MenuItem::action("  Switch space", MenuAction::NextSpace));
        } else if space_count > 2 {
            items.push(MenuItem::action("  Next space", MenuAction::NextSpace));
            items.push(MenuItem::action(
                "  Previous space",
                MenuAction::PreviousSpace,
            ));
        }

        let space_windows = self.space_windows();
        let visible_count = space_windows.iter().filter(|w| !w.minimized).count();
        let hidden_count = space_windows.len() - visible_count;
        let has_focused = self.snapshot.focused_window().is_some();

        let mut window_items = Vec::new();
        if visible_count >= 2 {
            window_items.push(MenuItem::action(
                "  Tile master + stack",
                MenuAction::TileMasterStack,
            ));
            window_items.push(MenuItem::action("  Tile grid", MenuAction::TileGrid));
            window_items.push(MenuItem::action("  Cascade", MenuAction::CascadeWindows));
        }
        if hidden_count > 0 {
            window_items.push(MenuItem::action("  Show all", MenuAction::ShowAllWindows));
        }
        if visible_count > 0 {
            window_items.push(MenuItem::action("  Hide all", MenuAction::HideAllWindows));
        }
        if has_focused {
            window_items.push(MenuItem::action(
                "  Focus desktop",
                MenuAction::FocusDesktop,
            ));
        }
        if !window_items.is_empty() {
            items.push(MenuItem::header("Windows"));
            items.extend(window_items);
        }

        items.push(MenuItem::header("Session"));
        let shortcut_label = if self.prefix_enabled {
            format!("  Window shortcuts: {}", self.prefix_key.display_label())
        } else {
            "  Window shortcuts: Off (raw)".to_string()
        };
        items.push(MenuItem::action(
            shortcut_label,
            MenuAction::TogglePrefixShortcuts,
        ));
        items.push(MenuItem::action(
            "  Shortcuts help…",
            MenuAction::ShowShortcutsHelp,
        ));
        items.push(MenuItem::action(
            "  Detach (keep running)",
            MenuAction::Detach,
        ));
        items.push(MenuItem::action("  Quit and close all", MenuAction::QuitAll).danger());
        items
    }

    pub(crate) fn open_menu(
        &mut self,
        kind: MenuKind,
        items: Vec<MenuItem>,
        anchor: (u16, u16),
        min_width: u16,
        area: Rect,
    ) {
        let max_y = area.height.saturating_sub(DOCK_HEIGHT);
        let width = MenuState::compute_width(&items, min_width)
            .min(area.width.saturating_sub(2))
            .max(12.min(area.width));
        let height = MenuState::content_height(&items)
            .min(max_y)
            .max(3.min(max_y));
        let max_x = area.width.saturating_sub(width);
        let max_top = max_y.saturating_sub(height);
        let (x, y) = if kind == MenuKind::Help {
            (max_x / 2, max_top / 2)
        } else {
            (anchor.0.min(max_x), anchor.1.min(max_top))
        };
        self.menu = Some(MenuState {
            kind,
            x,
            y,
            width,
            height,
            scroll_offset: 0,
            items,
            selected: None,
        });
    }

    fn open_dock_menu(
        &mut self,
        kind: MenuKind,
        items: Vec<MenuItem>,
        anchor_x: u16,
        min_width: u16,
        area: Rect,
    ) {
        let height = MenuState::content_height(&items);
        let anchor = (anchor_x, area.height.saturating_sub(DOCK_HEIGHT + height));
        self.open_menu(kind, items, anchor, min_width, area);
    }

    pub(crate) fn open_main_menu(&mut self, area: Rect) {
        let items = self.session_menu_items();
        self.open_dock_menu(MenuKind::Main, items, 1, 26, area);
    }

    pub(crate) fn open_desktop_menu(&mut self, area: Rect, at: (u16, u16)) {
        let items = self.session_menu_items();
        self.open_menu(MenuKind::Desktop, items, at, 26, area);
    }

    pub(crate) fn open_shortcuts_help(&mut self, area: Rect) {
        let prefix = self.prefix_key.display_label();
        let window_header = if self.prefix_enabled {
            format!("Window shortcuts ({prefix})")
        } else {
            format!("Window shortcuts ({prefix} · off)")
        };
        let mut items = vec![MenuItem::header(window_header)];
        let window_entries = [
            (prefix.as_str(), "Send literal prefix"),
            ("c", "New window"),
            ("x", "Close focused window"),
            ("z", "Maximize / restore"),
            ("n / p / Tab", "Focus next / previous window"),
            ("← → ↑ ↓", "Snap left / right / top / bottom"),
            ("t / g", "Tile master + stack / grid"),
            ("1–9, [ / ]", "Switch space"),
            ("m / f / d", "Menu / focus desktop / detach"),
            ("P", "Toggle window shortcuts"),
            ("?", "Show shortcuts"),
        ];
        let format_row = |key: &str, desc: &str| {
            let pad = 12usize.saturating_sub(usize::from(display_width(key)));
            MenuItem::info(format!("  {key}{}  {desc}", " ".repeat(pad)))
        };
        for (key, desc) in window_entries {
            items.push(format_row(key, desc));
        }
        items.push(MenuItem::header("Desktop shortcuts (no window focused)"));
        let desktop_entries = [
            ("← → / h l", "Select window"),
            ("Enter / Del", "Focus / close selected"),
            ("Tab", "Focus most recent window"),
            ("n / m / q", "New window / menu / detach"),
            ("1–9, [ / ]", "Switch space"),
            ("?", "Show shortcuts"),
        ];
        for (key, desc) in desktop_entries {
            items.push(format_row(key, desc));
        }
        self.open_menu(MenuKind::Help, items, (0, 0), 46, area);
    }

    pub(crate) fn open_space_menu(&mut self, id: SpaceId, area: Rect, anchor_x: u16) {
        let Some(space) = self.space_by_id(id) else {
            return;
        };
        let active = self.snapshot.active_space == id;
        let mut items = vec![MenuItem::header(truncate_display_width(&space.name, 12))];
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
        if self.snapshot.spaces.len() > 1 {
            let label = if space.window_count > 0 {
                format!(
                    "  Close space ({} window{})…",
                    space.window_count,
                    if space.window_count == 1 { "" } else { "s" }
                )
            } else {
                "  Close space".to_string()
            };
            items.push(MenuItem::action(label, MenuAction::CloseSpace(id)).danger());
        }

        self.open_dock_menu(MenuKind::SpaceChip(id), items, anchor_x, 26, area);
    }

    pub(crate) fn open_rename_prompt(&mut self, id: SpaceId) {
        let Some(space) = self.space_by_id(id) else {
            return;
        };
        self.rename = Some(RenamePrompt {
            space: id,
            buffer: space.name.clone(),
            pristine: true,
        });
        self.menu = None;
    }

    pub(crate) fn open_space_overflow_menu(&mut self, area: Rect, anchor_x: u16) {
        if self.snapshot.spaces.is_empty() {
            return;
        }
        let active_space = self.snapshot.active_space;
        let mut items = vec![MenuItem::header(format!(
            "Spaces ({})",
            self.snapshot.spaces.len()
        ))];
        for space in &self.snapshot.spaces {
            let marker = if space.id == active_space {
                "● "
            } else if space.busy_count > 0 {
                "◆ "
            } else if space.alert_count > 0 {
                "• "
            } else {
                "  "
            };
            let name = truncate_display_width(&space.name, 16);
            let label = if space.window_count > 0 {
                format!("  {marker}{name} ({})", space.window_count)
            } else {
                format!("  {marker}{name}")
            };
            items.push(MenuItem::action(label, MenuAction::SwitchSpace(space.id)));
        }

        self.open_dock_menu(MenuKind::SpaceOverflow, items, anchor_x, 22, area);
    }

    pub(crate) fn open_window_overflow_menu(&mut self, area: Rect, anchor_x: u16) {
        let mut windows = self.space_windows();
        windows.sort_by_key(|w| w.id);
        if windows.is_empty() {
            return;
        }
        let duplicates = has_duplicate_titles(&self.snapshot);
        let focused = self.snapshot.focused_window();
        let mut items = vec![MenuItem::header(format!("Windows ({})", windows.len()))];
        for win in windows {
            let is_focused = focused == Some(win.id) && !win.minimized;
            let marker = if is_focused {
                "● "
            } else if win.minimized {
                "○ "
            } else if win.busy {
                "◆ "
            } else if win.has_alert {
                "• "
            } else {
                "  "
            };
            let title = truncate_display_width(&win.title, 22);
            let label = if duplicates {
                format!("  {marker}#{} {title}", win.id)
            } else {
                format!("  {marker}{title}")
            };
            let action = if win.minimized {
                MenuAction::ShowWindow(win.id)
            } else {
                MenuAction::FocusWindow(win.id)
            };
            items.push(MenuItem::action(label, action));
        }

        self.open_dock_menu(MenuKind::WindowOverflow, items, anchor_x, 24, area);
    }

    fn window_context_items(&self, id: WindowId, include_header: bool) -> Option<Vec<MenuItem>> {
        let win = self.window(id)?;
        let indent = if include_header { "  " } else { "" };
        let mut items = Vec::new();
        if include_header {
            items.push(MenuItem::header(truncate_display_width(&win.title, 24)));
            if !win.minimized && self.snapshot.focused_window() != Some(id) {
                items.push(MenuItem::action(
                    format!("{indent}Focus"),
                    MenuAction::FocusWindow(id),
                ));
            }
        }
        if win.minimized {
            items.push(MenuItem::action(
                format!("{indent}Show"),
                MenuAction::ShowWindow(id),
            ));
        } else {
            items.push(MenuItem::action(
                format!("{indent}Hide"),
                MenuAction::HideWindow(id),
            ));
        }
        if win.maximized {
            items.push(MenuItem::action(
                format!("{indent}Restore"),
                MenuAction::RestoreWindow(id),
            ));
        } else {
            items.push(MenuItem::action(
                format!("{indent}Maximize"),
                MenuAction::MaximizeWindow(id),
            ));
        }
        items.push(MenuItem::action(
            format!("{indent}Tile left"),
            MenuAction::TileWindow(id, SnapSlot::Left),
        ));
        items.push(MenuItem::action(
            format!("{indent}Tile right"),
            MenuAction::TileWindow(id, SnapSlot::Right),
        ));
        items.push(MenuItem::action(
            format!("{indent}Tile top"),
            MenuAction::TileWindow(id, SnapSlot::Top),
        ));
        items.push(MenuItem::action(
            format!("{indent}Tile bottom"),
            MenuAction::TileWindow(id, SnapSlot::Bottom),
        ));
        let other_spaces: Vec<&SpaceSnapshot> = self
            .snapshot
            .spaces
            .iter()
            .filter(|space| space.id != win.space)
            .collect();
        if !other_spaces.is_empty() {
            if include_header {
                items.push(MenuItem::header("Move to space"));
                for space in other_spaces {
                    items.push(MenuItem::action(
                        format!("  {}", truncate_display_width(&space.name, 10)),
                        MenuAction::MoveWindowToSpace(id, space.id),
                    ));
                }
            } else {
                for (idx, space) in other_spaces.into_iter().enumerate() {
                    let item = MenuItem::action(
                        format!("Move to {}", truncate_display_width(&space.name, 10)),
                        MenuAction::MoveWindowToSpace(id, space.id),
                    );
                    items.push(if idx == 0 {
                        item.separator_before()
                    } else {
                        item
                    });
                }
            }
        }
        let close =
            MenuItem::action(format!("{indent}Close"), MenuAction::CloseWindow(id)).danger();
        items.push(if include_header {
            close
        } else {
            close.separator_before()
        });
        Some(items)
    }

    pub(crate) fn open_pill_menu(&mut self, id: WindowId, area: Rect, anchor_x: u16) {
        let Some(items) = self.window_context_items(id, true) else {
            return;
        };
        self.open_dock_menu(MenuKind::WindowPill(id), items, anchor_x, 24, area);
    }

    /// Opens the window menu at the click point, one row lower so it hangs just
    /// below the title border instead of covering it.
    pub(crate) fn open_title_menu(&mut self, id: WindowId, area: Rect, at: (u16, u16)) {
        let Some(items) = self.window_context_items(id, false) else {
            return;
        };
        self.open_menu(
            MenuKind::WindowTitle(id),
            items,
            (at.0, at.1.saturating_add(1)),
            20,
            area,
        );
    }

    pub(crate) fn open_confirm_dialog(&mut self, id: WindowId, area: Rect) {
        let Some(win) = self.window(id) else {
            return;
        };
        let width = 46.min(area.width.saturating_sub(4)).max(28.min(area.width));
        let heading = format!(
            "Close \"{}\"?",
            truncate_display_width(&win.title, width.saturating_sub(10) as usize)
        );
        self.dialog = Some(ConfirmDialog::centered(
            ConfirmTarget::Window(id),
            heading,
            "Closing will terminate its running process.".to_string(),
            "Close Anyway",
            46,
            area,
        ));
        self.menu = None;
    }

    pub(crate) fn open_close_space_dialog(&mut self, id: SpaceId, area: Rect) {
        let Some(space) = self.space_by_id(id) else {
            return;
        };
        let width = 46.min(area.width.saturating_sub(4)).max(28.min(area.width));
        let windows = space.window_count;
        let heading = format!(
            "Close space \"{}\"?",
            truncate_display_width(&space.name, width.saturating_sub(16) as usize)
        );
        let message = if windows == 1 {
            "This will close 1 window and its process.".to_string()
        } else {
            format!("This will close {windows} windows and their processes.")
        };
        self.dialog = Some(ConfirmDialog::centered(
            ConfirmTarget::Space(id),
            heading,
            message,
            "Close Anyway",
            46,
            area,
        ));
        self.menu = None;
    }

    pub(crate) fn open_quit_dialog(&mut self, area: Rect) {
        let windows = self.snapshot.windows.len();
        let spaces = self.snapshot.spaces.len();
        let message = if spaces > 1 {
            format!(
                "Terminates {windows} window{} across {spaces} spaces.",
                if windows == 1 { "" } else { "s" },
            )
        } else {
            format!(
                "Terminates {windows} window{}.",
                if windows == 1 { "" } else { "s" },
            )
        };
        self.dialog = Some(ConfirmDialog::centered(
            ConfirmTarget::QuitAll,
            "Quit tuidesk?".to_string(),
            message,
            "Quit Anyway",
            52,
            area,
        ));
        self.menu = None;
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
            menu.scroll_by(delta as isize);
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
        let next_idx = actionable[next];
        menu.selected = Some(next_idx);
        menu.ensure_item_visible(next_idx);
    }

    pub(crate) fn scroll_menu(&mut self, delta: isize) {
        if let Some(menu) = &mut self.menu {
            menu.scroll_by(delta);
        }
    }

    pub(crate) fn select_menu_edge(&mut self, first: bool) {
        let Some(menu) = &mut self.menu else { return };
        let target = if first {
            menu.items
                .iter()
                .position(|i| i.enabled && i.action.is_some())
        } else {
            menu.items
                .iter()
                .rposition(|i| i.enabled && i.action.is_some())
        };
        if let Some(idx) = target {
            menu.selected = Some(idx);
            menu.ensure_item_visible(idx);
        } else {
            menu.scroll_offset = if first { 0 } else { menu.max_scroll() };
        }
    }

    pub(crate) fn selected_action(&self) -> Option<MenuAction> {
        let menu = self.menu.as_ref()?;
        let sel = menu.selected?;
        menu.items.get(sel).and_then(|i| i.action.clone())
    }
}
