//! X11 keysyms and VNC pointer masks from the app, turned into RDP input.
//!
//! Named keys and printable ASCII become scancodes of a US keyboard (layout
//! 0x409). Shift arrives as its own key event, so `A` and `a` share a
//! scancode. Any other character becomes a Unicode key event. Keysyms that
//! are neither (Pause and the like) are dropped.

use ironrdp_input::{MouseButton, MousePosition, Operation, Scancode, WheelRotations};

/// One wheel notch, in the units RDP uses.
const WHEEL_NOTCH: i16 = 120;

const LEFT: u8 = 1;
const MIDDLE: u8 = 2;
const RIGHT: u8 = 4;
const WHEEL_UP: u8 = 8;
const WHEEL_DOWN: u8 = 16;

const CONTROL_L: u32 = 0xffe3;
const ALT_L: u32 = 0xffe9;
const DELETE: u32 = 0xffff;

/// Plain scancode.
const fn key(code: u8) -> Scancode {
    Scancode::from_u8(false, code)
}

/// Extended (E0-prefixed) scancode.
const fn ext(code: u8) -> Scancode {
    Scancode::from_u8(true, code)
}

/// Named X11 keysyms the app sends, with their scancodes.
const NAMED: [(u32, Scancode); 38] = [
    (0xff08, key(0x0E)), // BackSpace
    (0xff09, key(0x0F)), // Tab
    (0xfe20, key(0x0F)), // ISO_Left_Tab (Shift+Tab; Shift is its own event)
    (0xff0d, key(0x1C)), // Return
    (0xff1b, key(0x01)), // Escape
    (DELETE, ext(0x53)), // Delete
    (0xff50, ext(0x47)), // Home
    (0xff51, ext(0x4B)), // Left
    (0xff52, ext(0x48)), // Up
    (0xff53, ext(0x4D)), // Right
    (0xff54, ext(0x50)), // Down
    (0xff55, ext(0x49)), // Page_Up
    (0xff56, ext(0x51)), // Page_Down
    (0xff57, ext(0x4F)), // End
    (0xff63, ext(0x52)), // Insert
    (0xff67, ext(0x5D)), // Menu
    (0xff14, key(0x46)), // Scroll_Lock
    (0xff15, ext(0x37)), // Sys_Req (Print Screen key)
    (0xffe1, key(0x2A)), // Shift_L
    (0xffe2, key(0x36)), // Shift_R
    (CONTROL_L, key(0x1D)),
    (0xffe4, ext(0x1D)), // Control_R
    (0xffe5, key(0x3A)), // Caps_Lock
    (ALT_L, key(0x38)),
    (0xffea, ext(0x38)), // Alt_R
    (0xfe03, ext(0x38)), // ISO_Level3_Shift (AltGr)
    (0xffeb, ext(0x5B)), // Super_L
    (0xffec, ext(0x5C)), // Super_R
    (0xffbe, key(0x3B)), // F1
    (0xffbf, key(0x3C)),
    (0xffc0, key(0x3D)),
    (0xffc1, key(0x3E)),
    (0xffc2, key(0x3F)),
    (0xffc3, key(0x40)),
    (0xffc4, key(0x41)),
    (0xffc5, key(0x42)),
    (0xffc6, key(0x43)), // F9
    (0xffc7, key(0x44)), // F10
];

/// F11 and F12 sit apart from F1..F10 in scancode set 1.
const FUNCTION_HIGH: [(u32, Scancode); 2] = [(0xffc8, key(0x57)), (0xffc9, key(0x58))];

