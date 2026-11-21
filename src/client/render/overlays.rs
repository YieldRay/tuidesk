//! Modal overlays: desktop hint card, scrollable menus, confirmation dialogs, and rename prompts.

use super::{draw_rounded_box, fill_row};
use crate::client::ACCENT;
use crate::client::model::{
    ConfirmDialog, HintAction, HintCard, HintRow, MenuRow, MenuState, RenamePrompt,
};
use crate::client::text::{display_width, truncate_display_width};
use crate::protocol::DOCK_HEIGHT;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};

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

    let x = area.width.saturating_sub(width) / 2;
    let y = desktop_h.saturating_sub(height) / 2;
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

pub(super) fn render_desktop_hint(buf: &mut Buffer, card: &HintCard, hover: Option<(u16, u16)>) {
    let right = card.x + card.width;
    let bottom = card.y + card.height;
    let border_style = Style::default().add_modifier(Modifier::DIM);
    draw_rounded_box(buf, card.x, card.y, right, bottom, border_style, false);

    for row_def in &card.rows {
        let row = row_def.y;
        if row >= bottom.saturating_sub(1) {
            break;
        }
        let hovered =
            hover.is_some_and(|(hx, hy)| hy == row && hx > card.x && hx < right.saturating_sub(1));
        if hovered {
            fill_row(
                buf,
                card.x.saturating_add(1),
                right.saturating_sub(1),
                row,
                " ",
                Style::default().add_modifier(Modifier::REVERSED),
            );
        }
        let key_style = if hovered {
            Style::default()
                .add_modifier(Modifier::REVERSED)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(ACCENT).add_modifier(Modifier::BOLD)
        };
        let label_style = if hovered {
            Style::default().add_modifier(Modifier::REVERSED)
        } else {
            Style::default().add_modifier(Modifier::DIM)
        };
        buf.set_string(card.x + 2, row, row_def.key, key_style);
        buf.set_string(
            card.x + 2 + card.key_width + 2,
            row,
            row_def.label,
            label_style,
        );
    }
}

pub(crate) fn render_dialog(
    buf: &mut Buffer,
    area: Rect,
    dialog: &ConfirmDialog,
    hover: Option<(u16, u16)>,
) {
    let max_y = area.height.saturating_sub(DOCK_HEIGHT);
    let right = (dialog.x + dialog.width).min(area.width);
    let bottom = (dialog.y + dialog.height).min(max_y);
    if right <= dialog.x + 2 || bottom <= dialog.y + 2 {
        return;
    }

    let border_style = Style::default().fg(Color::Red).add_modifier(Modifier::BOLD);
    draw_rounded_box(buf, dialog.x, dialog.y, right, bottom, border_style, true);

    let inner_x = dialog.x + 2;
    let inner_w = right.saturating_sub(dialog.x + 4) as usize;
    let last_text_row = bottom.saturating_sub(1);
    let put = |row: u16, text: String, style: Style, buf: &mut Buffer| {
        if row >= dialog.y && row < last_text_row {
            buf.set_string(inner_x, row, text, style);
        }
    };
    put(
        dialog.y + 1,
        truncate_display_width(&dialog.heading, inner_w),
        Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
        buf,
    );
    put(
        dialog.y + 3,
        truncate_display_width(&dialog.message, inner_w),
        Style::default().add_modifier(Modifier::DIM),
        buf,
    );

    for (index, label) in [
        (ConfirmDialog::CANCEL, "Cancel"),
        (ConfirmDialog::CONFIRM, dialog.confirm_label),
    ] {
        let row = dialog.item_row(index);
        if row >= bottom.saturating_sub(1) {
            continue;
        }
        let active = dialog.selected == index
            || hover.is_some_and(|(hx, hy)| hy == row && hx > dialog.x && hx < right - 1);
        let mut style = if index == ConfirmDialog::CONFIRM {
            Style::default().fg(Color::Red)
        } else {
            Style::default()
        };
        if active {
            style = style
                .add_modifier(Modifier::REVERSED)
                .add_modifier(Modifier::BOLD);
        }
        fill_row(
            buf,
            dialog.x.saturating_add(1),
            right.saturating_sub(1),
            row,
            " ",
            style,
        );
        buf.set_string(inner_x, row, label, style);
    }
}

