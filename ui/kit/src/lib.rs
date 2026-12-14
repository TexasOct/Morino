//! Shared product design tokens, NSH style adapter, component primitives,
//! and cross-feature file-link contracts.

pub mod badge;
pub mod brand;
pub mod button;
pub mod control;
pub mod design;
pub mod dialog;
pub mod file_links;
pub mod fonts;
pub mod icons;
pub mod input;
pub mod menu;
pub mod native;
pub mod occlusion;
pub mod row;
pub mod scope;
pub mod style;
pub mod surface;
pub mod viewport;

#[cfg(test)]
mod tests {
    use super::{
        button::{ButtonSize, ButtonTone},
        dialog::DialogAction,
    };

    #[test]
    fn button_sizes_are_strictly_ordered() {
        assert!(ButtonSize::Compact.height() < ButtonSize::Dense.height());
        assert!(ButtonSize::Dense.height() < ButtonSize::Medium.height());
        assert!(ButtonSize::Medium.height() < ButtonSize::Default.height());
        assert!(ButtonSize::Default.height() < ButtonSize::Touch.height());
    }

    #[test]
    fn dialog_actions_map_to_expected_button_tones() {
        assert_eq!(
            ButtonTone::from(DialogAction::Neutral),
            ButtonTone::Secondary
        );
        assert_eq!(ButtonTone::from(DialogAction::Primary), ButtonTone::Primary);
        assert_eq!(
            ButtonTone::from(DialogAction::Danger),
            ButtonTone::DangerSoft
        );
    }
}
