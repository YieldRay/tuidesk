//! Mouse hit-testing, drag/resize gestures, context menus, and pane mouse forwarding.

use crate::client::DOUBLE_CLICK_MS;
use crate::client::app::{ClickTarget, ClientApp, DragState};
use crate::client::clipboard::{
    PaneSelection, base64_encode, extract_selected_text, word_bounds_at,
};
use crate::client::keyboard::dispatch_menu_action;
use crate::client::model::{
    ChromeHoverTarget, ConfirmDialog, DockItemAction, HintAction, HitRegion, MenuKind, RenamePrompt,
};
use crate::client::runtime::{
    MessageSink, apply_confirm_target, request_close_space, request_close_window,
};
use crate::protocol::{
    ClientMessage, DOCK_HEIGHT, MIN_WINDOW_HEIGHT, MIN_WINDOW_WIDTH, MouseMode, RectDto,
};
use crate::terminal_encoding::encode_mouse_for_pane;
use anyhow::Result;
use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Rect;
use std::time::{Duration, Instant};

const LIVE_RESIZE_INTERVAL: Duration = Duration::from_millis(60);

pub(crate) fn handle_mouse_event(
    app: &mut ClientApp,
    mouse: MouseEvent,
    area: Rect,
    sink: &impl MessageSink,
) -> Result<bool> {
    let previous_hover = app.hover_point;
    app.hover_point = Some((mouse.column, mouse.row));

    if app.rename.is_some() {
        if matches!(mouse.kind, MouseEventKind::Down(_))
            && !RenamePrompt::contains(area, mouse.column, mouse.row)
        {
            app.rename = None;
            return Ok(true);
        }
        return Ok(false);
    }

    if app.dialog.is_some() {
        return handle_dialog_mouse(app, mouse, area, sink);
    }

    if app.menu.is_some() {
        return handle_menu_mouse(app, mouse, area, sink);
    }

    match mouse.kind {
        MouseEventKind::Down(MouseButton::Left) => handle_left_down(app, mouse, area, sink),
        MouseEventKind::Down(MouseButton::Middle) => handle_middle_down(app, mouse, area, sink),
        MouseEventKind::Down(MouseButton::Right) => handle_right_down(app, mouse, area, sink),
        MouseEventKind::Drag(MouseButton::Left) => handle_left_drag(app, mouse, area, sink),
        MouseEventKind::Up(MouseButton::Left) => handle_left_up(app, mouse, area, sink),
        MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
            handle_vertical_scroll(app, mouse, area, sink)
        }
        MouseEventKind::Moved => {
            forward_mouse_to_pane(app, mouse, area, sink)?;
            // Moving inside one pane only changes pane-side hover state, which the pane
            // repaints itself; only chrome hover changes need a host redraw.
            let before = chrome_hover_target(app, area, previous_hover);
            let after = chrome_hover_target(app, area, Some((mouse.column, mouse.row)));
            Ok(before != after)
        }
        MouseEventKind::Drag(_)
        | MouseEventKind::Up(_)
        | MouseEventKind::ScrollLeft
        | MouseEventKind::ScrollRight => {
            forward_mouse_to_pane(app, mouse, area, sink)?;
            Ok(false)
        }
    }
}

fn handle_dialog_mouse(
    app: &mut ClientApp,
    mouse: MouseEvent,
    area: Rect,
    sink: &impl MessageSink,
) -> Result<bool> {
    if let Some(dialog) = &mut app.dialog {
        dialog.relayout(area);
    }
    match mouse.kind {
        MouseEventKind::Down(MouseButton::Left) => {
            let action = app
                .dialog
                .as_ref()
                .and_then(|d| d.action_at(mouse.column, mouse.row));
            match action {
                Some(ConfirmDialog::CONFIRM) => {
                    if let Some(dialog) = app.dialog.take()
                        && let Some(msg) = apply_confirm_target(app, dialog.target)
                    {
                        sink.send(&msg)?;
                    }
                }
                Some(_) | None => app.dialog = None,
            }
            Ok(true)
        }
        MouseEventKind::Moved | MouseEventKind::Drag(_) => {
            if let Some(dialog) = &mut app.dialog
                && let Some(index) = dialog.action_at(mouse.column, mouse.row)
                && dialog.selected != index
            {
                dialog.selected = index;
                return Ok(true);
            }
            Ok(false)
        }
        MouseEventKind::Down(_) => {
            app.dialog = None;
            Ok(true)
        }
        _ => Ok(false),
    }
}

