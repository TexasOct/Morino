//! Git as a surface plugin: registers the right drawer and tiling panel
//! descriptors, worker demand ledger, tab presentation, and navigation
//! admission. All UI rendering lives in `plugins/git/views/` via `morino-ui-git/native`.

use std::rc::Rc;

use morino_api::{BackendId, WorkspaceKey, git::GitCommitTarget};
use morino_domain::workspace::{SyncedTabKey, WorkspaceId};
use morino_plugin_sdk::i18n::message::UiText;
use morino_ui_surface::{
    frame::close::{CloseJob, CloseKind},
    plugin::{
        AddMenuEntry, AddMenuIcon, AddMenuSection, DemandHandle, DemandKey, DrawerSpec,
        DrawerWidthRange, HostBridge, HostCommand, MorinoPlugin, MountMode, PanelDescriptor,
        PanelInstance, PanelProvider, PlacementHint, PluginRegistry, ResourceKey, SurfaceSlot,
        TabPresentation, fixed_width_policy,
    },
};
use nsh_core::prelude::{AnyElement, IntoElement, Memo, Styled, computed, view};

mod state;
pub(crate) mod worker;

pub use state::{GitState, GitStore};
pub(crate) use worker::GitBindingHandle;
use worker::{SharedState, shared_state};

use crate::{pane::GitPaneView, reader::GitScope};

/// The drawer id.
pub const GIT_DRAWER_KIND: &str = "morino.git";

/// The tiling panel kind.
pub const GIT_KIND: &str = "git";

/// Installs the Git feature. The plugin owns its shared frame state.
#[derive(Default)]
pub struct GitPlugin {
    state: SharedState,
}

impl GitPlugin {
    pub fn new() -> Self {
        crate::i18n::register();
        Self::default()
    }
}

impl MorinoPlugin for GitPlugin {
    fn id(&self) -> &'static str {
        GIT_DRAWER_KIND
    }

    fn register(&self, registry: &mut PluginRegistry) {
        let state = self.state.clone();
        registry
            .register_provider(Rc::new(GitDrawerProvider {
                state: state.clone(),
            }))
            .expect("the Git drawer kind is registered once");
        registry
            .register_provider(Rc::new(GitTilingProvider { state }))
            .expect("the Git tiling kind is registered once");
    }
}

struct GitDrawerProvider {
    state: SharedState,
}

impl PanelProvider for GitDrawerProvider {
    fn descriptor(&self) -> PanelDescriptor {
        PanelDescriptor::new(GIT_DRAWER_KIND, SurfaceSlot::RightDrawer, MountMode::Inline)
            .with_drawer(
                DrawerSpec::new(
                    GIT_DRAWER_KIND,
                    crate::i18n::GitMessage::GitDrawerTitle,
                    "git",
                    20,
                )
                .with_width_policy(fixed_width_policy(DrawerWidthRange::new(
                    320.0, 288.0, 480.0,
                ))),
            )
    }

    fn merge_key(&self, _resource: &ResourceKey) -> Option<String> {
        Some("git.drawer".to_owned())
    }

    fn instantiate(&self, resource: ResourceKey, host: HostBridge) -> Box<dyn PanelInstance> {
        let binding = shared_state(&self.state);
        let state = binding.state.clone();
        let demand = host.declare_demand(
            DemandKey::new("git_overview", resource.key.clone()),
            computed(|| true),
        );
        let title: Memo<String> = computed(|| "Git".to_owned());
        let dirty: Memo<bool> = computed(|| false);
        Box::new(GitInstance {
            state,
            workspace: None,
            host,
            title,
            dirty,
            _demand: demand,
        })
    }
}

struct GitTilingProvider {
    state: SharedState,
}

impl PanelProvider for GitTilingProvider {
    fn descriptor(&self) -> PanelDescriptor {
        PanelDescriptor::new(GIT_KIND, SurfaceSlot::Tiling, MountMode::Inline)
            .persisted(true)
            .requires_backend(true)
            .close_order_weight(40)
            .listed_in_sidebar(true)
            .with_icon("git")
    }

    fn merge_key(&self, resource: &ResourceKey) -> Option<String> {
        Some(resource.key.clone())
    }

    fn accepts_persisted(
        &self,
        resource: &ResourceKey,
        workspace_scope: Option<&str>,
        _label: Option<&str>,
    ) -> bool {
        if let (Ok(resource_ws), Some(scope_raw)) = (
            serde_json::from_str::<WorkspaceKey>(&resource.key),
            workspace_scope,
        ) && let Ok(target_ws) = serde_json::from_str::<WorkspaceKey>(scope_raw)
        {
            return resource_ws == target_ws;
        }
        true
    }

    fn resource_for_synced_tab(
        &self,
        workspace: &WorkspaceKey,
        key: &SyncedTabKey,
    ) -> Option<ResourceKey> {
        matches!(key, SyncedTabKey::Git).then(|| {
            ResourceKey::new(
                GIT_KIND,
                serde_json::to_string(workspace).unwrap_or_default(),
            )
        })
    }

    fn synced_tab_for_resource(
        &self,
        workspace: &WorkspaceKey,
        resource: &ResourceKey,
    ) -> Option<SyncedTabKey> {
        let ws = serde_json::from_str::<WorkspaceKey>(&resource.key).ok()?;
        (ws == *workspace).then_some(SyncedTabKey::Git)
    }

