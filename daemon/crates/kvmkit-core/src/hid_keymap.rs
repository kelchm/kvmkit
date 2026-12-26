//! Clean-room USB HID Usage Tables (Keyboard/Keypad Page 0x07) mappings from
//! DOM `KeyboardEvent.code`, special key aliases, and printable ASCII characters.

/// Standard USB HID modifier bitmask constants (byte 0 of boot keyboard report).
pub const MOD_LCTRL: u8 = 0x01;
pub const MOD_LSHIFT: u8 = 0x02;
pub const MOD_LALT: u8 = 0x04;
pub const MOD_LMETA: u8 = 0x08;
pub const MOD_RCTRL: u8 = 0x10;
pub const MOD_RSHIFT: u8 = 0x20;
pub const MOD_RALT: u8 = 0x40;
pub const MOD_RMETA: u8 = 0x80;

/// Neutral all-zero 8-byte boot keyboard report.
pub const KEYBOARD_NEUTRAL: [u8; 8] = [0; 8];
/// Neutral all-zero 6-byte absolute mouse report.
pub const ABS_MOUSE_NEUTRAL: [u8; 6] = [0; 6];
/// Neutral all-zero 4-byte relative mouse report.
pub const REL_MOUSE_NEUTRAL: [u8; 4] = [0; 4];

/// Release tablet buttons without moving the pointer.
pub fn abs_mouse_neutral_at(x: u16, y: u16) -> [u8; 6] {
    encode_abs_mouse(x, y, 0, 0)
}

/// Encode a 6-byte absolute USB mouse report (`buttons, x_le16, y_le16, wheel`).
pub fn encode_abs_mouse(x: u16, y: u16, buttons: u8, wheel: i8) -> [u8; 6] {
    let x = x.min(32767);
    let y = y.min(32767);
    let xb = x.to_le_bytes();
    let yb = y.to_le_bytes();
    [buttons & 0x1f, xb[0], xb[1], yb[0], yb[1], wheel as u8]
}

/// Encode a 4-byte relative USB mouse report (`buttons, dx, dy, wheel`).
pub fn encode_rel_mouse(dx: i8, dy: i8, buttons: u8, wheel: i8) -> [u8; 4] {
    [buttons & 0x1f, dx as u8, dy as u8, wheel as u8]
}

/// Return the modifier bit if `code` is a modifier key (`ControlLeft`, `Ctrl`, etc.).
pub fn modifier_bit(code: &str) -> Option<u8> {
    match code {
        "ControlLeft" | "LCtrl" | "Ctrl" => Some(MOD_LCTRL),
        "ShiftLeft" | "LShift" | "Shift" => Some(MOD_LSHIFT),
        "AltLeft" | "LAlt" | "Alt" => Some(MOD_LALT),
        "MetaLeft" | "Super" | "LSuper" | "LMeta" => Some(MOD_LMETA),
        "ControlRight" | "RCtrl" => Some(MOD_RCTRL),
        "ShiftRight" | "RShift" => Some(MOD_RSHIFT),
        "AltRight" | "RAlt" => Some(MOD_RALT),
        "MetaRight" | "RSuper" | "RMeta" => Some(MOD_RMETA),
        _ => None,
    }
}

/// Human-readable modifier labels for status displays.
pub fn modifier_names(mask: u8) -> Vec<String> {
    let mut out = Vec::new();
    if (mask & (MOD_LCTRL | MOD_RCTRL)) != 0 {
        out.push("Ctrl".to_string());
    }
    if (mask & (MOD_LALT | MOD_RALT)) != 0 {
        out.push("Alt".to_string());
    }
    if (mask & (MOD_LSHIFT | MOD_RSHIFT)) != 0 {
        out.push("Shift".to_string());
    }
    if (mask & (MOD_LMETA | MOD_RMETA)) != 0 {
        out.push("Super".to_string());
    }
    out
}

