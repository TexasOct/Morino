//! One retained Settings document, with a directory that reveals stable anchors.
use nsh_core::{element::Composition, prelude::*};
use octarium_i18n::message::MessageId as T;
use octarium_ui_kit::{
    button::{ButtonSize, ButtonTone, labeled_button},
    input::{search_field_frame, search_inner_input},
    row::section_heading,
};
use octarium_ui_kit::{
    design::{breakpoint, weight},
    style::{self, ColorRole, ModernStyled, dimension, space, typography},
};

use super::{copy::Copy, panel::SettingsPanel};

pub(super) mod document;
use document::Section;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Page {
    Appearance,
    Fonts,
    Syntax,
    Language,
    Shortcuts,
    About,
}
impl Page {
    const INTERFACE: [Self; 3] = [Self::Appearance, Self::Fonts, Self::Syntax];
    const PREFERENCES: [Self; 3] = [Self::Language, Self::Shortcuts, Self::About];
    pub(super) fn caption(self) -> T {
        match self {
            Self::Appearance => T::SettingsAppearance,
            Self::Fonts => T::SettingsFonts,
            Self::Syntax => T::SettingsCodeHighlighting,
            Self::Language => T::LocaleAccessibility,
            Self::Shortcuts => T::SettingsShortcuts,
            Self::About => T::SettingsAbout,
        }
    }
}
fn compact() -> bool {
    window().width.0 <= breakpoint::COMPACT
}
const SOLID_ONLY: bool = cfg!(any(target_os = "ios", target_os = "android"));

fn sections(solid_only: bool) -> impl Iterator<Item = Section> {
    Section::ALL
        .into_iter()
        .filter(move |section| !solid_only || *section != Section::Material)
}

fn matches(copy: Copy, page: Page, query: &str) -> bool {
    sections(SOLID_ONLY)
        .filter(|section| section.page() == page)
        .any(|section| section_matches(copy, section, query))
}
fn section_matches(copy: Copy, section: Section, query: &str) -> bool {
    matches_caption(
        &format!(
            "{} {}",
            copy.text(section.page().caption()),
            copy.text(section.caption())
        ),
        query,
    )
}
fn matches_caption(caption: &str, query: &str) -> bool {
    caption
        .to_lowercase()
        .contains(&query.trim().to_lowercase())
}

fn first_search_result(copy: Copy, query: &str) -> Option<Section> {
    let query = query.trim();
    if query.is_empty() {
        return None;
    }
    sections(SOLID_ONLY).find(|&section| {
        section_matches(copy, section, query)
            || (section == Section::first(section.page())
                && matches_caption(&copy.text(section.page().caption()), query))
    })
}

#[cfg(test)]
mod tests;

