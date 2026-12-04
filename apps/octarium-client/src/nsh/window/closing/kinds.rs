//! Close admission per built-in native kind. The queue, polling and settlement
//! stay in `closing`; this file is the only place that knows how a session,
//! file or terminal is asked to close.
use octarium_api::WorkspaceKey;
use octarium_ui_files::editor::{CloseStatus, Editor, EditorAction, FileClose};
use octarium_ui_sessions::controller::closing::close_handle;
use octarium_ui_surface::window::close::{
    CloseDecision, CloseHandle, CloseJob, CloseOrder, CloseProgress, ClosePromptItem,
};
use octarium_ui_terminal::controller::TerminalState;

use octarium_ui_surface::window::close::CloseKind;

use crate::{
    nsh::window::{
        ViewState,
        pane::{item::PaneItem, placement::ResourceIdentity},
    },
    runtime::{Connection, TerminalBinding},
};

type CloseAdmit =
    fn(&Connection, u64, &WorkspaceKey, &ResourceIdentity) -> Result<Option<CloseHandle>, String>;

/// A kind's consent, summary and execution share registration, not state.
pub(crate) struct CloseBehavior {
    pub(crate) requirement: fn(&ViewState, &PaneItem) -> CloseKind,
    pub(crate) summary: fn(&ViewState, Option<&[PaneItem]>) -> Option<ClosePromptItem>,
    pub(crate) admit: CloseAdmit,
    pub(crate) order: CloseOrder,
    pub(crate) checkpoint: bool,
}

pub(crate) const SESSION_CLOSE: CloseBehavior = CloseBehavior {
    requirement: session_requirement,
    summary: session_summary,
    admit: session,
    order: CloseOrder::Process,
    checkpoint: false,
};

pub(crate) const TERMINAL_CLOSE: CloseBehavior = CloseBehavior {
    requirement: terminal_requirement,
    summary: terminal_summary,
    admit: terminal,
    order: CloseOrder::Process,
    checkpoint: true,
};

pub(crate) const FILE_CLOSE: CloseBehavior = CloseBehavior {
    requirement: file_requirement,
    summary: file_summary,
    admit: file,
    order: CloseOrder::Decision,
    checkpoint: false,
};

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
    let incarnation = incarnation.ok_or("Session opening is unavailable")?;
    connection
        .close_session(
            workspace.clone(),
            key.clone(),
            incarnation,
            *generation,
            (
                *authority_request,
                service.clone().ok_or("Session service is unavailable")?,
            ),
        )
        .map(|receipt| Some(close_handle(receipt)))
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
    let receipt = editor.close_retained(file.to_owned(), *incarnation)?;
    Ok(Some(CloseHandle::new(FileJob { editor, receipt })))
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
    let generation = binding.controller.generation();
    let state = binding.controller.latest().map(|view| view.state);
    if state == Some(TerminalState::Closed) {
        binding
            .retired
            .store(true, std::sync::atomic::Ordering::Release);
        binding.controller.dispose();
        return Ok(None);
    }
    if generation == 0 && state.is_none_or(|state| state == TerminalState::Idle) {
        // No process was ever admitted. Stop future launch before retiring.
        binding
            .retired
            .store(true, std::sync::atomic::Ordering::Release);
        binding.controller.dispose();
        return Ok(None);
    }
    binding.controller.close(id, generation)?;
    Ok(Some(CloseHandle::new(TerminalJob {
        binding: Box::new(binding),
        request: id,
        generation,
    })))
}

struct FileJob {
    editor: Editor,
    receipt: FileClose,
}
impl CloseJob for FileJob {
    fn poll(&self) -> CloseProgress {
        match self.receipt.status() {
            CloseStatus::Closed => CloseProgress::Closed,
            CloseStatus::Failed(error) => CloseProgress::Failed {
                error,
                unknown: false,
            },
            CloseStatus::Cancelled => CloseProgress::Cancelled,
            CloseStatus::Pending | CloseStatus::DecisionRequired => CloseProgress::Pending,
        }
    }
    fn needs_decision(&self) -> bool {
        self.receipt.status() == CloseStatus::DecisionRequired
    }
    fn decide(&self, decision: CloseDecision) -> Result<(), String> {
        let action = match decision {
            CloseDecision::Save => EditorAction::SaveAndClose,
            CloseDecision::Discard => EditorAction::DiscardAndClose,
            CloseDecision::KeepOpen => EditorAction::CancelClose,
        };
        self.receipt.decide(&self.editor, action)
    }
}

struct TerminalJob {
    binding: Box<TerminalBinding>,
    request: u64,
    generation: u64,
}
impl CloseJob for TerminalJob {
    fn poll(&self) -> CloseProgress {
        match self.binding.controller.receipts().close.filter(|receipt| {
            receipt.request == self.request && receipt.generation == self.generation
        }) {
            None => CloseProgress::Pending,
            Some(receipt) => match receipt.result {
                Ok(()) => {
                    self.binding
                        .retired
                        .store(true, std::sync::atomic::Ordering::Release);
                    CloseProgress::Closed
                }
                Err(error) => CloseProgress::Failed {
                    error,
                    unknown: true,
                },
            },
        }
    }
    fn decide(&self, _: CloseDecision) -> Result<(), String> {
        Err("A terminal close takes no file decision".into())
    }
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
            tabs: state.terminal_projection.with_untracked(|projection| {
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
    octarium_ui_terminal::view::TerminalTab {
        projection: state
            .terminal_projection
            .with_untracked(|projection| projection.get(&request).cloned()),
        agent_kind: None,
        status: None,
        copy: None,
    }
    .close_kind()
}

fn terminal_summary(state: &ViewState, pane: Option<&[PaneItem]>) -> Option<ClosePromptItem> {
    use octarium_ui_terminal::view::{CloseSnapshot, close_summary};
    let snapshot = match pane {
        Some(items) => CloseSnapshot {
            tabs: state.terminal_projection.with_untracked(|projection| {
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
