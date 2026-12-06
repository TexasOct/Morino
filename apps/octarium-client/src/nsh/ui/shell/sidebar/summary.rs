//! Workspace display facts. Registry membership does not grant observation authority.
use std::{collections::HashMap, path::PathBuf};

use octarium_api::{WorkspaceKey, observe::summary::Activity as MemberActivity};
use octarium_i18n::message::MessageId;
use octarium_ui_git::reader::GitPresence;
use octarium_ui_theme::{brand::AgentMark, style::StatusLight};

use super::binding::Mode;
use crate::nsh::window::model::{Model, WorkspaceRow};

/// The three states a workspace row shows, in the same grammar as a session
/// tab. Daemon liveness, connection state and finished work are not statuses:
/// an unobserved workspace is normal until it reports otherwise, and a
/// workspace whose sessions completed is normal again.
pub(super) fn status(model: &Model, key: &WorkspaceKey) -> StatusLight {
    match model.member_activity.get(key).map(|row| row.activity) {
        Some(MemberActivity::Error) => StatusLight::Error,
        // A turn blocked on the user is still open, so attention keeps the
        // running light rather than a fourth, warning-tone state.
        Some(MemberActivity::NeedsAttention | MemberActivity::Active) => StatusLight::Running,
        Some(MemberActivity::Completed | MemberActivity::Idle | MemberActivity::Unknown) | None => {
            StatusLight::Normal
        }
    }
}

/// Errors first, then running, then normal: the group headings read failure,
/// work in progress, quiet. Display order only.
pub(super) fn rank(status: StatusLight) -> u8 {
    match status {
        StatusLight::Error => 0,
        StatusLight::Running => 1,
        StatusLight::Done => 2,
        StatusLight::Normal => 3,
    }
}

pub(super) const fn message(status: StatusLight) -> MessageId {
    match status {
        StatusLight::Error => MessageId::NavigatorStatusError,
        StatusLight::Running => MessageId::NavigatorStatusRunning,
        StatusLight::Done => MessageId::NavigatorStatusDone,
        StatusLight::Normal => MessageId::NavigatorStatusNormal,
    }
}

#[derive(Clone, PartialEq)]
pub(super) struct GitFacts {
    pub(super) branch: Option<String>,
    pub(super) worktree: PathBuf,
    pub(super) linked_worktree: bool,
}

impl GitFacts {
    pub(super) fn observed(model: &Model) -> Option<(&WorkspaceKey, Self)> {
        let scope = model.git.scope.as_ref()?;
        if !matches!(model.git.presence, GitPresence::Repository) {
            return None;
        }
        let overview = model.git.overview.as_ref()?;
        let repository = overview.repository()?;
        let status = overview.status()?;
        let service = model.registry_service.as_ref()?;
        if !model.connected
            || scope.request != model.request
            || model.registry_request != Some(model.request)
            || model.selected.as_ref() != Some(&scope.workspace)
            || scope.workspace.backend != service.backend
        {
            return None;
        }
        Some((
            &scope.workspace,
            Self {
                branch: status.head.branch.clone(),
                worktree: repository.worktree_root.clone(),
                linked_worktree: repository.git_directory != repository.common_directory,
            },
        ))
    }
}

#[derive(Clone, PartialEq)]
pub(super) struct Summary {
    pub(super) daemon: String,
    pub(super) host_index: usize,
    pub(super) project: Option<String>,
    pub(super) project_title: String,
    pub(super) git: Option<GitFacts>,
    pub(super) agents: Vec<&'static AgentMark>,
    pub(super) status: StatusLight,
}

impl Summary {
    pub(super) fn for_workspace(
        model: &Model,
        row: &WorkspaceRow,
        git: &HashMap<WorkspaceKey, GitFacts>,
        agents: &HashMap<WorkspaceKey, Vec<&'static AgentMark>>,
        mode: Mode,
        valid: bool,
        light: Option<StatusLight>,
    ) -> Self {
        let daemon = model
            .registry_service
            .as_ref()
            .filter(|service| service.backend == row.key.backend)
            .and(model.server_hostname.as_ref())
            .cloned()
            .unwrap_or_else(|| row.key.backend.as_str().to_owned());
        let host_index = model
            .daemons
            .iter()
            .position(|d| {
                d.service
                    .as_ref()
                    .is_some_and(|service| service.backend == row.key.backend)
            })
            .unwrap_or(0);
        let fallback_git = model.workspace_git.get(&row.key).map(|item| GitFacts {
            branch: item.branch.clone(),
            worktree: item.worktree.clone(),
            linked_worktree: item.linked_worktree,
        });
        Self {
            daemon,
            host_index,
            project: (mode == Mode::Activity).then(|| row.project.clone()),
            project_title: row.project.clone(),
            git: valid
                .then(|| git.get(&row.key).cloned().or(fallback_git))
                .flatten(),
            agents: if valid {
                agents.get(&row.key).cloned().unwrap_or_default()
            } else {
                Vec::new()
            },
            // Identity validity decides whether this row's facts are admitted,
            // never whether its daemon happens to be reachable.
            status: if valid {
                light.unwrap_or_else(|| status(model, &row.key))
            } else {
                StatusLight::Normal
            },
        }
    }
}
