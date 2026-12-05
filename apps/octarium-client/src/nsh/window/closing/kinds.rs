//! Close admission per built-in native kind. The queue, polling and settlement
//! stay in `closing`; this file is the only place that knows how a session,
//! file or terminal is asked to close.
use octarium_api::WorkspaceKey;
use octarium_ui_sessions::controller::closing::{CloseIntent, ClosedSession};
use octarium_ui_surface::window::close::{CloseHandle, CloseOrder, ClosePromptItem};

use octarium_ui_surface::window::close::CloseKind;

use crate::{
    nsh::window::{
        ViewState,
        model::Model,
        pane::{
            item::PaneItem,
            placement::{ResourceIdentity, ResourcePlacementId},
        },
    },
    runtime::Connection,
};

type CloseAdmit =
    fn(&Connection, u64, &WorkspaceKey, &ResourceIdentity) -> Result<Option<CloseHandle>, String>;
type Settle = fn(&ViewState, &ResourcePlacementId);

/// A kind's consent, summary and execution share registration, not state.
pub(crate) struct CloseBehavior {
    pub(crate) requirement: fn(&ViewState, &PaneItem) -> CloseKind,
    pub(crate) summary: fn(&ViewState, Option<&[PaneItem]>) -> Option<ClosePromptItem>,
    pub(crate) admit: CloseAdmit,
    pub(crate) confirms: fn(&ViewState, &Model, &ResourceIdentity) -> bool,
    pub(crate) settle_selection: Option<Settle>,
    pub(crate) settle_host: Option<Settle>,
    pub(crate) order: CloseOrder,
    pub(crate) checkpoint: bool,
}

pub(crate) const SESSION_CLOSE: CloseBehavior = CloseBehavior {
    requirement: session_requirement,
    summary: session_summary,
    admit: session,
    confirms: confirms_session,
    settle_selection: Some(session_selection),
    settle_host: Some(session_host),
    order: CloseOrder::Process,
    checkpoint: false,
};

pub(crate) const TERMINAL_CLOSE: CloseBehavior = CloseBehavior {
    requirement: terminal_requirement,
    summary: terminal_summary,
    admit: terminal,
    confirms: confirms_terminal,
    settle_selection: None,
    settle_host: None,
    order: CloseOrder::Process,
    checkpoint: true,
};

pub(crate) const FILE_CLOSE: CloseBehavior = CloseBehavior {
    requirement: file_requirement,
    summary: file_summary,
    admit: file,
    confirms: confirms_file,
    settle_selection: None,
    settle_host: None,
    order: CloseOrder::Decision,
    checkpoint: false,
};

fn closed_session(identity: &ResourceIdentity) -> Option<ClosedSession<'_>> {
    let ResourceIdentity::Session {
        key,
        incarnation,
        generation,
        authority_request,
        service,
        ..
    } = identity
    else {
        return None;
    };
    Some(ClosedSession {
        key,
        incarnation: *incarnation,
        generation: *generation,
        request: *authority_request,
        service: service.as_ref(),
    })
}

fn confirms_session(_: &ViewState, model: &Model, identity: &ResourceIdentity) -> bool {
    let ResourceIdentity::Session { revision, .. } = identity else {
        return false;
    };
    closed_session(identity).is_some_and(|session| {
        session.confirms(
            *revision,
            model.request,
            model.service.as_ref(),
            &model.sessions,
        )
    })
}

fn confirms_file(state: &ViewState, model: &Model, identity: &ResourceIdentity) -> bool {
    let ResourceIdentity::File { file, incarnation } = identity else {
        return false;
    };
    model
        .selected
        .as_ref()
        .and_then(|workspace| state.file_editor(workspace))
        .is_some_and(|editor| {
            octarium_ui_files::editor::confirms_close(&editor, file, *incarnation)
        })
}

fn confirms_terminal(state: &ViewState, _: &Model, identity: &ResourceIdentity) -> bool {
    let ResourceIdentity::Terminal { binding_request } = identity else {
        return false;
    };
    state
        .connection
        .as_ref()
        .and_then(|connection| connection.retained_terminal(*binding_request))
        .map(|binding| binding.request)
        .or_else(|| {
            state
                .terminal_mounts
                .projections()
                .with_untracked(|projection| {
                    projection
                        .get(binding_request)
                        .map(|binding| binding.request)
                })
        })
        == Some(*binding_request)
}

