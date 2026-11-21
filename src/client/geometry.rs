//! Window clamping and resize math shared with the daemon.

use crate::client::model::ResizeEdges;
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
