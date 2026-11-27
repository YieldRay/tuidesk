//! Drawing of the desktop, windows, dock, and modal overlays from a read-only `RenderView`.

mod dock;
mod overlays;
mod window;

pub(crate) use dock::render_dock;
#[cfg(test)]
pub(crate) use overlays::{render_dialog, render_menu, render_rename_prompt, render_tooltip};
pub(crate) use window::render_window;

use crate::client::ACCENT;
use crate::client::model::{Modal, NATIVE_BUTTON_STYLE, RenderView};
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

pub(crate) fn render_desktop(buf: &mut Buffer, area: Rect, view: &RenderView<'_>) {
    // The desktop is intentionally unpainted: cells keep the host terminal's own
    // background instead of tinting it with a wallpaper colour.
    for win in &view.windows {
        let hover_edges = view
            .hovered_resize
            .filter(|(id, _)| *id == win.snapshot.id)
            .map(|(_, edges)| edges);
        render_window(
            buf,
            area,
            win.snapshot,
            win.rect,
            win.focused,
            win.dragging,
            win.resizing,
            view.hover_point,
            hover_edges,
            win.selection,
            NATIVE_BUTTON_STYLE,
        );
    }

    if let Some(preview) = view.snap_preview {
        render_snap_preview(buf, area, preview);
    }

    // An empty desktop doubles as a keyboard reference instead of dead space.
    if let Some(card) = &view.hint_card {
        overlays::render_desktop_hint(buf, card, view.hover_point);
    }

    render_dock(buf, area, view);
    if let Some(tooltip) = &view.tooltip {
        overlays::render_tooltip(buf, area, tooltip);
    }
    match view.modal {
        Some(Modal::Menu(menu)) => {
            let mut fitted = menu.clone();
            fitted.relayout(area);
            overlays::render_menu(buf, area, &fitted, view.hover_point);
        }
        Some(Modal::Dialog(dialog)) => {
            let mut fitted = dialog.clone();
            fitted.relayout(area);
            overlays::render_dialog(buf, area, &fitted, view.hover_point);
        }
        Some(Modal::Rename(prompt)) => {
            overlays::render_rename_prompt(buf, area, prompt);
        }
        None => {}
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

pub(crate) fn place_cursor(frame: &mut ratatui::Frame<'_>, view: &RenderView<'_>) {
    if let Some(pos) = view.cursor_pos {
        frame.set_cursor_position(pos);
    }
}