fn session_selection(leaf: &ViewState, resource: &ResourcePlacementId) {
    let Some(session) = closed_session(&resource.identity) else {
        return;
    };
    let clear = leaf.model.with_untracked(|model| {
        session.clears_selection(
            model.selected.as_ref(),
            model.request,
            model.service.as_ref(),
            &model.sessions,
            leaf.selected.get_untracked().as_ref(),
        )
    });
    if clear {
        leaf.selected.set(None);
        leaf.primary_surface.set(true);
    }
}

fn session_host(view: &ViewState, resource: &ResourcePlacementId) {
    let Some(session) = closed_session(&resource.identity) else {
        return;
    };
    let retire = view.placements.with_untracked(|placements| {
        session.retires_host(placements.resources.keys().filter_map(|known| {
            if known.workspace != resource.workspace {
                return None;
            }
            let ResourceIdentity::Session {
                key, incarnation, ..
            } = &known.identity
            else {
                return None;
            };
            Some((key, *incarnation, known.same_close_owner(resource)))
        }))
    });
    if retire {
        view.close_session_host(session.key, session.incarnation);
    }
}

fn session(
    connection: &Connection,
    _id: u64,
    workspace: &WorkspaceKey,
    identity: &ResourceIdentity,
) -> Result<Option<CloseHandle>, String> {
    let ResourceIdentity::Session {
        key,
        incarnation,
        generation,
        authority_request,
        service,
        ..
    } = identity
    else {
        return Err("Session close identity mismatch".into());
    };
    let (intent, handle) = CloseIntent::capture(
        workspace.clone(),
        key.clone(),
        *incarnation,
        *generation,
        *authority_request,
        service.clone(),
    )?;
    connection.close_session(intent)?;
    Ok(Some(handle))
}

fn file(
    connection: &Connection,
    _id: u64,
    workspace: &WorkspaceKey,
    identity: &ResourceIdentity,
) -> Result<Option<CloseHandle>, String> {
    let ResourceIdentity::File { file, incarnation } = identity else {
        return Err("File close identity mismatch".into());
    };
    let editor = connection
        .editor(workspace)
        .ok_or("File owner is unavailable")?;
    octarium_ui_files::editor::register_close(editor, file.to_owned(), *incarnation).map(Some)
}

fn terminal(
    connection: &Connection,
    id: u64,
    _workspace: &WorkspaceKey,
    identity: &ResourceIdentity,
) -> Result<Option<CloseHandle>, String> {
    let ResourceIdentity::Terminal { binding_request } = identity else {
        return Err("Terminal close identity mismatch".into());
    };
    let binding = connection
        .retained_terminal(*binding_request)
        .ok_or("Terminal owner is unavailable")?;
    binding.close(id)
}

fn window_terminals(state: &ViewState) -> octarium_ui_terminal::view::CloseSnapshot {
    let controllers = state.connection.as_ref().and_then(|connection| {
        connection.terminal_bindings().map(|bindings| {
            bindings
                .iter()
                .map(|binding| octarium_ui_terminal::view::ControllerSnapshot {
                    state: binding.controller.latest().map(|view| view.state),
                    generation: binding.controller.generation(),
                })
                .collect::<Vec<_>>()
        })
    });
    match controllers {
        Some(controllers) => octarium_ui_terminal::view::CloseSnapshot {
            tabs: Vec::new(),
            controllers,
        },
        None => octarium_ui_terminal::view::CloseSnapshot {
            tabs: state
                .terminal_mounts
                .projections()
                .with_untracked(|projection| {
                    projection
                        .values()
                        .map(|entry| entry.state.get_untracked())
                        .collect()
                }),
            controllers: Vec::new(),
        },
    }
}

fn window_documents(state: &ViewState) -> Vec<bool> {
    if let Some(editors) = state
        .connection
        .as_ref()
        .and_then(|connection| connection.retained_editors())
    {
        editors
            .iter()
            .flat_map(|editor| {
                let view = editor.view();
                view.documents
                    .iter()
                    .map(|document| document.dirty)
                    .collect::<Vec<_>>()
            })
            .collect()
    } else {
        #[cfg(test)]
        {
            state
                .fixture_editors
                .borrow()
                .values()
                .flat_map(|editor| {
                    let view = editor.view();
                    view.documents
                        .iter()
                        .map(|document| document.dirty)
                        .collect::<Vec<_>>()
                })
                .collect()
        }
        #[cfg(not(test))]
        {
            Vec::new()
        }
    }
}

