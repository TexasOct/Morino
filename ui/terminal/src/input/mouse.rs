use super::{Modifiers, TermMode};

/// Zero-based viewport cell, never adjusted by the scrollback offset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell {
    column: u16,
    row: u16,
}

impl Cell {
    pub const fn new(column: u16, row: u16) -> Self {
        Self { column, row }
    }
    pub const fn column(self) -> u16 {
        self.column
    }
    pub const fn row(self) -> u16 {
        self.row
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Left,
    Middle,
    Right,
}

impl Button {
    fn code(self) -> u8 {
        match self {
            Self::Left => 0,
            Self::Middle => 1,
            Self::Right => 2,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WheelDirection {
    Up,
    Down,
    Right,
    Left,
}

impl WheelDirection {
    fn code(self) -> u8 {
        match self {
            Self::Up => 64,
            Self::Down => 65,
            Self::Right => 66,
            Self::Left => 67,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseReport {
    Press(Button),
    Motion(Option<Button>),
    Release(Button),
    Wheel(WheelDirection),
}

/// Encode one report in SGR, UTF-8 or legacy form. Tracking/Shift routing is the
/// adapter's responsibility; releases remain valid after native capture even
/// when Shift is held. Unrepresentable coordinates return `None`, not a clamp.
pub fn encode_mouse(
    mode: TermMode,
    cell: Cell,
    report: MouseReport,
    modifiers: Modifiers,
) -> Option<Vec<u8>> {
    let (button, release) = match report {
        MouseReport::Press(button) => (button.code(), false),
        MouseReport::Motion(button) => (button.map_or(3, Button::code) + 32, false),
        MouseReport::Release(button) => (button.code(), true),
        MouseReport::Wheel(direction) => (direction.code(), false),
    };
    let modifiers = 4 * u8::from(modifiers.shift)
        + 8 * u8::from(modifiers.alt)
        + 16 * u8::from(modifiers.control);
    let column = u32::from(cell.column) + 1;
    let row = u32::from(cell.row) + 1;
    if mode.contains(TermMode::SGR_MOUSE) {
        let suffix = if release { 'm' } else { 'M' };
        return Some(format!("\x1b[<{};{column};{row}{suffix}", button + modifiers).into_bytes());
    }
    let button = if release { 3 } else { button } + modifiers;
    if mode.contains(TermMode::UTF8_MOUSE) {
        if column > 2015 || row > 2015 {
            return None;
        }
        let mut bytes = b"\x1b[M".to_vec();
        for value in [u32::from(button) + 32, column + 32, row + 32] {
            let mut buffer = [0; 4];
            bytes.extend_from_slice(char::from_u32(value)?.encode_utf8(&mut buffer).as_bytes());
        }
        Some(bytes)
    } else if column <= 223 && row <= 223 {
        Some(vec![
            27,
            b'[',
            b'M',
            button + 32,
            column as u8 + 32,
            row as u8 + 32,
        ])
    } else {
        None
    }
}

/// Batch whole wheel steps, vertical before horizontal, preserving every report.
/// The adapter accumulates fractional deltas and bounds each axis to 20 steps.
pub fn encode_mouse_wheel(
    mode: TermMode,
    cell: Cell,
    steps: [i32; 2],
    modifiers: Modifiers,
) -> Vec<u8> {
    let mut batch = Vec::new();
    for (steps, positive, negative) in [
        (steps[1], WheelDirection::Up, WheelDirection::Down),
        (steps[0], WheelDirection::Right, WheelDirection::Left),
    ] {
        let direction = if steps > 0 { positive } else { negative };
        if let Some(bytes) = encode_mouse(mode, cell, MouseReport::Wheel(direction), modifiers) {
            for _ in 0..steps.unsigned_abs() {
                batch.extend_from_slice(&bytes);
            }
        }
    }
    batch
}

#[cfg(test)]
mod tests {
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
}
