mod dialogs;
mod input;
mod layout;
mod menus;
mod rendering;
mod tooltips;

use crate::client::app::ClientApp;
use crate::client::model::{DockItemAction, DockItemBounds, MessageSink};
use crate::client::render::{render_desktop, render_dock};
use crate::protocol::{
    CellSnapshot, ClientMessage, RectDto, SessionSnapshot, ShellInfo, SpaceSnapshot, TerminalModes,
    WindowId, WindowSnapshot,
};
use anyhow::Result;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::buffer::Buffer;
use ratatui::layout::{Rect, Size};
use std::cell::RefCell;

#[derive(Default)]
pub(super) struct MockSink {
    sent: RefCell<Vec<ClientMessage>>,
}

impl MockSink {
    pub(super) fn take(&self) -> Vec<ClientMessage> {
        std::mem::take(&mut *self.sent.borrow_mut())
    }
}

impl MessageSink for MockSink {
    fn send(&self, msg: &ClientMessage) -> Result<()> {
        self.sent.borrow_mut().push(msg.clone());
        Ok(())
    }
}

pub(super) fn blank_cells(rows: u16, cols: u16) -> Vec<CellSnapshot> {
    vec![
        CellSnapshot {
            text: " ".to_string(),
            ..CellSnapshot::default()
        };
        rows as usize * cols as usize
    ]
}

pub(super) fn sample_window(
    id: WindowId,
    rect: RectDto,
    z_order: u64,
    minimized: bool,
) -> WindowSnapshot {
    WindowSnapshot {
        id,
        space: 1,
        title: format!("zsh #{id}"),
        rect,
        restore_rect: None,
        snap: None,
        minimized,
        maximized: false,
        z_order,
        exited: false,
        exit_code: None,
        busy: false,
        has_alert: false,
        rows: rect.height.saturating_sub(2),
        cols: rect.width.saturating_sub(2),
        cells: Vec::new(),
        modes: TerminalModes::default(),
    }
}

pub(super) fn sample_snapshot(windows: Vec<WindowSnapshot>) -> SessionSnapshot {
    SessionSnapshot {
        session_name: "default".to_string(),
        desktop_cols: 120,
        desktop_rows: 36,
        active_space: 1,
        spaces: vec![SpaceSnapshot {
            id: 1,
            name: "1".to_string(),
            focused_window: windows.last().map(|w| w.id),
            window_count: windows.len() as u16,
            busy_count: 0,
            alert_count: 0,
        }],
        available_shells: vec![ShellInfo {
            name: "zsh".into(),
            path: "/bin/zsh".into(),
        }],
        windows,
    }
}

pub(super) fn draw_desktop(buf: &mut Buffer, area: Rect, app: &ClientApp) {
    let view = app.render_view(area);
    render_desktop(buf, area, &view);
}

pub(super) fn draw_dock(buf: &mut Buffer, area: Rect, app: &ClientApp) {
    let view = app.render_view(area);
    render_dock(buf, area, &view);
}

pub(super) fn buffer_rows(buf: &Buffer, area: Rect) -> Vec<String> {
    (0..area.height)
        .map(|offset| {
            (0..area.width)
                .map(|col| buf[(area.x + col, area.y + offset)].symbol())
                .collect::<String>()
                .trim_end()
                .to_string()
        })
        .collect()
}

pub(super) fn buffer_row(buf: &Buffer, x_start: u16, x_end: u16, row: u16) -> String {
    (x_start..x_end).map(|x| buf[(x, row)].symbol()).collect()
}

pub(super) fn dock_item(app: &ClientApp, action: DockItemAction) -> DockItemBounds {
    app.dock_items()
        .iter()
        .find(|item| item.action == action)
        .copied()
        .unwrap_or_else(|| panic!("expected dock item {action:?}"))
}

pub(super) fn send_mouse(
    app: &mut ClientApp,
    kind: MouseEventKind,
    column: u16,
    row: u16,
    area: Rect,
    sink: &MockSink,
) -> bool {
    app.handle_mouse_event(
        MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        },
        area,
        sink,
    )
    .unwrap()
}

pub(super) fn move_mouse(app: &mut ClientApp, column: u16, row: u16, area: Rect, sink: &MockSink) {
    send_mouse(app, MouseEventKind::Moved, column, row, area, sink);
}

pub(super) fn click_mouse(
    app: &mut ClientApp,
    button: MouseButton,
    column: u16,
    row: u16,
    area: Rect,
    sink: &MockSink,
) {
    send_mouse(app, MouseEventKind::Down(button), column, row, area, sink);
}

pub(super) fn press_key(
    app: &mut ClientApp,
    code: KeyCode,
    modifiers: KeyModifiers,
    size: Size,
    sink: &MockSink,
) -> bool {
    app.handle_key_event(KeyEvent::new(code, modifiers), sink, size)
        .unwrap()
}

pub(super) fn two_space_snapshot() -> SessionSnapshot {
    let mut first = sample_window(1, RectDto::new(2, 1, 30, 10), 1, false);
    first.space = 1;
    let mut second = sample_window(2, RectDto::new(6, 3, 30, 10), 2, false);
    second.space = 2;
    SessionSnapshot {
        session_name: "default".to_string(),
        desktop_cols: 120,
        desktop_rows: 36,
        active_space: 1,
        spaces: vec![
            SpaceSnapshot {
                id: 1,
                name: "1".to_string(),
                focused_window: Some(1),
                window_count: 1,
                busy_count: 0,
                alert_count: 0,
            },
            SpaceSnapshot {
                id: 2,
                name: "build".to_string(),
                focused_window: Some(2),
                window_count: 1,
                busy_count: 1,
                alert_count: 0,
            },
        ],
        available_shells: vec![ShellInfo {
            name: "zsh".into(),
            path: "/bin/zsh".into(),
        }],
        windows: vec![first, second],
    }
}
