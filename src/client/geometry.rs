//! Window clamping, resize, snap-zone detection, linked-border resize, and tiling layouts.

use crate::client::model::ResizeEdges;
use crate::protocol::{
    DOCK_HEIGHT, MIN_WINDOW_HEIGHT, MIN_WINDOW_WIDTH, RectDto, SnapSlot, WindowId, WindowSnapshot,
};

/// Detects whether a pointer at `(mouse_x, mouse_y)` is in a left/right edge or corner snap zone
/// while dragging a window title bar.
///
/// The top edge (`y == 0`) stays free so windows can be aligned flush to the top row without
/// maximizing (use double-click or the maximize button to maximize).
/// - Left / right outer edge (`x == 0` or `x >= cols - 1`) snaps to left / right half.
/// - Left / right edge near the top (`y <= 1`) or bottom (`y >= usable_rows - 2`) snaps to a
///   quarter when the desktop fits four minimum-sized panes.
pub(crate) fn detect_snap_slot(
    mouse_x: u16,
    mouse_y: u16,
    desktop_cols: u16,
    desktop_rows: u16,
) -> Option<SnapSlot> {
    let usable_rows = desktop_rows.saturating_sub(DOCK_HEIGHT);
    if desktop_cols < MIN_WINDOW_WIDTH * 2 || usable_rows < MIN_WINDOW_HEIGHT {
        return None;
    }

    let can_quarter = usable_rows >= MIN_WINDOW_HEIGHT * 2;
    let at_left = mouse_x == 0;
    let at_right = mouse_x >= desktop_cols.saturating_sub(1);
    let near_top = mouse_y <= 1;
    let near_bottom = mouse_y >= usable_rows.saturating_sub(2) && mouse_y < usable_rows;

    if can_quarter {
        if at_left && near_top {
            return Some(SnapSlot::TopLeft);
        }
        if at_right && near_top {
            return Some(SnapSlot::TopRight);
        }
        if at_left && near_bottom {
            return Some(SnapSlot::BottomLeft);
        }
        if at_right && near_bottom {
            return Some(SnapSlot::BottomRight);
        }
    }

    if at_left {
        return Some(SnapSlot::Left);
    }
    if at_right {
        return Some(SnapSlot::Right);
    }
    None
}

/// Neighbor window whose border sits flush against the dragged edge of a resized window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LinkedNeighbor {
    pub(crate) id: WindowId,
    pub(crate) orig_rect: RectDto,
    pub(crate) edges: ResizeEdges,
}

/// Finds visible windows in the same space sharing a flush horizontal or vertical seam with
/// `orig` along the edges being resized.
pub(crate) fn find_linked_neighbors(
    target_id: WindowId,
    orig: RectDto,
    edges: ResizeEdges,
    visible_windows: &[&WindowSnapshot],
) -> Vec<LinkedNeighbor> {
    let mut linked = Vec::new();
    let orig_right = orig.x.saturating_add(orig.width);
    let orig_bottom = orig.y.saturating_add(orig.height);

    for win in visible_windows {
        if win.id == target_id {
            continue;
        }
        let r = win.rect;
        let r_right = r.x.saturating_add(r.width);
        let r_bottom = r.y.saturating_add(r.height);
        let vertical_overlap = r.y < orig_bottom && r_bottom > orig.y;
        let horizontal_overlap = r.x < orig_right && r_right > orig.x;

        let mut neighbor_edges = ResizeEdges {
            left: false,
            right: false,
            top: false,
            bottom: false,
        };
        if edges.right && r.x == orig_right && vertical_overlap {
            neighbor_edges.left = true;
        }
        if edges.left && r_right == orig.x && vertical_overlap {
            neighbor_edges.right = true;
        }
        if edges.bottom && r.y == orig_bottom && horizontal_overlap {
            neighbor_edges.top = true;
        }
        if edges.top && r_bottom == orig.y && horizontal_overlap {
            neighbor_edges.bottom = true;
        }
        if neighbor_edges.left
            || neighbor_edges.right
            || neighbor_edges.top
            || neighbor_edges.bottom
        {
            linked.push(LinkedNeighbor {
                id: win.id,
                orig_rect: r,
                edges: neighbor_edges,
            });
        }
    }
    linked
}

