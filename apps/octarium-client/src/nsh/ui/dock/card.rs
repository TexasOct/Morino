//! Header and empty content for a single Dock pane.
use std::{cell::RefCell, rc::Rc};

use nsh_core::prelude::*;
use octarium_ui_theme::style::{self, ColorRole, dimension};

use crate::nsh::{
    ui::{
        conversation::conversation,
        shell::layout::{CompactPage, Layout},
    },
    window::{ViewState, pane::projection::Pane},
};

/// Leaf-local headers and honest empty states; native bodies are flat siblings.
pub(in crate::nsh::ui) fn pane_card(
    state: ViewState,
    layout: Layout,
    pane: Pane,
    presentation: (Memo<bool>, Memo<bool>),
    ui_family: Memo<Option<String>>,
    copy: ReadSignal<Rc<RefCell<octarium_i18n::I18n>>>,
) -> impl IntoElement {
    let (chrome, interactive) = presentation;
    let focus = element_ref();
    let activate = state.clone();
    state.leaf_focus.update(|refs| {
        refs.insert(state.leaf_id(), focus);
    });
    focus.on_focus_in(move || {
        if interactive.get_untracked() {
            activate.activate();
        }
    });
    let layout = layout.for_pane(&state, &pane);
    let header_hidden = layout.compact_editor();
    let back_layout = layout.clone();
    let back_state = state.clone();
    let back_copy = copy;
    // A registered kind may render its whole tab body inside the dock.
    let selected_item = pane.selected();
    let has_body = computed(move || {
        selected_item.with(|selected| {
            selected
                .as_ref()
                .is_some_and(|item| crate::nsh::window::kinds::body(item.kind()).is_some())
        })
    });
    let body_state = state.clone();
    let body_layout = layout.clone();
    let body_interactive = computed(move || interactive.get() && !body_layout.focus_overlay_open());
    view()
        .focusable(move || interactive.get())
        .style_when(move || !chrome.get(), |s| s.hidden())
        .element_ref(&focus)
        .flex_col()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .h_full()
        // The workspace frame paints one reading background across all split panes.
        .overflow_hidden()
        .child(
            view()
                .flex_row()
                .items_center()
                .test_id("workspace-pane-header")
                .style_when(move || header_hidden.get(), |s| s.hidden())
                .w_full()
                .flex_none()
                .pointer_events(move || {
                    if interactive.get() {
                        PointerEvents::Auto
                    } else {
                        PointerEvents::None
                    }
                })
                .border_b(px(dimension::BORDER))
                .border_color(style::color(ColorRole::SoftBorder))
                .child(when(
                    move || {
                        back_layout.compact.get()
                            && back_layout.compact_page.get() == CompactPage::Session
                    },
                    move || {
                        let state = back_state.clone();
                        let disabled = state.clone();
                        let layout = back_layout.clone();
                        view().flex_none().pl(px(dimension::TAB_INSET_Y)).child(
                            octarium_ui_component::button::icon_button(
                                octarium_ui_component::button::ButtonTone::Ghost,
                                octarium_ui_component::button::ButtonSize::Default,
                                "chevron-left",
                            )
                            .disabled_style(|s| s.opacity(1.0))
                            .accessibility_label(move || {
                                Some(
                                    back_copy
                                        .with(|i18n| {
                                            i18n.borrow_mut().tr(
                                                octarium_i18n::message::MessageId::ShellBack,
                                                &[],
                                            )
                                        })
                                        .into(),
                                )
                            })
                            .disabled(move || !interactive.get() || disabled.navigation_blocked())
                            .on_press(move || layout.back(&state)),
                        )
                    },
                ))
                .child(view().flex_1().min_w(px(0.0)).child(super::tabs::tabs(
                    state.clone(),
                    layout.clone(),
                    pane,
                    interactive,
                    copy,
                ))),
        )
        .child(each(
            {
                let workspace = body_state.selected_workspace;
                move || {
                    workspace
                        .get()
                        .zip(selected_item.get())
                        .filter(|(_, item)| crate::nsh::window::kinds::body(item.kind()).is_some())
                        .into_iter()
                        .collect::<Vec<_>>()
                }
            },
            |(workspace, item)| (workspace.clone(), item.kind(), item.as_browser().cloned()),
            move |row, _| {
                let (_, item) = row.get_untracked();
                let body = crate::nsh::window::kinds::body(item.kind())
                    .expect("the registered body for this kind");
                body(body_state.clone(), item, copy, body_interactive)
            },
        ))
        .child({
            let selected = state.clone();
            view()
                .flex_1()
                .min_h(px(0.0))
                .style_when(
                    move || {
                        !interactive.get() || has_body.get() || selected.selected_host().is_some()
                    },
                    |s| s.hidden(),
                )
                .child(conversation(
                    state,
                    layout,
                    computed(|| false),
                    None,
                    ui_family,
                    copy,
                ))
        })
}
