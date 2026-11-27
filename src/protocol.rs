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
    pub const fn new(x: u16, y: u16, width: u16, height: u16) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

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

    /// Default floating window `(width, height)` for a desktop: aims for at least an 80×24 inner
    /// terminal (82×26 with borders) when the host desktop has room, scaling with larger terminals.
    pub fn default_restore_size(desktop_cols: u16, desktop_rows: u16) -> (u16, u16) {
        let usable_rows = desktop_rows
            .saturating_sub(DOCK_HEIGHT)
            .max(MIN_WINDOW_HEIGHT);
        let max_w = desktop_cols.max(MIN_WINDOW_WIDTH);
        let max_h = usable_rows.max(MIN_WINDOW_HEIGHT);
        let target_w = ((desktop_cols as u32 * 2) / 3) as u16;
        let width = target_w
            .max(82.min(desktop_cols.saturating_sub(4)))
            .clamp(MIN_WINDOW_WIDTH, max_w);
        let target_h = ((usable_rows as u32 * 2) / 3) as u16;
        let height = target_h
            .max(26.min(usable_rows.saturating_sub(2)))
            .clamp(MIN_WINDOW_HEIGHT, max_h);
        (width, height)
    }

    /// Stepped floating window rectangle used for newly spawned and cascaded windows.
    /// Aims for at least an 80×24 inner terminal (82×26 with borders) whenever the desktop fits it.
    pub fn cascade_step(step: u16, desktop_cols: u16, desktop_rows: u16) -> Self {
        let usable_rows = desktop_rows
            .saturating_sub(DOCK_HEIGHT)
            .max(MIN_WINDOW_HEIGHT);
        let max_w = desktop_cols.max(MIN_WINDOW_WIDTH);
        let max_h = usable_rows.max(MIN_WINDOW_HEIGHT);
        let width = (((desktop_cols as u32 * 64) / 100) as u16)
            .max(82.min(desktop_cols.saturating_sub(4)))
            .clamp(MIN_WINDOW_WIDTH, max_w);
        let height = (((usable_rows as u32 * 72) / 100) as u16)
            .max(26.min(usable_rows.saturating_sub(2)))
            .clamp(MIN_WINDOW_HEIGHT, max_h);
        let x = step
            .saturating_mul(3)
            .saturating_add(2)
            .min(desktop_cols.saturating_sub(width));
        let y = step
            .saturating_mul(2)
            .saturating_add(1)
            .min(usable_rows.saturating_sub(height));
        Self {
            x,
            y,
            width,
            height,
        }
        .clamp_to_desktop(desktop_cols, desktop_rows)
    }
}

