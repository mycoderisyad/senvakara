use super::*;

fn scancode(keysym: u32) -> Option<(bool, u8)> {
    match map_keysym(keysym)? {
        Key::Scancode(code) => Some(code.as_u8()),
        Key::Unicode(_) => None,
    }
}

/// `Operation` has no `PartialEq`; its Debug text is enough to compare.
fn shown(ops: &[Operation]) -> String {
    format!("{ops:?}")
}

#[test]
fn named_keys_map_to_their_scancodes() {
    let cases = [
        (0xff08, (false, 0x0E)),
        (0xff09, (false, 0x0F)),
        (0xfe20, (false, 0x0F)),
        (0xff0d, (false, 0x1C)),
        (0xff1b, (false, 0x01)),
        (0xffff, (true, 0x53)),
        (0xff50, (true, 0x47)),
        (0xff57, (true, 0x4F)),
        (0xff51, (true, 0x4B)),
        (0xff52, (true, 0x48)),
        (0xff53, (true, 0x4D)),
        (0xff54, (true, 0x50)),
        (0xff55, (true, 0x49)),
        (0xff56, (true, 0x51)),
        (0xff63, (true, 0x52)),
        (0xff67, (true, 0x5D)),
        (0xffe1, (false, 0x2A)),
        (0xffe2, (false, 0x36)),
        (0xffe3, (false, 0x1D)),
        (0xffe4, (true, 0x1D)),
        (0xffe9, (false, 0x38)),
        (0xfe03, (true, 0x38)),
        (0xffeb, (true, 0x5B)),
        (0xffec, (true, 0x5C)),
        (0xffe5, (false, 0x3A)),
        (0xffbe, (false, 0x3B)),
        (0xffc7, (false, 0x44)),
        (0xffc8, (false, 0x57)),
        (0xffc9, (false, 0x58)),
    ];
    for (keysym, expected) in cases {
        assert_eq!(scancode(keysym), Some(expected), "{keysym:#x}");
    }
}

#[test]
fn printable_ascii_uses_one_scancode_for_both_cases() {
    assert_eq!(scancode(u32::from(b'a')), Some((false, 0x1E)));
    assert_eq!(scancode(u32::from(b'A')), Some((false, 0x1E)));
    assert_eq!(scancode(u32::from(b'z')), Some((false, 0x2C)));
    assert_eq!(scancode(u32::from(b'Z')), Some((false, 0x2C)));
    assert_eq!(scancode(u32::from(b'1')), Some((false, 0x02)));
    assert_eq!(scancode(u32::from(b'!')), Some((false, 0x02)));
    assert_eq!(scancode(u32::from(b'0')), Some((false, 0x0B)));
    assert_eq!(scancode(u32::from(b')')), Some((false, 0x0B)));
    assert_eq!(scancode(u32::from(b'/')), Some((false, 0x35)));
    assert_eq!(scancode(u32::from(b'?')), Some((false, 0x35)));
    assert_eq!(scancode(u32::from(b' ')), Some((false, 0x39)));
    // Every printable ASCII character has a key.
    for c in 0x20..=0x7e_u32 {
        assert!(scancode(c).is_some(), "{c:#x}");
    }
}

#[test]
fn other_characters_become_unicode_and_unknown_keysyms_are_dropped() {
    assert_eq!(map_keysym(0xe9), Some(Key::Unicode('\u{e9}')));
    assert_eq!(map_keysym(0x0100_20ac), Some(Key::Unicode('\u{20ac}')));
    assert_eq!(map_keysym(0x0100_0436), Some(Key::Unicode('\u{436}')));
    // Pause, an unknown function keysym, a control code, a surrogate.
    assert_eq!(map_keysym(0xff13), None);
    assert_eq!(map_keysym(0xfe50), None);
    assert_eq!(map_keysym(0x1b), None);
    assert_eq!(map_keysym(0x0100_d800), None);
}

#[test]
fn ctrl_alt_del_presses_then_releases_in_reverse() {
    let ops = ctrl_alt_del();
    let expected = [
        Operation::KeyPressed(key(0x1D)),
        Operation::KeyPressed(key(0x38)),
        Operation::KeyPressed(ext(0x53)),
        Operation::KeyReleased(ext(0x53)),
        Operation::KeyReleased(key(0x38)),
        Operation::KeyReleased(key(0x1D)),
    ];
    assert_eq!(shown(&ops), shown(&expected));
}

#[test]
fn a_mask_change_presses_and_releases_buttons() {
    let mut pointer = Pointer::default();
    let at = |x, y| Operation::MouseMove(MousePosition { x, y });
    assert_eq!(shown(&pointer.update(5, 6, 0)), shown(&[at(5, 6)]));
    assert_eq!(
        shown(&pointer.update(5, 6, LEFT | RIGHT)),
        shown(&[
            at(5, 6),
            Operation::MouseButtonPressed(MouseButton::Left),
            Operation::MouseButtonPressed(MouseButton::Right),
        ])
    );
    assert_eq!(
        shown(&pointer.update(7, 8, RIGHT | MIDDLE)),
        shown(&[
            at(7, 8),
            Operation::MouseButtonReleased(MouseButton::Left),
            Operation::MouseButtonPressed(MouseButton::Middle),
        ])
    );
    pointer.reset();
    assert_eq!(
        shown(&pointer.update(7, 8, LEFT)),
        shown(&[at(7, 8), Operation::MouseButtonPressed(MouseButton::Left)])
    );
}

#[test]
fn wheel_bits_give_one_notch_on_the_rising_edge() {
    let mut pointer = Pointer::default();
    let at = Operation::MouseMove(MousePosition { x: 1, y: 1 });
    let notch = |units| {
        Operation::WheelRotations(WheelRotations {
            is_vertical: true,
            rotation_units: units,
        })
    };
    // Up: press and release as the app sends it.
    assert_eq!(
        shown(&pointer.update(1, 1, WHEEL_UP)),
        shown(&[at.clone(), notch(120)])
    );
    assert_eq!(
        shown(&pointer.update(1, 1, 0)),
        shown(std::slice::from_ref(&at))
    );
    // Down while the left button is held: the button is untouched.
    pointer.update(1, 1, LEFT);
    assert_eq!(
        shown(&pointer.update(1, 1, LEFT | WHEEL_DOWN)),
        shown(&[at.clone(), notch(-120)])
    );
    assert_eq!(shown(&pointer.update(1, 1, LEFT)), shown(&[at]));
}
