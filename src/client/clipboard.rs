//! OSC 52 clipboard encoding and pane-local text selection helpers.

use crate::protocol::{WindowId, WindowSnapshot};
use std::io::{self, Write};

const BASE64_TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PaneSelection {
    pub(crate) window_id: WindowId,
    pub(crate) anchor: (u16, u16),
    pub(crate) head: (u16, u16),
    pub(crate) active: bool,
}

impl PaneSelection {
    pub(crate) fn normalized(self) -> ((u16, u16), (u16, u16)) {
        let (ac, ar) = self.anchor;
        let (hc, hr) = self.head;
        if (ar, ac) <= (hr, hc) {
            ((ac, ar), (hc, hr))
        } else {
            ((hc, hr), (ac, ar))
        }
    }

    pub(crate) fn contains(self, col: u16, row: u16) -> bool {
        let ((sc, sr), (ec, er)) = self.normalized();
        if row < sr || row > er {
            return false;
        }
        if sr == er {
            col >= sc && col <= ec
        } else if row == sr {
            col >= sc
        } else if row == er {
            col <= ec
        } else {
            true
        }
    }
}

pub(crate) fn is_word_cell(text: &str) -> bool {
    !text.is_empty() && !text.chars().all(char::is_whitespace)
}

/// Expands a double-click point inside `win` to the contiguous non-whitespace token on that row.
pub(crate) fn word_bounds_at(win: &WindowSnapshot, col: u16, row: u16) -> Option<(u16, u16)> {
    if row >= win.rows || col >= win.cols {
        return None;
    }
    let row_start = row as usize * win.cols as usize;
    let is_continuation = |c: u16| -> bool {
        win.cells
            .get(row_start + c as usize)
            .is_some_and(|cell| cell.wide_continuation)
    };
    let cell_text = |c: u16| -> &str {
        win.cells
            .get(row_start + c as usize)
            .map(|cell| cell.text.as_str())
            .unwrap_or("")
    };
    // Double-clicking the trailing cell of a wide glyph targets the glyph itself.
    let col = if is_continuation(col) && col > 0 {
        col - 1
    } else {
        col
    };
    if !is_word_cell(cell_text(col)) {
        return None;
    }
    let is_word_or_cont = |c: u16| -> bool {
        if is_continuation(c) {
            c > 0 && is_word_cell(cell_text(c - 1))
        } else {
            is_word_cell(cell_text(c))
        }
    };
    let mut left = col;
    while left > 0 && is_word_or_cont(left - 1) {
        left -= 1;
    }
    let mut right = col;
    while right + 1 < win.cols && is_word_or_cont(right + 1) {
        right += 1;
    }
    Some((left, right))
}

/// Extracts plain text covered by `selection` from `win`'s visible cell grid, trimming trailing
/// whitespace on each row while preserving interior spaces and newlines.
pub(crate) fn extract_selected_text(win: &WindowSnapshot, selection: PaneSelection) -> String {
    if win.rows == 0 || win.cols == 0 || win.cells.is_empty() {
        return String::new();
    }
    let ((sc, sr), (ec, er)) = selection.normalized();
    let last_row = er.min(win.rows.saturating_sub(1));
    let mut lines = Vec::new();
    for row in sr..=last_row {
        let row_start = row as usize * win.cols as usize;
        let mut c_start = if row == sr { sc } else { 0 };
        let c_end = if row == er {
            ec.min(win.cols.saturating_sub(1))
        } else {
            win.cols.saturating_sub(1)
        };
        if c_start > c_end {
            lines.push(String::new());
            continue;
        }
        // If selection starts on the continuation half of a wide glyph, include the leading cell.
        if c_start > 0
            && win
                .cells
                .get(row_start + c_start as usize)
                .is_some_and(|cell| cell.wide_continuation)
        {
            c_start -= 1;
        }
        let mut line = String::new();
        for col in c_start..=c_end {
            let Some(cell) = win.cells.get(row_start + col as usize) else {
                continue;
            };
            if cell.wide_continuation {
                continue;
            }
            if cell.text.is_empty() {
                line.push(' ');
            } else {
                line.push_str(&cell.text);
            }
        }
        lines.push(line.trim_end_matches(' ').to_string());
    }
    lines.join("\n")
}

pub(crate) fn base64_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0];
        let b1 = *chunk.get(1).unwrap_or(&0);
        let b2 = *chunk.get(2).unwrap_or(&0);
        let triple = ((b0 as u32) << 16) | ((b1 as u32) << 8) | (b2 as u32);
        out.push(BASE64_TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(BASE64_TABLE[((triple >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(BASE64_TABLE[((triple >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(BASE64_TABLE[(triple & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

/// Writes an OSC 52 clipboard sequence (`\x1b]52;<target>;<base64>\x07`) to the host terminal.
/// Rejects non-base64 payloads (e.g. control bytes or `?` clipboard-read queries) as defense
/// in depth so arbitrary bytes can never escape the OSC framing.
pub(crate) fn write_osc52(
    writer: &mut impl Write,
    target: &str,
    base64_data: &str,
) -> io::Result<()> {
    if !base64_data
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='))
    {
        return Ok(());
    }
    let sanitized_target: String = target
        .chars()
        .filter(|c| matches!(c, 'c' | 'p' | 'q' | 's' | '0'..='7'))
        .collect();
    let target = if sanitized_target.is_empty() {
        "c"
    } else {
        &sanitized_target
    };
    write!(writer, "\x1b]52;{target};{base64_data}\x07")?;
    writer.flush()
}