fn handle_menu_mouse(
    app: &mut ClientApp,
    mouse: MouseEvent,
    area: Rect,
    sink: &impl MessageSink,
) -> Result<bool> {
    if let Some(menu) = &mut app.menu {
        menu.relayout(area);
    }
    match mouse.kind {
        MouseEventKind::Down(MouseButton::Left) => {
            let inside = app
                .menu
                .as_ref()
                .is_some_and(|m| m.contains(mouse.column, mouse.row));
            if let Some(action) = app
                .menu
                .as_ref()
                .and_then(|m| m.action_at(mouse.column, mouse.row))
            {
                dispatch_menu_action(app, action, area, sink)?;
            } else if !inside {
                let prev_kind = app.menu.as_ref().map(|m| m.kind);
                app.close_menu();
                // Clicking a different dock trigger switches directly instead of requiring two clicks.
                match app.hit_test(mouse.column, mouse.row, area) {
                    HitRegion::DockMenuButton if prev_kind != Some(MenuKind::Main) => {
                        app.open_main_menu(area);
                    }
                    HitRegion::DockSpaceOverflow if prev_kind != Some(MenuKind::SpaceOverflow) => {
                        let anchor = dock_space_overflow_anchor_x(app);
                        app.open_space_overflow_menu(area, anchor);
                    }
                    HitRegion::DockWindowOverflow
                        if prev_kind != Some(MenuKind::WindowOverflow) =>
                    {
                        let anchor = dock_overflow_anchor_x(app);
                        app.open_window_overflow_menu(area, anchor);
                    }
                    HitRegion::DockSpaceChip(_)
                    | HitRegion::DockNewSpace
                    | HitRegion::DockWindowItem(_) => {
                        return handle_left_down(app, mouse, area, sink);
                    }
                    _ => {}
                }
            }
            Ok(true)
        }
        MouseEventKind::Down(MouseButton::Right) => {
            let inside = app
                .menu
                .as_ref()
                .is_some_and(|m| m.contains(mouse.column, mouse.row));
            if !inside {
                app.close_menu();
                return handle_right_down(app, mouse, area, sink);
            }
            Ok(false)
        }
        MouseEventKind::Moved | MouseEventKind::Drag(_) => {
            if let Some(menu) = &mut app.menu {
                let next = menu
                    .item_at(mouse.column, mouse.row)
                    .filter(|&idx| menu.items[idx].enabled && menu.items[idx].action.is_some());
                if menu.selected != next {
                    menu.selected = next;
                    return Ok(true);
                }
            }
            Ok(false)
        }
        MouseEventKind::ScrollUp => {
            if let Some(menu) = &mut app.menu
                && menu.contains(mouse.column, mouse.row)
            {
                menu.scroll_by(-1);
                return Ok(true);
            }
            Ok(false)
        }
        MouseEventKind::ScrollDown => {
            if let Some(menu) = &mut app.menu
                && menu.contains(mouse.column, mouse.row)
            {
                menu.scroll_by(1);
                return Ok(true);
            }
            Ok(false)
        }
        MouseEventKind::Down(_) => {
            let inside = app
                .menu
                .as_ref()
                .is_some_and(|m| m.contains(mouse.column, mouse.row));
            if !inside {
                app.close_menu();
            }
            Ok(true)
        }
        _ => Ok(false),
    }
}