/// Clamps `(dx, dy)` so resizing `orig` alongside `neighbors` respects `MIN_WINDOW_WIDTH` /
/// `MIN_WINDOW_HEIGHT` and desktop bounds on every participating window.
pub(crate) fn clamp_linked_resize_delta(
    orig: RectDto,
    edges: ResizeEdges,
    neighbors: &[LinkedNeighbor],
    dx: i32,
    dy: i32,
    desktop_cols: u16,
    desktop_rows: u16,
) -> (i32, i32) {
    let usable_rows = desktop_rows
        .saturating_sub(DOCK_HEIGHT)
        .max(MIN_WINDOW_HEIGHT) as i32;
    let max_x = desktop_cols.max(MIN_WINDOW_WIDTH) as i32;

    let mut min_dx = i32::MIN;
    let mut max_dx = i32::MAX;
    let mut min_dy = i32::MIN;
    let mut max_dy = i32::MAX;

    let apply_bounds = |rect: RectDto,
                        e: ResizeEdges,
                        min_dx: &mut i32,
                        max_dx: &mut i32,
                        min_dy: &mut i32,
                        max_dy: &mut i32| {
        let x1 = rect.x as i32;
        let y1 = rect.y as i32;
        let x2 = (rect.x as i32 + rect.width as i32).min(max_x);
        let y2 = (rect.y as i32 + rect.height as i32).min(usable_rows);
        if e.left {
            *min_dx = (*min_dx).max(-x1);
            *max_dx = (*max_dx).min(x2 - MIN_WINDOW_WIDTH as i32 - x1);
        }
        if e.right {
            *min_dx = (*min_dx).max(x1 + MIN_WINDOW_WIDTH as i32 - x2);
            *max_dx = (*max_dx).min(max_x - x2);
        }
        if e.top {
            *min_dy = (*min_dy).max(-y1);
            *max_dy = (*max_dy).min(y2 - MIN_WINDOW_HEIGHT as i32 - y1);
        }
        if e.bottom {
            *min_dy = (*min_dy).max(y1 + MIN_WINDOW_HEIGHT as i32 - y2);
            *max_dy = (*max_dy).min(usable_rows - y2);
        }
    };

    apply_bounds(
        orig,
        edges,
        &mut min_dx,
        &mut max_dx,
        &mut min_dy,
        &mut max_dy,
    );
    for neighbor in neighbors {
        apply_bounds(
            neighbor.orig_rect,
            neighbor.edges,
            &mut min_dx,
            &mut max_dx,
            &mut min_dy,
            &mut max_dy,
        );
    }

    let clamped_dx = if min_dx <= max_dx {
        dx.clamp(min_dx, max_dx)
    } else {
        0
    };
    let clamped_dy = if min_dy <= max_dy {
        dy.clamp(min_dy, max_dy)
    } else {
        0
    };
    (clamped_dx, clamped_dy)
}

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

/// Computes the restored starting rectangle when the user drags a maximized or snapped window
/// by its title bar, anchoring horizontally so the cursor stays centered over the restored bar.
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

/// Master + Stack layout: places the first window (typically the focused window) in a ~58%
/// primary pane on the left and stacks the remaining windows vertically on the right.
/// Falls back to vertical stacking when the terminal is too narrow for two side-by-side panes.
pub(crate) fn tile_master_stack_rects(
    count: usize,
    desktop_cols: u16,
    desktop_rows: u16,
) -> Vec<RectDto> {
    if count == 0 {
        return Vec::new();
    }
    let usable_rows = desktop_rows
        .saturating_sub(DOCK_HEIGHT)
        .max(MIN_WINDOW_HEIGHT);
    let cols_total = desktop_cols.max(MIN_WINDOW_WIDTH);

    if count == 1 {
        return vec![RectDto {
            x: 0,
            y: 0,
            width: cols_total,
            height: usable_rows,
        }];
    }

    // If too narrow for two columns, stack vertically in one column.
    if cols_total < MIN_WINDOW_WIDTH * 2 {
        return (0..count)
            .map(|row| {
                let y0 = (row * usable_rows as usize / count) as u16;
                let y1 = ((row + 1) * usable_rows as usize / count) as u16;
                RectDto {
                    x: 0,
                    y: y0,
                    width: cols_total,
                    height: y1.saturating_sub(y0),
                }
                .clamp_to_desktop(desktop_cols, desktop_rows)
            })
            .collect();
    }

    let master_w = ((cols_total as u32 * 58) / 100).clamp(
        MIN_WINDOW_WIDTH as u32,
        cols_total.saturating_sub(MIN_WINDOW_WIDTH) as u32,
    ) as u16;
    let stack_w = cols_total.saturating_sub(master_w);
    let stack_count = count - 1;

    let mut rects = Vec::with_capacity(count);
    rects.push(
        RectDto {
            x: 0,
            y: 0,
            width: master_w,
            height: usable_rows,
        }
        .clamp_to_desktop(desktop_cols, desktop_rows),
    );
    for idx in 0..stack_count {
        let y0 = (idx * usable_rows as usize / stack_count) as u16;
        let y1 = ((idx + 1) * usable_rows as usize / stack_count) as u16;
        rects.push(
            RectDto {
                x: master_w,
                y: y0,
                width: stack_w,
                height: y1.saturating_sub(y0),
            }
            .clamp_to_desktop(desktop_cols, desktop_rows),
        );
    }
    rects
}

