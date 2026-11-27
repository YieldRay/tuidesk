use crate::protocol::{MouseEncoding, MouseMode, TerminalModes};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};

pub fn encode_key_event(key: KeyEvent, modes: &TerminalModes) -> Vec<u8> {
    let mods = key.modifiers;
    let ctrl = mods.contains(KeyModifiers::CONTROL);
    let alt = mods.contains(KeyModifiers::ALT);
    let shift = mods.contains(KeyModifiers::SHIFT);

    let mod_param =
        1 + if shift { 1 } else { 0 } + if alt { 2 } else { 0 } + if ctrl { 4 } else { 0 };

    match key.code {
        KeyCode::Null => {
            if alt {
                vec![0x1b, 0x00]
            } else {
                vec![0x00]
            }
        }
        KeyCode::Char(c) => {
            if ctrl {
                // Crossterm's Unix parser maps incoming control bytes 0x1c..=0x1f to
                // `Char('4'..='7')` with `KeyModifiers::CONTROL`, and standard terminals also
                // treat Ctrl+2/3/4/5/6/7/8 and Ctrl+/ as control characters.
                let byte = match c.to_ascii_lowercase() {
                    '@' | ' ' | '2' | '`' => Some(0x00),
                    'a'..='z' => Some((c.to_ascii_lowercase() as u8) - b'a' + 1),
                    '[' | '3' => Some(0x1b),
                    '\\' | '4' => Some(0x1c),
                    ']' | '5' => Some(0x1d),
                    '^' | '6' | '~' => Some(0x1e),
                    '_' | '7' | '/' => Some(0x1f),
                    '?' | '8' => Some(0x7f),
                    _ => None,
                };
                if let Some(b) = byte {
                    return if alt { vec![0x1b, b] } else { vec![b] };
                }
            }
            let mut out = Vec::new();
            if alt {
                out.push(0x1b);
            }
            let mut utf8 = [0u8; 4];
            let s = c.encode_utf8(&mut utf8);
            out.extend_from_slice(s.as_bytes());
            out
        }
        KeyCode::Enter => {
            if alt {
                vec![0x1b, b'\r']
            } else {
                vec![b'\r']
            }
        }
        KeyCode::Tab => {
            if shift {
                b"\x1b[Z".to_vec()
            } else if alt {
                b"\x1b\t".to_vec()
            } else {
                vec![b'\t']
            }
        }
        KeyCode::BackTab => {
            if alt {
                b"\x1b\x1b[Z".to_vec()
            } else {
                b"\x1b[Z".to_vec()
            }
        }
        KeyCode::Backspace => {
            let b = if ctrl { 0x08 } else { 0x7f };
            if alt { vec![0x1b, b] } else { vec![b] }
        }
        KeyCode::Esc => {
            if alt {
                vec![0x1b, 0x1b]
            } else {
                vec![0x1b]
            }
        }
        KeyCode::Up => encode_arrow('A', mod_param, modes.application_cursor),
        KeyCode::Down => encode_arrow('B', mod_param, modes.application_cursor),
        KeyCode::Right => encode_arrow('C', mod_param, modes.application_cursor),
        KeyCode::Left => encode_arrow('D', mod_param, modes.application_cursor),
        KeyCode::Home => encode_arrow('H', mod_param, modes.application_cursor),
        KeyCode::End => encode_arrow('F', mod_param, modes.application_cursor),
        KeyCode::Insert => encode_tilde(2, mod_param),
        KeyCode::Delete => encode_tilde(3, mod_param),
        KeyCode::PageUp => encode_tilde(5, mod_param),
        KeyCode::PageDown => encode_tilde(6, mod_param),
        KeyCode::F(n) => encode_function_key(n, mod_param),
        _ => Vec::new(),
    }
}

