//! Saved tab payloads dispatched through the registered tab kinds.
use std::rc::Rc;

use octarium_api::WorkspaceKey;
use octarium_domain::SessionId;
use octarium_domain::workspace::{SessionTabLabels, WorkspacePanelPayload};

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
    encode: |_, _, _, item, _, _| octarium_ui_files::window::save_file_tab(item),
    decode: |_, workspace, payload, unopened| {
        octarium_ui_files::window::restore_file_tab(workspace, payload, unopened)
            .ok_or_else(unsupported)
    },
};

pub(super) const BROWSER: Codec = Codec {
    kind: "browser",
    accepts: |payload| matches!(payload, WorkspacePanelPayload::Browser { .. }),
    encode: |state, _, workspace, item, _, _| state.browser_window().save_tab(workspace, item),
    decode: |_, _, payload, _| {
        octarium_ui_browser::window::restore_browser_tab(payload).ok_or_else(unsupported)
    },
};

pub(super) const GIT: Codec = Codec {
    kind: "git",
    accepts: |payload| matches!(payload, WorkspacePanelPayload::Git),
    encode: |_, _, workspace, item, _, _| {
        octarium_ui_git::view::git::tab::GitTab::save_item(item, workspace)
    },
    decode: |_, workspace, payload, _| {
        octarium_ui_git::view::git::tab::GitTab::restore_item(workspace, payload)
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
        let terminal = state
            .connection
            .as_ref()?
            .feature::<crate::nsh::window::TerminalHandle>();
        octarium_ui_terminal::window::save_terminal_tab(terminal, item)
    },
    decode: |state, workspace, payload, _| {
        let terminal = state
            .connection
            .as_ref()
            .and_then(|connection| connection.feature::<crate::nsh::window::TerminalHandle>());
        state.model.with_untracked(|model| {
            let (request, _, service) = model
                .workspace_observation()
                .filter(|(_, selected, _)| *selected == workspace)
                .ok_or("Terminal workspace observation unavailable")?;
            octarium_ui_terminal::window::restore_terminal_tab(
                terminal,
                request,
                workspace,
                service,
                payload,
            )?
            .ok_or_else(unsupported)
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
    state.sessions_window().remember_tab_labels(workspace, labels);
}

/// The saved labels for `workspace`, when the window still holds them.
pub(crate) fn saved_labels(
    state: &ViewState,
    workspace: &WorkspaceKey,
) -> Option<Rc<SessionTabLabels>> {
    state.sessions_window().saved_tab_labels(workspace)
}

/// Session tabs the reader explicitly closed, sorted and deduplicated.
pub(crate) fn closed_session_tab_ids(
    state: &ViewState,
    workspace: &WorkspaceKey,
) -> Vec<SessionId> {
    state
        .closed_tabs
        .with_untracked(|closed| octarium_ui_sessions::tab::saved::closed_session_tab_ids(closed, workspace))
}

/// Restore the explicit-close memory of a saved layout.
pub(crate) fn restore_closed_tabs(state: &ViewState, workspace: &WorkspaceKey, ids: &[SessionId]) {
    state.closed_tabs.update(|closed| {
        octarium_ui_sessions::tab::saved::restore_closed_session_tabs(closed, workspace, ids);
    });
}
