mod client_store;
mod coordinator;
mod schema;
mod split;
mod store;
mod validation;
use std::{
    cell::Cell,
    fs,
    path::{Path, PathBuf},
    rc::Rc,
    time::{Duration, Instant},
};

use octarium_client_store::dock::{
    NavigatorMode, PanelSnapshot, PanelSnapshotInfo, TAB_PANEL_NAME, WorkspaceSnapshot,
    WorkspaceSnapshotAdapter, encode_panel_snapshot,
};
use octarium_domain::{
    SessionId,
    settings::appearance::{AppearancePreference, ThemePreset},
    workspace::{
        IdentityError, ProjectId, ProjectMetadata, RestorePathError, RestoredPathStatus,
        WorkspaceFileId, WorkspaceId, WorkspacePanelPayload, WorkspaceRestoreResolver,
    },
};
use tempfile::tempdir;

use super::{
    metadata::validation::{MAX_DESCRIPTION_BYTES, MAX_NAME_BYTES, MAX_PROJECTS, MAX_WORKSPACES},
    *,
};
use crate::workspaces::registry::ProjectIdExt as _;

#[derive(Debug)]
struct FakeResolver {
    id: WorkspaceId,
    root: PathBuf,
}

impl FakeResolver {
    fn new(root: &Path) -> Self {
        Self {
            id: WorkspaceId::new(),
            root: root.canonicalize().unwrap(),
        }
    }

    fn for_state(state: &UiStateV3) -> Self {
        let id = state.active_workspace.clone().unwrap();
        Self {
            root: state.snapshots[&id].workspace_root.clone(),
            id,
        }
    }

    fn for_workspace(root: &Path, id: WorkspaceId) -> Self {
        Self {
            root: root.canonicalize().unwrap(),
            id,
        }
    }
}

impl WorkspaceRestoreResolver for FakeResolver {
    fn workspace_root(&self) -> &Path {
        &self.root
    }

    fn workspace_identity(&self) -> Result<WorkspaceId, IdentityError> {
        Ok(self.id.clone())
    }

    fn canonical_file_identity(
        &self,
        path: &WorkspaceFileId,
    ) -> Result<WorkspaceFileId, RestorePathError> {
        Ok(path.clone())
    }

    fn restored_path_status(
        &self,
        path: &WorkspaceFileId,
    ) -> Result<RestoredPathStatus, RestorePathError> {
        if path.as_path() == Path::new("escape/missing") {
            Err(RestorePathError::Denied)
        } else {
            Ok(RestoredPathStatus::Missing)
        }
    }
}

fn state_for(root: &Path) -> UiStateV3 {
    let mut state = UiStateV3::default();
    let id = add_workspace(&mut state, root);
    state.select_workspace(Some(id)).unwrap();
    state
}

/// A selected workspace carrying a tab group, navigator geometry, and an
/// expanded directory so restore round trips can assert whole-layout parity.
fn laid_out_state_for(root: &Path) -> UiStateV3 {
    let mut state = state_for(root);
    let resolver = FakeResolver::for_state(&state);
    let mut snapshot = WorkspaceSnapshot::empty(&resolver).unwrap();
    snapshot.dock.center.children = vec![PanelSnapshot {
        panel_name: TAB_PANEL_NAME.to_owned(),
        children: vec![
            encode_panel_snapshot(&WorkspacePanelPayload::Session(SessionId::new("restored"))),
            encode_panel_snapshot(&WorkspacePanelPayload::File(
                WorkspaceFileId::new("src/main.rs").unwrap(),
            )),
        ],
        info: PanelSnapshotInfo::Tabs { active_index: 1 },
    }];
    snapshot.dock.center.info = PanelSnapshotInfo::Stack {
        sizes: vec![400.0],
        axis: 0,
    };
    snapshot.navigator_mode = NavigatorMode::Files;
    snapshot.navigator_width = 360.0;
    snapshot.navigator_visible = false;
    snapshot.expanded_paths = vec![WorkspaceFileId::new("src").unwrap()];
    state
        .assign_session(&resolver.id, SessionId::new("restored"))
        .unwrap();
    state.update_snapshot(snapshot).unwrap();
    state
}

fn add_workspace(state: &mut UiStateV3, root: &Path) -> WorkspaceId {
    let project = ProjectMetadata {
        id: ProjectId::from_canonical_root(root).unwrap(),
        display_name: "Project".into(),
        description: None,
    };
    let project_id = project.id.clone();
    state.register_project(project).unwrap();
    state
        .create_workspace(&project_id, "Default".into())
        .unwrap()
}
