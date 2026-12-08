//! Project switching, target derivation and agent labelling for the draft.

use super::*;

pub(super) fn choose_project(
    state: &ViewState,
    selected_project: Signal<Option<(BackendId, ProjectId)>>,
    target: Signal<Option<WorkspaceDraftTarget>>,
    dirty: Signal<bool>,
    project: ProjectRow,
    service: &ServiceId,
) -> bool {
    if !state.model.with_untracked(|model| {
        model
            .draft_projects(service)
            .is_some_and(|rows| rows.iter().any(|row| row.id == project.id))
    }) {
        return false;
    }
    let backend = service.backend.clone();
    // Persist the explicit project choice immediately, not only after settings
    // discovery succeeds; an unavailable backend then cannot leave the old
    // project in the saved payload.
    let next = target
        .get_untracked()
        .map(|prior| retarget(prior, backend.clone(), project.id.clone()));
    dirty.set(true);
    selected_project.set(Some((backend, project.id)));
    target.set(next);
    true
}

pub(super) use octarium_ui_sessions::window::draft::{agent_label, default_target, retarget};
