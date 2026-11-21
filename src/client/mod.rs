use crate::endpoint::{SessionEndpoint, connect_or_spawn_daemon};
use crate::input::{encode_key_event, encode_mouse_for_pane};
use crate::protocol::{
    CellColor, ClientMessage, DOCK_HEIGHT, MouseMode, RectDto, ServerMessage, SessionSnapshot,
    SpaceId, SpaceSnapshot, WindowId, WindowSnapshot, read_frame, write_frame,
};
use anyhow::{Context, Result};
use crossterm::event::{
    self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use crossterm::terminal::{
    BeginSynchronizedUpdate, EndSynchronizedUpdate, EnterAlternateScreen, LeaveAlternateScreen,
    disable_raw_mode, enable_raw_mode,
};
use crossterm::{cursor, execute};
use interprocess::local_socket::Stream;
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use std::io::{self, Stdout};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const MIN_WIN_W: u16 = 20;
const MIN_WIN_H: u16 = 5;
/// The single border row that carries the traffic lights and the title pill.
const CHROME_TOP: u16 = 1;
const DOUBLE_CLICK_MS: u64 = 400;
const PENDING_GRACE: Duration = Duration::from_millis(1200);
/// Hamburger icon uses U+2261, which is present in far more fonts than U+2630.
const DOCK_MENU_LABEL: &str = " ≡ Menu ";
/// Accent color taken from the terminal palette, so it works on light and dark themes.
const ACCENT: Color = Color::Cyan;
/// Powerline rounded caps used around the window title.
const TITLE_CAP_LEFT: char = '\u{e0b6}';
const TITLE_CAP_RIGHT: char = '\u{e0b4}';

mod app;
mod dock;
mod geometry;
mod input;
mod model;
mod render;
mod runtime;

#[cfg(test)]
mod tests;

// Re-export every submodule item at the `client` level so submodules see each other's
// types through `use super::*`.
pub(crate) use app::*;
pub(crate) use dock::*;
pub(crate) use geometry::*;
pub(crate) use input::*;
pub(crate) use model::*;
pub(crate) use render::*;
pub(crate) use runtime::*;

pub use app::ClientApp;
pub use model::{ButtonStyle, NATIVE_BUTTON_STYLE, button_columns};
pub use runtime::run_client;
