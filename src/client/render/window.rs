//! Window chrome (frame, controls, title pill, badges) and PTY cell buffer rendering.

use super::draw_rounded_box;
use crate::client::clipboard::PaneSelection;
use crate::client::model::{
    ButtonStyle, ResizeEdges, button_cluster_span, button_columns, scrollback_badge_layout,
    window_title_pill_layout,
};
use crate::client::text::display_width;
use crate::client::{ACCENT, CHROME_TOP, TITLE_CAP_LEFT, TITLE_CAP_RIGHT};
use crate::protocol::{CellColor, DOCK_HEIGHT, RectDto, WindowSnapshot};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};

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

    let clipped_rect = RectDto {
        x: rect.x,
        y: rect.y,
        width,
        height,
    };
    render_window_controls(buf, win, clipped_rect, focused, hover, style);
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
    let Some(pill) = window_title_pill_layout(win, rect.x, right, width, style) else {
        return;
    };
    let pill_x = pill.pill_x;
    let body = &pill.body;
    let body_len = pill.body_len;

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
    buf.set_string(pill_x + 1, rect.y, body, body_style);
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
    // Display the actual PTY size being committed even if the window is clipped against the edge.
    let (pty_rows, pty_cols) = rect.inner_size();
    let label = format!(" {pty_cols}×{pty_rows} ");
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
            let next_is_cont = c + 1 < win.cols
                && win
                    .cells
                    .get(idx + 1)
                    .is_some_and(|next| next.wide_continuation);
            let sym = if src.text.is_empty() {
                " "
            } else {
                src.text.as_str()
            };
            let is_wide = next_is_cont || display_width(sym) > 1;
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
            let selected = selection.is_some_and(|sel| {
                sel.contains(c, r) || (is_wide && c + 1 < copy_cols && sel.contains(c + 1, r))
            });
            if selected {
                modifier.toggle(Modifier::REVERSED);
            }

            // Never let a 2-column glyph at the rightmost visible column bleed over the border `│`.
            let rendered_sym = if is_wide && c + 1 >= copy_cols {
                " "
            } else {
                sym
            };
            dst.set_symbol(rendered_sym)
                .set_style(Style::default().fg(fg).bg(bg).add_modifier(modifier));
        }
    }
}

fn map_cell_color(c: CellColor) -> Color {
    match c {
        CellColor::Default => Color::Reset,
        CellColor::Indexed(i) => Color::Indexed(i),
        CellColor::Rgb(r, g, b) => Color::Rgb(r, g, b),
    }
}