/// Map a DOM `KeyboardEvent.code` (or common short alias such as `Esc`, `Del`, `F10`) to a
/// USB HID Usage ID on Page 0x07.
pub fn dom_code_to_hid_usage(code: &str) -> Option<u8> {
    Some(match code {
        // Letters
        "KeyA" => 0x04,
        "KeyB" => 0x05,
        "KeyC" => 0x06,
        "KeyD" => 0x07,
        "KeyE" => 0x08,
        "KeyF" => 0x09,
        "KeyG" => 0x0a,
        "KeyH" => 0x0b,
        "KeyI" => 0x0c,
        "KeyJ" => 0x0d,
        "KeyK" => 0x0e,
        "KeyL" => 0x0f,
        "KeyM" => 0x10,
        "KeyN" => 0x11,
        "KeyO" => 0x12,
        "KeyP" => 0x13,
        "KeyQ" => 0x14,
        "KeyR" => 0x15,
        "KeyS" => 0x16,
        "KeyT" => 0x17,
        "KeyU" => 0x18,
        "KeyV" => 0x19,
        "KeyW" => 0x1a,
        "KeyX" => 0x1b,
        "KeyY" => 0x1c,
        "KeyZ" => 0x1d,
        // Digits
        "Digit1" | "1" => 0x1e,
        "Digit2" | "2" => 0x1f,
        "Digit3" | "3" => 0x20,
        "Digit4" | "4" => 0x21,
        "Digit5" | "5" => 0x22,
        "Digit6" | "6" => 0x23,
        "Digit7" | "7" => 0x24,
        "Digit8" | "8" => 0x25,
        "Digit9" | "9" => 0x26,
        "Digit0" | "0" => 0x27,
        // Controls & punctuation
        "Enter" | "Return" => 0x28,
        "Escape" | "Esc" => 0x29,
        "Backspace" => 0x2a,
        "Tab" => 0x2b,
        "Space" | " " => 0x2c,
        "Minus" => 0x2d,
        "Equal" => 0x2e,
        "BracketLeft" => 0x2f,
        "BracketRight" => 0x30,
        "Backslash" => 0x31,
        "IntlHash" => 0x32,
        "Semicolon" => 0x33,
        "Quote" => 0x34,
        "Backquote" => 0x35,
        "Comma" => 0x36,
        "Period" => 0x37,
        "Slash" => 0x38,
        "CapsLock" => 0x39,
        // Function keys
        "F1" => 0x3a,
        "F2" => 0x3b,
        "F3" => 0x3c,
        "F4" => 0x3d,
        "F5" => 0x3e,
        "F6" => 0x3f,
        "F7" => 0x40,
        "F8" => 0x41,
        "F9" => 0x42,
        "F10" => 0x43,
        "F11" => 0x44,
        "F12" => 0x45,
        // Navigation
        "PrintScreen" | "SysRq" => 0x46,
        "ScrollLock" => 0x47,
        "Pause" => 0x48,
        "Insert" => 0x49,
        "Home" => 0x4a,
        "PageUp" => 0x4b,
        "Delete" | "Del" => 0x4c,
        "End" => 0x4d,
        "PageDown" => 0x4e,
        "ArrowRight" => 0x4f,
        "ArrowLeft" => 0x50,
        "ArrowDown" => 0x51,
        "ArrowUp" => 0x52,
        // Numpad
        "NumLock" => 0x53,
        "NumpadDivide" => 0x54,
        "NumpadMultiply" => 0x55,
        "NumpadSubtract" => 0x56,
        "NumpadAdd" => 0x57,
        "NumpadEnter" => 0x58,
        "Numpad1" => 0x59,
        "Numpad2" => 0x5a,
        "Numpad3" => 0x5b,
        "Numpad4" => 0x5c,
        "Numpad5" => 0x5d,
        "Numpad6" => 0x5e,
        "Numpad7" => 0x5f,
        "Numpad8" => 0x60,
        "Numpad9" => 0x61,
        "Numpad0" => 0x62,
        "NumpadDecimal" => 0x63,
        "IntlBackslash" => 0x64,
        "ContextMenu" => 0x65,
        _ => return None,
    })
}

