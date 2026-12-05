//! Saved tab payloads dispatched through the registered tab kinds.
use std::rc::Rc;

use octarium_api::{SessionKey, WorkspaceKey};
use octarium_domain::SessionId;
use octarium_domain::workspace::{SessionTabLabel, SessionTabLabels, WorkspacePanelPayload};

use crate::nsh::window::{ViewState, model::Model, pane::item::PaneItem};

type UnopenedFiles =
    std::collections::HashSet<(WorkspaceKey, octarium_domain::workspace::WorkspaceFileId)>;

type Encode = fn(
    &ViewState,
    &Model,
    &WorkspaceKey,
    &PaneItem,
    Option<&SessionTabLabels>,
    &mut SessionTabLabels,
) -> Option<WorkspacePanelPayload>;
type Decode = fn(
    &ViewState,
    &WorkspaceKey,
    WorkspacePanelPayload,
    &mut UnopenedFiles,
) -> Result<PaneItem, String>;

pub(super) struct Codec {
    encode: Encode,
    decode: Decode,
}

pub(crate) fn encode(
    state: &ViewState,
    model: &Model,
    workspace: &WorkspaceKey,
    item: &PaneItem,
    saved: Option<&SessionTabLabels>,
    labels: &mut SessionTabLabels,
) -> Option<WorkspacePanelPayload> {
    (super::behavior(item.kind())?.codec.encode)(state, model, workspace, item, saved, labels)
}

pub(crate) fn decode(
    state: &ViewState,
    workspace: &WorkspaceKey,
    payload: WorkspacePanelPayload,
    unopened: &mut UnopenedFiles,
) -> Result<PaneItem, String> {
    let kind = match &payload {
        WorkspacePanelPayload::Session(_) => "session",
        WorkspacePanelPayload::File(_) => "file",
        WorkspacePanelPayload::Git => "git",
        WorkspacePanelPayload::Browser { .. } => "browser",
        WorkspacePanelPayload::Terminal(_) | WorkspacePanelPayload::ManagedTerminal { .. } => {
            "terminal"
        }
        _ => return Err(unsupported()),
    };
    let codec = &super::behavior(kind).ok_or_else(unsupported)?.codec;
    (codec.decode)(state, workspace, payload, unopened)
}

fn unsupported() -> String {
    "Saved desktop contains unsupported tabs; original layout retained".into()
}

pub(super) const SESSION: Codec = Codec {
    encode: |_, model, workspace, item, saved, labels| {
        let key = item.as_session()?;
        if &key.workspace != workspace {
            return None;
        }
        let cached = saved.and_then(|labels| labels.get(&key.session.0));
        let (title, agent) = model.session_tab_label(key, cached);
        // The saved label predates the key and only carries adapted agents.
        let agent = agent.and_then(|mark| mark.adapted);
        if let Some(label) = SessionTabLabel::new(&title, agent) {
            labels.insert(key.session.0.clone(), label);
        }
        Some(WorkspacePanelPayload::Session(key.session.clone()))
    },
    decode: |_, workspace, payload, _| {
        let WorkspacePanelPayload::Session(session) = payload else {
            return Err(unsupported());
        };
        Ok(PaneItem::session(SessionKey {
            workspace: workspace.clone(),
            session,
        }))
    },
};

pub(super) const FILE: Codec = Codec {
    encode: |_, _, _, item, _, _| {
        item.as_file()
            .map(octarium_ui_files::editor::restore::saved_tab)
    },
    decode: |_, workspace, payload, unopened| {
        let WorkspacePanelPayload::File(file) = payload else {
            return Err(unsupported());
        };
        unopened.insert((workspace.clone(), file.clone()));
        Ok(PaneItem::file(file))
    },
};

pub(super) const BROWSER: Codec = Codec {
    encode: |state, _, workspace, item, _, _| {
        let id = item.as_browser()?;
        let url = state
            .browser_urls
            .with_untracked(|urls| urls.get(&(workspace.clone(), id.clone())).cloned());
        Some(WorkspacePanelPayload::Browser {
            id: id.clone(),
            url,
        })
    },
    decode: |_, _, payload, _| {
        let WorkspacePanelPayload::Browser { id, .. } = payload else {
            return Err(unsupported());
        };
        Ok(PaneItem::browser(id))
    },
};

