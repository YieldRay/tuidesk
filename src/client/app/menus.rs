//! Menu, confirmation dialog, and rename prompt builders attached to `ClientApp`.

use super::ClientApp;
use crate::client::dock::has_duplicate_titles;
use crate::client::model::{
    ConfirmDialog, ConfirmTarget, MenuAction, MenuItem, MenuKind, MenuState, Modal, RenamePrompt,
};
use crate::client::text::{display_width, single_line};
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
        area: Rect,
    ) {
        let mut menu = MenuState {
            kind,
            x: anchor.0,
            y: anchor.1,
            width: 0,
            height: 0,
            scroll_offset: 0,
            items,
            selected: None,
        };
        menu.relayout(area);
        self.set_modal(Modal::Menu(menu));
    }

    fn open_dock_menu(&mut self, kind: MenuKind, items: Vec<MenuItem>, anchor_x: u16, area: Rect) {
        let height = MenuState::content_height(&items);
        let anchor = (anchor_x, area.height.saturating_sub(DOCK_HEIGHT + height));
        self.open_menu(kind, items, anchor, area);
    }

    pub(crate) fn open_main_menu(&mut self, area: Rect) {
        let items = self.session_menu_items();
        self.open_dock_menu(MenuKind::Main, items, 1, area);
    }

    pub(crate) fn open_desktop_menu(&mut self, area: Rect, at: (u16, u16)) {
        let items = self.session_menu_items();
        self.open_menu(MenuKind::Desktop, items, at, area);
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
        self.open_menu(MenuKind::Help, items, (0, 0), area);
    }

    pub(crate) fn open_space_menu(&mut self, id: SpaceId, area: Rect, anchor_x: u16) {
        let Some(space) = self.space_by_id(id) else {
            return;
        };
        let active = self.snapshot.active_space == id;
        let mut items = vec![MenuItem::header(single_line(&space.name))];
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

        self.open_dock_menu(MenuKind::SpaceChip(id), items, anchor_x, area);
    }

    pub(crate) fn open_rename_prompt(&mut self, id: SpaceId) {
        let Some(space) = self.space_by_id(id) else {
            return;
        };
        let buffer = space.name.clone();
        self.set_modal(Modal::Rename(RenamePrompt {
            space: id,
            buffer,
            pristine: true,
        }));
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
            let marker = picker_marker(
                space.id == active_space,
                false,
                space.busy_count > 0,
                space.alert_count > 0,
            );
            let name = single_line(&space.name);
            let label = if space.window_count > 0 {
                format!("  {marker}{name} ({})", space.window_count)
            } else {
                format!("  {marker}{name}")
            };
            items.push(MenuItem::action(label, MenuAction::SwitchSpace(space.id)));
        }

        self.open_dock_menu(MenuKind::SpaceOverflow, items, anchor_x, area);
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
            let marker = picker_marker(is_focused, win.minimized, win.busy, win.has_alert);
            let title = single_line(&win.title);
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

        self.open_dock_menu(MenuKind::WindowOverflow, items, anchor_x, area);
    }

    fn window_context_items(&self, id: WindowId, include_header: bool) -> Option<Vec<MenuItem>> {
        let win = self.window(id)?;
        let indent = if include_header { "  " } else { "" };
        let mut items = Vec::new();
        if include_header {
            items.push(MenuItem::header(single_line(&win.title)));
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
                        format!("  {}", single_line(&space.name)),
                        MenuAction::MoveWindowToSpace(id, space.id),
                    ));
                }
            } else {
                for (idx, space) in other_spaces.into_iter().enumerate() {
                    let item = MenuItem::action(
                        format!("Move to {}", single_line(&space.name)),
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
        self.open_dock_menu(MenuKind::WindowPill(id), items, anchor_x, area);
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
            area,
        );
    }

    pub(crate) fn open_confirm_dialog(&mut self, id: WindowId, area: Rect) {
        let Some(win) = self.window(id) else {
            return;
        };
        let heading = format!("Close \"{}\"?", single_line(&win.title));
        self.set_modal(Modal::Dialog(ConfirmDialog::centered(
            ConfirmTarget::Window(id),
            heading,
            "Closing will terminate its running process.".to_string(),
            "Close Anyway",
            area,
        )));
    }

    pub(crate) fn open_close_space_dialog(&mut self, id: SpaceId, area: Rect) {
        let Some(space) = self.space_by_id(id) else {
            return;
        };
        let windows = space.window_count;
        let heading = format!("Close space \"{}\"?", single_line(&space.name));
        let message = if windows == 1 {
            "This will close 1 window and its process.".to_string()
        } else {
            format!("This will close {windows} windows and their processes.")
        };
        self.set_modal(Modal::Dialog(ConfirmDialog::centered(
            ConfirmTarget::Space(id),
            heading,
            message,
            "Close Anyway",
            area,
        )));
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
        self.set_modal(Modal::Dialog(ConfirmDialog::centered(
            ConfirmTarget::QuitAll,
            "Quit tuidesk?".to_string(),
            message,
            "Quit Anyway",
            area,
        )));
    }

    pub(crate) fn close_menu(&mut self) {
        if matches!(self.modal, Some(Modal::Menu(_))) {
            self.modal = None;
        }
    }

    pub(crate) fn move_menu_selection(&mut self, delta: i32) {
        let Some(menu) = self.modal_menu_mut() else {
            return;
        };
        let actionable: Vec<usize> = menu
            .items
            .iter()
            .enumerate()
            .filter(|(_, i)| i.is_action())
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
        if let Some(menu) = self.modal_menu_mut() {
            menu.scroll_by(delta);
        }
    }

    pub(crate) fn select_menu_edge(&mut self, first: bool) {
        let Some(menu) = self.modal_menu_mut() else {
            return;
        };
        let target = if first {
            menu.items.iter().position(MenuItem::is_action)
        } else {
            menu.items.iter().rposition(MenuItem::is_action)
        };
        if let Some(idx) = target {
            menu.selected = Some(idx);
            menu.ensure_item_visible(idx);
        } else {
            menu.scroll_offset = if first { 0 } else { menu.max_scroll() };
        }
    }

    pub(crate) fn selected_action(&self) -> Option<MenuAction> {
        let menu = self.modal_menu()?;
        let sel = menu.selected?;
        menu.items.get(sel)?.action_ref().cloned()
    }
}

fn picker_marker(active: bool, dimmed: bool, busy: bool, alert: bool) -> &'static str {
    if active {
        "● "
    } else if dimmed {
        "○ "
    } else if busy {
        "◆ "
    } else if alert {
        "• "
    } else {
        "  "
    }
}
