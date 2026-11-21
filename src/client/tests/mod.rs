mod input;
mod layout;
mod rendering;

use crate::client::app::ClientApp;
use crate::client::model::MessageSink;
use crate::client::render::{render_desktop, render_dock};
use crate::protocol::{
    CellColor, CellSnapshot, ClientMessage, MouseEncoding, MouseMode, RectDto, SessionSnapshot,
    ShellInfo, SpaceSnapshot, TerminalModes, WindowId, WindowSnapshot,
};
use anyhow::Result;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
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

pub(super) fn modes() -> TerminalModes {
    TerminalModes {
        cursor_row: 0,
        cursor_col: 0,
        cursor_style: crate::protocol::CursorStyle::Default,
        hide_cursor: false,
        application_cursor: false,
        application_keypad: false,
        bracketed_paste: false,
        mouse_mode: MouseMode::None,
        mouse_encoding: MouseEncoding::Sgr,
        scrollback: 0,
        scrollback_len: 0,
    }
}

pub(super) fn blank_cells(rows: u16, cols: u16) -> Vec<CellSnapshot> {
    vec![
        CellSnapshot {
            text: " ".to_string(),
            fg: CellColor::Default,
            bg: CellColor::Default,
            bold: false,
            dim: false,
            italic: false,
            underline: false,
            inverse: false,
            wide_continuation: false,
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
        modes: modes(),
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

pub(super) fn two_space_snapshot() -> SessionSnapshot {
    let mut first = sample_window(
        1,
        RectDto {
            x: 2,
            y: 1,
            width: 30,
            height: 10,
        },
        1,
        false,
    );
    first.space = 1;
    let mut second = sample_window(
        2,
        RectDto {
            x: 6,
            y: 3,
            width: 30,
            height: 10,
        },
        2,
        false,
    );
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