fn encode_arrow(letter: char, mod_param: u8, app_cursor: bool) -> Vec<u8> {
    if mod_param > 1 {
        format!("\x1b[1;{mod_param}{letter}").into_bytes()
    } else if app_cursor {
        format!("\x1bO{letter}").into_bytes()
    } else {
        format!("\x1b[{letter}").into_bytes()
    }
}

fn encode_tilde(code: u8, mod_param: u8) -> Vec<u8> {
    if mod_param > 1 {
        format!("\x1b[{code};{mod_param}~").into_bytes()
    } else {
        format!("\x1b[{code}~").into_bytes()
    }
}

fn encode_function_key(n: u8, mod_param: u8) -> Vec<u8> {
    match n {
        1 => encode_ss3_or_csi('P', mod_param),
        2 => encode_ss3_or_csi('Q', mod_param),
        3 => encode_ss3_or_csi('R', mod_param),
        4 => encode_ss3_or_csi('S', mod_param),
        5 => encode_tilde(15, mod_param),
        6 => encode_tilde(17, mod_param),
        7 => encode_tilde(18, mod_param),
        8 => encode_tilde(19, mod_param),
        9 => encode_tilde(20, mod_param),
        10 => encode_tilde(21, mod_param),
        11 => encode_tilde(23, mod_param),
        12 => encode_tilde(24, mod_param),
        _ => Vec::new(),
    }
}

fn encode_ss3_or_csi(letter: char, mod_param: u8) -> Vec<u8> {
    if mod_param > 1 {
        format!("\x1b[1;{mod_param}{letter}").into_bytes()
    } else {
        format!("\x1bO{letter}").into_bytes()
    }
}

pub fn encode_mouse_for_pane(
    mouse: MouseEvent,
    local_col: u16,
    local_row: u16,
    modes: &TerminalModes,
) -> Option<Vec<u8>> {
    if matches!(modes.mouse_mode, MouseMode::None) {
        return None;
    }

    let mut cb: u8 = match mouse.kind {
        MouseEventKind::Down(btn) | MouseEventKind::Up(btn) => match btn {
            MouseButton::Left => 0,
            MouseButton::Middle => 1,
            MouseButton::Right => 2,
        },
        MouseEventKind::Drag(btn) => {
            if matches!(modes.mouse_mode, MouseMode::Press | MouseMode::PressRelease) {
                return None;
            }
            32 + match btn {
                MouseButton::Left => 0,
                MouseButton::Middle => 1,
                MouseButton::Right => 2,
            }
        }
        MouseEventKind::Moved => {
            if !matches!(modes.mouse_mode, MouseMode::AnyMotion) {
                return None;
            }
            35
        }
        MouseEventKind::ScrollUp
        | MouseEventKind::ScrollDown
        | MouseEventKind::ScrollLeft
        | MouseEventKind::ScrollRight
            if matches!(modes.mouse_mode, MouseMode::Press) =>
        {
            return None;
        }
        MouseEventKind::ScrollUp => 64,
        MouseEventKind::ScrollDown => 65,
        MouseEventKind::ScrollLeft => 66,
        MouseEventKind::ScrollRight => 67,
    };

    if !matches!(modes.mouse_mode, MouseMode::Press) {
        if mouse.modifiers.contains(KeyModifiers::SHIFT) {
            cb |= 4;
        }
        if mouse.modifiers.contains(KeyModifiers::ALT) {
            cb |= 8;
        }
        if mouse.modifiers.contains(KeyModifiers::CONTROL) {
            cb |= 16;
        }
    }

    let x = local_col.saturating_add(1);
    let y = local_row.saturating_add(1);
    let is_release = matches!(mouse.kind, MouseEventKind::Up(_));

    if is_release && matches!(modes.mouse_mode, MouseMode::Press) {
        return None;
    }

    match modes.mouse_encoding {
        MouseEncoding::Sgr => {
            let suffix = if is_release { 'm' } else { 'M' };
            Some(format!("\x1b[<{cb};{x};{y}{suffix}").into_bytes())
        }
        MouseEncoding::Default => {
            // Classic X10/normal mouse reporting only fits 1..=223 into a single byte (`coord + 32`).
            if x > 223 || y > 223 {
                return None;
            }
            let code = if is_release {
                3 | (cb & 0b0001_1100)
            } else {
                cb
            };
            let cx = (x as u8) + 32;
            let cy = (y as u8) + 32;
            Some(vec![0x1b, b'[', b'M', code + 32, cx, cy])
        }
        MouseEncoding::Utf8 => {
            // DECSET 1005 encodes button + 32, x + 32, y + 32 as UTF-8 characters (up to 2015).
            if x > 2015 || y > 2015 {
                return None;
            }
            let code = if is_release {
                3 | (cb & 0b0001_1100)
            } else {
                cb
            };
            let mut out = Vec::with_capacity(12);
            out.extend_from_slice(b"\x1b[M");
            push_utf8_codepoint(&mut out, u32::from(code) + 32);
            push_utf8_codepoint(&mut out, u32::from(x) + 32);
            push_utf8_codepoint(&mut out, u32::from(y) + 32);
            Some(out)
        }
    }
}

