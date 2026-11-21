//! Drawing of the desktop, windows, dock, and modal overlays onto a `ratatui` buffer.

use crate::client::app::ClientApp;
use crate::client::clipboard::PaneSelection;
use crate::client::dock::{
    dock_divider_columns, dock_label, dock_session_badge, has_duplicate_titles,
    overflow_pill_label, space_chip_label,
};
use crate::client::model::{
    ButtonStyle, ChromeHoverTarget, ConfirmDialog, DockItemAction, HintAction, HintCard, HintRow,
    MenuRow, MenuState, NATIVE_BUTTON_STYLE, RenamePrompt, ResizeEdges, button_cluster_span,
    button_columns, scrollback_badge_layout,
};
use crate::client::mouse::chrome_hover_target;
use crate::client::text::{display_width, truncate_display_width};
use crate::client::{ACCENT, CHROME_TOP, DOCK_MENU_LABEL, TITLE_CAP_LEFT, TITLE_CAP_RIGHT};
use crate::protocol::{CellColor, DOCK_HEIGHT, RectDto, WindowSnapshot};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};

/// Draws a rounded box over `(x..right, y..bottom)` with custom horizontal/vertical glyphs,
/// resetting cells first so chrome never inherits attributes from occluded content.
#[allow(clippy::too_many_arguments)]
fn draw_styled_box(
    buf: &mut Buffer,
    x: u16,
    y: u16,
    right: u16,
    bottom: u16,
    horiz: &str,
    vert: &str,
    border_style: Style,
    clear_interior: bool,
) {
    if right <= x + 1 || bottom <= y + 1 {
        return;
    }
    if clear_interior {
        for cy in y..bottom {
            for cx in x..right {
                if let Some(c) = buf.cell_mut((cx, cy)) {
                    c.reset();
                }
            }
        }
    }
    for cx in x.saturating_add(1)..right.saturating_sub(1) {
        if let Some(c) = buf.cell_mut((cx, y)) {
            c.reset();
            c.set_symbol(horiz).set_style(border_style);
        }
        if let Some(c) = buf.cell_mut((cx, bottom.saturating_sub(1))) {
            c.reset();
            c.set_symbol(horiz).set_style(border_style);
        }
    }
    for cy in y.saturating_add(1)..bottom.saturating_sub(1) {
        if let Some(c) = buf.cell_mut((x, cy)) {
            c.reset();
            c.set_symbol(vert).set_style(border_style);
        }
        if let Some(c) = buf.cell_mut((right.saturating_sub(1), cy)) {
            c.reset();
            c.set_symbol(vert).set_style(border_style);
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
}

fn draw_rounded_box(
    buf: &mut Buffer,
    x: u16,
    y: u16,
    right: u16,
    bottom: u16,
    border_style: Style,
    clear_interior: bool,
) {
    draw_styled_box(
        buf,
        x,
        y,
        right,
        bottom,
        "─",
        "│",
        border_style,
        clear_interior,
    );
}

fn fill_row(buf: &mut Buffer, x_start: u16, x_end: u16, y: u16, symbol: &str, style: Style) {
    for cx in x_start..x_end {
        if let Some(c) = buf.cell_mut((cx, y)) {
            c.reset();
            c.set_symbol(symbol).set_style(style);
        }
    }
}

pub(crate) fn render_desktop(buf: &mut Buffer, area: Rect, app: &ClientApp) {
    // The desktop is intentionally unpainted: cells keep the host terminal's own
    // background instead of tinting it with a wallpaper colour.
    let visible = app.visible_space_windows();
    let no_visible_windows = visible.is_empty();

    let hovered_resize =
        if app.drag.is_none() && app.menu.is_none() && app.dialog.is_none() && app.rename.is_none()
        {
            match chrome_hover_target(app, area, app.hover_point) {
                Some(ChromeHoverTarget::WindowResizeEdge(id, edges)) => Some((id, edges)),
                _ => None,
            }
        } else {
            None
        };

    for win in visible {
        let is_focused = app.snapshot.focused_window() == Some(win.id);
        let is_dragging = app.is_window_dragging(win.id);
        let is_resizing = app.is_window_resizing(win.id);
        let rect = app.effective_rect(win, area);
        let hover_edges = hovered_resize
            .filter(|(id, _)| *id == win.id)
            .map(|(_, edges)| edges);
        let selection = app
            .selection
            .filter(|sel| sel.window_id == win.id && (sel.anchor != sel.head || !sel.active));
        render_window(
            buf,
            area,
            win,
            rect,
            is_focused,
            is_dragging,
            is_resizing,
            app.hover_point,
            hover_edges,
            selection,
            NATIVE_BUTTON_STYLE,
        );
    }

    if let Some(target) = app.active_snap_preview(area) {
        let (desktop_cols, desktop_rows) = app.effective_desktop_size(area);
        let preview = target.rect(desktop_cols, desktop_rows);
        render_snap_preview(buf, area, preview);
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

/// Draws a lightweight dashed accent outline showing where a dragged window will snap on release.
fn render_snap_preview(buf: &mut Buffer, desktop: Rect, rect: RectDto) {
    let max_y = desktop.height.saturating_sub(DOCK_HEIGHT);
    if rect.width < 4 || rect.height < 4 || rect.x >= desktop.width || rect.y >= max_y {
        return;
    }
    let right = rect.x.saturating_add(rect.width).min(desktop.width);
    let bottom = rect.y.saturating_add(rect.height).min(max_y);
    let style = Style::default().fg(ACCENT).add_modifier(Modifier::BOLD);
    draw_styled_box(buf, rect.x, rect.y, right, bottom, "┄", "┆", style, false);
}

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

pub(crate) fn render_desktop_hint(buf: &mut Buffer, card: &HintCard, hover: Option<(u16, u16)>) {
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

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_window(
    buf: &mut Buffer,
    desktop: Rect,
    win: &WindowSnapshot,
    rect: RectDto,
    focused: bool,
    dragging: bool,
    resizing: bool,
    hover: Option<(u16, u16)>,
    hovered_resize: Option<ResizeEdges>,
    selection: Option<PaneSelection>,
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

    // Active drag/resize highlights the border in ACCENT; otherwise focus is conveyed with weight.
    let border_style = if dragging {
        Style::default().fg(ACCENT).add_modifier(Modifier::BOLD)
    } else if focused {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default().add_modifier(Modifier::DIM)
    };
    draw_rounded_box(buf, rect.x, rect.y, right, bottom, border_style, true);

    if let Some(edges) = hovered_resize {
        highlight_resize_edges(buf, rect.x, rect.y, right, bottom, edges);
    }

    render_window_controls(buf, win, rect, focused, hover, style);
    render_window_title_pill(buf, win, rect, right, width, focused, dragging, style);
    render_window_scrollback_badge(buf, desktop, win, rect, hover);
    render_window_cells(buf, win, rect, width, height, selection);
    if resizing {
        render_resize_dimensions_badge(buf, rect, width, height);
    }
}

fn highlight_resize_edges(
    buf: &mut Buffer,
    x: u16,
    y: u16,
    right: u16,
    bottom: u16,
    edges: ResizeEdges,
) {
    let highlight = Style::default().fg(ACCENT).add_modifier(Modifier::BOLD);
    let last_x = right.saturating_sub(1);
    let last_y = bottom.saturating_sub(1);

    if edges.top && edges.left {
        if let Some(c) = buf.cell_mut((x, y)) {
            c.modifier.remove(Modifier::DIM);
            c.set_style(highlight);
        }
        return;
    }
    if edges.top && edges.right {
        if let Some(c) = buf.cell_mut((last_x, y)) {
            c.modifier.remove(Modifier::DIM);
            c.set_style(highlight);
        }
        return;
    }
    if edges.left {
        for cy in y.saturating_add(1)..bottom {
            if let Some(c) = buf.cell_mut((x, cy)) {
                c.modifier.remove(Modifier::DIM);
                c.set_style(highlight);
            }
        }
    }
    if edges.right {
        for cy in y.saturating_add(1)..bottom {
            if let Some(c) = buf.cell_mut((last_x, cy)) {
                c.modifier.remove(Modifier::DIM);
                c.set_style(highlight);
            }
        }
    }
    if edges.bottom {
        for cx in x..right {
            if let Some(c) = buf.cell_mut((cx, last_y)) {
                c.modifier.remove(Modifier::DIM);
                c.set_style(highlight);
            }
        }
    }
}

fn render_window_controls(
    buf: &mut Buffer,
    win: &WindowSnapshot,
    rect: RectDto,
    focused: bool,
    hover: Option<(u16, u16)>,
    style: ButtonStyle,
) {
    let Some((min_col, max_col, close_col)) = button_columns(rect, style) else {
        return;
    };
    let Some((cluster_start, cluster_end)) = button_cluster_span(rect, style) else {
        return;
    };

    // Open a clean gap in the top border around and between the three window buttons.
    for x in cluster_start..=cluster_end {
        if let Some(c) = buf.cell_mut((x, rect.y)) {
            c.reset();
            c.set_symbol(" ");
        }
    }

    let dim = if focused {
        Modifier::empty()
    } else {
        Modifier::DIM
    };
    let hovered_at = |column: u16| hover == Some((column, rect.y));
    let cluster_hovered =
        hover.is_some_and(|(hx, hy)| hy == rect.y && hx >= cluster_start && hx <= cluster_end);

    match style {
        ButtonStyle::Mac => {
            let show_glyphs = cluster_hovered;
            let show_color = focused || cluster_hovered;
            for (x, glyph, color) in [
                (close_col, "⊗", Color::Red),
                (min_col, "⊖", Color::Yellow),
                (max_col, "⊕", Color::Green),
            ] {
                let sym = if show_glyphs { glyph } else { "●" };
                let cell_style = if show_color {
                    let mut s = Style::default().fg(color);
                    if hovered_at(x) {
                        s = s.add_modifier(Modifier::BOLD);
                    }
                    s
                } else {
                    Style::default().add_modifier(Modifier::DIM)
                };
                if let Some(c) = buf.cell_mut((x, rect.y)) {
                    c.reset();
                    c.set_symbol(sym).set_style(cell_style);
                }
            }
        }
        ButtonStyle::Windows => {
            let max_sym = if win.maximized { "❐" } else { "□" };
            for (x, sym, is_close) in [
                (min_col, "−", false),
                (max_col, max_sym, false),
                (close_col, "✕", true),
            ] {
                let cell_style = if hovered_at(x) {
                    let mut s = Style::default()
                        .add_modifier(Modifier::REVERSED)
                        .add_modifier(Modifier::BOLD);
                    if is_close {
                        s = s.fg(Color::Red);
                    }
                    s
                } else {
                    Style::default().add_modifier(dim)
                };
                if let Some(c) = buf.cell_mut((x, rect.y)) {
                    c.reset();
                    c.set_symbol(sym).set_style(cell_style);
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_window_title_pill(
    buf: &mut Buffer,
    win: &WindowSnapshot,
    rect: RectDto,
    right: u16,
    width: u16,
    focused: bool,
    dragging: bool,
    style: ButtonStyle,
) {
    let pill_left = rect.x
        + match style {
            ButtonStyle::Mac if width >= 12 => 8,
            _ => 2,
        };
    let pill_right = match style {
        ButtonStyle::Windows if width >= 12 => right.saturating_sub(8),
        _ => right.saturating_sub(2),
    };
    if pill_right <= pill_left + 7 {
        return;
    }

    let available = pill_right - pill_left;
    let display_title = if win.exited {
        match win.exit_code {
            Some(code) if code != 0 => format!("{} [exit {}]", win.title, code),
            _ => format!("{} [exited]", win.title),
        }
    } else {
        win.title.clone()
    };
    let title = truncate_display_width(&display_title, available.saturating_sub(4) as usize);
    let body = format!(" {title} ");
    let body_len = display_width(&body);
    let total = body_len + 2;
    let pill_x = match style {
        ButtonStyle::Mac => pill_right.saturating_sub(total).max(pill_left),
        ButtonStyle::Windows => pill_left,
    };

    let cap_style = if dragging {
        Style::default().fg(ACCENT).add_modifier(Modifier::BOLD)
    } else if focused {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default().add_modifier(Modifier::DIM)
    };
    if let Some(c) = buf.cell_mut((pill_x, rect.y)) {
        c.reset();
        c.set_symbol(&TITLE_CAP_LEFT.to_string())
            .set_style(cap_style);
    }

    let body_style = if dragging {
        Style::default()
            .fg(ACCENT)
            .add_modifier(Modifier::REVERSED)
            .add_modifier(Modifier::BOLD)
    } else if focused {
        Style::default()
            .add_modifier(Modifier::REVERSED)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default()
            .add_modifier(Modifier::REVERSED)
            .add_modifier(Modifier::DIM)
    };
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

fn render_window_scrollback_badge(
    buf: &mut Buffer,
    desktop: Rect,
    win: &WindowSnapshot,
    rect: RectDto,
    hover: Option<(u16, u16)>,
) {
    let Some((label, start_x, end_x, badge_row)) = scrollback_badge_layout(
        rect,
        win.modes.scrollback,
        win.modes.scrollback_len,
        desktop.width,
        desktop.height,
    ) else {
        return;
    };
    let hovered = hover.is_some_and(|(hx, hy)| hy == badge_row && hx >= start_x && hx < end_x);
    let badge_style = if hovered {
        Style::default()
            .fg(ACCENT)
            .add_modifier(Modifier::REVERSED)
            .add_modifier(Modifier::BOLD)
            .add_modifier(Modifier::UNDERLINED)
    } else {
        Style::default()
            .fg(ACCENT)
            .add_modifier(Modifier::REVERSED)
            .add_modifier(Modifier::BOLD)
    };
    for x in start_x..end_x {
        if let Some(c) = buf.cell_mut((x, badge_row)) {
            c.reset();
        }
    }
    buf.set_string(start_x, badge_row, &label, badge_style);
}

fn render_resize_dimensions_badge(buf: &mut Buffer, rect: RectDto, width: u16, height: u16) {
    let inner_w = width.saturating_sub(2);
    let inner_h = height.saturating_sub(CHROME_TOP + 1);
    if inner_w == 0 || inner_h == 0 {
        return;
    }
    let label = format!(" {inner_w}×{inner_h} ");
    let badge_w = display_width(&label);
    if badge_w > inner_w {
        return;
    }
    let x = rect.x + 1 + (inner_w - badge_w) / 2;
    let y = rect.y + CHROME_TOP + inner_h / 2;
    let style = Style::default()
        .fg(ACCENT)
        .add_modifier(Modifier::REVERSED)
        .add_modifier(Modifier::BOLD);
    for col in x..x.saturating_add(badge_w) {
        if let Some(c) = buf.cell_mut((col, y)) {
            c.reset();
        }
    }
    buf.set_string(x, y, &label, style);
}

fn render_window_cells(
    buf: &mut Buffer,
    win: &WindowSnapshot,
    rect: RectDto,
    width: u16,
    height: u16,
    selection: Option<PaneSelection>,
) {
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
            if selection.is_some_and(|sel| sel.contains(c, r)) {
                modifier.toggle(Modifier::REVERSED);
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
    } else if let Some(badge) = dock_session_badge(&app.snapshot) {
        let badge_w = display_width(&badge);
        if badge_w > 0 && items_end.saturating_add(3).saturating_add(badge_w) < area.width {
            let x = area.width.saturating_sub(badge_w + 1);
            buf.set_string(
                x,
                bar_y,
                badge,
                Style::default().add_modifier(Modifier::DIM),
            );
        }
    }

    if let Some(menu) = &app.menu {
        let mut fitted = menu.clone();
        fitted.relayout(area);
        render_menu(buf, area, &fitted, app.hover_point);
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
                let is_header = item.action.is_none();

                let active = (hovered || selected) && !is_header && item.enabled;
                let mut style = if is_header {
                    Style::default().fg(ACCENT).add_modifier(Modifier::BOLD)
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

pub(crate) fn place_cursor(frame: &mut ratatui::Frame<'_>, area: Rect, app: &ClientApp) {
    if let Some(prompt) = &app.rename {
        if let Some((x, y, width, _)) = RenamePrompt::layout(area) {
            let desktop_h = area.height.saturating_sub(DOCK_HEIGHT);
            let text_budget = width.saturating_sub(6) as usize;
            let shown = truncate_display_width(&prompt.buffer, text_budget);
            let cx = x + 4 + display_width(&shown);
            if cx < x + width - 1 && y + 2 < desktop_h {
                frame.set_cursor_position((cx, y + 2));
            }
        }
        return;
    }
    if app.dialog.is_some() || app.menu.is_some() {
        return;
    }
    let Some(win) = app.focused_window() else {
        return;
    };
    if win.minimized || win.exited || win.modes.hide_cursor || win.modes.scrollback > 0 {
        return;
    }
    let rect = app.effective_rect(win, area);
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

fn map_cell_color(c: CellColor) -> Color {
    match c {
        CellColor::Default => Color::Reset,
        CellColor::Indexed(i) => Color::Indexed(i),
        CellColor::Rgb(r, g, b) => Color::Rgb(r, g, b),
    }
}