/// Map a US-ANSI printable ASCII character (plus `\n` and `\t`) to `(modifier_mask, hid_usage)`.
pub fn ascii_char_to_hid(ch: char) -> Option<(u8, u8)> {
    match ch {
        'a'..='z' => Some((0, 0x04 + (ch as u8 - b'a'))),
        'A'..='Z' => Some((MOD_LSHIFT, 0x04 + (ch as u8 - b'A'))),
        '1'..='9' => Some((0, 0x1e + (ch as u8 - b'1'))),
        '0' => Some((0, 0x27)),
        '\n' | '\r' => Some((0, 0x28)),
        '\t' => Some((0, 0x2b)),
        ' ' => Some((0, 0x2c)),
        '-' => Some((0, 0x2d)),
        '_' => Some((MOD_LSHIFT, 0x2d)),
        '=' => Some((0, 0x2e)),
        '+' => Some((MOD_LSHIFT, 0x2e)),
        '[' => Some((0, 0x2f)),
        '{' => Some((MOD_LSHIFT, 0x2f)),
        ']' => Some((0, 0x30)),
        '}' => Some((MOD_LSHIFT, 0x30)),
        '\\' => Some((0, 0x31)),
        '|' => Some((MOD_LSHIFT, 0x31)),
        ';' => Some((0, 0x33)),
        ':' => Some((MOD_LSHIFT, 0x33)),
        '\'' => Some((0, 0x34)),
        '"' => Some((MOD_LSHIFT, 0x34)),
        '`' => Some((0, 0x35)),
        '~' => Some((MOD_LSHIFT, 0x35)),
        ',' => Some((0, 0x36)),
        '<' => Some((MOD_LSHIFT, 0x36)),
        '.' => Some((0, 0x37)),
        '>' => Some((MOD_LSHIFT, 0x37)),
        '/' => Some((0, 0x38)),
        '?' => Some((MOD_LSHIFT, 0x38)),
        '!' => Some((MOD_LSHIFT, 0x1e)),
        '@' => Some((MOD_LSHIFT, 0x1f)),
        '#' => Some((MOD_LSHIFT, 0x20)),
        '$' => Some((MOD_LSHIFT, 0x21)),
        '%' => Some((MOD_LSHIFT, 0x22)),
        '^' => Some((MOD_LSHIFT, 0x23)),
        '&' => Some((MOD_LSHIFT, 0x24)),
        '*' => Some((MOD_LSHIFT, 0x25)),
        '(' => Some((MOD_LSHIFT, 0x26)),
        ')' => Some((MOD_LSHIFT, 0x27)),
        _ => None,
    }
}

/// Build an 8-byte USB boot keyboard report from a modifier bitmask and up to 6 key usage IDs.
pub fn build_keyboard_report(modifiers: u8, usages: &[u8]) -> [u8; 8] {
    let mut report = [0u8; 8];
    report[0] = modifiers;
    for (slot, &usage) in report[2..].iter_mut().zip(usages.iter()) {
        *slot = usage;
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_common_keys_and_modifiers() {
        assert_eq!(modifier_bit("ControlLeft"), Some(MOD_LCTRL));
        assert_eq!(modifier_bit("Super"), Some(MOD_LMETA));
        assert_eq!(dom_code_to_hid_usage("Escape"), Some(0x29));
        assert_eq!(dom_code_to_hid_usage("F12"), Some(0x45));
        assert_eq!(dom_code_to_hid_usage("Delete"), Some(0x4c));
        assert_eq!(ascii_char_to_hid('a'), Some((0, 0x04)));
        assert_eq!(ascii_char_to_hid('A'), Some((MOD_LSHIFT, 0x04)));
        assert_eq!(ascii_char_to_hid('\n'), Some((0, 0x28)));
        assert_eq!(ascii_char_to_hid('!'), Some((MOD_LSHIFT, 0x1e)));
    }

    #[test]
    fn encodes_abs_and_rel_mouse_reports() {
        assert_eq!(
            abs_mouse_neutral_at(0x1234, 0x5678),
            [0, 0x34, 0x12, 0x78, 0x56, 0]
        );
        assert_eq!(abs_mouse_neutral_at(0, 0), ABS_MOUSE_NEUTRAL);
        assert_eq!(
            encode_abs_mouse(32767, 16384, 1, -1),
            [1, 0xff, 0x7f, 0x00, 0x40, 0xff]
        );
        assert_eq!(encode_rel_mouse(-5, 12, 2, 1), [2, 0xfb, 12, 1]);
    }
}