fn push_utf8_codepoint(out: &mut Vec<u8>, cp: u32) {
    if let Some(ch) = char::from_u32(cp) {
        let mut buf = [0u8; 4];
        out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn default_modes() -> TerminalModes {
        TerminalModes {
            mouse_mode: MouseMode::PressRelease,
            ..TerminalModes::default()
        }
    }

    #[test]
    fn key_encoding_handles_ctrl_and_arrows() {
        let mut modes = default_modes();
        let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert_eq!(encode_key_event(ctrl_c, &modes), vec![0x03]);

        let up = KeyEvent::new(KeyCode::Up, KeyModifiers::NONE);
        assert_eq!(encode_key_event(up, &modes), b"\x1b[A");

        modes.application_cursor = true;
        assert_eq!(encode_key_event(up, &modes), b"\x1bOA");
    }

    #[test]
    fn unix_crossterm_ctrl_aliases_encode_to_control_bytes() {
        let modes = default_modes();
        // Crossterm parses incoming bytes 0x1c..=0x1f as Char('4'..='7') with CONTROL.
        assert_eq!(
            encode_key_event(
                KeyEvent::new(KeyCode::Char('4'), KeyModifiers::CONTROL),
                &modes
            ),
            vec![0x1c]
        );
        assert_eq!(
            encode_key_event(
                KeyEvent::new(KeyCode::Char('5'), KeyModifiers::CONTROL),
                &modes
            ),
            vec![0x1d]
        );
        assert_eq!(
            encode_key_event(
                KeyEvent::new(KeyCode::Char('6'), KeyModifiers::CONTROL),
                &modes
            ),
            vec![0x1e]
        );
        assert_eq!(
            encode_key_event(
                KeyEvent::new(KeyCode::Char('7'), KeyModifiers::CONTROL),
                &modes
            ),
            vec![0x1f]
        );
        assert_eq!(
            encode_key_event(
                KeyEvent::new(KeyCode::Char('/'), KeyModifiers::CONTROL),
                &modes
            ),
            vec![0x1f]
        );
        assert_eq!(
            encode_key_event(
                KeyEvent::new(
                    KeyCode::Char('4'),
                    KeyModifiers::CONTROL | KeyModifiers::ALT
                ),
                &modes
            ),
            vec![0x1b, 0x1c]
        );
    }

    #[test]
    fn utf8_mouse_encoding_uses_multibyte_utf8_sequences() {
        let mut modes = default_modes();
        modes.mouse_encoding = MouseEncoding::Utf8;

        let ev = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 99,
            row: 9,
            modifiers: KeyModifiers::NONE,
        };
        // local_col = 99 -> x = 100 -> x + 32 = 132 (U+0084 -> 0xC2 0x84)
        // local_row = 9  -> y = 10  -> y + 32 = 42  ('*' -> 0x2A)
        let bytes = encode_mouse_for_pane(ev, 99, 9, &modes).expect("utf8 mouse sequence");
        assert_eq!(bytes, vec![0x1b, b'[', b'M', 32, 0xc2, 0x84, 42]);

        // Coordinates > 223 still work in UTF-8 mode (e.g. col 300 -> x=301 -> 333 = U+014D -> 0xC5 0x8D)
        let wide = encode_mouse_for_pane(ev, 300, 9, &modes).expect("wide utf8 mouse");
        assert_eq!(wide, vec![0x1b, b'[', b'M', 32, 0xc5, 0x8d, 42]);

        // Classic Default mode drops coordinates > 223 rather than sending corrupt wrapped bytes.
        modes.mouse_encoding = MouseEncoding::Default;
        assert_eq!(encode_mouse_for_pane(ev, 300, 9, &modes), None);
    }

    #[test]
    fn hover_is_forwarded_only_for_any_event_tracking() {
        let ev = MouseEvent {
            kind: MouseEventKind::Moved,
            column: 20,
            row: 9,
            modifiers: KeyModifiers::NONE,
        };

        let mut modes = default_modes();
        modes.mouse_mode = MouseMode::PressRelease;
        assert_eq!(encode_mouse_for_pane(ev, 3, 1, &modes), None);

        modes.mouse_mode = MouseMode::ButtonMotion;
        assert_eq!(encode_mouse_for_pane(ev, 3, 1, &modes), None);

        modes.mouse_mode = MouseMode::AnyMotion;
        assert_eq!(
            encode_mouse_for_pane(ev, 3, 1, &modes),
            Some(b"\x1b[<35;4;2M".to_vec())
        );
    }

    #[test]
    fn mouse_encoding_translates_local_sgr_coordinates() {
        let modes = default_modes();
        let ev = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 25,
            row: 12,
            modifiers: KeyModifiers::NONE,
        };
        assert_eq!(
            encode_mouse_for_pane(ev, 4, 2, &modes),
            Some(b"\x1b[<0;5;3M".to_vec())
        );

        let up = MouseEvent {
            kind: MouseEventKind::Up(MouseButton::Left),
            column: 25,
            row: 12,
            modifiers: KeyModifiers::NONE,
        };
        assert_eq!(
            encode_mouse_for_pane(up, 4, 2, &modes),
            Some(b"\x1b[<0;5;3m".to_vec())
        );

        // Ctrl+Alt+Backspace emits ESC + 0x08 rather than dropping Ctrl.
        assert_eq!(
            encode_key_event(
                KeyEvent::new(
                    KeyCode::Backspace,
                    KeyModifiers::CONTROL | KeyModifiers::ALT
                ),
                &modes
            ),
            vec![0x1b, 0x08]
        );

        // Classic X10/UTF-8 release preserves Shift/Alt/Ctrl modifier bits.
        let mut legacy = default_modes();
        legacy.mouse_encoding = MouseEncoding::Default;
        let mod_up = MouseEvent {
            kind: MouseEventKind::Up(MouseButton::Left),
            column: 4,
            row: 2,
            modifiers: KeyModifiers::SHIFT | KeyModifiers::CONTROL,
        };
        assert_eq!(
            encode_mouse_for_pane(mod_up, 4, 2, &legacy),
            Some(vec![0x1b, b'[', b'M', (3 | 4 | 16) + 32, 5 + 32, 3 + 32])
        );

        // X10 Press-only mode filters out scroll events and modifier bits.
        legacy.mouse_mode = MouseMode::Press;
        let scroll = MouseEvent {
            kind: MouseEventKind::ScrollUp,
            column: 4,
            row: 2,
            modifiers: KeyModifiers::NONE,
        };
        assert_eq!(encode_mouse_for_pane(scroll, 4, 2, &legacy), None);
    }
}
