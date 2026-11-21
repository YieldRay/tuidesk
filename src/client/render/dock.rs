//! Bottom dock rendering: menu trigger, spaces, window pills, dividers, and right-aligned badges.

use super::overlays::render_menu;
use crate::client::app::ClientApp;
use crate::client::dock::{
    dock_divider_columns, dock_label, dock_session_badge, has_duplicate_titles,
    overflow_pill_label, space_chip_label,
};
use crate::client::model::DockItemAction;
use crate::client::text::{display_width, truncate_display_width};
use crate::client::{ACCENT, DOCK_MENU_LABEL};
use crate::protocol::DOCK_HEIGHT;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};

pub(crate) fn render_dock(buf: &mut Buffer, area: Rect, app: &ClientApp) {
    if area.height < DOCK_HEIGHT {
        return;
    }
    let bar_y = area.height - 1;

    // No full-width bar: the dock floats on the terminal's own background.
    for x in 0..area.width {
        if let Some(c) = buf.cell_mut((x, bar_y)) {
            c.reset();
        }
    }

    let duplicates = has_duplicate_titles(&app.snapshot);
    for item in &app.dock_items {
        let hovered = app
            .hover_point
            .is_some_and(|(hx, hy)| hy == bar_y && hx >= item.x && hx < item.x + item.width);

        let (label, style) = match item.action {
            DockItemAction::Menu => (
                DOCK_MENU_LABEL.to_string(),
                if hovered {
                    Style::default()
                        .add_modifier(Modifier::REVERSED)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().add_modifier(Modifier::BOLD)
                },
            ),
            DockItemAction::Space(id) => {
                let Some(space) = app.space_by_id(id) else {
                    continue;
                };
                let active = app.snapshot.active_space == id;
                let style = if active {
                    Style::default()
                        .add_modifier(Modifier::REVERSED)
                        .add_modifier(Modifier::BOLD)
                } else if hovered {
                    Style::default().add_modifier(Modifier::UNDERLINED)
                } else if space.window_count == 0 {
                    Style::default().add_modifier(Modifier::DIM)
                } else {
                    Style::default()
                };
                (space_chip_label(space), style)
            }
            DockItemAction::NewSpace => (
                " + ".to_string(),
                if hovered {
                    Style::default()
                        .add_modifier(Modifier::REVERSED)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().add_modifier(Modifier::DIM)
                },
            ),
            DockItemAction::Window(id) => {
                let Some(win) = app.window(id) else {
                    continue;
                };
                let focused = app.snapshot.focused_window() == Some(id) && !win.minimized;
                let selected_on_desktop =
                    app.snapshot.focused_window().is_none() && app.desktop_selected == Some(id);
                let style = if focused || selected_on_desktop {
                    Style::default()
                        .add_modifier(Modifier::REVERSED)
                        .add_modifier(Modifier::BOLD)
                } else if win.minimized {
                    Style::default().add_modifier(Modifier::DIM)
                } else if hovered {
                    Style::default().add_modifier(Modifier::UNDERLINED)
                } else {
                    Style::default()
                };
                (dock_label(win, duplicates), style)
            }
            DockItemAction::SpaceOverflow(count) | DockItemAction::WindowOverflow(count) => {
                let style = if hovered {
                    Style::default()
                        .fg(ACCENT)
                        .add_modifier(Modifier::REVERSED)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(ACCENT).add_modifier(Modifier::BOLD)
                };
                (overflow_pill_label(count), style)
            }
        };

        buf.set_string(item.x, bar_y, label, style);
    }

    let divider_style = Style::default().add_modifier(Modifier::DIM);
    for col in dock_divider_columns(&app.dock_items) {
        if let Some(c) = buf.cell_mut((col, bar_y)) {
            c.reset();
            c.set_symbol("│").set_style(divider_style);
        }
    }

    let items_end = app
        .dock_items
        .iter()
        .map(|i| i.x.saturating_add(i.width))
        .max()
        .unwrap_or(0);

    if let Some((notice, _)) = &app.status_notice {
        let available = area.width.saturating_sub(items_end.saturating_add(4));
        if available >= 6 {
            let text = truncate_display_width(notice, available as usize);
            let width = display_width(&text);
            let x = area.width.saturating_sub(width + 1);
            buf.set_string(
                x,
                bar_y,
                text,
                Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
            );
        }
    } else {
        let mut right_x = area.width.saturating_sub(1);
        if let Some(badge) = dock_session_badge(&app.snapshot) {
            let badge_w = display_width(&badge);
            if badge_w > 0 && items_end.saturating_add(3).saturating_add(badge_w) <= right_x {
                right_x -= badge_w;
                buf.set_string(
                    right_x,
                    bar_y,
                    badge,
                    Style::default().add_modifier(Modifier::DIM),
                );
                right_x = right_x.saturating_sub(1);
            }
        }
        let prefix_badge = if app.prefix_armed {
            Some((
                format!(" {} … ", app.prefix_key.caret_label()),
                Style::default()
                    .fg(ACCENT)
                    .add_modifier(Modifier::REVERSED)
                    .add_modifier(Modifier::BOLD),
            ))
        } else if !app.prefix_enabled {
            Some((
                " RAW ".to_string(),
                Style::default().add_modifier(Modifier::DIM),
            ))
        } else {
            None
        };
        if let Some((badge, style)) = prefix_badge {
            let badge_w = display_width(&badge);
            if badge_w > 0 && items_end.saturating_add(2).saturating_add(badge_w) <= right_x {
                right_x -= badge_w;
                buf.set_string(right_x, bar_y, badge, style);
            }
        }
    }

    if let Some(menu) = &app.menu {
        let mut fitted = menu.clone();
        fitted.relayout(area);
        render_menu(buf, area, &fitted, app.hover_point);
    }
}
