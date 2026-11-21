//! Drawing of the desktop, windows, dock, and modal overlays onto a `ratatui` buffer.

use super::*;

pub(crate) fn render_desktop(buf: &mut Buffer, area: Rect, app: &ClientApp) {
    // The desktop is intentionally unpainted: cells keep the host terminal's own
    // background instead of tinting it with a wallpaper colour.
    let visible = app.visible_space_windows();

    let no_visible_windows = visible.is_empty();
    for win in visible {
        let is_focused = app.snapshot.focused_window() == Some(win.id);
        let rect = app.effective_rect(win);
        render_window(
            buf,
            area,
            win,
            rect,
            is_focused,
            app.hover_point,
            NATIVE_BUTTON_STYLE,
        );
    }

    // An empty desktop doubles as a keyboard reference instead of dead space.
    if no_visible_windows
        && app.menu.is_none()
        && app.dialog.is_none()
        && let Some(card) = app.hint_card(area)
    {
        render_desktop_hint(buf, &card, app.hover_point);
    }

    render_dock(buf, area, app);
    if let Some(dialog) = &app.dialog {
        let mut fitted = dialog.clone();
        fitted.relayout(area);
        render_dialog(buf, area, &fitted, app.hover_point);
    }
    if let Some(prompt) = &app.rename {
        render_rename_prompt(buf, area, prompt);
    }
}

/// Shortcuts the desktop actually honours in each empty-desktop state.
pub(crate) fn desktop_hint_entries(
    no_windows: bool,
    multiple_spaces: bool,
) -> Vec<(&'static str, &'static str, HintAction)> {
    let mut entries: Vec<(&'static str, &'static str, HintAction)> = if no_windows {
        vec![
            ("n", "New window", HintAction::NewWindow),
            ("m", "Menu", HintAction::OpenMenu),
            ("q", "Detach", HintAction::Detach),
        ]
    } else {
        vec![
            ("← →", "Select window", HintAction::SelectWindow),
            ("Enter", "Focus / restore", HintAction::ActivateWindow),
            ("Delete", "Close selected", HintAction::CloseSelected),
            ("n", "New window", HintAction::NewWindow),
            ("m", "Menu", HintAction::OpenMenu),
            ("q", "Detach", HintAction::Detach),
        ]
    };
    if multiple_spaces {
        entries.insert(0, ("1–9", "Switch space", HintAction::NextSpace));
    }
    entries
}

pub(crate) fn layout_hint_card(
    no_windows: bool,
    multiple_spaces: bool,
    area: Rect,
) -> Option<HintCard> {
    pub(crate) const FOOTER: &str = "Right-click the desktop for the menu";
    let entries = desktop_hint_entries(no_windows, multiple_spaces);

    let key_width = entries
        .iter()
        .map(|(key, _, _)| key.chars().count())
        .max()
        .unwrap_or(0) as u16;
    let text_width = entries
        .iter()
        .map(|(_, label, _)| label.chars().count())
        .max()
        .unwrap_or(0) as u16;
    let width = (key_width + text_width + 8)
        .max(FOOTER.chars().count() as u16 + 4)
        .max(30)
        .min(area.width.saturating_sub(2));
    let height = entries.len() as u16 + 6;
    let desktop_h = area.height.saturating_sub(DOCK_HEIGHT);
    if height >= desktop_h || width < 12 {
        return None;
    }

    let x = (area.width.saturating_sub(width)) / 2;
    let y = (desktop_h.saturating_sub(height)) / 2;
    Some(HintCard {
        x,
        y,
        width,
        height,
        footer: FOOTER,
        key_width,
        rows: entries
            .iter()
            .enumerate()
            .map(|(index, (key, label, action))| HintRow {
                y: y + 3 + index as u16,
                key,
                label,
                action: *action,
            })
            .collect(),
    })
}

