//! Menu, confirmation dialog, and rename prompt builders attached to `ClientApp`.

use crate::client::app::ClientApp;
use crate::client::model::{
    ConfirmDialog, ConfirmTarget, MenuAction, MenuItem, MenuKind, MenuState, RenamePrompt,
};
use crate::client::text::truncate_display_width;
use crate::protocol::{DOCK_HEIGHT, SpaceId, SpaceSnapshot, WindowId};
use ratatui::layout::Rect;

impl ClientApp {
    pub(crate) fn session_menu_items(&self) -> Vec<MenuItem> {
        let shells = &self.snapshot.available_shells;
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
            items.push(MenuItem::action(
                "  Previous space",
                MenuAction::PreviousSpace,
            ));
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
                    format!(
                        "  Move window to {}",
                        truncate_display_width(&space.name, 10)
                    ),
                    MenuAction::MoveWindowToSpace(focused, space.id),
                ));
            }
        }
        items.push(MenuItem::header("Windows"));
        items.push(MenuItem::action(
            "  Show all windows",
            MenuAction::ShowAllWindows,
        ));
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
        self.menu = Some(MenuState {
            kind,
            x: anchor.0.min(max_x),
            y: anchor.1.min(max_top),
            width,
            height,
            scroll_offset: 0,
            items,
            selected: None,
        });
    }

    pub(crate) fn open_main_menu(&mut self, area: Rect) {
        let items = self.session_menu_items();
        let height = MenuState::content_height(&items);
        let anchor = (1, area.height.saturating_sub(DOCK_HEIGHT + height));
        self.open_menu(MenuKind::Main, items, anchor, 26, area);
    }

    pub(crate) fn open_desktop_menu(&mut self, area: Rect, at: (u16, u16)) {
        let items = self.session_menu_items();
        self.open_menu(MenuKind::Desktop, items, at, 26, area);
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
        .danger();
        items.push(if closable {
            close_item
        } else {
            close_item.disabled()
        });

        let height = MenuState::content_height(&items);
        let anchor = (anchor_x, area.height.saturating_sub(DOCK_HEIGHT + height));
        self.open_menu(MenuKind::SpaceChip(id), items, anchor, 26, area);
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
        let Some(win) = self.window(id) else {
            return;
        };
        let mut items = vec![MenuItem::header(truncate_display_width(&win.title, 24))];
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
                    format!("  {}", truncate_display_width(&space.name, 10)),
                    MenuAction::MoveWindowToSpace(id, space.id),
                ));
            }
        }
        items.push(MenuItem::action("Close", MenuAction::CloseWindow(id)).danger());

        let height = MenuState::content_height(&items);
        let anchor = (anchor_x, area.height.saturating_sub(DOCK_HEIGHT + height));
        self.open_menu(MenuKind::WindowPill(id), items, anchor, 24, area);
    }

    /// Opens the window menu at the click point, one row lower so it hangs just
    /// below the title border instead of covering it.
    pub(crate) fn open_title_menu(&mut self, id: WindowId, area: Rect, at: (u16, u16)) {
        let Some(win) = self.window(id) else {
            return;
        };
        let items = vec![
            MenuItem::action("Hide", MenuAction::HideWindow(id)),
            if win.maximized {
                MenuItem::action("Restore", MenuAction::RestoreWindow(id))
            } else {
                MenuItem::action("Maximize", MenuAction::MaximizeWindow(id))
            },
            MenuItem::action("Close", MenuAction::CloseWindow(id))
                .danger()
                .separator_before(),
        ];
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
        let width = 46.min(area.width.saturating_sub(4)).max(28);
        let heading = format!(
            "Close \"{}\"?",
            truncate_display_width(&win.title, width as usize - 10)
        );
        self.dialog = Some(ConfirmDialog::centered(
            ConfirmTarget::Window(id),
            heading,
            "A process is still running in it.".to_string(),
            "Closing the window terminates it.".to_string(),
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
        let width = 46.min(area.width.saturating_sub(4)).max(28);
        let windows = space.window_count;
        let heading = format!(
            "Close space \"{}\"?",
            truncate_display_width(&space.name, width as usize - 16)
        );
        let line_one = format!(
            "It holds {windows} window{}.",
            if windows == 1 { "" } else { "s" }
        );
        self.dialog = Some(ConfirmDialog::centered(
            ConfirmTarget::Space(id),
            heading,
            line_one,
            "Closing the space terminates all of them.".to_string(),
            "Close Anyway",
            46,
            area,
        ));
        self.menu = None;
    }

    pub(crate) fn open_quit_dialog(&mut self, area: Rect) {
        let windows = self.snapshot.windows.len();
        let spaces = self.snapshot.spaces.len();
        let line_one = format!(
            "{spaces} space{} and {windows} window{} will close.",
            if spaces == 1 { "" } else { "s" },
            if windows == 1 { "" } else { "s" }
        );
        self.dialog = Some(ConfirmDialog::centered(
            ConfirmTarget::QuitAll,
            "Quit tuidesk?".to_string(),
            line_one,
            "Every process in the session is terminated.".to_string(),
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
        }
    }

    pub(crate) fn selected_action(&self) -> Option<MenuAction> {
        let menu = self.menu.as_ref()?;
        let sel = menu.selected?;
        menu.items.get(sel).and_then(|i| i.action.clone())
    }
}
