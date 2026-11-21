//! Window clamping, resize, unmaximize-drag, and tiling layout math shared across the client.

use crate::client::model::{ResizeEdges, TileSide};
use crate::protocol::{DOCK_HEIGHT, MIN_WINDOW_HEIGHT, MIN_WINDOW_WIDTH, RectDto};

pub(crate) fn compute_resized_rect(
    orig: RectDto,
    dx: i32,
    dy: i32,
    edges: ResizeEdges,
    desktop_cols: u16,
    desktop_rows: u16,
) -> RectDto {
    let usable_rows = desktop_rows
        .saturating_sub(DOCK_HEIGHT)
        .max(MIN_WINDOW_HEIGHT) as i32;
    let max_x = desktop_cols.max(MIN_WINDOW_WIDTH) as i32;

    let mut x1 = orig.x as i32;
    let mut y1 = orig.y as i32;
    let mut x2 = (orig.x as i32 + orig.width as i32).min(max_x);
    let mut y2 = (orig.y as i32 + orig.height as i32).min(usable_rows);

    if edges.left {
        let max_left = (x2 - MIN_WINDOW_WIDTH as i32).max(0);
        x1 = (x1 + dx).clamp(0, max_left);
    }
    if edges.right {
        let min_right = (x1 + MIN_WINDOW_WIDTH as i32).min(max_x);
        x2 = (x2 + dx).clamp(min_right, max_x);
    }
    if edges.top {
        let max_top = (y2 - MIN_WINDOW_HEIGHT as i32).max(0);
        y1 = (y1 + dy).clamp(0, max_top);
    }
    if edges.bottom {
        let min_bottom = (y1 + MIN_WINDOW_HEIGHT as i32).min(usable_rows);
        y2 = (y2 + dy).clamp(min_bottom, usable_rows);
    }

    RectDto {
        x: x1 as u16,
        y: y1 as u16,
        width: (x2 - x1).max(MIN_WINDOW_WIDTH as i32) as u16,
        height: (y2 - y1).max(MIN_WINDOW_HEIGHT as i32) as u16,
    }
}

/// Computes the restored starting rectangle when the user drags a maximized window by its title
/// bar, anchoring horizontally so the cursor stays centered over the restored title bar.
pub(crate) fn compute_unmaximized_drag_rect(
    restore_rect: Option<RectDto>,
    mouse_x: u16,
    mouse_y: u16,
    desktop_cols: u16,
    desktop_rows: u16,
) -> RectDto {
    let usable_rows = desktop_rows
        .saturating_sub(DOCK_HEIGHT)
        .max(MIN_WINDOW_HEIGHT);
    let (width, height) = match restore_rect {
        Some(r) => (r.width, r.height),
        None => RectDto::default_restore_size(desktop_cols, desktop_rows),
    };
    let clamped_w = width.clamp(MIN_WINDOW_WIDTH, desktop_cols.max(MIN_WINDOW_WIDTH));
    let clamped_h = height.clamp(MIN_WINDOW_HEIGHT, usable_rows.max(MIN_WINDOW_HEIGHT));
    RectDto {
        x: mouse_x.saturating_sub(clamped_w / 2),
        y: mouse_y,
        width: clamped_w,
        height: clamped_h,
    }
    .clamp_to_desktop(desktop_cols, desktop_rows)
}

/// Rectangle occupying one half of the desktop above the dock.
pub(crate) fn tile_half_rect(side: TileSide, desktop_cols: u16, desktop_rows: u16) -> RectDto {
    let usable_rows = desktop_rows
        .saturating_sub(DOCK_HEIGHT)
        .max(MIN_WINDOW_HEIGHT);
    let cols = desktop_cols.max(MIN_WINDOW_WIDTH);
    let left_w = cols / 2;
    let right_w = cols.saturating_sub(left_w);

    let raw = match side {
        TileSide::Left => RectDto {
            x: 0,
            y: 0,
            width: left_w,
            height: usable_rows,
        },
        TileSide::Right => RectDto {
            x: left_w,
            y: 0,
            width: right_w,
            height: usable_rows,
        },
    };
    raw.clamp_to_desktop(desktop_cols, desktop_rows)
}

/// Balanced grid covering the usable desktop for `count` visible windows.
pub(crate) fn tile_grid_rects(count: usize, desktop_cols: u16, desktop_rows: u16) -> Vec<RectDto> {
    if count == 0 {
        return Vec::new();
    }
    let usable_rows = desktop_rows
        .saturating_sub(DOCK_HEIGHT)
        .max(MIN_WINDOW_HEIGHT);
    let cols_total = desktop_cols.max(MIN_WINDOW_WIDTH);

    let grid_cols = (count as f64).sqrt().ceil() as usize;
    let grid_rows = count.div_ceil(grid_cols);

    let mut rects = Vec::with_capacity(count);
    let mut placed = 0usize;
    for row in 0..grid_rows {
        let y0 = (row * usable_rows as usize / grid_rows) as u16;
        let y1 = ((row + 1) * usable_rows as usize / grid_rows) as u16;
        let remaining = count - placed;
        let items_in_row = if row + 1 == grid_rows {
            remaining
        } else {
            grid_cols.min(remaining)
        };
        for col in 0..items_in_row {
            let x0 = (col * cols_total as usize / items_in_row) as u16;
            let x1 = ((col + 1) * cols_total as usize / items_in_row) as u16;
            let rect = RectDto {
                x: x0,
                y: y0,
                width: x1.saturating_sub(x0),
                height: y1.saturating_sub(y0),
            }
            .clamp_to_desktop(desktop_cols, desktop_rows);
            rects.push(rect);
            placed += 1;
        }
    }
    rects
}

/// Cascading stepped rectangles for `count` visible windows.
pub(crate) fn cascade_rects(count: usize, desktop_cols: u16, desktop_rows: u16) -> Vec<RectDto> {
    (0..count)
        .map(|idx| RectDto::cascade_step((idx % 8) as u16, desktop_cols, desktop_rows))
        .collect()
}
