//! Modal overlays: desktop hint card, scrollable menus, confirmation dialogs, and rename prompts.

use super::{draw_rounded_box, fill_row};
use crate::client::ACCENT;
use crate::client::model::{
    ConfirmDialog, HintCard, MenuItemKind, MenuRow, MenuState, RenamePrompt, Tooltip,
};
use crate::client::text::{display_width, truncate_display_width, wrapped_line_count};
use crate::protocol::DOCK_HEIGHT;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::widgets::{Paragraph, Widget, Wrap};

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
        let text_right = right.saturating_sub(2);
        let key_x = card.x.saturating_add(2);
        if key_x < text_right {
            let key = truncate_display_width(row_def.key, usize::from(text_right - key_x));
            buf.set_string(key_x, row, key, key_style);
        }
        let label_x = key_x.saturating_add(card.key_width).saturating_add(2);
        if label_x < text_right {
            let label = truncate_display_width(row_def.label, usize::from(text_right - label_x));
            buf.set_string(label_x, row, label, label_style);
        }
    }
}

pub(crate) fn render_dialog(
    buf: &mut Buffer,
    area: Rect,
    dialog: &ConfirmDialog,
    _hover: Option<(u16, u16)>,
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
    let inner_w = right.saturating_sub(dialog.x + 4);
    let inner_bottom = bottom.saturating_sub(1);

    render_wrapped_block(
        buf,
        dialog.heading_area(),
        inner_w,
        inner_bottom,
        &dialog.heading,
        Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
    );
    render_wrapped_block(
        buf,
        dialog.message_area(),
        inner_w,
        inner_bottom,
        &dialog.message,
        Style::default().add_modifier(Modifier::DIM),
    );

    for (index, label) in [
        (ConfirmDialog::CANCEL, "Cancel"),
        (ConfirmDialog::CONFIRM, dialog.confirm_label),
    ] {
        let row = dialog.item_row(index);
        if row <= dialog.y || row >= inner_bottom {
            continue;
        }
        let active = dialog.selected == index;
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
        if inner_w > 0 {
            let shown = truncate_display_width(label, usize::from(inner_w));
            buf.set_string(inner_x, row, shown, style);
        }
    }
}

fn render_wrapped_block(
    buf: &mut Buffer,
    mut area: Rect,
    max_width: u16,
    inner_bottom: u16,
    text: &str,
    style: Style,
) {
    area.width = area.width.min(max_width);
    area.height = area.height.min(inner_bottom.saturating_sub(area.y));
    if area.width > 0 && area.height > 0 {
        Paragraph::new(text)
            .style(style)
            .wrap(Wrap { trim: true })
            .render(area, buf);
    }
}

/// Draws the full text of a clipped chrome label above its anchor, falling back below.
pub(crate) fn render_tooltip(buf: &mut Buffer, area: Rect, tooltip: &Tooltip) {
    let dock_y = area.height.saturating_sub(DOCK_HEIGHT);
    let max_width = (area.width.saturating_mul(3) / 5)
        .max(12)
        .min(area.width.saturating_sub(2));
    if max_width < 6 {
        return;
    }

    let preferred_width = display_width(&tooltip.text).saturating_add(4);
    let width = preferred_width.min(max_width).max(8.min(max_width));
    let inner_width = width.saturating_sub(4);
    let desired_height = wrapped_line_count(&tooltip.text, inner_width).saturating_add(2);

    let above_space = tooltip.anchor.y.min(dock_y);
    let below_start = tooltip.anchor.y.saturating_add(tooltip.anchor.height);
    let below_space = dock_y.saturating_sub(below_start);

    let (y, height) = if above_space >= desired_height {
        (tooltip.anchor.y - desired_height, desired_height)
    } else if below_space >= desired_height {
        (below_start, desired_height)
    } else if above_space >= below_space && above_space >= 3 {
        (tooltip.anchor.y - above_space, above_space)
    } else if below_space >= 3 {
        (below_start, below_space)
    } else {
        return;
    };

    let max_x = area.width.saturating_sub(width + 1);
    if max_x < 1 {
        return;
    }
    let x = tooltip.anchor.x.min(max_x).max(1);

    let border_style = Style::default().add_modifier(Modifier::DIM);
    draw_rounded_box(buf, x, y, x + width, y + height, border_style, true);
    Paragraph::new(tooltip.text.as_str())
        .wrap(Wrap { trim: true })
        .render(Rect::new(x + 2, y + 1, width - 4, height - 2), buf);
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

    let inner_width = right.saturating_sub(menu.x + 4) as usize;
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
                let highlighted = match menu.selected {
                    Some(sel) => sel == idx,
                    None => hovered,
                };
                let (mut style, active) = match &item.kind {
                    MenuItemKind::Header => (
                        Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
                        false,
                    ),
                    MenuItemKind::Info => (Style::default(), false),
                    MenuItemKind::Action { danger, .. } => (
                        if *danger {
                            Style::default().fg(Color::Red)
                        } else {
                            Style::default()
                        },
                        highlighted,
                    ),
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