/// US layout scancode of a printable ASCII character, shifted or not.
fn ascii_scancode(c: u8) -> Option<u8> {
    const LETTERS: &[u8; 26] = b"\x1e\x30\x2e\x20\x12\x21\x22\x23\x17\x24\x25\x26\x32\x31\x18\x19\x10\x13\x1f\x14\x16\x2f\x11\x2d\x15\x2c";
    let code = match c {
        b'a'..=b'z' => LETTERS[usize::from(c - b'a')],
        b'A'..=b'Z' => LETTERS[usize::from(c - b'A')],
        b'1'..=b'9' => c - b'1' + 0x02,
        b'0' | b')' => 0x0B,
        b'!' => 0x02,
        b'@' => 0x03,
        b'#' => 0x04,
        b'$' => 0x05,
        b'%' => 0x06,
        b'^' => 0x07,
        b'&' => 0x08,
        b'*' => 0x09,
        b'(' => 0x0A,
        b'-' | b'_' => 0x0C,
        b'=' | b'+' => 0x0D,
        b'[' | b'{' => 0x1A,
        b']' | b'}' => 0x1B,
        b';' | b':' => 0x27,
        b'\'' | b'"' => 0x28,
        b'`' | b'~' => 0x29,
        b'\\' | b'|' => 0x2B,
        b',' | b'<' => 0x33,
        b'.' | b'>' => 0x34,
        b'/' | b'?' => 0x35,
        b' ' => 0x39,
        _ => return None,
    };
    Some(code)
}

/// What a keysym becomes on the RDP side.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Scancode(Scancode),
    Unicode(char),
}

/// The RDP key for an X11 keysym, or `None` for a keysym with no meaning here.
pub fn map_keysym(keysym: u32) -> Option<Key> {
    if let Some((_, code)) = NAMED
        .iter()
        .chain(FUNCTION_HIGH.iter())
        .find(|(sym, _)| *sym == keysym)
    {
        return Some(Key::Scancode(*code));
    }
    match keysym {
        // Printable ASCII has the same number as its keysym.
        0x20..=0x7e => ascii_scancode(keysym as u8).map(|code| Key::Scancode(key(code))),
        // Latin-1 keysyms are their code points.
        0xa0..=0xff => char::from_u32(keysym).map(Key::Unicode),
        // The Unicode keysym range.
        0x0100_0100..=0x0110_ffff => char::from_u32(keysym - 0x0100_0000)
            .filter(|c| !c.is_control())
            .map(Key::Unicode),
        _ => None,
    }
}

/// The input operation for a key going down or up.
pub fn key_operation(keysym: u32, down: bool) -> Option<Operation> {
    Some(match (map_keysym(keysym)?, down) {
        (Key::Scancode(code), true) => Operation::KeyPressed(code),
        (Key::Scancode(code), false) => Operation::KeyReleased(code),
        (Key::Unicode(c), true) => Operation::UnicodeKeyPressed(c),
        (Key::Unicode(c), false) => Operation::UnicodeKeyReleased(c),
    })
}

/// Ctrl+Alt+Del as presses then releases in reverse order.
pub fn ctrl_alt_del() -> Vec<Operation> {
    [(CONTROL_L, true), (ALT_L, true), (DELETE, true)]
        .into_iter()
        .chain([(DELETE, false), (ALT_L, false), (CONTROL_L, false)])
        .filter_map(|(sym, down)| key_operation(sym, down))
        .collect()
}

/// The last VNC button mask, to turn each new mask into presses and releases.
#[derive(Debug, Default)]
pub struct Pointer {
    mask: u8,
}

impl Pointer {
    /// Operations for a pointer event at (`x`, `y`) with button `mask`: the
    /// move first, then a press or release per button whose bit changed, then
    /// one wheel notch for each wheel bit that went from 0 to 1.
    pub fn update(&mut self, x: u16, y: u16, mask: u8) -> Vec<Operation> {
        let mut ops = vec![Operation::MouseMove(MousePosition { x, y })];
        let changed = self.mask ^ mask;
        for (bit, button) in [
            (LEFT, MouseButton::Left),
            (MIDDLE, MouseButton::Middle),
            (RIGHT, MouseButton::Right),
        ] {
            if changed & bit != 0 {
                ops.push(if mask & bit != 0 {
                    Operation::MouseButtonPressed(button)
                } else {
                    Operation::MouseButtonReleased(button)
                });
            }
        }
        let rising = changed & mask;
        for (bit, units) in [(WHEEL_UP, WHEEL_NOTCH), (WHEEL_DOWN, -WHEEL_NOTCH)] {
            if rising & bit != 0 {
                ops.push(Operation::WheelRotations(WheelRotations {
                    is_vertical: true,
                    rotation_units: units,
                }));
            }
        }
        self.mask = mask;
        ops
    }

    /// Forgets the held buttons (after every button was released on the host).
    pub fn reset(&mut self) {
        self.mask = 0;
    }
}

#[cfg(test)]
mod tests;