pub(super) fn sidebar(panel: SettingsPanel) -> impl IntoElement {
    let copy = panel.copy;
    let search = panel.search;
    let search_composing = panel.search_composing;
    let composing = panel.composing;
    let picker_open = panel.font_picker_open;
    let syntax_picker_open = panel.syntax_picker_open;
    let blocked = panel.interaction_blocked();
    let open = panel.is_open();
    let document = panel.document;
    let detail = panel.detail;
    view()
        .flex_col()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .child(section_heading(move || copy.text(T::SettingsTitle)))
        .child(
            search_field_frame(
                None::<fn() -> bool>,
                search_inner_input()
                    .label(move || copy.text(T::SettingsSearchLabel))
                    .placeholder(move || copy.text(T::SettingsSearch))
                    .value(move || search.get())
                    .on_change(move |value: &str| search.set(value.to_owned()))
                    .on_submit(move |value: &str| {
                        if !blocked.get()
                            && !search_composing.get()
                            && let Some(section) = first_search_result(copy, value)
                        {
                            document.jump(section);
                            detail.set(true);
                        }
                    })
                    .on_composition_change(move |event: &Composition| {
                        search_composing.set(event.composing)
                    })
                    .disabled_style(|s| s.opacity(1.0))
                    .disabled(move || {
                        composing.get() || picker_open.get() || syntax_picker_open.get()
                    }),
            )
            .gap(px(dimension::SETTINGS_SEARCH_GAP))
            .mx(px(dimension::SETTINGS_SEARCH_MARGIN_X))
            .mt(px(dimension::SETTINGS_SEARCH_MARGIN_TOP))
            .mb(px(dimension::SETTINGS_SEARCH_MARGIN_BOTTOM))
            .style_when(compact, |s| {
                s.mx(px(space::LG)).min_h(px(dimension::MOBILE_TOUCH))
            }),
        )
        .child(
            octarium_ui_kit::style::quiet_scroll()
                .flex_1()
                .min_h(px(0.0))
                .child(
                    view()
                        .flex_col()
                        .px(px(dimension::SETTINGS_NAV_INSET_X))
                        .py(px(dimension::SETTINGS_NAV_INSET_Y))
                        .child(group(panel.clone(), &Page::INTERFACE, T::SettingsInterface))
                        .child(group(
                            panel.clone(),
                            &Page::PREFERENCES,
                            T::SettingsPreferences,
                        ))
                        .child(
                            text(move || copy.text(T::SettingsSearchEmpty))
                                .modern_type(typography::SETTINGS_NOTE)
                                .text_color(style::color(ColorRole::Muted))
                                .p(px(space::LG))
                                .style_when(
                                    move || {
                                        Page::INTERFACE
                                            .into_iter()
                                            .chain(Page::PREFERENCES)
                                            .any(|page| matches(copy, page, &search.get()))
                                    },
                                    |s| s.hidden(),
                                ),
                        ),
                ),
        )
        .child(
            view()
                .py(px(dimension::SIDEBAR_FOOTER_INSET_Y))
                .px(px(dimension::SIDEBAR_FOOTER_INSET_X))
                .border_t(px(dimension::BORDER))
                .border_color(style::color(ColorRole::SoftBorder))
                .child(
                    labeled_button(ButtonTone::Secondary, ButtonSize::Medium, "chevron-left")
                        .w_full()
                        .rounded(px(style::shape::INPUT))
                        .modern_type(typography::SIDEBAR_FOOTER)
                        .px(px(space::SM))
                        .accessibility_label(move || Some(copy.text(T::SettingsReturn).into()))
                        .disabled_style(|s| s.opacity(1.0))
                        .disabled(move || blocked.get())
                        .on_press(move || {
                            if !blocked.get() {
                                open.set(false);
                            }
                        })
                        .child(text(move || copy.text(T::SettingsReturn))),
                ),
        )
}
fn group(panel: SettingsPanel, items: &'static [Page], caption: T) -> impl IntoElement {
    let copy = panel.copy;
    let search = panel.search;
    let blocked = panel.interaction_blocked();
    let document = panel.document;
    let detail = panel.detail;
    let mut group = view()
        .flex_col()
        .style_when(
            move || !items.iter().any(|item| matches(copy, *item, &search.get())),
            |s| s.hidden(),
        )
        .child(
            text(move || copy.text(caption))
                .modern_type(typography::SIDEBAR_HEADING)
                .font_weight(weight::STRONG)
                .letter_spacing(px(typography::SIDEBAR_HEADING_TRACKING))
                .text_color(style::color(ColorRole::Quiet))
                .px(px(dimension::SETTINGS_NAV_ROW_INSET_X))
                .pt(px(space::MD))
                .pb(px(space::XS)),
        );
    for &item in items {
        let mut category = view()
            .flex_col()
            .style_when(move || !matches(copy, item, &search.get()), |s| s.hidden())
            .child(
                style::settings_nav()
                    .w_full()
                    .justify_start()
                    .selected(move || {
                        matches!(item, Page::Language | Page::Shortcuts | Page::About)
                            && document.active.get() == Section::first(item)
                    })
                    .selected_style(|s| {
                        s.bg(style::raised_surface())
                            .text_color(style::color(ColorRole::Text))
                    })
                    .modern_type(typography::SETTINGS_NAV)
                    .font_weight(weight::EMPHASIS)
                    .text_color(style::color(ColorRole::Body))
                    .px(px(dimension::SETTINGS_NAV_ROW_INSET_X))
                    .py(px(6.5))
                    .style_when(compact, |s| s.min_h(px(dimension::MOBILE_TOUCH)))
                    .disabled_style(|s| s.opacity(1.0))
                    .disabled(move || blocked.get())
                    .accessibility_label(move || Some(copy.text(item.caption()).into()))
                    .on_press(move || {
                        if !blocked.get() {
                            document.jump(Section::first(item));
                            detail.set(true);
                        }
                    })
                    .child(
                        style::icon(match item {
                            Page::Appearance => "palette",
                            Page::Fonts => "case-sensitive",
                            Page::Syntax => "code",
                            Page::Language => "globe",
                            Page::Shortcuts => "keyboard",
                            Page::About => "info",
                        })
                        .w(px(14.0))
                        .h(px(14.0))
                        .text_color(style::color(ColorRole::Quiet)),
                    )
                    .child(text(move || copy.text(item.caption())).min_w(px(0.0))),
            );
        for section in sections(SOLID_ONLY).filter(|section| {
            section.page() == item
                && !matches!(item, Page::Language | Page::Shortcuts | Page::About)
        }) {
            category = category.child(
                style::settings_nav()
                    .justify_start()
                    .w(auto())
                    .self_stretch()
                    .ml(px(dimension::SETTINGS_NAV_CHILD_INSET))
                    .pl(px(10.0))
                    .pr(px(space::SM))
                    .py(px(5.0))
                    .style_when(compact, |s| s.min_h(px(dimension::MOBILE_TOUCH)))
                    .rounded(px(style::shape::CONTROL))
                    .border(px(dimension::BORDER))
                    .border_color(AdaptiveColor::TRANSPARENT)
                    .modern_type(typography::SETTINGS_NOTE)
                    .text_color(style::color(ColorRole::Muted))
                    .selected(move || document.active.get() == section)
                    .selected_style(|s| {
                        s.bg(style::raised_surface())
                            .border_color(style::surface_border())
                            .text_color(style::color(ColorRole::Text))
                            .font_weight(weight::EMPHASIS)
                    })
                    .hover(|s| {
                        s.bg(AdaptiveColor::TRANSPARENT)
                            .text_color(style::color(ColorRole::Text))
                            .selected(|s| {
                                s.bg(style::raised_surface())
                                    .border_color(style::surface_border())
                                    .text_color(style::color(ColorRole::Text))
                            })
                    })
                    .disabled_style(|s| s.opacity(1.0))
                    .disabled(move || blocked.get())
                    .style_when(
                        move || !section_matches(copy, section, &search.get()),
                        |s| s.hidden(),
                    )
                    .accessibility_label(move || {
                        Some(
                            format!(
                                "{} · {}",
                                copy.text(item.caption()),
                                copy.text(section.caption())
                            )
                            .into(),
                        )
                    })
                    .on_press(move || {
                        if !blocked.get() {
                            document.jump(section);
                            detail.set(true);
                        }
                    })
                    .child(text(move || copy.text(section.caption())).min_w(px(0.0))),
            );
        }
        group = group.child(category);
    }
    group
}

