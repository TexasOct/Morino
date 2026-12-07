//! Saved tab payloads dispatched through the registered tab kinds.
use std::rc::Rc;

use octarium_api::{SessionKey, WorkspaceKey};
use octarium_domain::SessionId;
use octarium_domain::workspace::{SessionTabLabels, WorkspacePanelPayload};
use octarium_ui_git::view::git::tab::GitPaneItem;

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

/// One built-in kind's saved tab: which payload it owns and how to map it.
pub(super) struct Codec {
    kind: &'static str,
    accepts: fn(&WorkspacePanelPayload) -> bool,
    encode: Encode,
    decode: Decode,
}

/// Every built-in kind's codec, in registration order.
const CODECS: &[Codec] = &[SESSION, TERMINAL, FILE, BROWSER, GIT];

fn codec_for(kind: &str) -> Option<&'static Codec> {
    CODECS.iter().find(|codec| codec.kind == kind)
}

pub(crate) fn encode(
    state: &ViewState,
    model: &Model,
    workspace: &WorkspaceKey,
    item: &PaneItem,
    saved: Option<&SessionTabLabels>,
    labels: &mut SessionTabLabels,
) -> Option<WorkspacePanelPayload> {
    (codec_for(item.kind())?.encode)(state, model, workspace, item, saved, labels)
}

pub(crate) fn decode(
    state: &ViewState,
    workspace: &WorkspaceKey,
    payload: WorkspacePanelPayload,
    unopened: &mut UnopenedFiles,
) -> Result<PaneItem, String> {
    let codec = CODECS
        .iter()
        .find(|codec| (codec.accepts)(&payload))
        .ok_or_else(unsupported)?;
    (codec.decode)(state, workspace, payload, unopened)
}

fn unsupported() -> String {
    "Saved desktop contains unsupported tabs; original layout retained".into()
}

pub(super) const SESSION: Codec = Codec {
    kind: "session",
    accepts: |payload| matches!(payload, WorkspacePanelPayload::Session(_)),
    encode: |_, model, workspace, item, saved, labels| {
        let key = item.as_session()?;
        let cached = saved.and_then(|labels| labels.get(&key.session.0));
        model
            .session_tab_facts(key, cached)
            .saved_tab(key, workspace, labels)
    },
    decode: |_, workspace, payload, _| {
        octarium_ui_sessions::tab::saved::restore_saved_tab(workspace, payload)
            .map(PaneItem::session)
            .ok_or_else(unsupported)
    },
};

pub(super) const FILE: Codec = Codec {
    kind: "file",
    accepts: |payload| matches!(payload, WorkspacePanelPayload::File(_)),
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
    kind: "browser",
    accepts: |payload| matches!(payload, WorkspacePanelPayload::Browser { .. }),
    encode: |state, _, workspace, item, _, _| {
        let id = item.as_browser()?;
        let url = state
            .browser_window()
            .urls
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
    kind: "git",
    accepts: |payload| matches!(payload, WorkspacePanelPayload::Git),
    encode: |_, _, workspace, item, _, _| item.as_git()?.save(workspace),
    decode: |_, workspace, payload, _| {
        octarium_ui_git::view::git::tab::GitTab::restore(workspace, payload)
            .map(PaneItem::git_tab)
            .ok_or_else(unsupported)
    },
};

pub(super) const TERMINAL: Codec = Codec {
    kind: "terminal",
    accepts: |payload| {
        matches!(
            payload,
            WorkspacePanelPayload::Terminal(_) | WorkspacePanelPayload::ManagedTerminal { .. }
        )
    },
    encode: |state, _, _, item, _, _| {
        let request = item.as_terminal()?;
        let binding = state
            .connection
            .as_ref()?
            .feature::<crate::nsh::window::TerminalHandle>()?
            .retained(request)?;
        Some(binding.saved().encode())
    },
    decode: |state, workspace, payload, _| {
        let saved = octarium_ui_terminal::binding::SavedTerminal::decode(payload)
            .ok_or_else(unsupported)?;
        let terminal = state
            .connection
            .as_ref()
            .and_then(|connection| connection.feature::<crate::nsh::window::TerminalHandle>())
            .ok_or("Terminal workspace unavailable")?;
        state.model.with_untracked(|model| {
            let (request, _, service) = model
                .workspace_observation()
                .filter(|(_, selected, _)| *selected == workspace)
                .ok_or("Terminal workspace observation unavailable")?;
            let binding = terminal.restore(request, workspace, service, saved)?;
            Ok(PaneItem::terminal(binding.request))
        })
    },
};

/// Retain the latest label map across row-less publications, even before the
/// debounced checkpoint reaches disk.
pub(crate) fn remember_labels(
    state: &ViewState,
    workspace: &WorkspaceKey,
    labels: &SessionTabLabels,
) {
    let saved_labels = state.sessions_window().saved_session_tab_labels;
    let unchanged = saved_labels.with_untracked(|saved| {
        saved
            .as_ref()
            .is_some_and(|(scope, previous)| scope == workspace && previous.as_ref() == labels)
    });
    if !unchanged {
        saved_labels.set(Some((workspace.clone(), Rc::new(labels.clone()))));
    }
}

/// The saved labels for `workspace`, when the window still holds them.
pub(crate) fn saved_labels(
    state: &ViewState,
    workspace: &WorkspaceKey,
) -> Option<Rc<SessionTabLabels>> {
    state
        .sessions_window()
        .saved_session_tab_labels
        .with_untracked(|saved| {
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
