//! Style-only containment checks for Settings rows at real window breakpoints.
use octarium_domain::settings::locale::SupportedLocale;
use octarium_i18n::I18n;

use super::*;

thread_local! {
    static CATEGORY: RefCell<Page> = const { RefCell::new(Page::Appearance) };
    static LOCALE: RefCell<SupportedLocale> = const { RefCell::new(SupportedLocale::EnUs) };
}

#[component]
fn GeometryFixture() -> impl IntoElement {
    let panel = SettingsPanel::new(Err("geometry fixture".into()));
    let copy = RefCell::new(I18n::new(LOCALE.with(|slot| *slot.borrow())));
    panel.set_copy(Rc::new(move |id, args| {
        let args = args
            .iter()
            .map(|(key, value)| (*key, octarium_i18n::message::UiValue::Text(value.clone())))
            .collect::<Vec<_>>();
        copy.borrow_mut().tr(id, &args)
    }));
    let content = match CATEGORY.with(|slot| *slot.borrow()) {
        Page::Appearance => view().flex_col().child(panel.appearance()),
        Page::Fonts => view().child(super::super::super::fonts::category(panel)),
        Page::Language => view().child(super::super::super::locale::category(panel)),
        Page::Shortcuts => view().child(super::super::super::shortcuts::category(panel)),
        Page::Updates => view().child(super::super::super::updates::category(panel)),
        Page::Syntax => unreachable!("syntax has its own catalog geometry suite"),
    };
    view().flex_col().w_full().child(content)
}

#[test]
fn accent_choices_keep_usable_width_and_contain_their_circular_swatches() {
    CATEGORY.with(|slot| *slot.borrow_mut() = Page::Appearance);
    LOCALE.with(|slot| *slot.borrow_mut() = SupportedLocale::EnUs);
    for width in [284.0, 616.0, 1040.0] {
        let mut core = Core::new(
            ApproxTextEngine,
            nsh_core::Size::new(Points(width), Points(1400.0)),
        );
        core.set_components(nsh_base::registry());
        core.mount_root(&Root::new::<GeometryFixture>(|| ()));
        let mut cards = Vec::new();
        let mut parents = HashMap::new();
        let mut styles = HashMap::new();
        for item in core.commit().unwrap().items {
            match item {
                MountItem::ViewStyle { id, style } => {
                    styles.insert(id, *style);
                }
                MountItem::ViewProps { id, props }
                    if props.accessibility.label.as_ref().is_some_and(|label| {
                        [
                            "Teal", "Cyan", "Blue", "Indigo", "Violet", "Rose", "Amber", "Green",
                        ]
                        .contains(&label.as_ref())
                    }) =>
                {
                    cards.push(id)
                }
                MountItem::Insert { parent, child, .. } => {
                    parents.insert(child, parent);
                }
                _ => {}
            }
        }
        assert_eq!(cards.len(), ThemePreset::ALL.len());
        for card in cards {
            assert!(
                !styles[&card].borders.is_visible(),
                "accent targets must not regain rectangular card borders"
            );
            let bounds = core.measure(card).unwrap();
            assert!(
                bounds.frame.size.width.0 >= dimension::SETTINGS_SWATCH_OPTION - 0.1,
                "accent card collapsed at {width}: {bounds:?}"
            );
            assert!(
                bounds.frame.size.height.0 <= 100.0,
                "accent card became a rail: {bounds:?}"
            );
            let disc = parents
                .keys()
                .find_map(|id| {
                    let mut ancestor = *id;
                    while let Some(parent) = parents.get(&ancestor) {
                        if *parent == card {
                            let node = core.measure(*id)?;
                            return ((node.frame.size.width.0 - dimension::SETTINGS_SWATCH).abs()
                                < 0.1
                                && (node.frame.size.height.0 - dimension::SETTINGS_SWATCH).abs()
                                    < 0.1)
                                .then_some(node);
                        }
                        ancestor = *parent;
                    }
                    None
                })
                .expect("each accent retains its circular swatch");
            assert!(
                disc.page.x.0 >= bounds.page.x.0
                    && disc.page.x.0 + disc.frame.size.width.0
                        <= bounds.page.x.0 + bounds.frame.size.width.0
            );
        }
    }
}

