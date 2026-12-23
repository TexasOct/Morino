//! Explicit registry actions from the sidebar: add projects (starting empty)
//! and directly create default workspaces with an initial session.
use std::rc::Rc;

use nsh_core::prelude::*;
use octarium_api::BackendId;
use octarium_domain::workspace::ProjectId;
use octarium_i18n::message::MessageId;
use octarium_ui_kit::{
    button::{ButtonSize, ButtonTone, button, toolbar_icon_button, with_availability},
    menu::tooltip,
    style::{
        self, ColorRole, ModernStyled, SurfaceRole, dimension, shape, space, typography, weight,
    },
};

pub(in crate::nsh) use super::add_dialog::{AddProjectModal, add_project_modal};
use crate::nsh::{
    app::{Locale, tr},
    shell::ShellState,
};

/// Direct per-project `+` button: creates a default-named workspace under
/// `project` and queues an initial session once observed.
pub(in crate::nsh) fn create(
    state: ShellState,
    copy: Locale,
    backend: Option<BackendId>,
    project: ProjectId,
) -> impl IntoElement {
    let model = state.link.model;
    let pending = signal(false);
    let target = project.clone();
    let available_backend = backend.clone();
    let available = computed(move || {
        model.with(|m| m.project_create_scope(available_backend.as_ref(), &target))
    });
    let disabled_state = state.clone();
    let unavailable = computed(move || pending.get() || available.get().is_none());
    view()
        .tooltip(tooltip(move || tr(copy, MessageId::NavigatorNewWorkspace)))
        .child(with_availability(
            toolbar_icon_button("plus", dimension::SIDEBAR_ROW_ACTION)
                .accessibility_label(move || {
                    Some(tr(copy, MessageId::NavigatorNewWorkspace).into())
                })
                .disabled(move || unavailable.get() || disabled_state.blocked())
                .on_press(move || {
                    state.create_default_workspace(
                        backend.clone(),
                        project.clone(),
                        tr(copy, MessageId::WorkspaceCreateTitle),
                        Some(pending),
                    );
                }),
            unavailable,
        ))
}

/// Top sidebar toolbar action to add a project folder (which starts empty).
pub(in crate::nsh) fn add_project_button(
    state: ShellState,
    host_filter: ReadSignal<Option<String>>,
    copy: Locale,
    on_added: Rc<dyn Fn()>,
) -> impl IntoElement {
    let model = state.link.model;
    let compact = state.compact;
    let add_project = use_context::<AddProjectModal>().expect("add project modal state");
    let has_connected = computed(move || {
        model.with(|m| {
            m.daemons.iter().any(|d| d.connected && d.service.is_some())
                || (m.daemons.is_empty() && m.connected && m.registry_service.is_some())
        })
    });
    let blocked_state = state.clone();
    let disabled = computed(move || blocked_state.blocked() || !has_connected.get());
    view()
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .tooltip(tooltip(move || {
            tr(copy, MessageId::NavigatorAddProjectFolder)
        }))
        .child(
            button(ButtonTone::Ghost, ButtonSize::Compact)
                .test_id("sidebar-add-project")
                .modern_type(typography::WORKSPACE)
                .font_weight(weight::MEDIUM)
                .h(px(dimension::TITLEBAR_ACTION))
                .min_h(px(dimension::TITLEBAR_ACTION))
                .rounded(px(shape::CONTROL))
                .hover(|s| {
                    s.bg(style::wash_surface())
                        .text_color(style::color(ColorRole::Text))
                })
                .style_when(
                    move || compact.get(),
                    |s| {
                        s.h(px(dimension::MOBILE_DIALOG_ACTION))
                            .min_h(px(dimension::MOBILE_DIALOG_ACTION))
                            .px(px(space::MD))
                            .gap(px(space::SM))
                            .modern_type(typography::MOBILE_SEGMENT)
                            .bg(style::surface_fill(SurfaceRole::Card))
                    },
                )
                .min_w(px(0.0))
                .flex_shrink(1.0)
                .disabled_style(|s| s.opacity(1.0))
                .accessibility_label(move || Some(tr(copy, MessageId::NavigatorAddProject).into()))
                .disabled(move || disabled.get())
                .on_press(move || {
                    if state.blocked() {
                        return;
                    }
                    let preferred = host_filter.get_untracked();
                    add_project.open(&state, preferred, on_added.clone());
                })
                .child(
                    style::adaptive_icon(
                        "folder-plus",
                        dimension::COMPACT_ICON,
                        dimension::MOBILE_ICON_MD,
                    )
                    .accessibility_elements_hidden(true),
                )
                .child(
                    text(move || tr(copy, MessageId::NavigatorAddProject))
                        .min_w(px(0.0))
                        .truncate(),
                ),
        )
}

#[cfg(test)]
mod tests {
    use octarium_api::{BackendId, ServiceId};
    use octarium_ui_workspace::snapshot::Snapshot;

    #[test]
    fn registration_requires_a_verified_local_registry() {
        let mut m = Snapshot::connecting(1);
        let service = ServiceId {
            backend: BackendId::parse("local").unwrap(),
            epoch: 2,
        };
        m.connected = true;
        m.registry_service = Some(service.clone());
        m.registry_request = Some(1);
        assert_eq!(m.current_registry_scope(), Some((1, service)));
        m.request += 1;
        assert!(m.current_registry_scope().is_none());
    }
}