fn handle_left_down(
    app: &mut ClientApp,
    mouse: MouseEvent,
    area: Rect,
    sink: &impl MessageSink,
) -> Result<bool> {
    app.selection = None;
    match app.hit_test(mouse.column, mouse.row, area) {
        HitRegion::DockMenuButton => app.open_main_menu(area),
        HitRegion::DockSpaceChip(id) => {
            app.desktop_selected = None;
            sink.send(&ClientMessage::SwitchSpace { id })?;
        }
        HitRegion::DockSpaceOverflow => {
            let anchor = dock_space_overflow_anchor_x(app);
            app.open_space_overflow_menu(area, anchor);
        }
        HitRegion::DockNewSpace => {
            app.desktop_selected = None;
            sink.send(&ClientMessage::CreateSpace { name: None })?;
        }
        HitRegion::DockWindowItem(id) => {
            if let Some(win) = app.window(id) {
                if win.minimized {
                    sink.send(&ClientMessage::SetMinimized {
                        id,
                        minimized: false,
                    })?;
                } else if app.snapshot.focused_window() == Some(id) {
                    sink.send(&ClientMessage::SetMinimized {
                        id,
                        minimized: true,
                    })?;
                } else {
                    sink.send(&ClientMessage::FocusWindow { id })?;
                }
            }
        }
        HitRegion::DockWindowOverflow => {
            let anchor = dock_overflow_anchor_x(app);
            app.open_window_overflow_menu(area, anchor);
        }
        HitRegion::WindowClose(id) => {
            request_close_window(app, id, area, sink)?;
        }
        HitRegion::WindowMinimize(id) => {
            sink.send(&ClientMessage::SetMinimized {
                id,
                minimized: true,
            })?;
        }
        HitRegion::WindowMaximize(id) => {
            sink.send(&ClientMessage::ToggleMaximize {
                id,
                desktop_cols: area.width,
                desktop_rows: area.height,
            })?;
        }
        HitRegion::WindowScrollReset(id) => {
            sink.send(&ClientMessage::FocusWindow { id })?;
            sink.send(&ClientMessage::ResetScroll { id })?;
        }
        HitRegion::WindowTitleBar(id) => {
            if register_double_click(app, ClickTarget::TitleBar(id), (mouse.column, mouse.row)) {
                sink.send(&ClientMessage::ToggleMaximize {
                    id,
                    desktop_cols: area.width,
                    desktop_rows: area.height,
                })?;
            } else {
                sink.send(&ClientMessage::FocusWindow { id })?;
                app.close_menu();
                app.last_live_resize = None;
                if let Some(win) = app.window(id) {
                    app.drag = Some(DragState::Move {
                        id,
                        start_mouse_x: mouse.column,
                        start_mouse_y: mouse.row,
                        orig_rect: win.rect,
                        was_maximized: win.maximized,
                        restore_rect: win.restore_rect,
                        moved: false,
                    });
                }
            }
        }
        HitRegion::WindowResizeEdge { id, edges } => {
            sink.send(&ClientMessage::FocusWindow { id })?;
            app.close_menu();
            app.last_live_resize = None;
            if let Some(win) = app.window(id) {
                app.drag = Some(DragState::Resize {
                    id,
                    start_mouse_x: mouse.column,
                    start_mouse_y: mouse.row,
                    orig_rect: win.rect,
                    edges,
                    moved: false,
                });
            }
        }
        HitRegion::WindowClient {
            id,
            local_col,
            local_row,
        } => {
            if app.snapshot.focused_window() != Some(id) {
                sink.send(&ClientMessage::FocusWindow { id })?;
            }
            let mouse_capture = app
                .window(id)
                .map(|w| !matches!(w.modes.mouse_mode, MouseMode::None))
                .unwrap_or(false);
            if mouse_capture {
                if let Some(win) = app.window(id)
                    && let Some(bytes) =
                        encode_mouse_for_pane(mouse, local_col, local_row, &win.modes)
                {
                    sink.send(&ClientMessage::PtyInput { id, data: bytes })?;
                }
            } else if app.window(id).is_some() {
                if register_double_click(app, ClickTarget::Pane(id), (mouse.column, mouse.row)) {
                    if let Some(win) = app.window(id)
                        && let Some((start_col, end_col)) =
                            word_bounds_at(win, local_col, local_row)
                    {
                        let sel = PaneSelection {
                            window_id: id,
                            anchor: (start_col, local_row),
                            head: (end_col, local_row),
                            active: false,
                        };
                        let text = extract_selected_text(win, sel);
                        if !text.is_empty() {
                            app.pending_clipboard
                                .push(("c".to_string(), base64_encode(text.as_bytes())));
                        }
                        app.selection = Some(sel);
                    }
                } else {
                    app.selection = Some(PaneSelection {
                        window_id: id,
                        anchor: (local_col, local_row),
                        head: (local_col, local_row),
                        active: true,
                    });
                }
            }
        }
        HitRegion::DesktopHint(action) => handle_hint_click(app, action, area, sink)?,
        HitRegion::DesktopBackground => {
            if mouse.row < area.height.saturating_sub(DOCK_HEIGHT) {
                if app.snapshot.focused_window().is_some() {
                    sink.send(&ClientMessage::FocusDesktop)?;
                    app.desktop_selected = None;
                }
                if register_double_click(app, ClickTarget::Desktop, (mouse.column, mouse.row)) {
                    let w = (area.width * 60 / 100).max(MIN_WINDOW_WIDTH);
                    let h =
                        (area.height.saturating_sub(DOCK_HEIGHT) * 65 / 100).max(MIN_WINDOW_HEIGHT);
                    let rect = RectDto {
                        x: mouse.column.saturating_sub(w / 2),
                        y: mouse.row.saturating_sub(1),
                        width: w,
                        height: h,
                    }
                    .clamp_to_desktop(area.width, area.height);
                    sink.send(&ClientMessage::CreateWindow {
                        rect: Some(rect),
                        shell_path: None,
                        space: None,
                        cwd: app.cwd.clone(),
                    })?;
                }
            }
        }
    }
    Ok(true)
}