/// Aspect-aware balanced grid covering the usable desktop for `count` visible windows.
/// Terminal cells are roughly 1:2 (twice as tall as wide), so we pick `(grid_cols, grid_rows)`
/// whose per-pane visual aspect ratio stays closest to comfortable terminal proportions (~1.3:1)
/// while honoring `MIN_WINDOW_WIDTH` and `MIN_WINDOW_HEIGHT`.
pub(crate) fn tile_grid_rects(count: usize, desktop_cols: u16, desktop_rows: u16) -> Vec<RectDto> {
    if count == 0 {
        return Vec::new();
    }
    let usable_rows = desktop_rows
        .saturating_sub(DOCK_HEIGHT)
        .max(MIN_WINDOW_HEIGHT);
    let cols_total = desktop_cols.max(MIN_WINDOW_WIDTH);

    let max_cols = ((cols_total / MIN_WINDOW_WIDTH).max(1) as usize).min(count);
    let target_visual_aspect = 1.3_f64;

    let mut best_cols = 1usize;
    let mut best_score = f64::INFINITY;
    for candidate_cols in 1..=max_cols {
        let candidate_rows = count.div_ceil(candidate_cols);
        let cell_w = cols_total as f64 / candidate_cols as f64;
        let cell_h = usable_rows as f64 / candidate_rows as f64;
        // Account for ~2:1 character cell height-to-width ratio.
        let visual_aspect = cell_w / (cell_h * 2.0);
        let aspect_error = (visual_aspect / target_visual_aspect).ln().abs();
        let empty_slots = (candidate_cols * candidate_rows - count) as f64;
        let height_penalty = if cell_h < MIN_WINDOW_HEIGHT as f64 {
            10.0
        } else {
            0.0
        };
        let score = aspect_error + empty_slots * 0.15 + height_penalty;
        if score < best_score {
            best_score = score;
            best_cols = candidate_cols;
        }
    }

    let grid_cols = best_cols;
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

/// Orders visible windows by visual position (top-to-bottom, left-to-right, then id), optionally
/// promoting the focused window to slot 0 (used by Master + Stack).
pub(crate) fn ordered_window_ids(
    windows: &[&WindowSnapshot],
    focused: Option<WindowId>,
    promote_focused: bool,
) -> Vec<WindowId> {
    let mut sorted: Vec<&WindowSnapshot> = windows.to_vec();
    sorted.sort_by_key(|w| (w.rect.y / 3, w.rect.x, w.id));
    if promote_focused
        && let Some(fid) = focused
        && let Some(pos) = sorted.iter().position(|w| w.id == fid)
    {
        let win = sorted.remove(pos);
        sorted.insert(0, win);
    }
    sorted.into_iter().map(|w| w.id).collect()
}

/// Cascading stepped rectangles for `count` visible windows.
pub(crate) fn cascade_rects(count: usize, desktop_cols: u16, desktop_rows: u16) -> Vec<RectDto> {
    (0..count)
        .map(|idx| RectDto::cascade_step((idx % 8) as u16, desktop_cols, desktop_rows))
        .collect()
}