pub(super) const GIT: Codec = Codec {
    encode: |_, _, workspace, item, _, _| {
        (item.as_git()?.workspace() == workspace).then_some(WorkspacePanelPayload::Git)
    },
    decode: |_, workspace, payload, _| {
        if !matches!(payload, WorkspacePanelPayload::Git) {
            return Err(unsupported());
        }
        Ok(PaneItem::git_graph(workspace.clone()))
    },
};

pub(super) const TERMINAL: Codec = Codec {
    encode: |state, _, _, item, _, _| {
        let request = item.as_terminal()?;
        let binding = state.connection.as_ref()?.retained_terminal(request)?;
        let id = binding.scope.terminal().clone();
        let restore = binding.agent_intent.map(|intent| {
            match binding
                .controller
                .latest()
                .and_then(|view| view.resume_selection.clone())
            {
                Some(locator) => intent.with_locator(locator),
                None => intent,
            }
        });
        Some(match restore {
            Some(restore) => WorkspacePanelPayload::ManagedTerminal { id, restore },
            None => WorkspacePanelPayload::Terminal(id),
        })
    },
    decode: |state, _, payload, _| {
        let connection = state
            .connection
            .as_ref()
            .ok_or("Terminal workspace unavailable")?;
        let binding = match payload {
            WorkspacePanelPayload::Terminal(id) => connection.ensure_terminal(id)?,
            WorkspacePanelPayload::ManagedTerminal { id, restore } => {
                connection.ensure_managed_terminal(id, restore)?
            }
            _ => return Err(unsupported()),
        };
        Ok(PaneItem::terminal(binding.request))
    },
};

/// Retain the latest label map across row-less publications, even before the
/// debounced checkpoint reaches disk.
pub(crate) fn remember_labels(
    state: &ViewState,
    workspace: &WorkspaceKey,
    labels: &SessionTabLabels,
) {
    let unchanged = state.saved_session_tab_labels.with_untracked(|saved| {
        saved
            .as_ref()
            .is_some_and(|(scope, previous)| scope == workspace && previous.as_ref() == labels)
    });
    if !unchanged {
        state
            .saved_session_tab_labels
            .set(Some((workspace.clone(), Rc::new(labels.clone()))));
    }
}

/// The saved labels for `workspace`, when the window still holds them.
pub(crate) fn saved_labels(
    state: &ViewState,
    workspace: &WorkspaceKey,
) -> Option<Rc<SessionTabLabels>> {
    state.saved_session_tab_labels.with_untracked(|saved| {
        saved
            .as_ref()
            .filter(|(scope, _)| scope == workspace)
            .map(|(_, labels)| labels.clone())
    })
}

/// Session tabs the reader explicitly closed, sorted and deduplicated.
pub(crate) fn closed_session_tab_ids(
    state: &ViewState,
    workspace: &WorkspaceKey,
) -> Vec<SessionId> {
    let mut ids: Vec<_> = state.closed_tabs.with_untracked(|closed| {
        closed
            .iter()
            .filter(|(key, _)| key == workspace)
            .filter_map(|(_, item)| item.as_session().map(|session| session.session.clone()))
            .collect()
    });
    ids.sort_by(|a, b| a.0.cmp(&b.0));
    ids.dedup();
    ids
}

/// Restore the explicit-close memory of a saved layout.
pub(crate) fn restore_closed_tabs(state: &ViewState, workspace: &WorkspaceKey, ids: &[SessionId]) {
    state.closed_tabs.update(|closed| {
        closed.retain(|(key, _)| key != workspace);
        closed.extend(ids.iter().map(|session| {
            (
                workspace.clone(),
                PaneItem::session(SessionKey {
                    workspace: workspace.clone(),
                    session: session.clone(),
                }),
            )
        }));
    });
}
