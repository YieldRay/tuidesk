//! Bottom-dock layout: menu, space chips, window pills, overflow pill, and section dividers.

use crate::client::DOCK_MENU_LABEL;
use crate::client::model::{DockItemAction, DockItemBounds};
use crate::client::text::{display_width, single_line, truncate_display_width};
use crate::protocol::{SessionSnapshot, SpaceSnapshot, WindowSnapshot};
use ratatui::layout::Rect;

/// Columns of a window title kept in a dock pill before the label is clipped.
pub(crate) const DOCK_TITLE_COLS: usize = 16;
/// Columns of a space name kept in a dock chip before the label is clipped.
pub(crate) const DOCK_SPACE_COLS: usize = 8;

fn activity_badge(busy: bool, alert: bool) -> &'static str {
    if busy {
        "◆"
    } else if alert {
        "•"
    } else {
        ""
    }
}

pub(crate) fn dock_label(win: &WindowSnapshot, duplicate_titles: bool) -> String {
    let badge = activity_badge(win.busy, win.has_alert);
    let sep = if badge.is_empty() { "" } else { " " };
    let clean = single_line(&win.title);
    let title = truncate_display_width(&clean, DOCK_TITLE_COLS);
    if duplicate_titles {
        format!(" {badge}{sep}#{} {title} ", win.id)
    } else {
        format!(" {badge}{sep}{title} ")
    }
}

pub(crate) fn has_duplicate_titles(snapshot: &SessionSnapshot) -> bool {
    let mut titles: Vec<String> = snapshot
        .windows
        .iter()
        .filter(|w| w.space == snapshot.active_space)
        .map(|w| truncate_display_width(&single_line(&w.title), DOCK_TITLE_COLS))
        .collect();
    titles.sort_unstable();
    titles.windows(2).any(|pair| pair[0] == pair[1])
}

pub(crate) fn space_chip_label(space: &SpaceSnapshot) -> String {
    let clean = single_line(&space.name);
    let name = truncate_display_width(&clean, DOCK_SPACE_COLS);
    let badge = activity_badge(space.busy_count > 0, space.alert_count > 0);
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
            DockItemAction::Space(_)
            | DockItemAction::SpaceOverflow(_)
            | DockItemAction::NewSpace => 1,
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

/// Computes the maximum columns allocated to the spaces section so many spaces never crowd out
/// the active-space window pills on the dock.
fn space_section_budget(available_after_menu: u16, has_windows: bool) -> u16 {
    if !has_windows {
        return available_after_menu;
    }
    // Cap spaces to ~38% of remaining dock width (minimum 16 cols so active chip + overflow + `+`
    // remain usable), while always leaving room for at least a window pill or overflow indicator.
    let min_window_reserve = 12u16;
    let max_with_reserve = available_after_menu.saturating_sub(min_window_reserve);
    let capped = ((available_after_menu as u32 * 38) / 100).max(16) as u16;
    capped
        .min(max_with_reserve.max(12))
        .min(available_after_menu)
}

/// Picks which spaces to display as chips within `budget` columns (including space for the
/// trailing `+` button and, if needed, a `+N` overflow pill), always keeping the active space
/// visible when possible.
fn select_visible_spaces(
    spaces: &[SpaceSnapshot],
    active_space: crate::protocol::SpaceId,
    budget: u16,
    plus_width: u16,
) -> (Vec<usize>, usize) {
    let widths: Vec<u16> = spaces
        .iter()
        .map(|space| display_width(&space_chip_label(space)))
        .collect();
    let total = spaces.len();
    let all_chips_w: u16 = widths.iter().enumerate().fold(0u16, |acc, (idx, &w)| {
        acc.saturating_add(w).saturating_add(u16::from(idx > 0))
    });
    let total_with_plus = if total > 0 {
        all_chips_w.saturating_add(1).saturating_add(plus_width)
    } else {
        plus_width
    };
    if total_with_plus <= budget {
        return ((0..total).collect(), 0);
    }

    let active_idx = spaces
        .iter()
        .position(|s| s.id == active_space)
        .unwrap_or(0);
    let mut chosen: Vec<usize> = Vec::new();
    let mut used_chips_w = 0u16;

    // Order candidates so the active space gets priority, then earlier spaces in order.
    let mut candidates: Vec<usize> = Vec::with_capacity(total);
    if total > 0 {
        candidates.push(active_idx);
        for idx in 0..total {
            if idx != active_idx {
                candidates.push(idx);
            }
        }
    }

    for idx in candidates {
        let next_count = chosen.len() + 1;
        let next_chips_w = used_chips_w
            .saturating_add(widths[idx])
            .saturating_add(u16::from(!chosen.is_empty()));
        let hidden = total.saturating_sub(next_count);
        let overflow_w = if hidden > 0 {
            1 + display_width(&overflow_pill_label(hidden))
        } else {
            0
        };
        let total_needed = next_chips_w
            .saturating_add(overflow_w)
            .saturating_add(1)
            .saturating_add(plus_width);
        if total_needed <= budget {
            chosen.push(idx);
            used_chips_w = next_chips_w;
        } else if idx == active_idx {
            // Never let a shorter inactive space displace the active space on narrow docks.
            break;
        }
    }

    chosen.sort_unstable();
    let hidden = total.saturating_sub(chosen.len());
    (chosen, hidden)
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

    let duplicates = has_duplicate_titles(snapshot);
    let mut windows: Vec<&WindowSnapshot> = snapshot
        .windows
        .iter()
        .filter(|w| w.space == snapshot.active_space)
        .collect();
    windows.sort_by_key(|w| w.id);

    // Reserve a 3-column divider gap (` │ `) before the spaces group when the menu is present.
    let space_start = if has_menu {
        cursor_x.saturating_add(3)
    } else {
        cursor_x
    };
    let mut space_cursor = space_start;
    let mut placed_space_section = false;
    let available_after_menu = right_limit.saturating_sub(space_start);
    let plus_width = 3u16;
    let space_budget = space_section_budget(available_after_menu, !windows.is_empty());
    let (visible_space_indices, hidden_spaces) = select_visible_spaces(
        &snapshot.spaces,
        snapshot.active_space,
        space_budget,
        plus_width,
    );

    for idx in visible_space_indices {
        let space = &snapshot.spaces[idx];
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

    if hidden_spaces > 0 {
        let overflow_w = display_width(&overflow_pill_label(hidden_spaces));
        if space_cursor.saturating_add(overflow_w) <= right_limit {
            items.push(DockItemBounds {
                x: space_cursor,
                width: overflow_w,
                action: DockItemAction::SpaceOverflow(hidden_spaces),
            });
            space_cursor = space_cursor.saturating_add(overflow_w + 1);
            placed_space_section = true;
        }
    }

    if space_cursor.saturating_add(plus_width) <= right_limit {
        items.push(DockItemBounds {
            x: space_cursor,
            width: plus_width,
            action: DockItemAction::NewSpace,
        });
        space_cursor = space_cursor.saturating_add(plus_width + 1);
        placed_space_section = true;
    }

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