fn file_label(state: &ViewState) -> Option<octarium_ui_files::view::editor::FileTabLabel> {
    state
        .model
        .with_untracked(|model| model.selected.clone())
        .and_then(|workspace| state.file_editor(&workspace))
        .and_then(|editor| octarium_ui_files::view::editor::file_tab_label(&editor.view()))
}

fn session_requirement(state: &ViewState, item: &PaneItem) -> CloseKind {
    let Some(key) = item.as_session() else {
        return CloseKind::Direct;
    };
    let saved = state.saved_session_tab_labels.get_untracked();
    let cached = saved
        .as_ref()
        .filter(|(workspace, _)| workspace == &key.workspace)
        .and_then(|(_, labels)| labels.get(&key.session.0))
        .cloned();
    state.model.with_untracked(|model| {
        let title = model.session_tab_label(key, cached.as_ref()).0;
        let runtime = model
            .sessions
            .iter()
            .find(|row| &row.key == key)
            .map(|row| &row.state);
        octarium_ui_sessions::tab::SessionTab::close_kind_for(runtime, &title)
    })
}

fn session_summary(state: &ViewState, pane: Option<&[PaneItem]>) -> Option<ClosePromptItem> {
    use octarium_ui_sessions::tab::{CloseSnapshot, close_summary};
    state.model.with_untracked(|model| {
        let states = match pane {
            Some(items) => items
                .iter()
                .filter_map(PaneItem::as_session)
                .filter_map(|key| model.sessions.iter().find(|row| &row.key == key))
                .map(|row| row.state.clone())
                .collect(),
            None => model.sessions.iter().map(|row| row.state.clone()).collect(),
        };
        close_summary(&CloseSnapshot { states })
    })
}

fn terminal_requirement(state: &ViewState, item: &PaneItem) -> CloseKind {
    let Some(request) = item.as_terminal() else {
        return CloseKind::Direct;
    };
    let projection = state
        .terminal_mounts
        .projections()
        .with_untracked(|projection| projection.get(&request).cloned());
    octarium_ui_terminal::view::close_kind(projection.as_ref(), || {
        let binding = state.connection.as_ref()?.retained_terminal(request)?;
        binding.controller.latest().map(|view| view.state)
    })
}

fn terminal_summary(state: &ViewState, pane: Option<&[PaneItem]>) -> Option<ClosePromptItem> {
    use octarium_ui_terminal::view::{CloseSnapshot, close_summary};
    let snapshot = match pane {
        Some(items) => CloseSnapshot {
            tabs: state
                .terminal_mounts
                .projections()
                .with_untracked(|projection| {
                    items
                        .iter()
                        .filter_map(PaneItem::as_terminal)
                        .filter_map(|request| projection.get(&request))
                        .map(|entry| entry.state.get_untracked())
                        .collect()
                }),
            controllers: Vec::new(),
        },
        None => window_terminals(state),
    };
    close_summary(&snapshot)
}

fn file_requirement(state: &ViewState, item: &PaneItem) -> CloseKind {
    let Some(file) = item.as_file() else {
        return CloseKind::Direct;
    };
    octarium_ui_files::view::files::FileTab {
        file,
        label: file_label(state),
        connected: state.connection.is_some(),
        copy: None,
    }
    .close_kind()
}

fn file_summary(state: &ViewState, pane: Option<&[PaneItem]>) -> Option<ClosePromptItem> {
    use octarium_ui_files::view::files::{CloseSnapshot, close_summary};
    let documents = match pane {
        Some(items) => {
            let dirty = file_label(state).is_some_and(|label| label.dirty);
            state.model.with_untracked(|model| {
                items
                    .iter()
                    .map(|item| {
                        dirty
                            && item
                                .as_file()
                                .is_some_and(|file| model.active_file.as_ref() == Some(file))
                    })
                    .collect()
            })
        }
        None => window_documents(state),
    };
    close_summary(&CloseSnapshot { documents })
}