    fn add_menu_entries(&self, host: &HostBridge) -> Vec<AddMenuEntry> {
        if host
            .snapshot
            .active_resource
            .get_untracked()
            .is_some_and(|resource| resource.kind == GIT_KIND)
        {
            return Vec::new();
        }
        let ready = host.snapshot.connected.get_untracked()
            && self
                .state
                .get()
                .is_some_and(|binding| binding.state.scope().is_some());
        vec![AddMenuEntry {
            id: "open-git",
            section: AddMenuSection::Primary,
            order: 20,
            icon: AddMenuIcon::Named("git"),
            label: UiText::verbatim("Git"),
            disabled: !ready,
        }]
    }

    fn invoke_add_menu(&self, id: &'static str, placement: PlacementHint, host: HostBridge) {
        if id != "open-git" || !host.snapshot.connected.get_untracked() {
            return;
        }
        let Some(binding) = self.state.get().cloned() else {
            return;
        };
        let Some(scope) = binding.state.scope() else {
            return;
        };
        if let Some(source) = host
            .snapshot
            .active_resource
            .get_untracked()
            .filter(|resource| resource.kind != GIT_KIND)
        {
            binding
                .state
                .remember_source(scope.workspace.clone(), source);
        }
        let key = serde_json::to_string(&scope.workspace).unwrap_or_default();
        host.dispatch(HostCommand::OpenPanel {
            slot: SurfaceSlot::Tiling,
            resource: ResourceKey::new(GIT_KIND, key),
            placement,
        });
    }

    fn instantiate(&self, resource: ResourceKey, host: HostBridge) -> Box<dyn PanelInstance> {
        let binding = shared_state(&self.state);
        let state = binding.state.clone();
        let workspace = workspace_of(&resource, &state);
        let demand = host.declare_demand(
            DemandKey::new("git_overview", resource.key.clone()),
            computed(|| true),
        );
        let title: Memo<String> = computed(|| "Git".to_owned());
        let dirty: Memo<bool> = computed(|| false);
        Box::new(GitInstance {
            state,
            workspace: Some(workspace),
            host,
            title,
            dirty,
            _demand: demand,
        })
    }
}

fn workspace_of(resource: &ResourceKey, state: &GitState) -> WorkspaceKey {
    if let Ok(workspace) = serde_json::from_str::<WorkspaceKey>(&resource.key) {
        return workspace;
    }
    if let Some(scope) = state.scope() {
        return scope.workspace;
    }
    WorkspaceKey {
        backend: BackendId::parse("local").expect("a backend id is a non-empty name"),
        workspace: WorkspaceId::new(),
    }
}

struct GitInstance {
    state: Rc<GitState>,
    workspace: Option<WorkspaceKey>,
    host: HostBridge,
    title: Memo<String>,
    dirty: Memo<bool>,
    _demand: DemandHandle,
}

impl PanelInstance for GitInstance {
    fn mount(&self) -> AnyElement {
        // Real UI is rendered in TSX via `plugins/git/views/`.
        view().flex_1().into_element()
    }

    fn header_leading(&self) -> Option<AnyElement> {
        // Rendered by TSX `renderHeaderLeading`.
        None
    }

    fn header_badge(&self) -> Option<AnyElement> {
        // Rendered by TSX `renderHeaderActions`.
        None
    }

    fn tab_presentation(&self) -> Option<TabPresentation> {
        let _ = self.workspace.as_ref()?;
        Some(TabPresentation {
            title: self.title,
            close_title: self.title,
            accessibility: self.title,
            dirty: self.dirty,
            decoration: Rc::new(|| morino_ui_kit::style::icon("git").into_element()),
        })
    }

    fn close_kind(&self) -> CloseKind {
        CloseKind::Direct
    }

    fn begin_close(&self) -> Result<Option<Box<dyn CloseJob>>, String> {
        if let Some(workspace) = &self.workspace
            && let Some(source) = self.state.source_for(workspace)
            && self
                .host
                .snapshot
                .placements
                .get_untracked()
                .iter()
                .any(|(resource, _)| resource == &source)
        {
            self.host.dispatch(HostCommand::FocusPanel(source));
        }
        Ok(None)
    }
}

/// Apply a commit/graph navigation to the feature-owned pane state for this
/// workspace. Selection survives switching to graph/topology and workspace
/// layout restores; only a different workspace, service or repository is
/// refused.
pub(crate) fn admit_pane_navigation(
    state: &GitState,
    scope: &GitScope,
    target: Option<GitCommitTarget>,
) -> bool {
    let view = state.view();
    if view
        .scope
        .as_ref()
        .is_none_or(|current| current.workspace != scope.workspace)
    {
        return false;
    }
    if let Some(target) = &target
        && !view.knows_commit(target)
        && !view.target_authority_matches(target)
    {
        return false;
    }
    if let Some(target) = target {
        let graph = view.graph.as_ref();
        state.panes.update(&scope.workspace, |pane| {
            if pane.selected.as_ref() != Some(&target) {
                pane.selected = Some(target.clone());
                pane.files.history = None;
            }
            pane.view = GitPaneView::Graph;
            let filtered = pane.graph_filter.branch.is_some()
                || pane.graph_filter.search.is_some()
                || pane.graph_filter.first_parent
                || pane.graph_filter.has_structured_filters();
            let hidden = graph.is_some_and(|page| !page.value.commits.contains(&target.commit));
            if filtered && hidden {
                pane.graph_filter = Default::default();
            }
        });
    }
    true
}

#[cfg(test)]
mod tests;