fn handle_hint_click(
    app: &mut ClientApp,
    action: HintAction,
    area: Rect,
    sink: &impl MessageSink,
) -> Result<()> {
    match action {
        HintAction::NewWindow => sink.send(&ClientMessage::CreateWindow {
            rect: None,
            shell_path: None,
            space: None,
            cwd: app.cwd.clone(),
        })?,
        HintAction::OpenMenu => app.open_main_menu(area),
        HintAction::Detach => app.should_detach = true,
        HintAction::SelectWindow => app.desktop_cycle_selection(1),
        HintAction::ActivateWindow => {
            if let Some(msg) = app.desktop_activate() {
                sink.send(&msg)?;
            }
        }
        HintAction::CloseSelected => {
            if let Some(id) = app
                .desktop_selected
                .filter(|id| app.space_windows().iter().any(|w| w.id == *id))
            {
                request_close_window(app, id, area, sink)?;
            }
        }
    }
    Ok(())
}

fn handle_middle_down(
    app: &mut ClientApp,
    mouse: MouseEvent,
    area: Rect,
    sink: &impl MessageSink,
) -> Result<bool> {
    match app.hit_test(mouse.column, mouse.row, area) {
        HitRegion::DockWindowItem(id) => {
            request_close_window(app, id, area, sink)?;
            Ok(true)
        }
        HitRegion::DockSpaceChip(id) => {
            if app.snapshot.spaces.len() > 1 {
                request_close_space(app, id, area, sink)?;
                return Ok(true);
            }
            Ok(false)
        }
        HitRegion::WindowClient { .. } => {
            forward_mouse_to_pane(app, mouse, area, sink)?;
            Ok(false)
        }
        _ => Ok(false),
    }
}

fn handle_right_down(
    app: &mut ClientApp,
    mouse: MouseEvent,
    area: Rect,
    sink: &impl MessageSink,
) -> Result<bool> {
    match app.hit_test(mouse.column, mouse.row, area) {
        HitRegion::DockSpaceChip(id) => {
            let anchor = dock_anchor_x(app, DockItemAction::Space(id));
            app.open_space_menu(id, area, anchor);
        }
        HitRegion::DockSpaceOverflow => {
            let anchor = dock_space_overflow_anchor_x(app);
            app.open_space_overflow_menu(area, anchor);
        }
        HitRegion::DockWindowItem(id) => {
            let anchor = dock_anchor_x(app, DockItemAction::Window(id));
            app.open_pill_menu(id, area, anchor);
        }
        HitRegion::DockWindowOverflow => {
            let anchor = dock_overflow_anchor_x(app);
            app.open_window_overflow_menu(area, anchor);
        }
        HitRegion::WindowTitleBar(id) => {
            if app.window(id).is_some() {
                app.open_title_menu(id, area, (mouse.column, mouse.row));
            }
        }
        HitRegion::WindowClient {
            id,
            local_col,
            local_row,
        } => {
            if let Some(win) = app.window(id)
                && let Some(bytes) = encode_mouse_for_pane(mouse, local_col, local_row, &win.modes)
            {
                sink.send(&ClientMessage::PtyInput { id, data: bytes })?;
            }
        }
        HitRegion::DesktopHint(_) | HitRegion::DesktopBackground => {
            app.open_desktop_menu(area, (mouse.column, mouse.row));
        }
        _ => {}
    }
    Ok(true)
}