pub(crate) fn render_desktop_hint(buf: &mut Buffer, card: &HintCard, hover: Option<(u16, u16)>) {
    let HintCard {
        x,
        y,
        width,
        height,
        footer,
        key_width,
        rows,
    } = card;
    let (x, y, width, height, key_width) = (*x, *y, *width, *height, *key_width);
    let right = x + width;
    let bottom = y + height;
    let border_style = Style::default().add_modifier(Modifier::DIM);

    for cx in x.saturating_add(1)..right.saturating_sub(1) {
        if let Some(c) = buf.cell_mut((cx, y)) {
            c.reset();
            c.set_symbol("─").set_style(border_style);
        }
        if let Some(c) = buf.cell_mut((cx, bottom.saturating_sub(1))) {
            c.reset();
            c.set_symbol("─").set_style(border_style);
        }
    }
    for cy in y.saturating_add(1)..bottom.saturating_sub(1) {
        if let Some(c) = buf.cell_mut((x, cy)) {
            c.reset();
            c.set_symbol("│").set_style(border_style);
        }
        if let Some(c) = buf.cell_mut((right.saturating_sub(1), cy)) {
            c.reset();
            c.set_symbol("│").set_style(border_style);
        }
    }
    for (cx, cy, sym) in [
        (x, y, "╭"),
        (right.saturating_sub(1), y, "╮"),
        (x, bottom.saturating_sub(1), "╰"),
        (right.saturating_sub(1), bottom.saturating_sub(1), "╯"),
    ] {
        if let Some(c) = buf.cell_mut((cx, cy)) {
            c.reset();
            c.set_symbol(sym).set_style(border_style);
        }
    }

    buf.set_string(
        x + 2,
        y + 1,
        "Desktop",
        Style::default().add_modifier(Modifier::BOLD),
    );

    for row_def in rows {
        let row = row_def.y;
        if row >= bottom.saturating_sub(2) {
            break;
        }
        let hovered =
            hover.is_some_and(|(hx, hy)| hy == row && hx > x && hx < right.saturating_sub(1));
        if hovered {
            for cx in x.saturating_add(1)..right.saturating_sub(1) {
                if let Some(c) = buf.cell_mut((cx, row)) {
                    c.reset();
                    c.set_symbol(" ")
                        .set_style(Style::default().add_modifier(Modifier::REVERSED));
                }
            }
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
        buf.set_string(x + 2, row, row_def.key, key_style);
        buf.set_string(x + 2 + key_width + 2, row, row_def.label, label_style);
    }

    let footer_row = bottom.saturating_sub(2);
    buf.set_string(
        x + 2,
        footer_row,
        footer
            .chars()
            .take(width.saturating_sub(4) as usize)
            .collect::<String>(),
        Style::default().add_modifier(Modifier::DIM),
    );
}

pub(crate) fn render_window(
    buf: &mut Buffer,
    desktop: Rect,
    win: &WindowSnapshot,
    rect: RectDto,
    focused: bool,
    hover: Option<(u16, u16)>,
    style: ButtonStyle,
) {
    let max_y = desktop.height.saturating_sub(DOCK_HEIGHT);
    if rect.width < 6 || rect.height < 5 || rect.x >= desktop.width || rect.y >= max_y {
        return;
    }

    let right = rect.x.saturating_add(rect.width).min(desktop.width);
    let bottom = rect.y.saturating_add(rect.height).min(max_y);
    let width = right.saturating_sub(rect.x);
    let height = bottom.saturating_sub(rect.y);
    if width < 4 || height < 4 {
        return;
    }

    // Borders use the terminal's default foreground; focus is conveyed with weight.
    let border_style = if focused {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default().add_modifier(Modifier::DIM)
    };

    // Body: blank cells occlude whatever is behind the window while keeping the
    // terminal's configured background colour.
    for y in rect.y.saturating_add(1)..bottom.saturating_sub(1) {
        for x in rect.x.saturating_add(1)..right.saturating_sub(1) {
            if let Some(cell) = buf.cell_mut((x, y)) {
                cell.reset();
            }
        }
    }

    // Single-row frame: the top border carries the traffic lights and the title pill.
    // Reset every chrome cell first so it never inherits attributes from the window it occludes
    // (`set_style` merges with the existing cell otherwise).
    for x in rect.x.saturating_add(1)..right.saturating_sub(1) {
        if let Some(c) = buf.cell_mut((x, rect.y)) {
            c.reset();
            c.set_symbol("─").set_style(border_style);
        }
        if let Some(c) = buf.cell_mut((x, bottom.saturating_sub(1))) {
            c.reset();
            c.set_symbol("─").set_style(border_style);
        }
    }
    for y in rect.y.saturating_add(1)..bottom.saturating_sub(1) {
        if let Some(c) = buf.cell_mut((rect.x, y)) {
            c.reset();
            c.set_symbol("│").set_style(border_style);
        }
        if let Some(c) = buf.cell_mut((right.saturating_sub(1), y)) {
            c.reset();
            c.set_symbol("│").set_style(border_style);
        }
    }
    for (x, y, sym) in [
        (rect.x, rect.y, "╭"),
        (right.saturating_sub(1), rect.y, "╮"),
        (rect.x, bottom.saturating_sub(1), "╰"),
        (right.saturating_sub(1), bottom.saturating_sub(1), "╯"),
    ] {
        if let Some(c) = buf.cell_mut((x, y)) {
            c.reset();
            c.set_symbol(sym).set_style(border_style);
        }
    }

    // Window controls embedded in the border. Placement and glyphs follow the host
    // platform; colours come from the terminal palette so both themes stay readable.
    if let Some((min_col, max_col, close_col)) = button_columns(rect, style) {
        let dim = if focused {
            Modifier::empty()
        } else {
            Modifier::DIM
        };
        let hovered_at = |column: u16| hover == Some((column, rect.y));
        match style {
            ButtonStyle::Mac => {
                let (close_sym, min_sym, max_sym) = (
                    if hovered_at(close_col) { "⊗" } else { "●" },
                    if hovered_at(min_col) { "⊖" } else { "●" },
                    if hovered_at(max_col) { "⊕" } else { "●" },
                );
                for (x, sym, color) in [
                    (close_col, close_sym, Color::Red),
                    (min_col, min_sym, Color::Yellow),
                    (max_col, max_sym, Color::Green),
                ] {
                    if let Some(c) = buf.cell_mut((x, rect.y)) {
                        c.reset();
                        c.set_symbol(sym)
                            .set_style(Style::default().fg(color).add_modifier(dim));
                    }
                }
            }
            ButtonStyle::Windows => {
                let max_sym = if win.maximized { "❐" } else { "□" };
                for (x, sym, base) in [
                    (min_col, "-", Style::default()),
                    (max_col, max_sym, Style::default()),
                    (close_col, "✕", Style::default()),
                ] {
                    let style = if hovered_at(x) {
                        base.add_modifier(Modifier::REVERSED)
                            .add_modifier(Modifier::BOLD)
                    } else {
                        base.add_modifier(dim)
                    };
                    if let Some(c) = buf.cell_mut((x, rect.y)) {
                        c.reset();
                        c.set_symbol(sym).set_style(style);
                    }
                }
            }
        }
    }

    // Title pill interrupting the border. The caps merge with a reversed interior,
    // producing a filled capsule in the terminal's own foreground/background pair.
    let pill_left = rect.x
        + match style {
            ButtonStyle::Mac if width >= 12 => 8,
            _ => 2,
        };
    let pill_right = match style {
        ButtonStyle::Windows if width >= 12 => right.saturating_sub(8),
        _ => right.saturating_sub(2),
    };
    if pill_right > pill_left + 7 {
        let available = pill_right - pill_left;
        let title = truncate_chars(&win.title, available.saturating_sub(4) as usize);
        let body = format!(" {title} ");
        let body_len = body.chars().count() as u16;
        let total = body_len + 2;
        // The title hugs the side opposite the controls.
        let pill_x = match style {
            ButtonStyle::Mac => pill_right.saturating_sub(total).max(pill_left),
            ButtonStyle::Windows => pill_left,
        };

        let cap_style = if focused {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default().add_modifier(Modifier::DIM)
        };
        if let Some(c) = buf.cell_mut((pill_x, rect.y)) {
            c.reset();
            c.set_symbol(&TITLE_CAP_LEFT.to_string())
                .set_style(cap_style);
        }
        let body_style = if focused {
            Style::default()
                .add_modifier(Modifier::REVERSED)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
                .add_modifier(Modifier::REVERSED)
                .add_modifier(Modifier::DIM)
        };
        // Reset the title body cells so the reversed pill never inherits attributes from below.
        for i in 0..body_len {
            if let Some(c) = buf.cell_mut((pill_x + 1 + i, rect.y)) {
                c.reset();
            }
        }
        buf.set_string(pill_x + 1, rect.y, &body, body_style);
        if let Some(c) = buf.cell_mut((pill_x + 1 + body_len, rect.y)) {
            c.reset();
            c.set_symbol(&TITLE_CAP_RIGHT.to_string())
                .set_style(cap_style);
        }
    }

    // Terminal grid.
    let inner_w = width.saturating_sub(2);
    let inner_h = height.saturating_sub(CHROME_TOP + 1);
    let copy_rows = inner_h.min(win.rows);
    let copy_cols = inner_w.min(win.cols);

    for r in 0..copy_rows {
        for c in 0..copy_cols {
            let idx = r as usize * win.cols as usize + c as usize;
            let Some(src) = win.cells.get(idx) else {
                continue;
            };
            if src.wide_continuation {
                continue;
            }
            let dst_x = rect.x + 1 + c;
            let dst_y = rect.y + CHROME_TOP + r;
            let Some(dst) = buf.cell_mut((dst_x, dst_y)) else {
                continue;
            };

            let fg = map_cell_color(src.fg);
            let bg = map_cell_color(src.bg);

            let mut modifier = Modifier::empty();
            if src.bold {
                modifier |= Modifier::BOLD;
            }
            if src.dim {
                modifier |= Modifier::DIM;
            }
            if src.italic {
                modifier |= Modifier::ITALIC;
            }
            if src.underline {
                modifier |= Modifier::UNDERLINED;
            }
            // Reverse video must survive even when both colors are the terminal default
            // (swapping two `Color::Reset` values is a no-op).
            if src.inverse {
                modifier |= Modifier::REVERSED;
            }

            let sym = if src.text.is_empty() {
                " "
            } else {
                src.text.as_str()
            };
            dst.set_symbol(sym)
                .set_style(Style::default().fg(fg).bg(bg).add_modifier(modifier));
        }
    }
}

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
                let Some(space) = app.snapshot.spaces.iter().find(|s| s.id == id) else {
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
                let Some(win) = app.snapshot.windows.iter().find(|w| w.id == id) else {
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
        };

        buf.set_string(item.x, bar_y, label, style);
    }

    if let Some((notice, _)) = &app.status_notice {
        let text: String = truncate_chars(notice, area.width.saturating_sub(4) as usize);
        let width = text.chars().count() as u16;
        let x = area.width.saturating_sub(width + 2);
        buf.set_string(
            x,
            bar_y,
            text,
            Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
        );
    }

    if let Some(menu) = &app.menu {
        render_menu(buf, area, menu, app.hover_point);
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

    // Like the windows, the dialog keeps the terminal's own background and only
    // draws chrome, so no fixed theme is required.
    for y in dialog.y..bottom {
        for x in dialog.x..right {
            if let Some(c) = buf.cell_mut((x, y)) {
                c.reset();
            }
        }
    }

    let border_style = Style::default().fg(Color::Red).add_modifier(Modifier::BOLD);
    for x in dialog.x.saturating_add(1)..right.saturating_sub(1) {
        if let Some(c) = buf.cell_mut((x, dialog.y)) {
            c.set_symbol("─").set_style(border_style);
        }
        if let Some(c) = buf.cell_mut((x, bottom.saturating_sub(1))) {
            c.set_symbol("─").set_style(border_style);
        }
    }
    for y in dialog.y.saturating_add(1)..bottom.saturating_sub(1) {
        if let Some(c) = buf.cell_mut((dialog.x, y)) {
            c.set_symbol("│").set_style(border_style);
        }
        if let Some(c) = buf.cell_mut((right.saturating_sub(1), y)) {
            c.set_symbol("│").set_style(border_style);
        }
    }
    for (x, y, sym) in [
        (dialog.x, dialog.y, "╭"),
        (right.saturating_sub(1), dialog.y, "╮"),
        (dialog.x, bottom.saturating_sub(1), "╰"),
        (right.saturating_sub(1), bottom.saturating_sub(1), "╯"),
    ] {
        if let Some(c) = buf.cell_mut((x, y)) {
            c.set_symbol(sym).set_style(border_style);
        }
    }

    let inner_x = dialog.x + 2;
    let inner_w = right.saturating_sub(dialog.x + 4) as usize;
    // Every body row is bounds-checked against the dialog bottom so a shrunken dialog can never
    // index outside the buffer.
    let last_text_row = bottom.saturating_sub(1);
    let put = |row: u16, text: String, style: Style, buf: &mut Buffer| {
        if row >= dialog.y && row < last_text_row {
            buf.set_string(inner_x, row, text, style);
        }
    };
    put(
        dialog.y + 1,
        dialog.heading.chars().take(inner_w).collect::<String>(),
        Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
        buf,
    );
    put(
        dialog.y + 3,
        dialog.line_one.chars().take(inner_w).collect::<String>(),
        Style::default(),
        buf,
    );
    put(
        dialog.y + 4,
        dialog.line_two.chars().take(inner_w).collect::<String>(),
        Style::default().add_modifier(Modifier::DIM),
        buf,
    );

    for (index, label) in [
        (ConfirmDialog::CANCEL, "Cancel"),
        (ConfirmDialog::CLOSE, dialog.confirm_label),
    ] {
        let row = dialog.item_row(index);
        if row >= bottom.saturating_sub(1) {
            continue;
        }
        let active = dialog.selected == index
            || hover.is_some_and(|(hx, hy)| hy == row && hx > dialog.x && hx < right - 1);
        let mut style = if index == ConfirmDialog::CLOSE {
            Style::default().fg(Color::Red)
        } else {
            Style::default()
        };
        if active {
            style = style
                .add_modifier(Modifier::REVERSED)
                .add_modifier(Modifier::BOLD);
        }
        for x in dialog.x.saturating_add(1)..right.saturating_sub(1) {
            if let Some(c) = buf.cell_mut((x, row)) {
                c.reset();
                c.set_symbol(" ").set_style(style);
            }
        }
        buf.set_string(inner_x, row, label, style);
    }
}

pub(crate) fn render_rename_prompt(buf: &mut Buffer, area: Rect, prompt: &RenamePrompt) {
    let desktop_h = area.height.saturating_sub(DOCK_HEIGHT);
    let width = 44.min(area.width.saturating_sub(4)).max(24);
    let height = 5u16;
    if height >= desktop_h || width < 12 {
        return;
    }
    let x = area.width.saturating_sub(width) / 2;
    let y = desktop_h.saturating_sub(height) / 2;
    let right = x + width;
    let bottom = y + height;
    let border_style = Style::default().fg(ACCENT).add_modifier(Modifier::BOLD);

    for cy in y..bottom {
        for cx in x..right {
            if let Some(c) = buf.cell_mut((cx, cy)) {
                c.reset();
            }
        }
    }
    for cx in x.saturating_add(1)..right.saturating_sub(1) {
        if let Some(c) = buf.cell_mut((cx, y)) {
            c.set_symbol("─").set_style(border_style);
        }
        if let Some(c) = buf.cell_mut((cx, bottom.saturating_sub(1))) {
            c.set_symbol("─").set_style(border_style);
        }
    }
    for cy in y.saturating_add(1)..bottom.saturating_sub(1) {
        if let Some(c) = buf.cell_mut((x, cy)) {
            c.set_symbol("│").set_style(border_style);
        }
        if let Some(c) = buf.cell_mut((right.saturating_sub(1), cy)) {
            c.set_symbol("│").set_style(border_style);
        }
    }
    for (cx, cy, sym) in [
        (x, y, "╭"),
        (right.saturating_sub(1), y, "╮"),
        (x, bottom.saturating_sub(1), "╰"),
        (right.saturating_sub(1), bottom.saturating_sub(1), "╯"),
    ] {
        if let Some(c) = buf.cell_mut((cx, cy)) {
            c.set_symbol(sym).set_style(border_style);
        }
    }

    buf.set_string(
        x + 2,
        y + 1,
        "Rename space",
        Style::default().add_modifier(Modifier::BOLD),
    );
    let field = format!("> {}", prompt.buffer);
    buf.set_string(
        x + 2,
        y + 2,
        field
            .chars()
            .take(width.saturating_sub(4) as usize)
            .collect::<String>(),
        Style::default().fg(ACCENT),
    );
    buf.set_string(
        x + 2,
        y + 3,
        "Enter to apply · Esc to cancel",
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

    // Menus paint with the terminal's default background, like the window bodies.
    let border_style = Style::default().add_modifier(Modifier::BOLD);

    for y in menu.y..bottom {
        for x in menu.x..right {
            if let Some(c) = buf.cell_mut((x, y)) {
                c.reset();
            }
        }
    }

    for x in menu.x.saturating_add(1)..right.saturating_sub(1) {
        if let Some(c) = buf.cell_mut((x, menu.y)) {
            c.set_symbol("─").set_style(border_style);
        }
        if let Some(c) = buf.cell_mut((x, bottom.saturating_sub(1))) {
            c.set_symbol("─").set_style(border_style);
        }
    }
    for y in menu.y.saturating_add(1)..bottom.saturating_sub(1) {
        if let Some(c) = buf.cell_mut((menu.x, y)) {
            c.set_symbol("│").set_style(border_style);
        }
        if let Some(c) = buf.cell_mut((right.saturating_sub(1), y)) {
            c.set_symbol("│").set_style(border_style);
        }
    }
    if let Some(c) = buf.cell_mut((menu.x, menu.y)) {
        c.set_symbol("╭").set_style(border_style);
    }
    if let Some(c) = buf.cell_mut((right.saturating_sub(1), menu.y)) {
        c.set_symbol("╮").set_style(border_style);
    }
    if let Some(c) = buf.cell_mut((menu.x, bottom.saturating_sub(1))) {
        c.set_symbol("╰").set_style(border_style);
    }
    if let Some(c) = buf.cell_mut((right.saturating_sub(1), bottom.saturating_sub(1))) {
        c.set_symbol("╯").set_style(border_style);
    }

    let inner_width = right.saturating_sub(menu.x + 2) as usize;
    for (idx, item) in menu.items.iter().enumerate() {
        let row = menu.row_y(idx);
        if row >= bottom.saturating_sub(1) {
            break;
        }
        let hovered =
            hover.is_some_and(|(hx, hy)| hy == row && hx > menu.x && hx < right.saturating_sub(1));
        let selected = menu.selected == Some(idx) && item.action.is_some();
        let is_header = item.action.is_none();

        let active = (hovered || selected) && !is_header && item.enabled;
        let mut style = if is_header {
            Style::default().fg(ACCENT).add_modifier(Modifier::BOLD)
        } else if item.danger {
            Style::default().fg(Color::Red)
        } else if !item.enabled {
            Style::default().add_modifier(Modifier::DIM)
        } else {
            Style::default()
        };
        if active {
            style = style
                .add_modifier(Modifier::REVERSED)
                .add_modifier(Modifier::BOLD);
        }

        for x in menu.x.saturating_add(1)..right.saturating_sub(1) {
            if let Some(c) = buf.cell_mut((x, row)) {
                c.reset();
                c.set_symbol(" ").set_style(style);
            }
        }

        let label: String = item.label.chars().take(inner_width).collect();
        buf.set_string(menu.x + 2, row, label, style);

        if item.separator_after && row + 1 < bottom.saturating_sub(1) {
            for x in menu.x.saturating_add(1)..right.saturating_sub(1) {
                if let Some(c) = buf.cell_mut((x, row + 1)) {
                    c.set_symbol("─")
                        .set_style(Style::default().add_modifier(Modifier::DIM));
                }
            }
        }
    }
}

pub(crate) fn place_cursor(frame: &mut ratatui::Frame<'_>, area: Rect, app: &ClientApp) {
    if let Some(prompt) = &app.rename {
        let desktop_h = area.height.saturating_sub(DOCK_HEIGHT);
        let width = 44.min(area.width.saturating_sub(4)).max(24);
        let height = 5u16;
        if height < desktop_h && width >= 12 {
            let x = area.width.saturating_sub(width) / 2;
            let y = desktop_h.saturating_sub(height) / 2;
            let cx = x + 4 + prompt.buffer.chars().count() as u16;
            if cx < x + width - 1 && y + 2 < desktop_h {
                frame.set_cursor_position((cx, y + 2));
            }
        }
        return;
    }
    if app.menu.is_some() {
        return;
    }
    let Some(win) = app.focused_window() else {
        return;
    };
    if win.minimized || win.exited || win.modes.hide_cursor || win.modes.scrollback > 0 {
        return;
    }
    let rect = app.effective_rect(win);
    let inner_w = rect.width.saturating_sub(2);
    let inner_h = rect.height.saturating_sub(CHROME_TOP + 1);
    if win.modes.cursor_col >= inner_w || win.modes.cursor_row >= inner_h {
        return;
    }
    let cx = rect.x + 1 + win.modes.cursor_col;
    let cy = rect.y + CHROME_TOP + win.modes.cursor_row;
    if cx < area.width && cy < area.height.saturating_sub(DOCK_HEIGHT) {
        frame.set_cursor_position((cx, cy));
    }
}

pub(crate) fn map_cell_color(c: CellColor) -> Color {
    match c {
        CellColor::Default => Color::Reset,
        CellColor::Indexed(i) => Color::Indexed(i),
        CellColor::Rgb(r, g, b) => Color::Rgb(r, g, b),
    }
}

pub(crate) struct TerminalGuard;

impl TerminalGuard {
    pub(crate) fn enter() -> Result<Self> {
        enable_raw_mode()?;
        let mut stdout = io::stdout();
        execute!(
            stdout,
            EnterAlternateScreen,
            EnableMouseCapture,
            EnableBracketedPaste,
            cursor::Hide
        )?;
        Ok(Self)
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let mut stdout: Stdout = io::stdout();
        let _ = execute!(
            stdout,
            cursor::Show,
            DisableBracketedPaste,
            DisableMouseCapture,
            LeaveAlternateScreen
        );
        let _ = disable_raw_mode();
    }
}
