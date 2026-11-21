//! Bottom-dock layout: menu, space chips, window pills, overflow pill, and section dividers.

use crate::client::DOCK_MENU_LABEL;
use crate::client::model::{DockItemAction, DockItemBounds};
use crate::client::text::{display_width, truncate_display_width};
use crate::protocol::{SessionSnapshot, SpaceSnapshot, WindowSnapshot};
use ratatui::layout::Rect;

pub(crate) fn dock_label(win: &WindowSnapshot, duplicate_titles: bool) -> String {
    let marker = if win.busy {
        "◆ "
    } else if win.has_alert {
        "• "
    } else {
        ""
    };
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
    let badge = if space.busy_count > 0 {
        "◆"
    } else if space.alert_count > 0 {
        "•"
    } else {
        ""
    };
    format!(" {badge}{name} ")
}

pub(crate) fn overflow_pill_label(hidden_count: usize) -> String {
    format!(" +{hidden_count} ")
}

/// Optional right-aligned session badge shown only for named (non-default) sessions.
pub(crate) fn dock_session_badge(snapshot: &SessionSnapshot) -> Option<String> {
    if snapshot.session_name == "default" || snapshot.session_name.is_empty() {
        return None;
    }
    let name = truncate_display_width(&snapshot.session_name, 16);
    Some(format!("[{name}]"))
}

/// Screen columns where subtle `│` section dividers sit between dock groups.
pub(crate) fn dock_divider_columns(items: &[DockItemBounds]) -> Vec<u16> {
    let mut dividers = Vec::new();
    let mut prev_group: Option<u8> = None;
    let mut prev_end = 0u16;

    for item in items {
        let group = match item.action {
            DockItemAction::Menu => 0,
            DockItemAction::Space(_) | DockItemAction::NewSpace => 1,
            DockItemAction::Window(_) | DockItemAction::WindowOverflow(_) => 2,
        };
        if let Some(prev) = prev_group
            && prev != group
            && item.x >= prev_end + 3
        {
            dividers.push(prev_end + 1);
        }
        prev_group = Some(group);
        prev_end = item.x.saturating_add(item.width);
    }

    dividers
}

pub(crate) fn layout_dock_items(snapshot: &SessionSnapshot, area: Rect) -> Vec<DockItemBounds> {
    let mut items = Vec::new();
    let mut cursor_x = 1u16;
    let right_limit = area.width.saturating_sub(1);

    let menu_width = display_width(DOCK_MENU_LABEL);
    let mut has_menu = false;
    if cursor_x.saturating_add(menu_width) <= right_limit {
        items.push(DockItemBounds {
            x: cursor_x,
            width: menu_width,
            action: DockItemAction::Menu,
        });
        cursor_x = cursor_x.saturating_add(menu_width);
        has_menu = true;
    }

    // Reserve a 3-column divider gap (` │ `) before the spaces group when the menu is present.
    let space_start = if has_menu {
        cursor_x.saturating_add(3)
    } else {
        cursor_x
    };
    let mut space_cursor = space_start;
    let mut placed_space_section = false;

    for space in &snapshot.spaces {
        let w = display_width(&space_chip_label(space));
        if space_cursor.saturating_add(w) > right_limit {
            break;
        }
        items.push(DockItemBounds {
            x: space_cursor,
            width: w,
            action: DockItemAction::Space(space.id),
        });
        space_cursor = space_cursor.saturating_add(w + 1);
        placed_space_section = true;
    }

    let plus_width = 3u16;
    if space_cursor.saturating_add(plus_width) <= right_limit {
        items.push(DockItemBounds {
            x: space_cursor,
            width: plus_width,
            action: DockItemAction::NewSpace,
        });
        space_cursor = space_cursor.saturating_add(plus_width + 1);
        placed_space_section = true;
    }

    let duplicates = has_duplicate_titles(snapshot);
    let mut windows: Vec<&WindowSnapshot> = snapshot
        .windows
        .iter()
        .filter(|w| w.space == snapshot.active_space)
        .collect();
    windows.sort_by_key(|w| w.id);

    if windows.is_empty() {
        return items;
    }

    // Advance past the last placed section plus a 3-column ` │ ` divider gap.
    let window_start = if placed_space_section {
        // `space_cursor` already includes a trailing 1-column gap after the last space chip.
        space_cursor.saturating_add(2)
    } else if has_menu {
        cursor_x.saturating_add(3)
    } else {
        cursor_x
    };

    let widths: Vec<u16> = windows
        .iter()
        .map(|win| display_width(&dock_label(win, duplicates)))
        .collect();

    // First try fitting every active-space window without an overflow pill.
    let total_windows_width: u16 = widths.iter().enumerate().fold(0u16, |acc, (idx, &w)| {
        acc.saturating_add(w).saturating_add(u16::from(idx > 0))
    });

    if window_start.saturating_add(total_windows_width) <= right_limit {
        let mut x = window_start;
        for (win, w) in windows.iter().zip(widths) {
            items.push(DockItemBounds {
                x,
                width: w,
                action: DockItemAction::Window(win.id),
            });
            x = x.saturating_add(w + 1);
        }
        return items;
    }

    // Not all windows fit: find the maximum prefix that still leaves room for the `+N` pill.
    let total = windows.len();
    let mut best_fit: Option<(usize, u16)> = None;
    let mut prefix_width = 0u16;
    for fit in 0..total {
        if fit > 0 {
            prefix_width = prefix_width
                .saturating_add(widths[fit - 1])
                .saturating_add(u16::from(fit > 1));
        }
        let remaining = total - fit;
        let overflow_w = display_width(&overflow_pill_label(remaining));
        let gap = u16::from(fit > 0);
        let needed = prefix_width.saturating_add(gap).saturating_add(overflow_w);
        if window_start.saturating_add(needed) <= right_limit {
            best_fit = Some((fit, overflow_w));
        } else {
            break;
        }
    }

    if let Some((fit, overflow_w)) = best_fit {
        let mut x = window_start;
        for (win, w) in windows.iter().zip(widths).take(fit) {
            items.push(DockItemBounds {
                x,
                width: w,
                action: DockItemAction::Window(win.id),
            });
            x = x.saturating_add(w + 1);
        }
        items.push(DockItemBounds {
            x,
            width: overflow_w,
            action: DockItemAction::WindowOverflow(total - fit),
        });
    }

    items
}