fn handle_left_drag(
    app: &mut ClientApp,
    mouse: MouseEvent,
    area: Rect,
    sink: &impl MessageSink,
) -> Result<bool> {
    let desktop_cols = if area.width > 0 {
        area.width
    } else {
        app.snapshot.desktop_cols
    };
    let desktop_rows = if area.height > 0 {
        area.height
    } else {
        app.snapshot.desktop_rows
    };
    if let Some(drag) = &mut app.drag {
        let moved = drag.mark_moved_if(mouse.column, mouse.row, desktop_cols, desktop_rows);
        if moved {
            let id = drag.id();
            let is_resize = drag.is_resizing();
            if let Some(win) = app.window(id) {
                let rect = app.effective_rect(win, area);
                app.set_local_rect(id, rect);
                let now = Instant::now();
                let due = app
                    .last_live_resize
                    .is_none_or(|last| now.duration_since(last) >= LIVE_RESIZE_INTERVAL);
                if is_resize && due {
                    app.last_live_resize = Some(now);
                    sink.send(&ClientMessage::MoveResizeWindow { id, rect })?;
                }
            }
        }
        return Ok(true);
    }
    if let Some(mut sel) = app.selection
        && sel.active
        && let Some(win) = app.window(sel.window_id)
    {
        let rect = app.effective_rect(win, area);
        let (rows, cols) = rect.inner_size();
        let local_col = mouse
            .column
            .saturating_sub(rect.x.saturating_add(1))
            .min(cols.saturating_sub(1));
        let local_row = mouse
            .row
            .saturating_sub(rect.y.saturating_add(1))
            .min(rows.saturating_sub(1));
        if sel.head != (local_col, local_row) {
            sel.head = (local_col, local_row);
            app.selection = Some(sel);
            return Ok(true);
        }
        return Ok(false);
    }
    forward_mouse_to_pane(app, mouse, area, sink)?;
    Ok(false)
}

fn handle_left_up(
    app: &mut ClientApp,
    mouse: MouseEvent,
    area: Rect,
    sink: &impl MessageSink,
) -> Result<bool> {
    if let Some(drag) = app.drag.take() {
        if drag.moved() {
            let id = drag.id();
            if let Some(win) = app.window(id) {
                let new_rect = app.effective_rect(win, area);
                app.set_local_rect(id, new_rect);
                sink.send(&ClientMessage::MoveResizeWindow { id, rect: new_rect })?;
            }
        }
        return Ok(true);
    }
    if let Some(mut sel) = app.selection
        && sel.active
    {
        sel.active = false;
        if sel.anchor == sel.head {
            app.selection = None;
        } else {
            if let Some(win) = app.window(sel.window_id) {
                let text = extract_selected_text(win, sel);
                if !text.is_empty() {
                    app.pending_clipboard
                        .push(("c".to_string(), base64_encode(text.as_bytes())));
                }
            }
            app.selection = Some(sel);
        }
        return Ok(true);
    }
    forward_mouse_to_pane(app, mouse, area, sink)?;
    Ok(false)
}

