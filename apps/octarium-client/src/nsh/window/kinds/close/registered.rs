//! Register consent, summaries, admission and settlement for each native kind.
use octarium_api::WorkspaceKey;
use octarium_ui_surface::window::close::{CloseHandle, CloseKind, CloseOrder, ClosePromptItem};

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

pub(crate) type CloseBehavior =
    octarium_ui_window::kinds::CloseBehavior<ViewState, Connection, Model>;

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

fn confirms_session(_: &ViewState, model: &Model, identity: &ResourceIdentity) -> bool {
    octarium_ui_sessions::window::confirms_session_close(
        identity,
        model.request,
        model.service.as_ref(),
        &model.sessions,
    )
}

fn confirms_file(state: &ViewState, model: &Model, identity: &ResourceIdentity) -> bool {
    model
        .selected
        .as_ref()
        .and_then(|workspace| state.file_editor(workspace))
        .is_some_and(|editor| octarium_ui_files::window::confirms_file_close(&editor, identity))
}

fn confirms_terminal(state: &ViewState, _: &Model, identity: &ResourceIdentity) -> bool {
    let terminal = state
        .connection
        .as_ref()
        .and_then(|connection| connection.feature::<crate::nsh::window::TerminalHandle>());
    state
        .terminal_window()
        .mounts
        .projections()
        .with_untracked(|projections| {
            octarium_ui_terminal::window::confirms_terminal_close(terminal, projections, identity)
        })
}

fn session_selection(leaf: &ViewState, resource: &ResourcePlacementId) {
    let Some(session) = octarium_ui_sessions::window::closed_session(&resource.identity) else {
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
    let retire = view.placements.with_untracked(|placements| {
        octarium_ui_sessions::window::should_retire_session_host(resource, placements)
            .map(|closed| (closed.key.clone(), closed.incarnation))
    });
    if let Some((key, incarnation)) = retire {
        view.close_session_host(&key, incarnation);
    }
}

fn session(
    connection: &Connection,
    _id: u64,
    workspace: &WorkspaceKey,
    identity: &ResourceIdentity,
) -> Result<Option<CloseHandle>, String> {
    let sessions = connection
        .feature::<crate::nsh::window::SessionsHandle>()
        .ok_or("Session owner is unavailable")?;
    octarium_ui_sessions::window::admit_session_close(sessions, workspace, identity)
}

fn file(
    connection: &Connection,
    _id: u64,
    workspace: &WorkspaceKey,
    identity: &ResourceIdentity,
) -> Result<Option<CloseHandle>, String> {
    let files = connection
        .feature::<crate::nsh::window::FilesHandle>()
        .ok_or("File owner is unavailable")?;
    octarium_ui_files::window::admit_file_close(files, workspace, identity)
}

fn terminal(
    connection: &Connection,
    id: u64,
    _workspace: &WorkspaceKey,
    identity: &ResourceIdentity,
) -> Result<Option<CloseHandle>, String> {
    let terminal = connection
        .feature::<crate::nsh::window::TerminalHandle>()
        .ok_or("Terminal owner is unavailable")?;
    octarium_ui_terminal::window::admit_terminal_close(terminal, id, identity)
}

fn window_documents(state: &ViewState) -> Vec<octarium_ui_files::editor::Editor> {
    let editors = state
        .connection
        .as_ref()
        .and_then(|connection| connection.feature::<crate::nsh::window::FilesHandle>())
        .and_then(|files| files.retained_editors());
    #[cfg(test)]
    return editors.unwrap_or_else(|| state.fixture_editors.borrow().values().cloned().collect());
    #[cfg(not(test))]
    editors.unwrap_or_default()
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
    let saved = state
        .sessions_window()
        .saved_session_tab_labels
        .get_untracked();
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
    state.model.with_untracked(|model| {
        octarium_ui_sessions::window::session_close_summary(pane, &model.sessions)
    })
}

fn terminal_requirement(state: &ViewState, item: &PaneItem) -> CloseKind {
    let terminal = state
        .connection
        .as_ref()
        .and_then(|connection| connection.feature::<crate::nsh::window::TerminalHandle>());
    state
        .terminal_window()
        .mounts
        .projections()
        .with_untracked(|projections| {
            octarium_ui_terminal::window::terminal_close_requirement(item, terminal, projections)
        })
}

fn terminal_summary(state: &ViewState, pane: Option<&[PaneItem]>) -> Option<ClosePromptItem> {
    let terminal = state
        .connection
        .as_ref()
        .and_then(|connection| connection.feature::<crate::nsh::window::TerminalHandle>());
    state
        .terminal_window()
        .mounts
        .projections()
        .with_untracked(|projections| {
            octarium_ui_terminal::window::terminal_close_summary(pane, terminal, projections)
        })
}

fn file_requirement(state: &ViewState, item: &PaneItem) -> CloseKind {
    octarium_ui_files::window::file_close_requirement(
        item,
        file_label(state),
        state.connection.is_some(),
    )
}

fn file_summary(state: &ViewState, pane: Option<&[PaneItem]>) -> Option<ClosePromptItem> {
    let label = file_label(state);
    let active_file = state
        .model
        .with_untracked(|model| model.active_file.clone());
    let retained_editors = if pane.is_none() {
        window_documents(state)
    } else {
        Vec::new()
    };
    octarium_ui_files::window::file_close_summary(
        pane,
        active_file.as_ref(),
        label,
        &retained_editors,
    )
}
