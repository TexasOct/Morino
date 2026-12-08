//! Connect retained workspace content to the window's placement and focus state.
use std::{cell::RefCell, rc::Rc};

use nsh_core::prelude::*;
use octarium_ui_window::dock::tiling::Projection;

use octarium_ui_files::view::editor::FileDock;
use octarium_ui_sessions::window::SessionDock;
use octarium_ui_syntax::service::SyntaxService;
use octarium_ui_terminal::view::{TerminalDock, TerminalDockActions, TerminalFocus, TerminalFont};

use crate::nsh::{
    framework::host::NativeClips,
    ui::{conversation::conversation_reading, notifications::Notifications, shell::layout::Layout},
    window::{
        FilesHandle, FocusTarget, TerminalHandle, ViewState,
        model::Status,
        pane::{item::PaneItem, projection::Pane},
    },
};

type Copy = ReadSignal<Rc<RefCell<octarium_i18n::I18n>>>;

pub(in crate::nsh::ui) struct ContentStyle {
    pub file_family: Memo<String>,
    pub ui_family: Memo<Option<String>>,
    pub terminal_font: Memo<TerminalFont>,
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
        composing: state.files_window().composing,
        line_jump: state.files_window().line_jump,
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
            let state = state.clone();
            Rc::new(move |workspace| {
                let editor = state.file_editor(workspace)?;
                let scope = state.model.with(|model| model.files.scope.clone())?;
                Some((editor, scope))
            })
        },
        register_focus: {
            let state = state.clone();
            Rc::new(move |key, focus| {
                state.register_content_focus(
                    key.workspace.clone(),
                    PaneItem::file(key.file.clone()),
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
                    &PaneItem::file(key.file.clone()),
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
    let occlusion = use_context::<octarium_ui_theme::occlusion::Occlusion>();
    let notifications =
        use_context::<Notifications>().expect("retained terminals require the window toast host");
    let terminals = TerminalDock {
        bindings: {
            let connection = state.connection.clone();
            Box::new(move || {
                connection
                    .as_ref()?
                    .feature::<TerminalHandle>()?
                    .active_bindings()
            })
        },
        mounts: state.terminal_window().mounts,
        geometry: projection,
        placements: state.placements,
        workspace_visible,
        compact: layout.compact,
        font: style.terminal_font,
        copy: style.copy,
        observation: {
            let state = state.clone();
            Rc::new(move || {
                state.model.with(|model| {
                    if !model.connected {
                        octarium_ui_terminal::view::Observation::Disconnected
                    } else if matches!(model.status, Status::Observing) {
                        match model.selected.clone() {
                            Some(workspace) => octarium_ui_terminal::view::Observation::Observing {
                                workspace,
                                request: model.request,
                            },
                            None => octarium_ui_terminal::view::Observation::Pending,
                        }
                    } else {
                        octarium_ui_terminal::view::Observation::Pending
                    }
                })
            })
        },
        primary_surface,
        has_leaf: {
            let state = state.clone();
            Rc::new(move |leaf| state.topology.with(|tree| tree.contains(leaf)))
        },
        activate,
        native_clip_guard: clip_guard.clone(),
        actions: {
            let state = state.clone();
            Rc::new(move |workspace, request| {
                let register = state.clone();
                let registered = workspace.clone();
                let observe = state.clone();
                let observed = workspace.clone();
                let focused = state.clone();
                let focused_workspace = workspace.clone();
                let content = state.clone();
                let input = state.clone();
                let files = state.clone();
                let file_workspace = workspace.clone();
                let exit = state.clone();
                TerminalDockActions {
                    focus: TerminalFocus {
                        register: Rc::new(move |focus| {
                            register.register_content_focus(
                                registered.clone(),
                                PaneItem::terminal(request),
                                FocusTarget::Terminal,
                                focus,
                            )
                        }),
                        focused: Rc::new(move || {
                            observe.observe_content_focus(
                                &observed,
                                &PaneItem::terminal(request),
                                FocusTarget::Terminal,
                            )
                        }),
                        is_focused: Rc::new(move || {
                            focused.focused_content.with(|focused| {
                                focused.as_ref().is_some_and(|(current, focus)| {
                                    current == &focused_workspace
                                        && focus.target == FocusTarget::Terminal
                                })
                            })
                        }),
                        content_focused: Rc::new(move || {
                            content.focused_content.with(|focused| focused.is_some())
                        }),
                    },
                    try_focus: Box::new(move |visible| {
                        input.try_terminal_focus(
                            request,
                            visible && !occlusion.is_some_and(|o| o.blocked()),
                        );
                    }),
                    open_file: Box::new(move |leaf, target| {
                        files.for_leaf(leaf.0).open_file_link(
                            &file_workspace,
                            target,
                            Some(Rc::new(move |message, level| {
                                notifications.publish_at(message, level)
                            })),
                        )
                    }),
                    recover_input: Box::new(move |recovery| {
                        octarium_ui_terminal::window::register_input_recovery_toast(
                            recovery,
                            move |item, content| {
                                notifications.push_persistent(request, item, content);
                            },
                            move |item| notifications.dismiss_persistent(request, item),
                        )
                    }),
                    close_settled: Box::new(move |leaf| {
                        Pane::new(&exit.for_leaf(leaf.0))
                            .close_settled(&PaneItem::terminal(request))
                    }),
                }
            })
        },
    };
    let sessions = SessionDock {
        instances: state.sessions_window().instances,
        hosts: state.sessions_window().hosts,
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
    layers
        .register(files)
        .register(terminals)
        .register(sessions);
    layers.mount(dock)
}
