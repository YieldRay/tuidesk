//! Unicode display-width measurement and column-aware truncation helpers.

use ratatui::widgets::{Paragraph, Wrap};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

pub(crate) fn display_width(text: &str) -> u16 {
    text.width().min(u16::MAX as usize) as u16
}

/// Number of display rows `text` occupies when word-wrapped into `inner_width` columns.
pub(crate) fn wrapped_line_count(text: &str, inner_width: u16) -> u16 {
    let rows = Paragraph::new(text)
        .wrap(Wrap { trim: true })
        .line_count(inner_width);
    u16::try_from(rows).unwrap_or(u16::MAX)
}

/// Collapses control characters into spaces so terminal titles stay on one display line.
pub(crate) fn single_line(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

/// Truncates `text` so its terminal display width stays within `max_cols`, appending `…` when
/// clipped (leaving room for the ellipsis inside `max_cols`).
pub(crate) fn truncate_display_width(text: &str, max_cols: usize) -> String {
    if max_cols == 0 {
        return String::new();
    }
    if text.width() <= max_cols {
        return text.to_string();
    }
    let budget = max_cols.saturating_sub(1);
    let mut out = String::new();
    let mut used = 0usize;
    for ch in text.chars() {
        let w = ch.width().unwrap_or(0);
        if used + w > budget {
            break;
        }
        out.push(ch);
        used += w;
    }
    out.push('…');
    out
}
