//! Terminal styling and geometry shared by the grid renderers.
use alacritty_terminal::vte::ansi::Rgb;
use morino_ui_kit::design::{self, ColorRole, space::SM};
use serde::{Deserialize, Serialize};

use crate::palette;

/// Space between the terminal grid and each edge of its pane.
pub const GRID_INSET: f32 = SM;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Theme {
    pub foreground: [u8; 3],
    pub background: [u8; 3],
    pub selection: [u8; 3],
}
impl Theme {
    pub fn new(dark: bool) -> Self {
        Self::from_resolver(dark, design::color)
    }

    pub fn for_current_preset(dark: bool) -> Self {
        Self::from_resolver(dark, morino_ui_kit::style::resolved_rgb)
    }

    fn from_resolver(dark: bool, resolver: fn(ColorRole) -> design::ColorPair) -> Self {
        let resolve = |role| {
            let pair = resolver(role);
            let rgb = if dark { pair.dark } else { pair.light };
            [(rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8]
        };
        Self {
            foreground: resolve(ColorRole::Text),
            background: resolve(ColorRole::Pane),
            selection: resolve(ColorRole::Selection),
        }
    }

    pub fn color(&self, index: usize, overrides: &[Option<[u8; 3]>]) -> [u8; 3] {
        let rgb = |[r, g, b]: [u8; 3]| Rgb { r, g, b };
        let value = overrides
            .get(index)
            .copied()
            .flatten()
            .map(rgb)
            .unwrap_or_else(|| {
                palette::default_color(index, [rgb(self.foreground), rgb(self.background)])
            });
        [value.r, value.g, value.b]
    }
}

/// View-local content rectangle. Any fractional-cell remainder is background,
/// never an extra hit target or another row/column sent to the PTY.
#[derive(Clone, Copy, Debug)]
pub struct Geometry {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}
impl Geometry {
    pub fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        let inset = f64::from(GRID_INSET);
        Self {
            x: x + inset,
            y: y + inset,
            width: (width - inset * 2.0).max(0.0),
            height: (height - inset * 2.0).max(0.0),
        }
    }
    pub fn size(self, cell_width: f64, cell_height: f64) -> (u16, u16) {
        (
            (self.height / cell_height).floor() as u16,
            (self.width / cell_width).floor() as u16,
        )
    }
    pub fn cell(
        self,
        (x, y): (f64, f64),
        (width, height): (f64, f64),
        (rows, columns): (u16, u16),
        clamp: bool,
    ) -> Option<(i64, u16)> {
        if rows == 0 || columns == 0 {
            return None;
        }
        let column = ((x - self.x) / width).floor();
        let row = ((y - self.y) / height).floor();
        if !clamp
            && (x < self.x
                || y < self.y
                || x >= self.x + self.width
                || y >= self.y + self.height
                || column >= f64::from(columns)
                || row >= f64::from(rows))
        {
            return None;
        }
        Some((
            row.clamp(0.0, f64::from(rows - 1)) as i64,
            column.clamp(0.0, f64::from(columns - 1)) as u16,
        ))
    }
}

/// Settings carry an ordered family list, not one AppKit font name. Commas
/// inside quotes belong to the name; generic families are handled by AppKit.
pub fn families(list: &str) -> Vec<String> {
    let mut quote = None;
    let mut name = String::new();
    let mut result = Vec::new();
    for character in list.chars().chain(std::iter::once(',')) {
        match character {
            '\'' | '"' if quote.is_none() => quote = Some(character),
            ch if quote == Some(ch) => quote = None,
            ',' if quote.is_none() => {
                let value = name.trim();
                if !value.is_empty() {
                    result.push(value.to_string());
                }
                name.clear();
            }
            ch => name.push(ch),
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use alacritty_terminal::vte::ansi::NamedColor;

    use super::*;
    #[test]
    fn theme_changes_defaults_not_ansi_or_dynamic_overrides() {
        let light = Theme::new(false);
        let dark = Theme::new(true);
        assert_ne!(light.background, dark.background);
        assert_eq!(
            light.color(NamedColor::Background as usize, &[]),
            light.background
        );
        assert_eq!(
            dark.color(NamedColor::Cursor as usize, &[]),
            dark.foreground
        );
        for index in 0..16 {
            let expected = |hex: u32| [(hex >> 16) as u8, (hex >> 8) as u8, hex as u8];
            assert_eq!(
                light.color(index, &[]),
                expected(palette::LIGHT_ANSI[index])
            );
            assert_eq!(dark.color(index, &[]), expected(palette::DARK_ANSI[index]));
        }
        for index in 16..256 {
            assert_eq!(light.color(index, &[]), dark.color(index, &[]));
        }
        let mut overrides = vec![None; 269];
        overrides[NamedColor::Background as usize] = Some([1, 2, 3]);
        assert_eq!(
            light.color(NamedColor::Background as usize, &overrides),
            [1, 2, 3]
        );
        assert_eq!(
            dark.color(NamedColor::Background as usize, &overrides),
            [1, 2, 3]
        );
        overrides[NamedColor::Background as usize] = None;
        assert_eq!(
            light.color(NamedColor::Background as usize, &overrides),
            light.background
        );
    }
    #[test]
    fn inset_geometry_agrees_with_mouse_and_captured_drag() {
        let geometry = Geometry::new(5.0, 7.0, 121.0, 111.0);
        assert_eq!(geometry.x, 5.0 + f64::from(GRID_INSET));
        assert_eq!(geometry.y, 7.0 + f64::from(GRID_INSET));
        assert_eq!(geometry.width, 121.0 - f64::from(GRID_INSET) * 2.0);
        assert_eq!(geometry.height, 111.0 - f64::from(GRID_INSET) * 2.0);
        assert_eq!(geometry.size(10.0, 20.0), (4, 10));
        assert_eq!(
            geometry.cell((13.0, 15.0), (10.0, 20.0), (4, 10), false),
            Some((0, 0))
        );
        assert_eq!(
            geometry.cell((12.9, 15.0), (10.0, 20.0), (4, 10), false),
            None
        );
        assert_eq!(
            geometry.cell((13.0, 14.9), (10.0, 20.0), (4, 10), false),
            None
        );
        assert_eq!(
            geometry.cell((113.0, 15.0), (10.0, 20.0), (4, 10), false),
            None
        );
        assert_eq!(
            geometry.cell((30.0, 95.0), (10.0, 20.0), (4, 10), false),
            None
        );
        assert_eq!(
            geometry.cell((-100.0, 999.0), (10.0, 20.0), (4, 10), true),
            Some((3, 0))
        );
        assert_eq!(Geometry::new(0.0, 0.0, 10.0, 10.0).size(10.0, 20.0), (0, 0));
    }
    #[test]
    fn font_list_preserves_order_and_quoted_names() {
        assert_eq!(
            families(" 'Missing, Font', \"JetBrains Mono\", ui-monospace, monospace "),
            [
                "Missing, Font",
                "JetBrains Mono",
                "ui-monospace",
                "monospace"
            ]
        );
        assert!(families(" , ").is_empty());
    }
}