/// Edge/quarter snap slot remembered by the daemon so snapped windows stay flush on resize
/// and restore their pre-snap floating size when dragged away.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SnapSlot {
    Left,
    Right,
    Top,
    Bottom,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl SnapSlot {
    /// Computes the desktop rectangle occupying this snap zone above the dock.
    pub fn rect(self, desktop_cols: u16, desktop_rows: u16) -> RectDto {
        let usable_rows = desktop_rows
            .saturating_sub(DOCK_HEIGHT)
            .max(MIN_WINDOW_HEIGHT);
        let cols = desktop_cols.max(MIN_WINDOW_WIDTH);
        let left_w = cols / 2;
        let right_w = cols.saturating_sub(left_w);
        let top_h = usable_rows / 2;
        let bottom_h = usable_rows.saturating_sub(top_h);

        let raw = match self {
            Self::Left => RectDto::new(0, 0, left_w, usable_rows),
            Self::Right => RectDto::new(left_w, 0, right_w, usable_rows),
            Self::Top => RectDto::new(0, 0, cols, top_h),
            Self::Bottom => RectDto::new(0, top_h, cols, bottom_h),
            Self::TopLeft => RectDto::new(0, 0, left_w, top_h),
            Self::TopRight => RectDto::new(left_w, 0, right_w, top_h),
            Self::BottomLeft => RectDto::new(0, top_h, left_w, bottom_h),
            Self::BottomRight => RectDto::new(left_w, top_h, right_w, bottom_h),
        };
        raw.clamp_to_desktop(desktop_cols, desktop_rows)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShellInfo {
    pub name: String,
    pub path: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum CellColor {
    #[default]
    Default,
    Indexed(u8),
    Rgb(u8, u8, u8),
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum MouseMode {
    #[default]
    None,
    Press,
    PressRelease,
    ButtonMotion,
    AnyMotion,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum MouseEncoding {
    Default,
    Utf8,
    #[default]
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

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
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
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
    pub snap: Option<SnapSlot>,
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
    /// Run-length encoded on the wire via `postcard` so blank screens and uniform color stretches
    /// stay tiny without hand-rolled binary framing.
    #[serde(with = "rle_cells")]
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
    /// Snaps a window to a half/quarter slot, preserving its pre-snap floating rect so it
    /// reflows on terminal resize and restores its original size when dragged away.
    SnapWindow {
        id: WindowId,
        slot: SnapSlot,
        desktop_cols: u16,
        desktop_rows: u16,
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

const MAX_IPC_FRAME_BYTES: usize = 64 * 1024 * 1024;

pub fn write_frame<W: Write, T: Serialize>(writer: &mut W, msg: &T) -> io::Result<()> {
    let payload =
        postcard::to_stdvec(msg).map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    if payload.len() > MAX_IPC_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "IPC frame exceeds 64 MiB limit",
        ));
    }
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
    if len > MAX_IPC_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "IPC frame exceeds 64 MiB limit",
        ));
    }
    let mut payload = vec![0u8; len];
    reader.read_exact(&mut payload)?;
    let msg = postcard::from_bytes(&payload)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    Ok(Some(msg))
}

mod rle_cells {
    use super::CellSnapshot;
    use serde::de::{self, SeqAccess, Visitor};
    use serde::{Deserializer, Serialize, Serializer};
    use std::fmt;

    const MAX_CELLS: usize = 1_000_000;
    const MAX_EXPANDED_TEXT_BYTES: usize = 16 * 1024 * 1024;

    pub fn serialize<S: Serializer>(cells: &[CellSnapshot], ser: S) -> Result<S::Ok, S::Error> {
        let mut runs: Vec<(u16, &CellSnapshot)> = Vec::new();
        let mut i = 0;
        while i < cells.len() {
            let cell = &cells[i];
            let mut count = 1u16;
            while i + usize::from(count) < cells.len()
                && count < u16::MAX
                && cells[i + usize::from(count)] == *cell
            {
                count += 1;
            }
            runs.push((count, cell));
            i += usize::from(count);
        }
        runs.serialize(ser)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(de: D) -> Result<Vec<CellSnapshot>, D::Error> {
        struct RleVisitor;

        impl<'de> Visitor<'de> for RleVisitor {
            type Value = Vec<CellSnapshot>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a sequence of (count, CellSnapshot) runs")
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut cells = Vec::with_capacity(seq.size_hint().unwrap_or(0).min(4096));
                let mut total_text_bytes = 0usize;
                while let Some((count, cell)) = seq.next_element::<(u16, CellSnapshot)>()? {
                    if count == 0 {
                        return Err(de::Error::custom("zero-length cell RLE run"));
                    }
                    let count = usize::from(count);
                    let next_len = cells
                        .len()
                        .checked_add(count)
                        .ok_or_else(|| de::Error::custom("cell grid count overflow"))?;
                    if next_len > MAX_CELLS {
                        return Err(de::Error::custom("cell grid exceeds maximum size"));
                    }
                    let run_text_bytes = cell
                        .text
                        .len()
                        .checked_mul(count)
                        .ok_or_else(|| de::Error::custom("cell text byte count overflow"))?;
                    total_text_bytes = total_text_bytes
                        .checked_add(run_text_bytes)
                        .ok_or_else(|| de::Error::custom("cell text byte count overflow"))?;
                    if total_text_bytes > MAX_EXPANDED_TEXT_BYTES {
                        return Err(de::Error::custom("cell grid text exceeds maximum size"));
                    }
                    cells.reserve(count);
                    for _ in 1..count {
                        cells.push(cell.clone());
                    }
                    cells.push(cell);
                }
                Ok(cells)
            }
        }

        de.deserialize_seq(RleVisitor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn postcard_frame_roundtrips_rgb_halfblock_grid_compactly() {
        let rows = 40u16;
        let cols = 120u16;
        let mut cells = Vec::with_capacity(rows as usize * cols as usize);
        for r in 0..rows {
            for c in 0..cols {
                let is_sky = r < 20;
                cells.push(CellSnapshot {
                    text: if is_sky { "▀".into() } else { " ".into() },
                    fg: if is_sky {
                        CellColor::Rgb(120, 180, 220)
                    } else {
                        CellColor::Indexed((c % 16) as u8)
                    },
                    bg: if is_sky {
                        CellColor::Rgb(90, 140, 190)
                    } else {
                        CellColor::Default
                    },
                    bold: r == 0,
                    underline: c == 0,
                    ..CellSnapshot::default()
                });
            }
        }
        let msg = ServerMessage::Snapshot(SessionSnapshot {
            session_name: "default".into(),
            desktop_cols: 122,
            desktop_rows: 43,
            active_space: 1,
            spaces: vec![SpaceSnapshot {
                id: 1,
                name: "1".into(),
                focused_window: Some(1),
                window_count: 1,
                busy_count: 1,
                alert_count: 0,
            }],
            available_shells: Vec::new(),
            windows: vec![WindowSnapshot {
                id: 1,
                space: 1,
                title: "minecraft".into(),
                rect: RectDto {
                    x: 0,
                    y: 0,
                    width: 122,
                    height: 42,
                },
                restore_rect: None,
                snap: None,
                minimized: false,
                maximized: false,
                z_order: 1,
                exited: false,
                exit_code: None,
                busy: true,
                has_alert: false,
                rows,
                cols,
                cells: cells.clone(),
                modes: TerminalModes {
                    cursor_row: 0,
                    cursor_col: 0,
                    cursor_style: CursorStyle::Default,
                    hide_cursor: true,
                    application_cursor: false,
                    application_keypad: false,
                    bracketed_paste: false,
                    mouse_mode: MouseMode::AnyMotion,
                    mouse_encoding: MouseEncoding::Sgr,
                    scrollback: 0,
                    scrollback_len: 0,
                },
            }],
        });

        let mut wire = Vec::new();
        write_frame(&mut wire, &msg).unwrap();
        // RLE postcard payload stays tiny compared to the ~914 KB JSON representation.
        assert!(
            wire.len() < 40_000,
            "expected compact postcard frame, got {} bytes",
            wire.len()
        );

        let mut cursor = Cursor::new(wire);
        let decoded: ServerMessage = read_frame(&mut cursor).unwrap().unwrap();
        match decoded {
            ServerMessage::Snapshot(snap) => {
                assert_eq!(snap.windows.len(), 1);
                assert_eq!(snap.windows[0].cells, cells);
            }
            other => panic!("expected Snapshot, got {other:?}"),
        }
    }

    #[test]
    fn cascade_step_saturates_without_overflow_and_rle_rejects_text_amplification() {
        let rect = RectDto::cascade_step(u16::MAX, 120, 36);
        assert!(rect.width >= MIN_WINDOW_WIDTH);
        assert!(rect.height >= MIN_WINDOW_HEIGHT);

        // A single RLE run with a 1 KiB cell repeated 20,000 times (~20 MiB expanded text)
        // must be rejected during streaming deserialization.
        let big_cell = CellSnapshot {
            text: "x".repeat(1024),
            ..CellSnapshot::default()
        };
        let payload = postcard::to_stdvec(&vec![(20_000u16, big_cell)]).unwrap();
        let mut wire = Vec::new();
        wire.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        wire.extend_from_slice(&payload);
        // Wrap in a WindowSnapshot-shaped RLE field directly via postcard deserializer.
        let res: Result<Vec<CellSnapshot>, _> =
            rle_cells::deserialize(&mut postcard::Deserializer::from_bytes(&payload));
        assert!(res.is_err(), "oversized RLE text expansion must fail");
    }
}