/// Direct children of the content column: layout origins are content-relative.
pub(super) fn anchor(
    panel: &SettingsPanel,
    section: Section,
    content: impl IntoElement,
) -> impl IntoElement {
    let document = panel.document;
    let page = section.page();
    let is_first = section == Section::first(page);
    let is_last = sections(SOLID_ONLY).filter(|s| s.page() == page).last() == Some(section);
    let mut card = view()
        .flex_col()
        .min_w(px(0.0))
        .px(px(18.0))
        .bg(style::surface_fill(style::SurfaceRole::Card))
        .border_l(px(dimension::BORDER))
        .border_r(px(dimension::BORDER))
        .border_color(style::surface_edge(style::SurfaceRole::Card))
        .child(content);
    if is_first {
        card = card
            .rounded_t(px(style::shape::CARD))
            .border_t(px(dimension::BORDER))
            .border_t_color(style::color(ColorRole::SoftBorder));
    } else {
        card = card
            .border_t(px(dimension::BORDER))
            .border_t_color(style::color(ColorRole::SoftBorder));
    }
    if is_last {
        card = card
            .rounded_b(px(style::shape::CARD))
            .border_b(px(dimension::BORDER))
            .border_b_color(style::color(ColorRole::SoftBorder));
    }
    view()
        .flex_col()
        .min_w(px(0.0))
        .test_id(section.id())
        .on_layout(move |bounds: &Bounds<Points>| document.anchor(section, bounds))
        .child({
            let mut body = view().flex_col().min_w(px(0.0));
            if is_first {
                body = body.child(category_heading(panel, page));
            }
            body.child(card)
        })
}

fn category_heading(panel: &SettingsPanel, page: Page) -> impl IntoElement {
    let copy = panel.copy;
    let blocked = panel.interaction_blocked();
    let reset = panel.clone();
    view()
        .flex_row()
        .items_center()
        .flex_wrap()
        .gap(px(space::SM))
        .pt(px(if page == Page::Appearance {
            space::XS
        } else {
            dimension::SETTINGS_GROUP_GAP
        }))
        .pb(px(space::SM))
        .px(px(4.0))
        .child(
            text(move || copy.text(page.caption()))
                .modern_type(typography::SETTINGS_TITLE)
                .font_weight(weight::STRONG)
                .text_color(style::color(ColorRole::Text))
                .flex_1()
                .min_w(px(0.0)),
        )
        .child((page != Page::About).then(|| {
            labeled_button(ButtonTone::Ghost, ButtonSize::Compact, "undo-2")
                .min_h(px(26.0))
                .text_color(style::color(ColorRole::Quiet))
                .disabled_style(|s| s.opacity(1.0))
                .disabled(move || blocked.get())
                .accessibility_label(move || {
                    Some(
                        format!(
                            "{} · {}",
                            copy.text(T::SettingsResetGroup),
                            copy.text(page.caption())
                        )
                        .into(),
                    )
                })
                .on_press(move || {
                    if !blocked.get() {
                        reset.reset_category(page);
                    }
                })
                .child(
                    text(move || copy.text(T::SettingsResetGroup))
                        .modern_type(typography::SETTINGS_NOTE),
                )
        }))
}