pub(crate) fn render_rename_prompt(buf: &mut Buffer, area: Rect, prompt: &RenamePrompt) {
    let Some((x, y, width, height)) = RenamePrompt::layout(area) else {
        return;
    };
    let right = x + width;
    let bottom = y + height;
    let border_style = Style::default().fg(ACCENT).add_modifier(Modifier::BOLD);
    draw_rounded_box(buf, x, y, right, bottom, border_style, true);

    let max_field_w = width.saturating_sub(4) as usize;
    buf.set_string(
        x + 2,
        y + 1,
        truncate_display_width("Rename space", max_field_w),
        Style::default().add_modifier(Modifier::BOLD),
    );
    buf.set_string(x + 2, y + 2, "> ", Style::default().fg(ACCENT));
    let text_budget = max_field_w.saturating_sub(2);
    let shown = truncate_display_width(&prompt.buffer, text_budget);
    let buffer_style = if prompt.pristine && !shown.is_empty() {
        Style::default().fg(ACCENT).add_modifier(Modifier::REVERSED)
    } else {
        Style::default().fg(ACCENT)
    };
    buf.set_string(x + 4, y + 2, shown, buffer_style);
    buf.set_string(
        x + 2,
        y + 3,
        truncate_display_width("Enter · Esc", max_field_w),
        Style::default().add_modifier(Modifier::DIM),
    );
}

pub(crate) fn render_menu(
    buf: &mut Buffer,
    area: Rect,
    menu: &MenuState,
    hover: Option<(u16, u16)>,
) {
    let max_y = area.height.saturating_sub(DOCK_HEIGHT);
    if menu.y >= max_y || menu.width < 4 {
        return;
    }
    let height = menu.height().min(max_y.saturating_sub(menu.y));
    let right = (menu.x + menu.width).min(area.width);
    let bottom = (menu.y + height).min(max_y);
    if right <= menu.x + 1 || bottom <= menu.y + 1 {
        return;
    }

    let border_style = Style::default().add_modifier(Modifier::BOLD);
    draw_rounded_box(buf, menu.x, menu.y, right, bottom, border_style, true);

    let indicator_x = right.saturating_sub(3);
    if menu.can_scroll_up()
        && indicator_x > menu.x + 1
        && let Some(c) = buf.cell_mut((indicator_x, menu.y))
    {
        c.reset();
        c.set_symbol("▲")
            .set_style(Style::default().fg(ACCENT).add_modifier(Modifier::BOLD));
    }
    if menu.can_scroll_down()
        && indicator_x > menu.x + 1
        && let Some(c) = buf.cell_mut((indicator_x, bottom.saturating_sub(1)))
    {
        c.reset();
        c.set_symbol("▼")
            .set_style(Style::default().fg(ACCENT).add_modifier(Modifier::BOLD));
    }

    let inner_width = right.saturating_sub(menu.x + 2) as usize;
    let visible_rows = bottom.saturating_sub(menu.y + 2) as usize;
    let rows = menu.rows();
    for (rel, entry) in rows
        .iter()
        .skip(menu.scroll_offset)
        .take(visible_rows)
        .enumerate()
    {
        let row = menu.y + 1 + rel as u16;
        match *entry {
            MenuRow::Separator => {
                fill_row(
                    buf,
                    menu.x.saturating_add(1),
                    right.saturating_sub(1),
                    row,
                    "─",
                    Style::default().add_modifier(Modifier::DIM),
                );
            }
            MenuRow::Item(idx) => {
                let Some(item) = menu.items.get(idx) else {
                    continue;
                };
                let hovered = hover.is_some_and(|(hx, hy)| {
                    hy == row && hx > menu.x && hx < right.saturating_sub(1)
                });
                let selected = menu.selected == Some(idx) && item.action.is_some();
                let is_header = item.action.is_none() && !item.enabled;
                let is_info = item.action.is_none() && item.enabled;

                let active = (hovered || selected) && item.action.is_some() && item.enabled;
                let mut style = if is_header {
                    Style::default().fg(ACCENT).add_modifier(Modifier::BOLD)
                } else if is_info {
                    Style::default()
                } else if !item.enabled {
                    Style::default().add_modifier(Modifier::DIM)
                } else if item.danger {
                    Style::default().fg(Color::Red)
                } else {
                    Style::default()
                };
                if active {
                    style = style
                        .add_modifier(Modifier::REVERSED)
                        .add_modifier(Modifier::BOLD);
                }

                fill_row(
                    buf,
                    menu.x.saturating_add(1),
                    right.saturating_sub(1),
                    row,
                    " ",
                    style,
                );
                let label = truncate_display_width(&item.label, inner_width);
                buf.set_string(menu.x + 2, row, label, style);
            }
        }
    }
}
