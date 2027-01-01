//! One retained Settings document, with a flat 6-category directory.
use morino_domain::settings::fonts::FontTarget;
use morino_i18n::message::MessageId;
use morino_ui_kit::{
    button::{ButtonSize, ButtonTone, icon_button, labeled_button},
    design::{breakpoint, motion, weight},
    input::{search_field_frame, search_inner_input},
    style::{self, ColorRole, ModernStyled, dimension, shape::MOBILE_CARD, space, typography},
};
use nsh_core::{LayoutCurve, LayoutTransition, element::Composition, prelude::*};

use super::{
    copy::Copy,
    panel::SettingsPanel,
    updates::{ReleasePhase, UpdateStatus},
};
use crate::style::{
    dimension::{
        SETTINGS_INSET_COMPACT_X, SETTINGS_INSET_COMPACT_Y, SETTINGS_INSET_Y, SETTINGS_NAV_INSET_X,
        SETTINGS_NAV_INSET_Y, SETTINGS_NAV_ROW_INSET_X, SETTINGS_READING, SETTINGS_SEARCH_GAP,
    },
    typography::SETTINGS_NAV,
};

pub(super) mod document;
use document::Section;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Page {
    Appearance,
    Fonts,
    Syntax,
    Language,
    Notifications,
    Shortcuts,
    About,
}
impl Page {
    const INTERFACE: [Self; 3] = [Self::Appearance, Self::Fonts, Self::Syntax];
    const PREFERENCES: [Self; 4] = [Self::Shortcuts, Self::Language, Self::Notifications, Self::About];
    const ALL: [Self; 7] = [
        Self::Appearance,
        Self::Fonts,
        Self::Syntax,
        Self::Shortcuts,
        Self::Language,
        Self::Notifications,
        Self::About,
    ];
    pub(super) fn index(self) -> usize {
        match self {
            Self::Appearance => 0,
            Self::Fonts => 1,
            Self::Syntax => 2,
            Self::Shortcuts => 3,
            Self::Language => 4,
            Self::Notifications => 5,
            Self::About => 6,
        }
    }
    pub(super) fn caption(self) -> morino_i18n::message::MessageRef {
        match self {
            Self::Appearance => crate::i18n::SettingsMessage::SettingsAppearance.into(),
            Self::Fonts => crate::i18n::SettingsMessage::SettingsFonts.into(),
            Self::Syntax => crate::i18n::SettingsMessage::SettingsCodeHighlighting.into(),
            Self::Language => crate::i18n::SettingsMessage::LocaleAccessibility.into(),
            Self::Notifications => crate::i18n::SettingsMessage::SettingsNotifications.into(),
            Self::Shortcuts => crate::i18n::SettingsMessage::SettingsShortcuts.into(),
            Self::About => crate::i18n::SettingsMessage::SettingsAbout.into(),
        }
    }
    pub(super) fn caption_for(self, mobile: bool) -> morino_i18n::message::MessageRef {
        if mobile && self == Self::About {
            crate::i18n::SettingsMessage::SettingsAboutMobile.into()
        } else {
            self.caption()
        }
    }
    pub(super) fn group_caption(self) -> morino_i18n::message::MessageRef {
        match self {
            Self::Appearance | Self::Fonts | Self::Syntax => {
                crate::i18n::SettingsMessage::SettingsInterface.into()
            }
            Self::Shortcuts | Self::Language | Self::Notifications | Self::About => {
                crate::i18n::SettingsMessage::SettingsPreferences.into()
            }
        }
    }
    pub(super) fn description(self) -> Option<morino_i18n::message::MessageRef> {
        match self {
            Self::Appearance => Some(crate::i18n::SettingsMessage::SettingsAppearanceHint.into()),
            Self::Fonts => Some(crate::i18n::SettingsMessage::SettingsFontsHint.into()),
            Self::Syntax => Some(crate::i18n::SettingsMessage::SettingsSyntaxHint.into()),
            Self::Notifications => {
                Some(crate::i18n::SettingsMessage::SettingsNotificationsHint.into())
            }
            Self::Shortcuts | Self::Language | Self::About => None,
        }
    }
}
fn compact() -> bool {
    use_context::<style::MobileSurface>()
        .map_or_else(|| window().width.0 <= breakpoint::COMPACT, |s| s.0.get())
}
pub(in crate::view) fn mobile_pruned() -> bool {
    cfg!(any(target_os = "ios", target_os = "android"))
        || (use_context::<style::MobileSurface>().is_some_and(|surface| surface.0.get())
            && style::is_touch_device())
}
pub(super) const SOLID_ONLY: bool = cfg!(any(target_os = "ios", target_os = "android"));

