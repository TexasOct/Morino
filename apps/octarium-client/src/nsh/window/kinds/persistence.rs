//! Persisted payload for each built-in kind: the only place that turns a live
//! tab into its stored form.
use std::rc::Rc;

use octarium_api::{SessionKey, WorkspaceKey};
use octarium_domain::SessionId;
use octarium_domain::workspace::{SessionTabLabel, SessionTabLabels, WorkspacePanelPayload};

use crate::nsh::window::{ViewState, model::Model, pane::item::PaneItem};

/// The stored payload for `item`, filling the session label map on the way.
pub(crate) fn encode(
    state: &ViewState,
    model: &Model,
    workspace: &WorkspaceKey,
    item: &PaneItem,
    saved: Option<&SessionTabLabels>,
    labels: &mut SessionTabLabels,
) -> Option<WorkspacePanelPayload> {
    if let Some(key) = item.as_session() {
        if &key.workspace != workspace {
            return None;
        }
        let cached = saved.and_then(|labels| labels.get(&key.session.0));
        let (title, agent) = model.session_tab_label(key, cached);
        // The saved label predates the key: it only ever carries an adapted
        // agent, never an ACP-only one.
        let agent = agent.and_then(|mark| mark.adapted);
        if let Some(label) = SessionTabLabel::new(&title, agent) {
            labels.insert(key.session.0.clone(), label);
        }
        return Some(WorkspacePanelPayload::Session(key.session.clone()));
    }
    if let Some(file) = item.as_file() {
        return Some(WorkspacePanelPayload::File(file.clone()));
    }
    if let Some(id) = item.as_browser() {
        let url = state
            .browser_urls
            .with_untracked(|urls| urls.get(&(workspace.clone(), id.clone())).cloned());
        return Some(WorkspacePanelPayload::Browser {
            id: id.clone(),
            url,
        });
    }
    if let Some(tab) = item.as_git() {
        return (tab.workspace() == workspace).then_some(WorkspacePanelPayload::Git);
    }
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
}

/// The live tab for one stored payload.
///
/// Unknown kinds are dropped (`Ok(None)`); known kinds this host cannot render
/// still block the restore so the original layout is retained.
pub(crate) fn decode(
    state: &ViewState,
    workspace: &WorkspaceKey,
    decoded: octarium_domain::workspace::DecodedPanelPayload,
    unopened: &mut std::collections::HashSet<(
        WorkspaceKey,
        octarium_domain::workspace::WorkspaceFileId,
    )>,
) -> Result<Option<PaneItem>, String> {
    use octarium_domain::workspace::{DecodedPanelPayload, WorkspacePanelPayload};

    let payload = match decoded {
        DecodedPanelPayload::Unknown { .. } => return Ok(None),
        DecodedPanelPayload::Known(payload) => payload,
    };
    match payload {
        WorkspacePanelPayload::Session(session) => {
            Ok(Some(PaneItem::session(octarium_api::SessionKey {
                workspace: workspace.clone(),
                session,
            })))
        }
        WorkspacePanelPayload::File(file) => {
            unopened.insert((workspace.clone(), file.clone()));
            Ok(Some(PaneItem::file(file)))
        }
        WorkspacePanelPayload::Git => Ok(Some(PaneItem::git_graph(workspace.clone()))),
        WorkspacePanelPayload::Browser { id, .. } => Ok(Some(PaneItem::browser(id))),
        WorkspacePanelPayload::Terminal(terminal) => {
            let binding = state
                .connection
                .as_ref()
                .ok_or("Terminal workspace unavailable")?
                .ensure_terminal(terminal)?;
            Ok(Some(PaneItem::terminal(binding.request)))
        }
        WorkspacePanelPayload::ManagedTerminal { id, restore } => {
            let binding = state
                .connection
                .as_ref()
                .ok_or("Terminal workspace unavailable")?
                .ensure_managed_terminal(id, restore)?;
            Ok(Some(PaneItem::terminal(binding.request)))
        }
        _ => Err("Saved desktop contains unsupported tabs; original layout retained".into()),
    }
}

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
