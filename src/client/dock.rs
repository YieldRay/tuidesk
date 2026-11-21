//! Bottom-dock layout: menu, space chips, and window pills.

use crate::client::DOCK_MENU_LABEL;
use crate::client::model::{DockItemAction, DockItemBounds};
use crate::client::text::{display_width, truncate_display_width};
use crate::protocol::{SessionSnapshot, SpaceSnapshot, WindowSnapshot};
use ratatui::layout::Rect;

pub(crate) fn dock_label(win: &WindowSnapshot, duplicate_titles: bool) -> String {
    let marker = if win.busy { "◆ " } else { "" };
    let title = truncate_display_width(&win.title, 16);
    if duplicate_titles {
        format!(" {marker}#{} {title} ", win.id)
    } else {
        format!(" {marker}{title} ")
    }
}

pub(crate) fn has_duplicate_titles(snapshot: &SessionSnapshot) -> bool {
    let mut titles: Vec<&str> = snapshot
        .windows
        .iter()
        .filter(|w| w.space == snapshot.active_space)
        .map(|w| w.title.as_str())
        .collect();
    titles.sort_unstable();
    titles.windows(2).any(|pair| pair[0] == pair[1])
}

pub(crate) fn space_chip_label(space: &SpaceSnapshot) -> String {
    let name = truncate_display_width(&space.name, 8);
    let busy = if space.busy_count > 0 { "◆" } else { "" };
    format!(" {busy}{name} ")
}

pub(crate) fn layout_dock_items(snapshot: &SessionSnapshot, area: Rect) -> Vec<DockItemBounds> {
    let mut items = Vec::new();
    let mut cursor_x = 1u16;

    let menu_width = display_width(DOCK_MENU_LABEL);
    if cursor_x + menu_width < area.width {
        items.push(DockItemBounds {
            x: cursor_x,
            width: menu_width,
            action: DockItemAction::Menu,
        });
        cursor_x += menu_width + 1;
    }

    for space in &snapshot.spaces {
        let w = display_width(&space_chip_label(space));
        if cursor_x + w + 1 >= area.width {
            break;
        }
        items.push(DockItemBounds {
            x: cursor_x,
            width: w,
            action: DockItemAction::Space(space.id),
        });
        cursor_x += w + 1;
    }

    let plus_width = 3u16;
    if cursor_x + plus_width + 1 < area.width {
        items.push(DockItemBounds {
            x: cursor_x,
            width: plus_width,
            action: DockItemAction::NewSpace,
        });
        cursor_x += plus_width + 1;
    }

    let duplicates = has_duplicate_titles(snapshot);
    let mut windows: Vec<&WindowSnapshot> = snapshot
        .windows
        .iter()
        .filter(|w| w.space == snapshot.active_space)
        .collect();
    windows.sort_by_key(|w| w.id);

    for win in windows {
        let label = dock_label(win, duplicates);
        let w = display_width(&label);
        if cursor_x + w + 1 >= area.width {
            break;
        }
        items.push(DockItemBounds {
            x: cursor_x,
            width: w,
            action: DockItemAction::Window(win.id),
        });
        cursor_x += w + 1;
    }

    items
}
