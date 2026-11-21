//! TUI client: state, layout, input dispatch, rendering, and daemon IPC event loop.

mod app;
mod clipboard;
mod dock;
mod geometry;
mod keyboard;
mod menus;
mod model;
mod mouse;
mod render;
mod runtime;
mod text;

#[cfg(test)]
mod tests;

use ratatui::style::Color;
use std::time::Duration;

/// The single border row that carries the window controls and title pill.
pub(crate) const CHROME_TOP: u16 = 1;
pub(crate) const DOUBLE_CLICK_MS: u64 = 400;
pub(crate) const PENDING_GRACE: Duration = Duration::from_millis(1200);
/// Hamburger icon uses U+2261, which is present in far more fonts than U+2630.
pub(crate) const DOCK_MENU_LABEL: &str = " ≡ Menu ";
/// Accent color taken from the terminal palette, so it works on light and dark themes.
pub(crate) const ACCENT: Color = Color::Cyan;
/// Standard box-drawing caps connecting smoothly into the `─` window border.
pub(crate) const TITLE_CAP_LEFT: char = '┤';
pub(crate) const TITLE_CAP_RIGHT: char = '├';

pub use model::{PrefixKey, PrefixSetting};
pub use runtime::run_client;
