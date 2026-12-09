//! Client registration for the shared Dock pane card.
//!
//! The card frame, header border and focus routing live in
//! `octarium_ui_window::dock::card`. This module supplies the leaf's slots:
//! the compact back control, the tab strip, registered native bodies and the
//! conversation fallback.
use std::{cell::RefCell, rc::Rc};

use nsh_core::prelude::*;
use octarium_i18n::message::MessageId;
use octarium_ui_window::dock::card::{DockCardHost, card};

use super::body::mount_for;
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
    let layout = layout.for_pane(&state, &pane);
    card(Card {
        state,
        layout,
        pane,
        chrome,
        interactive,
        ui_family,
        copy,
    })
}

struct Card {
    state: ViewState,
    layout: Layout,
    pane: Pane,
    chrome: Memo<bool>,
    interactive: Memo<bool>,
    ui_family: Memo<Option<String>>,
    copy: ReadSignal<Rc<RefCell<octarium_i18n::I18n>>>,
}

impl Clone for Card {
    fn clone(&self) -> Self {
        Self {
            state: self.state.clone(),
            layout: self.layout.clone(),
            pane: self.pane.clone(),
            chrome: self.chrome,
            interactive: self.interactive,
            ui_family: self.ui_family,
            copy: self.copy,
        }
    }
}

impl Card {
    /// A registered kind may render its whole tab body inside the dock.
    fn has_body(&self) -> Memo<bool> {
        let selected = self.pane.selected();
        let state = self.state.clone();
        computed(move || {
            selected.with(|selected| {
                selected
                    .as_ref()
                    .is_some_and(|item| mount_for(&state, &item.kind()).is_some())
            })
        })
    }
}

impl DockCardHost for Card {
    fn focus(&self, element: ElementRef) {
        self.state.leaf_focus.update(|refs| {
            refs.insert(self.state.leaf_id(), element);
        });
    }

    fn activate(&self) {
        self.state.activate();
    }

    fn chrome(&self) -> Memo<bool> {
        self.chrome
    }

    fn interactive(&self) -> Memo<bool> {
        self.interactive
    }

    fn header_hidden(&self) -> Memo<bool> {
        self.layout.compact_editor()
    }

    fn back(&self) -> AnyElement {
        let layout = self.layout.clone();
        let state = self.state.clone();
        let copy = self.copy;
        let interactive = self.interactive;
        when(
            move || layout.compact.get() && layout.compact_page.get() == CompactPage::Session,
            move || {
                let disabled = state.clone();
                let layout = layout.clone();
                let press = state.clone();
                view()
                    .flex_none()
                    .pl(px(octarium_ui_theme::style::dimension::TAB_INSET_Y))
                    .child(
                        octarium_ui_component::button::icon_button(
                            octarium_ui_component::button::ButtonTone::Ghost,
                            octarium_ui_component::button::ButtonSize::Default,
                            "chevron-left",
                        )
                        .disabled_style(|s| s.opacity(1.0))
                        .accessibility_label(move || {
                            Some(
                                copy.with(|i18n| i18n.borrow_mut().tr(MessageId::ShellBack, &[]))
                                    .into(),
                            )
                        })
                        .disabled(move || !interactive.get() || disabled.navigation_blocked())
                        .on_press(move || layout.back(&press)),
                    )
            },
        )
        .into_element()
    }

    fn header(&self) -> AnyElement {
        super::tabs::tabs(
            self.state.clone(),
            self.layout.clone(),
            self.pane.clone(),
            self.interactive,
            self.copy,
        )
        .into_element()
    }

    fn bodies(&self) -> AnyElement {
        let state = self.state.clone();
        let bodies = self.state.clone();
        let pane = self.pane.clone();
        let copy = self.copy;
        let has_body = self.has_body();
        let interactive = computed({
            let layout = self.layout.clone();
            let interactive = self.interactive;
            move || interactive.get() && !layout.focus_overlay_open()
        });
        let workspace = self.state.selected_workspace;
        each(
            move || {
                workspace
                    .get()
                    .zip(pane.selected().get())
                    .filter(|(_, item)| {
                        has_body.get() && mount_for(&bodies, &item.kind()).is_some()
                    })
                    .into_iter()
                    .collect::<Vec<_>>()
            },
            |(workspace, item)| (workspace.clone(), item.clone()),
            move |row, _| {
                let (_, item) = row.get_untracked();
                let body =
                    mount_for(&state, &item.kind()).expect("the registered body for this kind");
                body(state.clone(), item, copy, interactive)
            },
        )
        .into_element()
    }

    fn fallback(&self) -> AnyElement {
        conversation(
            self.state.clone(),
            self.layout.clone(),
            computed(|| false),
            None,
            self.ui_family,
            self.copy,
        )
        .into_element()
    }

    fn fallback_hidden(&self) -> Memo<bool> {
        let state = self.state.clone();
        let interactive = self.interactive;
        let has_body = self.has_body();
        computed(move || !interactive.get() || has_body.get() || state.selected_host().is_some())
    }
}