#[cfg(test)]
fn sections(solid_only: bool) -> impl Iterator<Item = Section> {
    sections_for(solid_only, false)
}

pub(super) fn sections_for(solid_only: bool, mobile: bool) -> impl Iterator<Item = Section> {
    Section::ALL.into_iter().filter(move |section| {
        (!solid_only || *section != Section::Material)
            && (!mobile
                || matches!(
                    section,
                    Section::Theme
                        | Section::Accent
                        | Section::SyntaxLight
                        | Section::SyntaxDark
                        | Section::Language
                        | Section::Notifications
                        | Section::Updates
                ))
    })
}

fn matches(copy: Copy, page: Page, query: &str) -> bool {
    let pruned = mobile_pruned();
    sections_for(SOLID_ONLY || pruned, pruned)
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
    let pruned = mobile_pruned();
    sections_for(SOLID_ONLY || pruned, pruned).find(|&section| {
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
    let search_open = panel.search_open;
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
        .child(
            search_field_frame(
                None::<fn() -> bool>,
                search_inner_input()
                    .test_id("settings-search")
                    .label(move || copy.text(crate::i18n::SettingsMessage::SettingsSearchLabel))
                    .placeholder(move || copy.text(crate::i18n::SettingsMessage::SettingsSearch))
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
            .child(
                icon_button(ButtonTone::Ghost, ButtonSize::Dense, "close")
                    .w(px(18.0))
                    .h(px(18.0))
                    .test_id("settings-search-clear")
                    .accessibility_label(move || {
                        Some(
                            copy.text(crate::i18n::SettingsMessage::SettingsSearchClear)
                                .into(),
                        )
                    })
                    .style_when(
                        move || search.get().is_empty() && (compact() || !search_open.get()),
                        |s| s.hidden(),
                    )
                    .disabled_style(|s| s.opacity(1.0))
                    .disabled(move || {
                        composing.get() || picker_open.get() || syntax_picker_open.get()
                    })
                    .on_press(move || {
                        if !composing.get() && !picker_open.get() && !syntax_picker_open.get() {
                            search.set(String::new());
                            if !compact() {
                                style::animate_disclosure();
                                search_open.set(false);
                            }
                        }
                    }),
            )
            .gap(px(SETTINGS_SEARCH_GAP))
            .h(px(30.0))
            .rounded_full()
            .px(px(10.0))
            .border(px(0.5))
            .border_color(style::line_border())
            .bg(style::wash_surface())
            .mx(px(10.0))
            .mt(px(0.0))
            .mb(px(8.0))
            .style_when(
                move || !compact() && !search_open.get() && search.get().is_empty(),
                |s| s.hidden(),
            )
            .style_when(compact, |s| {
                s.mx(px(space::LG))
                    .mt(px(space::XS))
                    .min_h(px(dimension::MOBILE_TOUCH))
            }),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(6.0))
                .px(px(10.0))
                .pb(px(8.0))
                .child(
                    text(move || copy.text(MessageId::SettingsTitle))
                        .modern_type(SETTINGS_NAV)
                        .font_weight(weight::STRONG)
                        .text_color(style::color(ColorRole::Muted))
                        .px(px(6.0)),
                )
                .child(
                    labeled_button(ButtonTone::Ghost, ButtonSize::Compact, "chevron-left")
                        .test_id("settings-back")
                        .h(px(26.0))
                        .rounded_full()
                        .border(px(0.5))
                        .border_color(style::surface_border())
                        .bg(style::color(ColorRole::SelectedRow))
                        .shadow(style::glass_pill_shadows())
                        .style_when(dark, |s| s.shadow(style::glass_pill_shadows_for(true)))
                        .modern_type(typography::SECONDARY)
                        .font_weight(weight::MEDIUM)
                        .text_color(style::color(ColorRole::Text))
                        .hover(|s| s.bg(style::hover_surface()))
                        .px(px(10.0))
                        .style_when(compact, |s| s.min_h(px(36.0)).px(px(12.0)))
                        .accessibility_label(move || {
                            Some(
                                copy.text(crate::i18n::SettingsMessage::SettingsReturn)
                                    .into(),
                            )
                        })
                        .disabled_style(|s| s.opacity(1.0))
                        .disabled(move || blocked.get())
                        .on_press(move || {
                            if !blocked.get() {
                                open.set(false);
                            }
                        })
                        .child(text(move || {
                            copy.text(crate::i18n::SettingsMessage::SettingsReturn)
                        })),
                ),
        )
        .child(
            morino_ui_kit::style::quiet_scroll()
                .flex_1()
                .min_h(px(0.0))
                .child(nav_list(panel.clone())),
        )
}

fn nav_list(panel: SettingsPanel) -> impl IntoElement {
    let copy = panel.copy;
    let search = panel.search;
    let blocked = panel.interaction_blocked();
    let document = panel.document;
    let detail = panel.detail;
    let updates = panel.updates;
    let active_page = computed(move || document.active.get().page());
    let row_frames = signal([None::<(f32, f32)>; Page::ALL.len()]);
    let collapsed_interface = signal(false);
    let collapsed_preferences = signal(false);
    let group_collapsed = move |page: Page| {
        if !search.get().trim().is_empty() {
            return false;
        }
        if Page::INTERFACE.contains(&page) {
            collapsed_interface.get()
        } else {
            collapsed_preferences.get()
        }
    };
    let indicator = computed(move || {
        let active = active_page.get();
        if !matches(copy, active, &search.get()) || group_collapsed(active) {
            return None;
        }
        row_frames.with(|frames| frames[active.index()].filter(|&(_, h)| h > 0.0))
    });
    let has_update_badge = computed(move || {
        updates.with(|model| {
            matches!(
                model.status,
                UpdateStatus::Release {
                    phase: ReleasePhase::Available | ReleasePhase::Ready,
                    ..
                }
            )
        })
    });
    let heading = |caption: morino_i18n::message::MessageRef,
                   items: &'static [Page],
                   collapsed: Signal<bool>,
                   top_pad: f32| {
        nsh_base::button()
            .w_full()
            .flex_row()
            .items_center()
            .justify_start()
            .gap(px(6.0))
            .px(px(6.0))
            .pt(px(top_pad))
            .pb(px(5.0))
            .rounded(px(8.0))
            .accessibility_label(move || Some(copy.text(caption).into()))
            .hover(|s| s.text_color(style::color(ColorRole::Text)))
            .text_color(style::color(ColorRole::Muted))
            .style_when(
                move || !items.iter().any(|item| matches(copy, *item, &search.get())),
                |s| s.hidden(),
            )
            .on_press(move || {
                style::animate_disclosure();
                collapsed.update(|c| *c = !*c);
            })
            .child(
                style::icon("chevron-down")
                    .w(px(11.0))
                    .h(px(11.0))
                    .flex_none()
                    .text_color(style::color(ColorRole::Quiet))
                    .style_when(
                        move || collapsed.get() && search.get().trim().is_empty(),
                        |s| s.rotate(deg(-90.0)),
                    )
                    .accessibility_elements_hidden(true),
            )
            .child(
                text(move || copy.text(caption))
                    .modern_type(typography::SIDEBAR_HEADING)
                    .font_weight(weight::STRONG)
                    .letter_spacing(px(typography::SIDEBAR_HEADING_TRACKING))
                    .text_color(style::color(ColorRole::Muted)),
            )
    };
    let mut list = view()
        .relative()
        .flex_col()
        .gap(px(2.0))
        .mx(px(SETTINGS_NAV_INSET_X))
        .my(px(SETTINGS_NAV_INSET_Y))
        .child(
            view()
                .absolute()
                .left(px(0.0))
                .right(px(0.0))
                .top(move || px(indicator.get().map_or(0.0, |(y, _)| y)))
                .h(move || px(indicator.get().map_or(0.0, |(_, h)| h)))
                .rounded(px(10.0))
                .border(px(0.5))
                .border_color(style::surface_border())
                .bg(style::color(ColorRole::SelectedRow))
                .shadow(style::glass_lifted_shadows())
                .style_when(dark, |s| s.shadow(style::glass_lifted_shadows_for(true)))
                .style_when(move || indicator.get().is_none(), |s| s.hidden())
                .pointer_events(PointerEvents::None)
                .accessibility_elements_hidden(true)
                .test_id("settings-nav-indicator")
                .flex_row()
                .items_center()
                .pl(px(4.0))
                .child(
                    view()
                        .w(px(2.5))
                        .h(px(14.0))
                        .rounded_full()
                        .bg(style::color(ColorRole::Accent)),
                ),
        )
        .child(heading(
            crate::i18n::SettingsMessage::SettingsInterface.into(),
            &Page::INTERFACE,
            collapsed_interface,
            space::XS,
        ));

    let make_row = |item: Page| {
        let index = item.index();
        crate::style::settings_nav()
            .test_id(match item {
                Page::Appearance => "settings-cat-appearance",
                Page::Fonts => "settings-cat-fonts",
                Page::Syntax => "settings-cat-syntax",
                Page::Shortcuts => "settings-cat-shortcuts",
                Page::Language => "settings-cat-language",
                Page::Notifications => "settings-cat-notifications",
                Page::About => "settings-cat-about",
            })
            .w_full()
            .justify_start()
            .gap(px(space::SM))
            .min_h(px(34.0))
            .selected(move || active_page.get() == item)
            .selected_style(|s| {
                s.bg(AdaptiveColor::TRANSPARENT)
                    .text_color(style::color(ColorRole::Text))
                    .font_weight(weight::EMPHASIS)
            })
            .hover(|s| {
                s.bg(style::wash_surface())
                    .text_color(style::color(ColorRole::Text))
                    .selected(|s| s.bg(AdaptiveColor::TRANSPARENT))
            })
            .modern_type(SETTINGS_NAV)
            .font_weight(weight::MEDIUM)
            .text_color(style::color(ColorRole::Body))
            .px(px(SETTINGS_NAV_ROW_INSET_X))
            .py(px(6.5))
            .style_when(compact, |s| s.min_h(px(dimension::MOBILE_TOUCH)))
            .style_when(
                move || !matches(copy, item, &search.get()) || group_collapsed(item),
                |s| s.hidden(),
            )
            .disabled_style(|s| s.opacity(1.0))
            .disabled(move || blocked.get())
            .accessibility_label(move || Some(copy.text(item.caption()).into()))
            .on_layout(move |bounds: &Bounds<Points>| {
                let rect = (bounds.origin.y.0, bounds.size.height.0);
                if rect.1 <= 0.0 {
                    return;
                }
                let changed = row_frames.with_untracked(|frames| frames[index] != Some(rect));
                if changed {
                    row_frames.update(|frames| frames[index] = Some(rect));
                }
            })
            .on_press(move || {
                if !blocked.get() {
                    if !reduce_motion() && active_page.get_untracked() != item {
                        animate_layout(nsh_core::LayoutAnimation {
                            update: Some(LayoutTransition::new(
                                LayoutCurve::FittedSpring {
                                    damping_ratio: motion::TAB_INDICATOR_DAMPING,
                                },
                                motion::TAB_INDICATOR_MS,
                            )),
                            ..nsh_core::LayoutAnimation::default()
                        });
                    }
                    document.jump(Section::first(item));
                    detail.set(true);
                }
            })
            .child(
                style::icon(match item {
                    Page::Appearance => "palette",
                    Page::Fonts => "case-sensitive",
                    Page::Syntax => "code",
                    Page::Shortcuts => "keyboard",
                    Page::Language => "globe",
                    Page::Notifications => "bell",
                    Page::About => "info",
                })
                .w(px(14.0))
                .h(px(14.0))
                .flex_none()
                .style_when(
                    move || active_page.get() == item,
                    |s| s.text_color(style::color(ColorRole::Accent)),
                )
                .style_when(
                    move || active_page.get() != item,
                    |s| s.text_color(style::color(ColorRole::Icon)),
                ),
            )
            .child(
                text(move || copy.text(item.caption()))
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate(),
            )
            .child((item == Page::About).then(|| {
                view()
                    .test_id("settings-nav-update-dot")
                    .w(px(6.0))
                    .h(px(6.0))
                    .flex_none()
                    .rounded_full()
                    .bg(style::color(ColorRole::Accent))
                    .style_when(move || !has_update_badge.get(), |s| s.hidden())
                    .accessibility_elements_hidden(true)
            }))
    };

    for item in Page::INTERFACE {
        list = list.child(make_row(item));
    }
    list = list.child(heading(
        crate::i18n::SettingsMessage::SettingsPreferences.into(),
        &Page::PREFERENCES,
        collapsed_preferences,
        space::SM,
    ));
    for item in Page::PREFERENCES {
        list = list.child(make_row(item));
    }
    list.child(
        text(move || copy.text(crate::i18n::SettingsMessage::SettingsSearchEmpty))
            .test_id("settings-search-empty")
            .modern_type(crate::style::typography::SETTINGS_NOTE)
            .text_color(style::color(ColorRole::Muted))
            .p(px(space::LG))
            .style_when(
                move || {
                    Page::ALL
                        .into_iter()
                        .any(|page| matches(copy, page, &search.get()))
                },
                |s| s.hidden(),
            ),
    )
}

/// Direct children of the content column: layout origins are content-relative.
pub(super) fn anchor(panel: &SettingsPanel, section: Section, content: impl IntoElement) -> View {
    let document = panel.document;
    let active_page = panel.page;
    let page = section.page();
    let is_first = section == Section::first(page);
    let pruned = mobile_pruned();
    let is_last = sections_for(SOLID_ONLY || pruned, pruned)
        .filter(|s| s.page() == page)
        .last()
        == Some(section);
    let radius = if compact() { MOBILE_CARD } else { 13.0 };
    let mut card = view()
        .flex_col()
        .min_w(px(0.0))
        .px(px(18.0))
        .style_when(compact, |s| {
            s.px(px(16.0)).border_curve(style::mobile_border_curve())
        })
        .bg(style::surface_fill(style::SurfaceRole::Card))
        .border_l(px(0.5))
        .border_r(px(0.5))
        .border_color(style::surface_border());
    if !is_first {
        card = card.child(crate::style::settings_hairline());
    }
    card = card.child(content);
    if is_first {
        card = card.rounded_t(px(radius)).border_t(px(0.5));
    }
    if is_last {
        card = card.rounded_b(px(radius)).border_b(px(0.5));
    }
    view()
        .flex_col()
        .min_w(px(0.0))
        .test_id(section.id())
        .style_when(move || active_page.get() != page, |s| s.hidden())
        .on_layout(move |bounds: &Bounds<Points>| document.anchor(section, bounds))
        .child({
            let mut body = view().flex_col().min_w(px(0.0));
            if is_first {
                body = body.child(category_header(panel, page));
            }
            body = body.child(card);
            if is_last && page != Page::About {
                body = body.child(mobile_reset_footer(panel, page));
            }
            body
        })
}

fn category_header(panel: &SettingsPanel, page: Page) -> impl IntoElement {
    let copy = panel.copy;
    let blocked = panel.interaction_blocked();
    let reset = panel.clone();
    let modified = panel.page_is_modified(page);
    let caption = move || page.caption_for(mobile_pruned());
    let has_description = page.description().is_some();
    let mut row = view()
        .flex_row()
        .items_center()
        .flex_wrap()
        .gap(px(space::SM))
        .pt(px(space::XS))
        .pb(px(10.0))
        .px(px(4.0))
        .style_when(
            move || !has_description && (compact() || page == Page::About || !modified.get()),
            |s| s.hidden(),
        );
    row = if has_description {
        row.justify_between()
    } else {
        row.justify_end()
    };
    if let Some(desc) = page.description() {
        row = row.child(
            text(move || copy.text(desc))
                .flex_1()
                .min_w(px(0.0))
                .modern_type(typography::BODY_SMALL)
                .style_when(compact, |s| s.modern_type(typography::MOBILE_META))
                .text_color(style::color(ColorRole::Muted))
                .text_left(),
        );
    }
    if page != Page::About {
        row = row.child(when(
            move || !compact(),
            move || {
                let reset = reset.clone();
                labeled_button(ButtonTone::Surface, ButtonSize::Compact, "undo-2")
                    .test_id(format!("settings-reset-{page:?}").to_lowercase().as_str())
                    .min_h(px(28.0))
                    .rounded_full()
                    .px(px(12.0))
                    .gap(px(6.0))
                    .border(px(0.5))
                    .border_color(style::surface_border())
                    .bg(style::wash_surface())
                    .shadow(style::glass_pill_shadows())
                    .style_when(dark, |s| s.shadow(style::glass_pill_shadows_for(true)))
                    .text_color(style::color(ColorRole::Muted))
                    .hover(|s| {
                        s.bg(style::hover_surface())
                            .text_color(style::color(ColorRole::Text))
                    })
                    .active(|s| {
                        s.bg(style::raised_surface())
                            .text_color(style::color(ColorRole::Text))
                    })
                    .style_when(move || !modified.get(), |s| s.hidden())
                    .disabled_style(|s| s.opacity(1.0))
                    .disabled(move || blocked.get())
                    .accessibility_label(move || {
                        Some(
                            format!(
                                "{} · {}",
                                copy.text(crate::i18n::SettingsMessage::SettingsResetGroup),
                                copy.text(caption())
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
                        text(move || copy.text(crate::i18n::SettingsMessage::SettingsResetGroup))
                            .modern_type(typography::SMALL)
                            .font_weight(weight::MEDIUM),
                    )
            },
        ));
    }
    row
}

fn mobile_reset_footer(panel: &SettingsPanel, page: Page) -> impl IntoElement {
    let copy = panel.copy;
    let blocked = panel.interaction_blocked();
    let reset = panel.clone();
    let modified = panel.page_is_modified(page);
    let caption = move || page.caption_for(mobile_pruned());
    when(compact, move || {
        let reset = reset.clone();
        view()
            .w_full()
            .pt(px(space::MOBILE_SECTION_GAP))
            .style_when(move || !modified.get(), |s| s.hidden())
            .child(style::press_feedback(
                nsh_base::button()
                    .test_id(format!("settings-reset-{page:?}").to_lowercase().as_str())
                    .w_full()
                    .min_h(move || px(style::mobile_touch_target()))
                    .flex_row()
                    .items_center()
                    .justify_center()
                    .gap(px(space::MOBILE_META_GAP))
                    .px(px(space::MOBILE_PAGE_X))
                    .rounded(px(MOBILE_CARD))
                    .border_curve(style::mobile_border_curve())
                    .border(px(0.5))
                    .border_color(style::surface_border())
                    .bg(style::surface_fill(style::SurfaceRole::Card))
                    .text_color(style::color(ColorRole::Text))
                    .hover(|s| s.bg(style::hover_surface()))
                    .active(|s| s.bg(style::raised_surface()))
                    .focus_visible(|s| s.bg(style::focus_surface()))
                    .disabled_style(|s| s.opacity(1.0))
                    .disabled(move || blocked.get())
                    .accessibility_label(move || {
                        Some(
                            format!(
                                "{} · {}",
                                copy.text(crate::i18n::SettingsMessage::SettingsResetGroup),
                                copy.text(caption())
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
                        style::icon("undo-2")
                            .w(px(dimension::MOBILE_ICON_SM))
                            .h(px(dimension::MOBILE_ICON_SM))
                            .flex_none()
                            .text_color(style::color(ColorRole::Muted))
                            .accessibility_elements_hidden(true),
                    )
                    .child(
                        text(move || copy.text(crate::i18n::SettingsMessage::SettingsResetGroup))
                            .modern_type(typography::MOBILE_SEGMENT)
                            .font_weight(weight::MEDIUM)
                            .text_color(style::color(ColorRole::Text)),
                    ),
                motion::ROW_PRESS_SCALE,
            ))
    })
}

pub(super) fn page(panel: SettingsPanel) -> impl IntoElement {
    let feedback = panel.feedback;
    let document = panel.document;
    let copy = panel.copy;
    let save = panel.clone();
    let blocked = panel.interaction_blocked();
    let active_page = computed(move || document.active.get().page());
    let detail = panel.detail;
    let category_bar = when(compact, move || {
        let mut row = view()
            .flex_row()
            .items_center()
            .gap(px(space::SM))
            .px(px(SETTINGS_INSET_COMPACT_X))
            .py(px(space::XS));
        for target in Page::ALL {
            if mobile_pruned()
                && !matches!(
                    target,
                    Page::Appearance
                    | Page::Syntax
                    | Page::Language
                    | Page::Notifications
                    | Page::About
                )
            {
                continue;
            }
            let is_active = move || active_page.get() == target;
            row = row.child(style::press_feedback(
                nsh_base::button()
                    .test_id(format!("settings-cat-{target:?}").to_lowercase().as_str())
                    .flex_none()
                    .min_h(px(dimension::MOBILE_SEGMENT_HEIGHT))
                    .px(px(space::LG))
                    .hit_slop(nsh_core::EdgeInsets {
                        top: px(3.0),
                        right: px(2.0),
                        bottom: px(3.0),
                        left: px(2.0),
                    })
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .border_curve(style::mobile_border_curve())
                    .bg(style::wash_surface())
                    .text_color(style::color(ColorRole::Muted))
                    .selected(is_active)
                    .selected_style(|s| {
                        s.bg(style::color(ColorRole::Accent))
                            .text_color(style::color(ColorRole::OnAccent))
                            .font_weight(weight::EMPHASIS)
                    })
                    .disabled_style(|s| s.opacity(1.0))
                    .disabled(move || blocked.get())
                    .on_press(move || {
                        if !blocked.get_untracked() {
                            document.jump(Section::first(target));
                            detail.set(true);
                        }
                    })
                    .child(
                        text(move || copy.text(target.caption_for(mobile_pruned())))
                            .modern_type(typography::MOBILE_SEGMENT)
                            .font_weight(weight::MEDIUM)
                            .style_when(is_active, |s| s.font_weight(weight::EMPHASIS))
                            .text_color(move || {
                                style::color(if is_active() {
                                    ColorRole::OnAccent
                                } else {
                                    ColorRole::Muted
                                })
                            }),
                    ),
                motion::PRESS_SCALE,
            ));
        }
        view()
            .test_id("settings-mobile-categories")
            .flex_none()
            .w_full()
            .py(px(space::XS))
            .border_b(px(1.0))
            .border_color(style::line_border())
            .bg(style::surface_fill(style::SurfaceRole::Canvas))
            .child(
                style::quiet_scroll_x()
                    .w_full()
                    .fading_edge_length(|| nsh_core::FadingEdge {
                        start: px(24.0),
                        end: px(24.0),
                    })
                    .child(row),
            )
    });
    let doc_scroll = morino_ui_kit::style::quiet_scroll()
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
                .w_full()
                .px(px(SETTINGS_INSET_COMPACT_X))
                .child(
                    view()
                        .flex_col()
                        .on_layout(move |bounds: &Bounds<Points>| document.content_layout(bounds))
                        .w_full()
                        .max_w(px(SETTINGS_READING))
                        .mx(auto())
                        .py(px(SETTINGS_INSET_Y))
                        .style_when(compact, |s| {
                            s.pt(px(space::MD))
                                .pb(move || px(SETTINGS_INSET_COMPACT_Y + safe_area().bottom.0))
                        })
                        .child(anchor(&panel, Section::Theme, panel.theme()))
                        .child(anchor(
                            &panel,
                            Section::Accent,
                            super::preset::category(panel.clone()),
                        ))
                        .child({
                            let pruned = mobile_pruned();
                            (!SOLID_ONLY && !pruned).then(|| {
                                anchor(
                                    &panel,
                                    Section::Material,
                                    super::material::controls(panel.clone()),
                                )
                            })
                        })
                        .child((!mobile_pruned()).then(|| {
                            anchor(
                                &panel,
                                Section::UnifiedFont,
                                super::fonts::row(panel.clone(), FontTarget::Unified),
                            )
                        }))
                        .child((!mobile_pruned()).then(|| {
                            anchor(
                                &panel,
                                Section::UiFont,
                                super::fonts::row(panel.clone(), FontTarget::Ui),
                            )
                        }))
                        .child((!mobile_pruned()).then(|| {
                            anchor(
                                &panel,
                                Section::FileFont,
                                super::fonts::row(panel.clone(), FontTarget::File),
                            )
                        }))
                        .child((!mobile_pruned()).then(|| {
                            anchor(
                                &panel,
                                Section::TerminalFont,
                                super::fonts::row(panel.clone(), FontTarget::Terminal),
                            )
                        }))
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
                        .child((!mobile_pruned()).then(|| {
                            anchor(
                                &panel,
                                Section::Resources,
                                super::syntax::resource_section(panel.clone()),
                            )
                        }))
                        .child((!mobile_pruned()).then(|| {
                            anchor(
                                &panel,
                                Section::Shortcuts,
                                super::shortcuts::category(panel.clone()),
                            )
                        }))
                        .child(anchor(
                            &panel,
                            Section::Language,
                            super::locale::category(panel.clone()),
                        ))
                        .child(anchor(
                            &panel,
                            Section::Notifications,
                            super::notifications::category(panel.clone()),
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
                                .justify_end()
                                .gap(px(space::SM))
                                .mt(px(space::XL))
                                .pt(px(space::MD))
                                .px(px(4.0))
                                .style_when(move || !feedback.get().can_save(), |s| s.hidden())
                                .child(
                                    labeled_button(
                                        ButtonTone::AccentSoft,
                                        ButtonSize::Medium,
                                        "refresh-cw",
                                    )
                                    .accessibility_label(move || {
                                        Some(
                                            copy.text(
                                                crate::i18n::SettingsMessage::SettingsRetrySave,
                                            )
                                            .into(),
                                        )
                                    })
                                    .disabled_style(|s| s.opacity(1.0))
                                    .disabled(move || blocked.get())
                                    .on_press(move || save.save())
                                    .child(text(move || {
                                        copy.text(crate::i18n::SettingsMessage::SettingsRetrySave)
                                    })),
                                ),
                        ),
                ),
        );
    view()
        .flex_col()
        .flex_1()
        .min_h(px(0.0))
        .min_w(px(0.0))
        .child(category_bar)
        .child(doc_scroll)
}
