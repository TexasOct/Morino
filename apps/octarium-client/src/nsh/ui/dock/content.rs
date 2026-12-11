//! Connect retained workspace content to the window's placement and focus state.
use crate::nsh::window::FilesHandle;
use crate::nsh::window::feature_states;
use std::{cell::RefCell, rc::Rc};

use nsh_core::prelude::*;
use octarium_ui_files::view::editor::FileDock;
use octarium_ui_sessions::window::SessionDock;
use octarium_ui_syntax::service::SyntaxService;
use octarium_ui_window::dock::tiling::Projection;

use crate::nsh::{
    framework::host::NativeClips,
    ui::{conversation::conversation_reading, shell::layout::Layout},
    window::{FocusTarget, ViewState},
};

type Copy = ReadSignal<Rc<RefCell<octarium_i18n::I18n>>>;

pub(in crate::nsh::ui) struct ContentStyle {
    pub file_family: Memo<String>,
    pub ui_family: Memo<Option<String>>,
    pub copy: Copy,
    pub syntax: Option<SyntaxService>,
}

/// Append directly to the Dock so the content shares the pane and overlay z-order.
pub(in crate::nsh::ui) fn mount(
    dock: View,
    state: ViewState,
    projection: Memo<Projection>,
    workspace_visible: Memo<bool>,
    layout: Layout,
    style: ContentStyle,
) -> View {
    let state = Rc::new(state);
    let clip_guard: Rc<dyn Fn() -> Box<dyn std::any::Any>> = {
        let clips = NativeClips::capture();
        Rc::new(move || Box::new(clips.enter()))
    };
    let primary_surface = {
        let state = state.clone();
        Rc::new(move |leaf: octarium_ui_window::dock::tiling::LeafId| {
            state.for_leaf(leaf.0).primary_surface.get()
        })
    };
    let activate = {
        let state = state.clone();
        Rc::new(move |leaf: octarium_ui_window::dock::tiling::LeafId| {
            state.for_leaf(leaf.0).activate()
        })
    };
    let compact_editor = layout.compact_editor();
    let files = FileDock {
        editors: {
            let connection = state.connection.clone();
            Rc::new(move || {
                connection
                    .as_ref()?
                    .feature::<FilesHandle>()?
                    .retained_editors()
            })
        },
        composing: feature_states().files().window().composing,
        line_jump: feature_states().files().window().line_jump,
        projection,
        placements: state.placements,
        workspace_visible,
        header_visible: computed(move || !compact_editor.get()),
        family: style.file_family,
        copy: style.copy,
        syntax: style.syntax,
        selected_workspace: {
            let state = state.clone();
            Rc::new(move || state.model.with(|model| model.selected.clone()))
        },
        primary_surface: primary_surface.clone(),
        request: {
            let state = state.clone();
            Rc::new(move || state.model.with(|model| model.request))
        },
        active_editor: {
            Rc::new(move |workspace| feature_states().files().host().active_editor(workspace))
        },
        register_focus: {
            let state = state.clone();
            Rc::new(move |key, focus| {
                state.register_content_focus(
                    key.workspace.clone(),
                    octarium_ui_files::plugin::kernel::item(
                        key.workspace.clone(),
                        key.file.clone(),
                    ),
                    FocusTarget::Editor,
                    focus,
                );
            })
        },
        observe_focus: {
            let state = state.clone();
            Rc::new(move |key| {
                state.observe_content_focus(
                    &key.workspace,
                    &octarium_ui_files::plugin::kernel::item(
                        key.workspace.clone(),
                        key.file.clone(),
                    ),
                    FocusTarget::Editor,
                )
            })
        },
        activate: activate.clone(),
        select: {
            let state = state.clone();
            Rc::new(move |leaf, key| state.for_leaf(leaf.0).select_file(key.file.clone()))
        },
    };
    let sessions = SessionDock {
        instances: feature_states().sessions().instances,
        hosts: feature_states().sessions().hosts,
        projection,
        workspace_visible,
        host_leaf: {
            let state = state.clone();
            Rc::new(move |id| state.host_leaf(id))
        },
        placements: state.placements,
        primary_surface: {
            let state = state.clone();
            Rc::new(move |leaf| state.for_leaf(leaf.0).primary_surface.get())
        },
        focus_first: {
            let state = state.clone();
            Rc::new(move |hosts| {
                if let Some(host) = hosts.iter().find(|host| state.can_focus_host(host)) {
                    state.focus_host(host);
                }
            })
        },
        native_clip_guard: clip_guard,
        reading: Box::new(move |key, hosts, reading_visible, visible| {
            let mut layout = layout.clone();
            layout.conversation_visible = visible;
            conversation_reading(
                (*state).clone(),
                layout,
                reading_visible,
                hosts,
                Some(key),
                style.ui_family,
                style.copy,
            )
            .into_element()
        }),
    };
    let mut layers = octarium_ui_window::dock::retained::DockLayers::new();
    layers.register(files).register(sessions);
    layers.mount(dock)
}