#[test]
fn settings_fields_and_captions_fit_at_window_breakpoints_and_large_type() {
    for locale in [SupportedLocale::EnUs, SupportedLocale::ZhCn] {
        LOCALE.with(|slot| *slot.borrow_mut() = locale);
        for font_scale in [1.0, 2.0] {
            for page in [Page::Appearance, Page::Fonts, Page::Language] {
                CATEGORY.with(|slot| *slot.borrow_mut() = page);
                for (window_width, content_width) in [
                    (320.0, 284.0),
                    (560.0, 524.0),
                    (900.0, 616.0),
                    (901.0, 617.0),
                    (1024.0, 740.0),
                    (1440.0, 1120.0),
                ] {
                    let mut core = Core::new(
                        ApproxTextEngine,
                        nsh_core::Size::new(Points(content_width), Points(3000.0)),
                    );
                    core.set_environment(nsh_core::element::Environment {
                        font_scale,
                        window: nsh_core::Size::new(Points(window_width), Points(3000.0)),
                        ..Default::default()
                    });
                    core.set_components(nsh_base::registry());
                    core.mount_root(&Root::new::<GeometryFixture>(|| ()));
                    let mut texts = HashMap::new();
                    let mut labels = HashMap::new();
                    let mut parents = HashMap::new();
                    for item in core.commit().unwrap().items {
                        match item {
                            MountItem::Text { id, text, .. } => {
                                texts.insert(id, text.text.clone());
                            }
                            MountItem::ViewProps { id, props } => {
                                if let Some(label) = props.accessibility.label {
                                    labels.insert(id, label.to_string());
                                }
                            }
                            MountItem::Insert { parent, child, .. } => {
                                parents.insert(child, parent);
                            }
                            _ => {}
                        }
                    }
                    assert!(!texts.is_empty());
                    assert!(!labels.is_empty());
                    if page == Page::Fonts {
                        let pickers = labels
                            .iter()
                            .filter(|(_, caption)| caption.contains(": "))
                            .map(|(id, _)| *id)
                            .collect::<Vec<_>>();
                        assert_eq!(
                            pickers.len(),
                            4,
                            "each font row retains one labelled picker"
                        );
                        for picker in pickers {
                            let field = core.measure(picker).unwrap();
                            assert!(
                                field.frame.size.height.0
                                    >= style::typography::SETTINGS_ROW.line_height
                                        + dimension::SETTINGS_FONT_SELECT_INSET_Y * 2.0,
                                "{locale:?} window={window_width} scale={font_scale}: picker {field:?}"
                            );
                        }
                    }
                    for (id, caption) in texts.iter().chain(labels.iter()) {
                        let Some(node) = core.measure(*id) else {
                            continue;
                        };
                        if node.frame.size.height.0 <= 0.0 {
                            continue;
                        }
                        assert!(
                            node.page.x.0 >= -0.1
                                && node.page.x.0 + node.frame.size.width.0 <= content_width + 0.1,
                            "{locale:?}/{page:?} window={window_width} scale={font_scale}: \
                             {caption:?} outside content: {node:?}"
                        );
                        if texts.contains_key(id)
                            && let Some(parent) = parents.get(id).and_then(|id| core.measure(*id))
                        {
                            assert!(
                                node.frame.origin.x.0 >= -0.1
                                    && node.frame.origin.x.0 + node.frame.size.width.0
                                        <= parent.frame.size.width.0 + 0.1,
                                "{locale:?}/{page:?} window={window_width} scale={font_scale}: \
                                 caption {caption:?} escapes parent: {node:?} in {parent:?}"
                            );
                            assert!(
                                node.frame.origin.y.0 >= -0.1
                                    && node.frame.origin.y.0 + node.frame.size.height.0
                                        <= parent.frame.size.height.0 + 0.1,
                                "{locale:?}/{page:?} window={window_width} scale={font_scale}: \
                                 caption {caption:?} escapes parent vertically: {node:?} in {parent:?}"
                            );
                        }
                    }
                }
            }
        }
    }
}
