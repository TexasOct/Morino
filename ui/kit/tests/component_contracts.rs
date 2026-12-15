use octarium_ui_kit::{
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
