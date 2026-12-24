//! Emulator color data, shared by parser queries and frame capture.
//!
//! These are the terminal's own indexed color values (ANSI 16, a 6×6×6 cube, a
//! grayscale ramp and the named foreground/background/cursor entries). They are
//! data, not a product palette: composition colors still come from the design
//! tokens, and only the terminal emulator answers with these values.
use alacritty_terminal::vte::ansi::{NamedColor, Rgb};

/// The 16 base ANSI colors the emulator reports when no dynamic override exists.
const ANSI: [u32; 16] = [
    0x1b1d23, 0xcc4444, 0x58a65c, 0xbf941b, 0x477dcc, 0x9a59b5, 0x299a9d, 0xc8c8c8, 0x70757d,
    0xee6666, 0x7dca7d, 0xe5c15c, 0x78a3ef, 0xc78cdd, 0x61c4c4, 0xf5f5f5,
];

fn ansi(index: usize) -> Rgb {
    let color = ANSI[index.min(15)];
    Rgb {
        r: (color >> 16) as u8,
        g: (color >> 8) as u8,
        b: color as u8,
    }
}

fn dim(color: Rgb) -> Rgb {
    let scale = |value: u8| (u16::from(value) * 2 / 3) as u8;
    Rgb {
        r: scale(color.r),
        g: scale(color.g),
        b: scale(color.b),
    }
}

/// The default value of one emulator color index, including the named entries.
///
/// `defaults` is the requested `[foreground, background]` pair, so indices 256
/// (foreground), 257 (background), 258 (cursor), 267/268 (bright/dim foreground)
/// and 259..=266 (dim ANSI) are answered as colors, never as grayscale steps.
pub fn default_color(index: usize, defaults: [Rgb; 2]) -> Rgb {
    let level = |component: usize| {
        if component == 0 {
            0
        } else {
            (55 + component * 40) as u8
        }
    };
    if index < 16 {
        return ansi(index);
    }
    if index < 232 {
        let index = index - 16;
        return Rgb {
            r: level(index / 36),
            g: level(index / 6 % 6),
            b: level(index % 6),
        };
    }
    if index < 256 {
        let value = (8 + (index - 232) * 10) as u8;
        return Rgb {
            r: value,
            g: value,
            b: value,
        };
    }
    match index {
        ix if ix == NamedColor::Background as usize => defaults[1],
        ix if ix == NamedColor::DimForeground as usize => dim(defaults[0]),
        ix if (NamedColor::DimBlack as usize..=NamedColor::DimWhite as usize).contains(&ix) => {
            dim(ansi(ix - NamedColor::DimBlack as usize))
        }
        _ => defaults[0],
    }
}
