use super::{Page, Section, matches_caption, sections, sections_for};

#[test]
fn solid_only_host_omits_material_and_keeps_the_other_real_settings() {
    let desktop: Vec<_> = sections(false).collect();
    let mobile: Vec<_> = sections(true).collect();
    assert!(desktop.contains(&Section::Material));
    assert_eq!(
        mobile,
        desktop
            .into_iter()
            .filter(|s| *s != Section::Material)
            .collect::<Vec<_>>()
    );
    assert_eq!(
        mobile.iter().rfind(|s| s.page() == Page::Appearance),
        Some(&Section::Accent)
    );
}

#[test]
fn mobile_pruned_settings_keep_appearance_syntax_language_and_about() {
    assert_eq!(
        sections_for(true, true).collect::<Vec<_>>(),
        vec![
            Section::Theme,
            Section::Accent,
            Section::SyntaxLight,
            Section::SyntaxDark,
            Section::Language,
            Section::Updates,
        ]
    );
}

#[test]
fn category_search_trims_and_matches_current_caption_case_insensitively() {
    assert!(matches_caption("Code highlighting", "  coDE  "));
    assert!(matches_caption("代码高亮", " 高亮 "));
    assert!(matches_caption("Language", "  "));
    assert!(!matches_caption("代码高亮", "code"));
    assert!(!matches_caption("Appearance", "font"));
}

#[test]
fn groups_expose_only_existing_categories_with_stable_typed_titles() {
    use octarium_i18n::message::MessageId as T;
    let pages = Page::INTERFACE
        .into_iter()
        .chain(Page::PREFERENCES)
        .collect::<Vec<_>>();
    assert_eq!(
        pages,
        [
            Page::Appearance,
            Page::Fonts,
            Page::Syntax,
            Page::Shortcuts,
            Page::Language,
            Page::About,
        ]
    );
    assert_eq!(
        pages.into_iter().map(Page::caption).collect::<Vec<_>>(),
        [
            T::SettingsAppearance,
            T::SettingsFonts,
            T::SettingsCodeHighlighting,
            T::SettingsShortcuts,
            T::LocaleAccessibility,
            T::SettingsAbout,
        ]
    );
}
