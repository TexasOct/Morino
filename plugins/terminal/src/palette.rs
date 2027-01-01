//! Emulator color data, shared by parser queries and frame capture.
//!
//! These are the terminal's own indexed color values (ANSI 16, a 6×6×6 cube, a
//! grayscale ramp and the named foreground/background/cursor entries). They are
//! data, not a product palette: composition colors still come from the design
//! tokens, and only the terminal emulator answers with these values.
use alacritty_terminal::vte::ansi::{NamedColor, Rgb};

/// The 16 base ANSI colors reported on dark backgrounds when no dynamic override exists.
pub const DARK_ANSI: [u32; 16] = [
    0x1b1d23, 0xcc4444, 0x58a65c, 0xbf941b, 0x477dcc, 0x9a59b5, 0x299a9d, 0xc8c8c8, 0x848d9a,
    0xee6666, 0x7dca7d, 0xe5c15c, 0x78a3ef, 0xc78cdd, 0x61c4c4, 0xf5f5f5,
];

/// The 16 base ANSI colors reported on light backgrounds when no dynamic override exists.
pub const LIGHT_ANSI: [u32; 16] = [
    0x1b1d23, 0xc93535, 0x157f45, 0x8f6400, 0x1c62b8, 0x9132a8, 0x0b7f88, 0x4b5563, 0x6b7280,
    0xd9383a, 0x178a4c, 0xa87100, 0x2563eb, 0xa844c2, 0x0e8aa7, 0x27303f,
];

/// Whether an RGB color reads as dark using WCAG relative luminance.
pub fn is_dark_rgb(color: Rgb) -> bool {
    let linear = |channel: u8| {
        let value = f64::from(channel) / 255.0;
        if value <= 0.04045 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    };
    let luminance = linear(color.r) * 0.2126 + linear(color.g) * 0.7152 + linear(color.b) * 0.0722;
    luminance < 0.179
}

fn ansi(index: usize, dark: bool) -> Rgb {
    let palette = if dark { DARK_ANSI } else { LIGHT_ANSI };
    let color = palette[index.min(15)];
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
    let dark = is_dark_rgb(defaults[1]);
    let level = |component: usize| {
        if component == 0 {
            0
        } else {
            (55 + component * 40) as u8
        }
    };
    if index < 16 {
        return ansi(index, dark);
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
            dim(ansi(ix - NamedColor::DimBlack as usize, dark))
        }
        _ => defaults[0],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rgb(hex: u32) -> Rgb {
        Rgb {
            r: (hex >> 16) as u8,
            g: (hex >> 8) as u8,
            b: hex as u8,
        }
    }

    #[test]
    fn luminance_classifies_dark_and_light_backgrounds() {
        assert!(is_dark_rgb(rgb(0x000000)));
        assert!(is_dark_rgb(rgb(0x141414)));
        assert!(is_dark_rgb(rgb(0x1e2430)));
        assert!(!is_dark_rgb(rgb(0xffffff)));
        assert!(!is_dark_rgb(rgb(0xf4f7fb)));
        assert!(!is_dark_rgb(rgb(0xe8eef5)));
    }

    #[test]
    fn default_color_switches_ansi_and_dim_ansi_with_background_polarity() {
        let dark = [rgb(0xdcdcdc), rgb(0x141414)];
        let light = [rgb(0x1b1d23), rgb(0xf4f7fb)];
        for index in 0..16 {
            assert_eq!(default_color(index, dark), rgb(DARK_ANSI[index]));
            assert_eq!(default_color(index, light), rgb(LIGHT_ANSI[index]));
        }
        for index in 16..256 {
            assert_eq!(default_color(index, dark), default_color(index, light));
        }
        assert_eq!(
            default_color(NamedColor::DimBlack as usize, dark),
            dim(rgb(DARK_ANSI[0]))
        );
        assert_eq!(
            default_color(NamedColor::DimWhite as usize, dark),
            dim(rgb(DARK_ANSI[7]))
        );
        assert_eq!(
            default_color(NamedColor::DimWhite as usize, light),
            dim(rgb(LIGHT_ANSI[7]))
        );
        assert_eq!(
            default_color(NamedColor::Foreground as usize, light),
            light[0]
        );
        assert_eq!(
            default_color(NamedColor::Background as usize, light),
            light[1]
        );
        assert_eq!(
            default_color(NamedColor::DimForeground as usize, light),
            dim(light[0])
        );
        assert_eq!(rgb(DARK_ANSI[8]), rgb(0x848d9a));
    }
}
