use serde::{Deserialize, Serialize};
use std::io::{self, Read, Write};

pub type WindowId = u64;
pub type SpaceId = u64;

pub const MIN_DESKTOP_COLS: u16 = 40;
pub const MIN_DESKTOP_ROWS: u16 = 12;
pub const MIN_WINDOW_WIDTH: u16 = 20;
pub const MIN_WINDOW_HEIGHT: u16 = 5;
pub const DOCK_HEIGHT: u16 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RectDto {
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
}

impl RectDto {
    /// Terminal grid size for a window frame: one border row and column per side.
    pub fn inner_size(self) -> (u16, u16) {
        let cols = self.width.saturating_sub(2).max(1);
        let rows = self.height.saturating_sub(2).max(1);
        (rows, cols)
    }

    /// Clamps a window rectangle to fit inside the desktop area above the dock.
    pub fn clamp_to_desktop(self, desktop_cols: u16, desktop_rows: u16) -> Self {
        let usable_rows = desktop_rows
            .saturating_sub(DOCK_HEIGHT)
            .max(MIN_WINDOW_HEIGHT);
        let max_w = desktop_cols.max(MIN_WINDOW_WIDTH);
        let max_h = usable_rows.max(MIN_WINDOW_HEIGHT);

        let width = self.width.clamp(MIN_WINDOW_WIDTH, max_w);
        let height = self.height.clamp(MIN_WINDOW_HEIGHT, max_h);
        let x = self.x.min(desktop_cols.saturating_sub(width));
        let y = self.y.min(usable_rows.saturating_sub(height));

        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// Default floating window `(width, height)` for a desktop (roughly 2/3 of the usable area).
    pub fn default_restore_size(desktop_cols: u16, desktop_rows: u16) -> (u16, u16) {
        let usable_rows = desktop_rows
            .saturating_sub(DOCK_HEIGHT)
            .max(MIN_WINDOW_HEIGHT);
        let width = (desktop_cols * 2 / 3).max(MIN_WINDOW_WIDTH);
        let height = (usable_rows * 2 / 3).max(MIN_WINDOW_HEIGHT);
        (width, height)
    }

    /// Stepped floating window rectangle used for newly spawned and cascaded windows.
    pub fn cascade_step(step: u16, desktop_cols: u16, desktop_rows: u16) -> Self {
        let usable_rows = desktop_rows
            .saturating_sub(DOCK_HEIGHT)
            .max(MIN_WINDOW_HEIGHT);
        let width = ((desktop_cols as u32 * 64) / 100).clamp(
            MIN_WINDOW_WIDTH as u32,
            desktop_cols.max(MIN_WINDOW_WIDTH) as u32,
        ) as u16;
        let height = ((usable_rows as u32 * 72) / 100).clamp(
            MIN_WINDOW_HEIGHT as u32,
            usable_rows.max(MIN_WINDOW_HEIGHT) as u32,
        ) as u16;
        let x = (2 + step * 3).min(desktop_cols.saturating_sub(width));
        let y = (1 + step * 2).min(usable_rows.saturating_sub(height));
        Self {
            x,
            y,
            width,
            height,
        }
        .clamp_to_desktop(desktop_cols, desktop_rows)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShellInfo {
    pub name: String,
    pub path: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CellColor {
    Default,
    Indexed(u8),
    Rgb(u8, u8, u8),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CellSnapshot {
    pub text: String,
    pub fg: CellColor,
    pub bg: CellColor,
    pub bold: bool,
    pub dim: bool,
    pub italic: bool,
    pub underline: bool,
    pub inverse: bool,
    pub wide_continuation: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MouseMode {
    None,
    Press,
    PressRelease,
    ButtonMotion,
    AnyMotion,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MouseEncoding {
    Default,
    Utf8,
    Sgr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum CursorStyle {
    #[default]
    Default,
    BlinkBlock,
    SteadyBlock,
    BlinkUnderline,
    SteadyUnderline,
    BlinkBar,
    SteadyBar,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TerminalModes {
    pub cursor_row: u16,
    pub cursor_col: u16,
    pub cursor_style: CursorStyle,
    pub hide_cursor: bool,
    pub application_cursor: bool,
    pub application_keypad: bool,
    pub bracketed_paste: bool,
    pub mouse_mode: MouseMode,
    pub mouse_encoding: MouseEncoding,
    pub scrollback: usize,
    pub scrollback_len: usize,
}

/// A virtual desktop. Windows, stacking, and focus are scoped to a space.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpaceSnapshot {
    pub id: SpaceId,
    pub name: String,
    pub focused_window: Option<WindowId>,
    pub window_count: u16,
    pub busy_count: u16,
    pub alert_count: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WindowSnapshot {
    pub id: WindowId,
    pub space: SpaceId,
    pub title: String,
    pub rect: RectDto,
    pub restore_rect: Option<RectDto>,
    pub minimized: bool,
    pub maximized: bool,
    pub z_order: u64,
    pub exited: bool,
    pub exit_code: Option<i32>,
    /// A foreground job (editor, pager, long command) is attached to the PTY.
    pub busy: bool,
    /// Unseen bell or background job completion on an unfocused window.
    pub has_alert: bool,
    pub rows: u16,
    pub cols: u16,
    pub cells: Vec<CellSnapshot>,
    pub modes: TerminalModes,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionSnapshot {
    pub session_name: String,
    pub desktop_cols: u16,
    pub desktop_rows: u16,
    pub active_space: SpaceId,
    pub spaces: Vec<SpaceSnapshot>,
    pub available_shells: Vec<ShellInfo>,
    pub windows: Vec<WindowSnapshot>,
}

impl SessionSnapshot {
    pub fn active_space(&self) -> Option<&SpaceSnapshot> {
        self.spaces
            .iter()
            .find(|space| space.id == self.active_space)
    }

    pub fn focused_window(&self) -> Option<WindowId> {
        self.active_space().and_then(|space| space.focused_window)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ClientMessage {
    Attach {
        desktop_cols: u16,
        desktop_rows: u16,
        cwd: Option<String>,
    },
    DesktopResize {
        desktop_cols: u16,
        desktop_rows: u16,
    },
    CreateWindow {
        rect: Option<RectDto>,
        shell_path: Option<String>,
        /// Defaults to the active space.
        space: Option<SpaceId>,
        cwd: Option<String>,
    },
    CloseWindow {
        id: WindowId,
    },
    FocusWindow {
        id: WindowId,
    },
    /// Clear window focus so the desktop receives keyboard input.
    FocusDesktop,
    MoveResizeWindow {
        id: WindowId,
        rect: RectDto,
    },
    SetMinimized {
        id: WindowId,
        minimized: bool,
    },
    ToggleMaximize {
        id: WindowId,
        desktop_cols: u16,
        desktop_rows: u16,
    },
    HideAllWindows,
    ShowAllWindows,
    SwitchSpace {
        id: SpaceId,
    },
    CreateSpace {
        name: Option<String>,
    },
    RenameSpace {
        id: SpaceId,
        name: String,
    },
    CloseSpace {
        id: SpaceId,
    },
    MoveWindowToSpace {
        id: WindowId,
        space: SpaceId,
    },
    PtyInput {
        id: WindowId,
        data: Vec<u8>,
    },
    ScrollWindow {
        id: WindowId,
        delta: i32,
    },
    ResetScroll {
        id: WindowId,
    },
    RequestSnapshot,
    ShutdownDaemon,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ServerMessage {
    Snapshot(SessionSnapshot),
    /// OSC 52 clipboard payload emitted by an application inside a PTY window.
    CopyToClipboard {
        target: String,
        data: String,
    },
    Error(String),
    ShuttingDown,
}

pub fn write_frame<W: Write, T: Serialize>(writer: &mut W, msg: &T) -> io::Result<()> {
    let payload =
        serde_json::to_vec(msg).map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    let len: u32 = payload
        .len()
        .try_into()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "IPC frame too large"))?;
    writer.write_all(&len.to_le_bytes())?;
    writer.write_all(&payload)?;
    writer.flush()?;
    Ok(())
}

pub fn read_frame<R: Read, T: for<'de> Deserialize<'de>>(reader: &mut R) -> io::Result<Option<T>> {
    let mut len_buf = [0u8; 4];
    match reader.read_exact(&mut len_buf) {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(err) => return Err(err),
    }
    let len = u32::from_le_bytes(len_buf) as usize;
    if len > 64 * 1024 * 1024 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "IPC frame exceeds 64 MiB limit",
        ));
    }
    let mut payload = vec![0u8; len];
    reader.read_exact(&mut payload)?;
    let msg = serde_json::from_slice(&payload)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    Ok(Some(msg))
}
