//! Mouse hit-testing, drag/resize gestures, context menus, and pane mouse forwarding.

use crate::client::DOUBLE_CLICK_MS;
use crate::client::app::{ClickTarget, ClientApp, DragState, neighbouring_space};
use crate::client::keyboard::dispatch_menu_action;
use crate::client::model::{
    ChromeHoverTarget, ConfirmDialog, DockItemAction, HintAction, HitRegion,
};
use crate::client::runtime::{MessageSink, apply_confirm_target, request_close_window};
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
        if matches!(mouse.kind, MouseEventKind::Down(_)) {
            app.rename = None;
        }
        return Ok(true);
    }

    if app.dialog.is_some() {
        return handle_dialog_mouse(app, mouse, area, sink);
    }

    if app.menu.is_some() {
        return handle_menu_mouse(app, mouse, area, sink);
    }

    match mouse.kind {
        MouseEventKind::Down(MouseButton::Left) => handle_left_down(app, mouse, area, sink),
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
        MouseEventKind::Down(_)
        | MouseEventKind::Drag(_)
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
            {
                dialog.selected = index;
            }
            Ok(true)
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
                app.close_menu();
            }
            Ok(true)
        }
        MouseEventKind::Moved | MouseEventKind::Drag(_) => {
            if let Some(menu) = &mut app.menu {
                menu.selected = menu
                    .item_at(mouse.column, mouse.row)
                    .filter(|&idx| menu.items[idx].enabled && menu.items[idx].action.is_some());
            }
            Ok(true)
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
    match app.hit_test(mouse.column, mouse.row, area) {
        HitRegion::DockMenuButton => app.open_main_menu(area),
        HitRegion::DockSpaceChip(id) => {
            app.desktop_selected = None;
            sink.send(&ClientMessage::SwitchSpace { id })?;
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
        HitRegion::WindowTitleBar(id) => {
            if register_double_click(app, ClickTarget::TitleBar(id)) {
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
            if let Some(win) = app.window(id)
                && let Some(bytes) = encode_mouse_for_pane(mouse, local_col, local_row, &win.modes)
            {
                sink.send(&ClientMessage::PtyInput { id, data: bytes })?;
            }
        }
        HitRegion::DesktopHint(action) => handle_hint_click(app, action, area, sink)?,
        HitRegion::DesktopBackground => {
            if mouse.row < area.height.saturating_sub(DOCK_HEIGHT) {
                if app.snapshot.focused_window().is_some() {
                    sink.send(&ClientMessage::FocusDesktop)?;
                    app.desktop_selected = None;
                }
                if register_double_click(app, ClickTarget::Desktop) {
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
        })?,
        HintAction::OpenMenu => app.open_main_menu(area),
        HintAction::Detach => app.should_detach = true,
        HintAction::SelectWindow => app.desktop_cycle_selection(1),
        HintAction::ActivateWindow => {
            if let Some(msg) = app.desktop_activate() {
                sink.send(&msg)?;
            }
        }
        HintAction::NextSpace => {
            if let Some(id) = neighbouring_space(&app.snapshot, 1) {
                app.desktop_selected = None;
                sink.send(&ClientMessage::SwitchSpace { id })?;
            }
        }
        HintAction::CloseSelected => {
            let target = app
                .desktop_selected
                .filter(|id| app.space_windows().iter().any(|w| w.id == *id))
                .or_else(|| app.topmost_in_active_space());
            if let Some(id) = target {
                request_close_window(app, id, area, sink)?;
            }
        }
    }
    Ok(())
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
        HitRegion::DockWindowItem(id) => {
            let anchor = dock_anchor_x(app, DockItemAction::Window(id));
            app.open_pill_menu(id, area, anchor);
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
    if let Some(drag) = &mut app.drag {
        let moved = drag.mark_moved_if(mouse.column, mouse.row);
        if moved {
            let id = drag.id();
            let is_resize = matches!(drag, DragState::Resize { .. });
            if let Some(win) = app.window(id) {
                let rect = app.effective_rect(win);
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
                let new_rect = app.effective_rect(win);
                app.set_local_rect(id, new_rect);
                sink.send(&ClientMessage::MoveResizeWindow { id, rect: new_rect })?;
            }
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

fn register_double_click(app: &mut ClientApp, target: ClickTarget) -> bool {
    let now = Instant::now();
    let is_double = app.last_click.is_some_and(|(prev, t)| {
        prev == target && now.duration_since(t) < Duration::from_millis(DOUBLE_CLICK_MS)
    });
    app.last_click = Some((target, now));
    is_double
}

fn dock_anchor_x(app: &ClientApp, action: DockItemAction) -> u16 {
    app.dock_items
        .iter()
        .find(|i| i.action == action)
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
        HitRegion::DockMenuButton => Some(ChromeHoverTarget::DockMenu),
        HitRegion::DockSpaceChip(id) => Some(ChromeHoverTarget::DockSpace(id)),
        HitRegion::DockNewSpace => Some(ChromeHoverTarget::DockNewSpace),
        HitRegion::DockWindowItem(id) => Some(ChromeHoverTarget::DockWindow(id)),
        HitRegion::DesktopHint(action) => Some(ChromeHoverTarget::DesktopHint(action)),
        _ => None,
    }
}
