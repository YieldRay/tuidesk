//! Window clamping and resize math shared with the daemon.

use super::*;

pub(crate) fn clamp_client_rect(rect: RectDto, desktop_cols: u16, desktop_rows: u16) -> RectDto {
    rect.clamp_to_desktop(desktop_cols, desktop_rows, MIN_WIN_W, MIN_WIN_H)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn compute_resized_rect(
    orig: RectDto,
    dx: i32,
    dy: i32,
    left: bool,
    right: bool,
    top: bool,
    bottom: bool,
    desktop_cols: u16,
    desktop_rows: u16,
) -> RectDto {
    let usable_rows = desktop_rows.saturating_sub(DOCK_HEIGHT).max(MIN_WIN_H) as i32;
    let max_x = desktop_cols as i32;

    let mut x1 = orig.x as i32;
    let mut y1 = orig.y as i32;
    let mut x2 = orig.x as i32 + orig.width as i32;
    let mut y2 = orig.y as i32 + orig.height as i32;

    if left {
        x1 = (x1 + dx).clamp(0, x2 - MIN_WIN_W as i32);
    }
    if right {
        x2 = (x2 + dx).clamp(x1 + MIN_WIN_W as i32, max_x);
    }
    if top {
        y1 = (y1 + dy).clamp(0, y2 - MIN_WIN_H as i32);
    }
    if bottom {
        y2 = (y2 + dy).clamp(y1 + MIN_WIN_H as i32, usable_rows);
    }

    RectDto {
        x: x1 as u16,
        y: y1 as u16,
        width: (x2 - x1).max(MIN_WIN_W as i32) as u16,
        height: (y2 - y1).max(MIN_WIN_H as i32) as u16,
    }
}
