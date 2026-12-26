//! Semantic color palette for the inline pairing TUI.
//!
//! Primary text uses `Color::Reset` so the UI inherits light or dark terminal
//! themes without painting solid backgrounds. QR modules always pin explicit
//! black-on-white contrast when color is enabled.
use ratatui::style::{Color, Modifier, Style};

/// Semantic styles shared across pairing views.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Theme {
    pub(crate) no_color: bool,
}

impl Theme {
    pub(crate) fn new(no_color: bool) -> Self {
        let env_no_color = std::env::var_os("NO_COLOR").is_some_and(|value| !value.is_empty());
        Self {
            no_color: no_color || env_no_color,
        }
    }

    #[cfg(test)]
    pub(crate) const fn forced(no_color: bool) -> Self {
        Self { no_color }
    }

    pub(crate) fn brand(self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD)
        }
    }

    pub(crate) fn title(self) -> Style {
        Style::default().add_modifier(Modifier::BOLD)
    }

    pub(crate) fn text(self) -> Style {
        Style::default()
    }

    pub(crate) fn muted(self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::DIM)
        } else {
            Style::default().fg(Color::DarkGray)
        }
    }

    pub(crate) fn accent(self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::Cyan)
        }
    }

    pub(crate) fn rail(self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::Cyan)
        }
    }

    pub(crate) fn hero_code(self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default()
                .fg(Color::Reset)
                .add_modifier(Modifier::BOLD)
        }
    }

    pub(crate) fn success(self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::Green)
        }
    }

    pub(crate) fn warning(self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::Yellow)
        }
    }

    pub(crate) fn danger(self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::Red)
        }
    }

    pub(crate) fn tab_active(self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
        } else {
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD)
        }
    }

    pub(crate) fn pill_selected(self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD)
        } else {
            Style::default()
                .fg(Color::Black)
                .bg(Color::Cyan)
                .add_modifier(Modifier::BOLD)
        }
    }

    pub(crate) fn pill_danger_selected(self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD)
        } else {
            Style::default()
                .fg(Color::White)
                .bg(Color::Red)
                .add_modifier(Modifier::BOLD)
        }
    }

    pub(crate) fn pill_idle(self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::DIM)
        } else {
            Style::default().fg(Color::DarkGray)
        }
    }

    pub(crate) fn qr(self) -> Style {
        if self.no_color {
            Style::default()
        } else {
            Style::default().fg(Color::Black).bg(Color::White)
        }
    }
}

#[cfg(test)]
mod tests {
    use ratatui::style::{Color, Modifier};

    use super::Theme;

    #[test]
    fn no_color_theme_drops_colors_and_keeps_structural_modifiers() {
        let plain = Theme::forced(true);
        assert_eq!(plain.brand().fg, None);
        assert!(plain.brand().add_modifier.contains(Modifier::BOLD));
        assert!(
            plain
                .pill_selected()
                .add_modifier
                .contains(Modifier::REVERSED)
        );
        assert_eq!(plain.qr().fg, None);
        assert_eq!(plain.qr().bg, None);

        let colored = Theme::forced(false);
        assert_eq!(colored.brand().fg, Some(Color::Cyan));
        assert_eq!(colored.qr().fg, Some(Color::Black));
        assert_eq!(colored.qr().bg, Some(Color::White));
    }
}
