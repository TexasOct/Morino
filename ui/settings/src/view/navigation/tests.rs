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
            crate::i18n::SettingsMessage::SettingsAppearance.into(),
            crate::i18n::SettingsMessage::SettingsFonts.into(),
            crate::i18n::SettingsMessage::SettingsCodeHighlighting.into(),
            crate::i18n::SettingsMessage::SettingsShortcuts.into(),
            crate::i18n::SettingsMessage::LocaleAccessibility.into(),
            crate::i18n::SettingsMessage::SettingsAbout.into(),
        ]
    );
    assert_eq!(
        Page::About.caption_for(false),
        crate::i18n::SettingsMessage::SettingsAbout.into()
    );
    assert_eq!(
        Page::About.caption_for(true),
        crate::i18n::SettingsMessage::SettingsAboutMobile.into()
    );
}

#[test]
fn mobile_settings_keeps_categories_sticky_updates_locale_and_hides_disabled_update_copy() {
    use std::{cell::RefCell, rc::Rc};

    use morino_domain::settings::locale::{LocalePreference, SupportedLocale};
    use morino_i18n::{I18n, message::UiValue};
    use morino_ui_kit::style;
    use nsh_core::{
        ApproxTextEngine, Core, MountItem,
        element::Root,
        prelude::{
            ComponentBuilder, IntoElement, ParentElement, Points, Styled, component, computed,
            provide_context, signal, view,
        },
    };

    use crate::view::panel::SettingsPanel;

    #[component]
    fn MobileSettingsFixture() -> impl IntoElement {
        provide_context(style::MobileSurface(computed(|| true)));
        let locale = signal(SupportedLocale::EnUs);
        let catalog = Rc::new(RefCell::new(I18n::new(SupportedLocale::EnUs)));
        let panel = SettingsPanel::new(Err("fixture".into())).with_app_version("0.1.0-test");
        panel.set_copy(Rc::new(move |id, args| {
            let active = locale.get();
            let mut i18n = catalog.borrow_mut();
            i18n.set_locale(active);
            let args = args
                .iter()
                .map(|(k, v)| (*k, UiValue::Text(v.clone())))
                .collect::<Vec<_>>();
            i18n.tr_ref(id, &args)
        }));
        let _ = LocalePreference::Explicit(SupportedLocale::ZhCn);
        view()
            .flex_col()
            .w_full()
            .h_full()
            .child(panel.page())
            .child(
                nsh_base::button()
                    .test_id("test-switch-locale")
                    .on_press(move || locale.set(SupportedLocale::ZhCn)),
            )
    }

    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(402.0), Points(844.0)),
    );
    core.set_environment(nsh_core::element::Environment {
        window: nsh_core::Size::new(Points(402.0), Points(844.0)),
        os: nsh_core::platform::Os::Ios,
        idiom: nsh_core::platform::Idiom::Phone,
        ..Default::default()
    });
    core.set_components(nsh_base::registry());
    core.set_content_culling(false);
    core.mount_root(&Root::new::<MobileSettingsFixture>(|| ()));

    let mut categories_id = None;
    let mut document_id = None;
    let mut switch_locale_id = None;
    let mut saw_appearance_en = false;
    let mut saw_about_en = false;
    let mut disabled_update_ids = Vec::new();
    for _ in 0..8 {
        core.run_component_tasks();
        let Some(batch) = core.commit() else { continue };
        for item in batch.items {
            match item {
                MountItem::ViewProps { id, props } => match props.test_id.as_deref() {
                    Some("settings-mobile-categories") => categories_id = Some(id),
                    Some("settings-document") => document_id = Some(id),
                    Some("test-switch-locale") => switch_locale_id = Some(id),
                    _ => {}
                },
                MountItem::Text { id, text, .. } => {
                    if text.text == "Appearance" {
                        saw_appearance_en = true;
                    }
                    if text.text == "About" {
                        saw_about_en = true;
                    }
                    if text.text.contains("Update checks are unavailable") {
                        disabled_update_ids.push(id);
                    }
                }
                _ => {}
            }
        }
    }
    let categories = core
        .measure(categories_id.expect("settings-mobile-categories"))
        .unwrap();
    let document = core
        .measure(document_id.expect("settings-document"))
        .unwrap();
    assert!(
        categories.page.y.0 + categories.frame.size.height.0 <= document.page.y.0 + 1.0,
        "mobile category bar must stay sticky above scroll viewport: categories={categories:?}, document={document:?}"
    );
    assert!(
        saw_appearance_en && saw_about_en,
        "English mobile labels should render"
    );
    let visible_disabled_update = disabled_update_ids.into_iter().any(|id| {
        core.measure(id)
            .is_some_and(|m| m.frame.size.height.0 > 0.0)
    });
    assert!(
        !visible_disabled_update,
        "mobile About must hide 'Update checks are unavailable' when updates are disabled"
    );

    // Switch locale on the engine thread and verify Settings text updates reactively.
    assert!(core.component_event(
        switch_locale_id.expect("test-switch-locale"),
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None,
    ));
    let mut saw_appearance_zh = false;
    let mut saw_about_zh = false;
    for _ in 0..8 {
        core.run_component_tasks();
        let Some(batch) = core.commit() else { continue };
        for item in batch.items {
            if let MountItem::Text { text, .. } = item {
                if text.text == "外观" {
                    saw_appearance_zh = true;
                }
                if text.text == "关于" {
                    saw_about_zh = true;
                }
            }
        }
    }
    assert!(
        saw_appearance_zh && saw_about_zh,
        "mobile Settings copy must reactively switch to zh-CN (appearance={saw_appearance_zh}, about={saw_about_zh})"
    );
}