pub(super) fn page(panel: SettingsPanel) -> impl IntoElement {
    let feedback = panel.feedback;
    let document = panel.document;
    let copy = panel.copy;
    let save = panel.clone();
    let blocked = panel.interaction_blocked();
    octarium_ui_kit::style::quiet_scroll()
        .test_id("settings-document")
        .element_ref(&document.viewport)
        .on_layout(move |bounds: &Bounds<Points>| document.viewport_layout(bounds))
        .on_scroll(move |event: &nsh_core::element::ScrollEvent| document.scrolled(event))
        .on_scroll_drag_start(move |_: &Point<Points>| document.drag_started())
        .flex_1()
        .min_h(px(0.0))
        .min_w(px(0.0))
        .child(
            view()
                .flex_col()
                .on_layout(move |bounds: &Bounds<Points>| document.content_layout(bounds))
                .w_full()
                .max_w(px(dimension::SETTINGS_READING))
                .mx(auto())
                .px(px(dimension::SETTINGS_INSET_X))
                .py(px(dimension::SETTINGS_INSET_Y))
                .style_when(
                    || window().width.0 <= breakpoint::DENSE,
                    |s| {
                        s.px(px(dimension::SETTINGS_INSET_DENSE_X))
                            .py(px(dimension::SETTINGS_INSET_DENSE_Y))
                    },
                )
                .style_when(compact, |s| {
                    s.px(px(dimension::SETTINGS_INSET_COMPACT_X))
                        .py(px(dimension::SETTINGS_INSET_COMPACT_Y))
                })
                .child(anchor(&panel, Section::Theme, panel.theme()))
                .child(anchor(
                    &panel,
                    Section::Accent,
                    super::preset::category(panel.clone()),
                ))
                .child((!SOLID_ONLY).then(|| {
                    anchor(
                        &panel,
                        Section::Material,
                        super::material::controls(panel.clone()),
                    )
                }))
                .child(anchor(
                    &panel,
                    Section::UnifiedFont,
                    super::fonts::row(
                        panel.clone(),
                        octarium_domain::settings::fonts::FontTarget::Unified,
                    ),
                ))
                .child(anchor(
                    &panel,
                    Section::UiFont,
                    super::fonts::row(
                        panel.clone(),
                        octarium_domain::settings::fonts::FontTarget::Ui,
                    ),
                ))
                .child(anchor(
                    &panel,
                    Section::FileFont,
                    super::fonts::row(
                        panel.clone(),
                        octarium_domain::settings::fonts::FontTarget::File,
                    ),
                ))
                .child(anchor(
                    &panel,
                    Section::TerminalFont,
                    super::fonts::row(
                        panel.clone(),
                        octarium_domain::settings::fonts::FontTarget::Terminal,
                    ),
                ))
                .child(
                    text(move || copy.text(T::SettingsFontEntryHint))
                        .modern_secondary()
                        .mt(px(space::SM))
                        .px(px(4.0)),
                )
                .child(anchor(
                    &panel,
                    Section::SyntaxLight,
                    super::syntax::row(panel.clone(), false),
                ))
                .child(anchor(
                    &panel,
                    Section::SyntaxDark,
                    super::syntax::row(panel.clone(), true),
                ))
                .child(anchor(
                    &panel,
                    Section::Resources,
                    super::syntax::resource_section(panel.clone()),
                ))
                .child(anchor(
                    &panel,
                    Section::Language,
                    super::locale::category(panel.clone()),
                ))
                .child(anchor(
                    &panel,
                    Section::Shortcuts,
                    super::shortcuts::category(panel.clone()),
                ))
                .child(anchor(
                    &panel,
                    Section::Updates,
                    super::updates::category(panel.clone()),
                ))
                .child(
                    view()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap(px(space::SM))
                        .mt(px(dimension::SETTINGS_GROUP_GAP))
                        .pt(px(space::MD))
                        .px(px(4.0))
                        .child(
                            text(move || copy.text(T::SettingsImmediate))
                                .modern_type(typography::SETTINGS_NOTE)
                                .text_color(style::color(ColorRole::Quiet))
                                .flex_1()
                                .min_w(px(dimension::CONTROL_HEIGHT * 3.0)),
                        )
                        .child(
                            labeled_button(
                                ButtonTone::AccentSoft,
                                ButtonSize::Medium,
                                "refresh-cw",
                            )
                            .accessibility_label(move || {
                                Some(copy.text(T::SettingsRetrySave).into())
                            })
                            .style_when(move || !feedback.get().can_save(), |s| s.hidden())
                            .disabled_style(|s| s.opacity(1.0))
                            .disabled(move || blocked.get())
                            .on_press(move || save.save())
                            .child(text(move || copy.text(T::SettingsRetrySave))),
                        ),
                ),
        )
}
