//! Drawing of the desktop, windows, dock, and modal overlays onto a `ratatui` buffer.

mod dock;
mod overlays;
mod window;

pub(crate) use dock::render_dock;
pub(crate) use overlays::layout_hint_card;
#[cfg(test)]
pub(crate) use overlays::{desktop_hint_entries, render_dialog, render_menu, render_rename_prompt};
pub(crate) use window::render_window;

use crate::client::app::ClientApp;
use crate::client::model::{ChromeHoverTarget, NATIVE_BUTTON_STYLE, RenamePrompt};
use crate::client::mouse::chrome_hover_target;
use crate::client::text::{display_width, truncate_display_width};
use crate::client::{ACCENT, CHROME_TOP};
use crate::protocol::{DOCK_HEIGHT, RectDto};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};

/// Draws a rounded box over `(x..right, y..bottom)` with custom horizontal/vertical glyphs,
/// resetting cells first so chrome never inherits attributes from occluded content.
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_styled_box(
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

pub(super) fn draw_rounded_box(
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

pub(super) fn fill_row(
    buf: &mut Buffer,
    x_start: u16,
    x_end: u16,
    y: u16,
    symbol: &str,
    style: Style,
) {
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
        overlays::render_desktop_hint(buf, &card, app.hover_point);
    }

    render_dock(buf, area, app);
    if let Some(dialog) = &app.dialog {
        let mut fitted = dialog.clone();
        fitted.relayout(area);
        overlays::render_dialog(buf, area, &fitted, app.hover_point);
    }
    if let Some(prompt) = &app.rename {
        overlays::render_rename_prompt(buf, area, prompt);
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
