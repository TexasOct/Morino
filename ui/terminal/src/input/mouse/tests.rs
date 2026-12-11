use super::*;

#[test]
fn reports_sgr_press_drag_release_and_wheel_with_modifiers() {
    let mode = TermMode::MOUSE_DRAG | TermMode::SGR_MOUSE;
    let cell = Cell::new(3, 2);
    let modifiers = Modifiers::new(false, true, true, false);
    assert_eq!(
        encode_mouse(mode, cell, MouseReport::Press(Button::Left), modifiers).unwrap(),
        b"\x1b[<24;4;3M"
    );
    assert_eq!(
        encode_mouse(
            mode,
            cell,
            MouseReport::Motion(Some(Button::Left)),
            Modifiers::default()
        )
        .unwrap(),
        b"\x1b[<32;4;3M"
    );
    assert_eq!(
        encode_mouse(
            mode,
            cell,
            MouseReport::Release(Button::Right),
            Modifiers::default()
        )
        .unwrap(),
        b"\x1b[<2;4;3m"
    );
    assert_eq!(
        encode_mouse(
            mode,
            cell,
            MouseReport::Wheel(WheelDirection::Down),
            modifiers
        )
        .unwrap(),
        b"\x1b[<89;4;3M"
    );
    assert_eq!(
        encode_mouse_wheel(mode, cell, [-1, 2], Modifiers::default()),
        b"\x1b[<64;4;3M\x1b[<64;4;3M\x1b[<67;4;3M"
    );
    assert!(encode_mouse_wheel(mode, cell, [0, 0], modifiers).is_empty());
}

#[test]
fn legacy_and_utf8_reports_have_protocol_coordinate_limits() {
    let cell = Cell::new(222, 222);
    let press = MouseReport::Press(Button::Left);
    let modifiers = Modifiers::default();
    assert_eq!(
        encode_mouse(TermMode::empty(), cell, press, modifiers).unwrap(),
        [27, 91, 77, 32, 255, 255]
    );
    assert!(encode_mouse(TermMode::empty(), Cell::new(223, 0), press, modifiers).is_none());
    assert_eq!(
        encode_mouse(
            TermMode::empty(),
            Cell::new(0, 0),
            MouseReport::Release(Button::Right),
            modifiers
        )
        .unwrap(),
        b"\x1b[M#!!"
    );
    assert_eq!(
        encode_mouse(TermMode::UTF8_MOUSE, cell, press, modifiers).unwrap(),
        "\x1b[M ÿÿ".as_bytes()
    );
    assert!(encode_mouse(TermMode::UTF8_MOUSE, Cell::new(2015, 0), press, modifiers).is_none());
    assert!(encode_mouse(TermMode::SGR_MOUSE, Cell::new(999, 999), press, modifiers).is_some());
}