fn handle_vertical_scroll(
    app: &mut ClientApp,
    mouse: MouseEvent,
    area: Rect,
    sink: &impl MessageSink,
) -> Result<bool> {
    if let HitRegion::WindowClient {
        id,
        local_col,
        local_row,
    } = app.hit_test(mouse.column, mouse.row, area)
        && let Some(win) = app.window(id)
    {
        if !matches!(win.modes.mouse_mode, MouseMode::None) {
            if let Some(bytes) = encode_mouse_for_pane(mouse, local_col, local_row, &win.modes) {
                sink.send(&ClientMessage::PtyInput { id, data: bytes })?;
            }
        } else {
            app.selection = None;
            let delta = if matches!(mouse.kind, MouseEventKind::ScrollUp) {
                3
            } else {
                -3
            };
            sink.send(&ClientMessage::ScrollWindow { id, delta })?;
        }
    }
    Ok(false)
}

fn forward_mouse_to_pane(
    app: &ClientApp,
    mouse: MouseEvent,
    area: Rect,
    sink: &impl MessageSink,
) -> Result<()> {
    if let HitRegion::WindowClient {
        id,
        local_col,
        local_row,
    } = app.hit_test(mouse.column, mouse.row, area)
        && let Some(win) = app.window(id)
        && let Some(bytes) = encode_mouse_for_pane(mouse, local_col, local_row, &win.modes)
    {
        sink.send(&ClientMessage::PtyInput { id, data: bytes })?;
    }
    Ok(())
}

fn register_double_click(app: &mut ClientApp, target: ClickTarget, point: (u16, u16)) -> bool {
    let now = Instant::now();
    let is_double = app.last_click.is_some_and(|(prev, (px, py), t)| {
        prev == target
            && point.0.abs_diff(px) <= 1
            && point.1.abs_diff(py) <= 1
            && now.duration_since(t) < Duration::from_millis(DOUBLE_CLICK_MS)
    });
    app.last_click = if is_double {
        None
    } else {
        Some((target, point, now))
    };
    is_double
}

fn dock_anchor_x(app: &ClientApp, action: DockItemAction) -> u16 {
    app.dock_items
        .iter()
        .find(|i| i.action == action)
        .map(|i| i.x)
        .unwrap_or(1)
}

fn dock_space_overflow_anchor_x(app: &ClientApp) -> u16 {
    app.dock_items
        .iter()
        .find(|i| matches!(i.action, DockItemAction::SpaceOverflow(_)))
        .map(|i| i.x)
        .unwrap_or(1)
}

fn dock_overflow_anchor_x(app: &ClientApp) -> u16 {
    app.dock_items
        .iter()
        .find(|i| matches!(i.action, DockItemAction::WindowOverflow(_)))
        .map(|i| i.x)
        .unwrap_or(1)
}

/// Identifies the chrome element under a point so hover redraws only when it changes.
pub(crate) fn chrome_hover_target(
    app: &ClientApp,
    area: Rect,
    point: Option<(u16, u16)>,
) -> Option<ChromeHoverTarget> {
    let (x, y) = point?;
    if x >= area.width || y >= area.height {
        return None;
    }
    match app.hit_test(x, y, area) {
        HitRegion::WindowClose(id) => Some(ChromeHoverTarget::WindowClose(id)),
        HitRegion::WindowMinimize(id) => Some(ChromeHoverTarget::WindowMinimize(id)),
        HitRegion::WindowMaximize(id) => Some(ChromeHoverTarget::WindowMaximize(id)),
        HitRegion::WindowScrollReset(id) => Some(ChromeHoverTarget::WindowScrollReset(id)),
        HitRegion::WindowResizeEdge { id, edges } => {
            Some(ChromeHoverTarget::WindowResizeEdge(id, edges))
        }
        HitRegion::DockMenuButton => Some(ChromeHoverTarget::DockMenu),
        HitRegion::DockSpaceChip(id) => Some(ChromeHoverTarget::DockSpace(id)),
        HitRegion::DockSpaceOverflow => Some(ChromeHoverTarget::DockSpaceOverflow),
        HitRegion::DockNewSpace => Some(ChromeHoverTarget::DockNewSpace),
        HitRegion::DockWindowItem(id) => Some(ChromeHoverTarget::DockWindow(id)),
        HitRegion::DockWindowOverflow => Some(ChromeHoverTarget::DockWindowOverflow),
        HitRegion::DesktopHint(action) => Some(ChromeHoverTarget::DesktopHint(action)),
        _ => None,
    }
}
