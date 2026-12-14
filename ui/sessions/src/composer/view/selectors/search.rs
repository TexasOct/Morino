//! Search advertised Model choices without replacing Menu's focus or scroll owner.
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

use nsh_core::{
    element::{Composition, input},
    prelude::*,
};
use octarium_i18n::message::MessageId;
use octarium_ui_kit::{
    occlusion::KeyboardRelease,
    style::{self, ColorRole, ModernStyled, dimension, typography},
};

use super::{
    super::{Translations, tr},
    ComposerPickerOption,
};
use crate::composer::state::PickerSearch;

type Row = (ElementRef, Rc<dyn Fn() -> bool>);

/// Whether `choice` answers what the popup's field holds. `None` means the
/// menu has no search field at all.
pub(super) fn matches(search: PickerSearch, choice: &ComposerPickerOption) -> bool {
    let query = search.query().get().trim().to_lowercase();
    query.is_empty()
        || [&choice.id, &choice.label]
            .into_iter()
            .any(|value| value.to_lowercase().contains(&query))
        || choice
            .group
            .as_ref()
            .is_some_and(|value| value.to_lowercase().contains(&query))
}

#[derive(Clone)]
pub(super) struct ModelSearch {
    /// Owned by the composer: a popup rebuilt by the next render keeps the text.
    search: PickerSearch,
    rows: Rc<RefCell<BTreeMap<usize, Row>>>,
    active: Rc<dyn Fn() -> bool>,
}

impl ModelSearch {
    pub(super) fn new(search: PickerSearch, active: impl Fn() -> bool + 'static) -> Self {
        let active: Rc<dyn Fn() -> bool> = Rc::new(active);
        let focused = search.focused();
        let composing = search.composing();
        let rows: Rc<RefCell<BTreeMap<usize, Row>>> = Rc::new(RefCell::new(BTreeMap::new()));
        {
            let rows = rows.clone();
            let active = active.clone();
            effect(move || {
                if !active() || !focused.get() || composing.get() {
                    return;
                }
                let down = rows.clone();
                on_key_with(
                    "down",
                    KeyOptions {
                        when: nsh_core::keymap::When::Always,
                        ..Default::default()
                    },
                    move |_| {
                        let target = down
                            .borrow()
                            .values()
                            .find(|(_, allowed)| allowed())
                            .map(|(element, _)| *element);
                        if let Some(element) = target {
                            element.focus();
                        }
                    },
                );
                let up = rows.clone();
                on_key_with(
                    "up",
                    KeyOptions {
                        when: nsh_core::keymap::When::Always,
                        ..Default::default()
                    },
                    move |_| {
                        let target = up
                            .borrow()
                            .values()
                            .rev()
                            .find(|(_, allowed)| allowed())
                            .map(|(element, _)| *element);
                        if let Some(element) = target {
                            element.focus();
                        }
                    },
                );
            });
        }
        Self {
            search,
            rows,
            active,
        }
    }

    pub(super) fn register(
        &self,
        order: usize,
        element: ElementRef,
        allowed: impl Fn() -> bool + 'static,
    ) {
        self.rows
            .borrow_mut()
            .insert(order, (element, Rc::new(allowed)));
        let rows = self.rows.clone();
        cleanup(move || {
            let mut rows = rows.borrow_mut();
            if rows
                .get(&order)
                .is_some_and(|(current, _)| *current == element)
            {
                rows.remove(&order);
            }
        });
    }

    pub(super) fn input(&self, copy: Translations, label: MessageId) -> impl IntoElement {
        let search = self.search;
        let (query, focused, composing) = (search.query(), search.focused(), search.composing());
        // Menu focuses its trigger, never a field inside the popup: the search
        // takes the keyboard itself once the popup it sits in has laid out.
        let field = element_ref();
        let laid_out = field;
        let active = self.active.clone();
        // The native editor keeps AppKit's responder: a focused field asks for
        // the keyboard back so typing lands here and not in the composer.
        let hand_off = use_context::<KeyboardRelease>();
        view()
            .on_layout(move |_: &Bounds<Points>| {
                if active() && !focused.get_untracked() {
                    laid_out.focus();
                }
            })
            .flex_row()
            .items_center()
            .gap(px(dimension::PICKER_SEARCH_GAP))
            .mx(px(dimension::PICKER_SEARCH_MARGIN_X))
            .mt(px(dimension::PICKER_SEARCH_MARGIN_TOP))
            .mb(px(dimension::PICKER_SEARCH_MARGIN_BOTTOM))
            .px(px(dimension::PICKER_SEARCH_INSET_X))
            .py(px(dimension::PICKER_SEARCH_INSET_Y))
            .rounded(px(style::shape::PICKER_SEARCH))
            .bg(style::color(ColorRole::Inset))
            .border(px(dimension::BORDER))
            .border_color(AdaptiveColor::TRANSPARENT)
            .style_when(
                move || focused.get(),
                |style| style.border_color(style::color(ColorRole::InputBorder)),
            )
            .child(
                style::icon("search")
                    .w(px(dimension::PICKER_SEARCH_ICON))
                    .h(px(dimension::PICKER_SEARCH_ICON))
                    .text_color(style::color(ColorRole::Quiet)),
            )
            .child(
                input()
                    .element_ref(&field)
                    .label(move || tr(copy, label, &[]))
                    .placeholder(move || tr(copy, label, &[]))
                    .value(move || query.get())
                    // Native committed changes precede Composition(false); keep them.
                    .on_change(move |value: &str| query.set(value.to_owned()))
                    .on_composition_change(move |event: &Composition| {
                        composing.set(event.composing)
                    })
                    .on_focus(move || {
                        focused.set(true);
                        if let Some(hand_off) = &hand_off {
                            (hand_off.take)();
                        }
                    })
                    .on_blur(move || focused.set(false))
                    .flex_1()
                    .min_w(px(0.0))
                    .bg(AdaptiveColor::TRANSPARENT)
                    .modern_type(typography::PICKER_SEARCH)
                    .text_color(style::color(ColorRole::Text)),
            )
    }

    pub(super) fn footer(copy: Translations) -> impl IntoElement {
        text(move || tr(copy, MessageId::SessionModelKeys, &[]))
            .modern_type(typography::PICKER_HINT)
            .text_color(style::color(ColorRole::Quiet))
            .mt(px(dimension::PICKER_HINT_MARGIN_TOP))
            .px(px(dimension::PICKER_HINT_INSET_X))
            .pt(px(dimension::PICKER_HINT_INSET_TOP))
            .pb(px(dimension::PICKER_HINT_INSET_BOTTOM))
            .border_t(px(dimension::BORDER))
            .border_color(style::color(ColorRole::SoftBorder))
    }
}
