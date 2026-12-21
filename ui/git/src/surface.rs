//! Git as a surface plugin: the right drawer and the tiling pane.
//!
//! The plugin owns its shared frame state and worker attachment. Every Git
//! instance reads the same state, builds its view-facing services from
//! [`HostBridge`], and talks to the rest of the frame only through commands.

mod state;
mod worker;

use std::{path::Path, rc::Rc};

use nsh_core::prelude::{AnyElement, IntoElement, Memo, Prop, computed, provide_context};
use octarium_api::{WorkspaceKey, git::GitCommitTarget};
use octarium_domain::workspace::WorkspaceId;
use octarium_i18n::message::{MessageId, UiText};
use octarium_ui_kit::{design::FeedbackLevel, style};
use octarium_ui_surface::{
    frame::{
        SplitEdge,
        close::{CloseJob, CloseKind},
    },
    plugin::{
        AddMenuEntry, AddMenuIcon, AddMenuSection, DemandHandle, DemandKey, DrawerSpec,
        DrawerWidthRange, GuardKind, HostBridge, HostCommand, MountMode, OctariumPlugin,
        PanelDescriptor, PanelInstance, PanelProvider, PlacementHint, PluginRegistry, ResourceKey,
        SurfaceSlot, TabPresentation, fixed_width_policy,
    },
};

pub use state::{GitState, GitStore};
use worker::{GitBinding, SharedState, shared_state};

use crate::{
    pane::{GitPaneBinding, GitPaneView},
    reader::{GitIntent, GitScope},
};

use crate::view::{
    GitFeedback, GitLinkState, GitReconnect,
    git::{
        self, GitCopy, GitDockProps, GitWorkspaceOpen, OpenGitBeside, Submit,
        header::GitHeader,
        tiled::{GitTile, Open, OpenGitTile, TileControls},
    },
};

/// The drawer id.
pub const GIT_DRAWER_KIND: &str = "octarium.git";

/// The tiling panel kind.
pub const GIT_KIND: &str = "git";

/// The window-facing services the Git views already consume.
#[derive(Clone)]
pub struct GitViewServices {
    pub connected: Rc<dyn Fn() -> bool>,
    pub link_phase: Memo<octarium_ui_surface::plugin::LinkPhase>,
    pub request_reconnect: Rc<dyn Fn()>,
    pub copy: GitCopy,
    pub active: Rc<dyn Fn() -> Memo<bool>>,
    pub maximized: Rc<dyn Fn() -> Memo<bool>>,
    pub composing: Rc<dyn Fn() -> Memo<bool>>,
    pub blocked: Memo<bool>,
    pub submit: Submit,
    pub open_panel: Rc<dyn Fn(WorkspaceKey)>,
    pub open_worktree: Rc<dyn Fn(&Path)>,
    pub toggle_maximized: Rc<dyn Fn()>,
    pub toast: Rc<dyn Fn(UiText, FeedbackLevel)>,
}

/// Installs the Git feature. The plugin owns its shared frame state.
#[derive(Default)]
pub struct GitPlugin {
    state: SharedState,
}

impl GitPlugin {
    pub fn new() -> Self {
        Self::default()
    }
}

impl OctariumPlugin for GitPlugin {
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
                    MessageId::ShellInspectorGit,
                    "git-branch",
                    20,
                )
                .with_width_policy(fixed_width_policy(DrawerWidthRange::new(
                    360.0, 288.0, 480.0,
                ))),
            )
    }

    fn merge_key(&self, _resource: &ResourceKey) -> Option<String> {
        Some("git.drawer".to_owned())
    }

    fn instantiate(&self, resource: ResourceKey, host: HostBridge) -> Box<dyn PanelInstance> {
        let binding = shared_state(&self.state);
        let state = binding.state.clone();
        // Keep the overview stream warm while this drawer instance stays mounted
        // (switching drawer tabs hides it without closing it). Closing the drawer
        // or switching workspaces drops the instance and releases the demand.
        let demand = host.declare_demand(
            DemandKey::new("git_overview", resource.key.clone()),
            computed(|| true),
        );
        let services = view_services(&host, &binding);
        Box::new(GitInstance {
            state,
            services,
            workspace: None,
            visible: host.snapshot.visible,
            host,
            header: None,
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
            .listed_in_sidebar(true)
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
            icon: AddMenuIcon::Named("git-branch"),
            label: UiText::message(MessageId::GitOpenGitWindow),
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
        // Keep the overview stream warm while the Git tab remains open in this
        // workspace; closing the tab or switching workspaces releases the demand.
        let demand = host.declare_demand(
            DemandKey::new("git_overview", resource.key.clone()),
            computed(|| true),
        );
        let services = view_services(&host, &binding);
        let header = tile_header(&host, &state, &services, &resource, &workspace);
        Box::new(GitInstance {
            state,
            services,
            workspace: Some(workspace),
            visible: host.snapshot.visible,
            host,
            header: Some(header),
            _demand: demand,
        })
    }
}

fn view_services(host: &HostBridge, binding: &GitBinding) -> GitViewServices {
    let state = binding.state.clone();
    let connected = host.snapshot.connected;
    let active = host.snapshot.focused;
    let maximized = host.snapshot.maximized;
    let guards = host.guards().snapshot();
    let composing: Memo<bool> = computed(move || guards.get().is_active(GuardKind::ImeComposition));
    let blocked: Memo<bool> = computed(move || {
        let guards = guards.get();
        guards.is_active(GuardKind::ImeComposition)
            || guards.is_active(GuardKind::NavigationBlock)
            || guards.is_active(GuardKind::ModalConfirm)
    });
    let open_host = host.clone();
    let toggle_host = host.clone();
    let toast_host = host.clone();
    let reconnect_host = host.clone();
    let link_phase = host.snapshot.link_phase;
    let handle = binding.handle.clone();
    let submit: Submit = Rc::new(move |intent: GitIntent| match &handle {
        Some(handle) => handle.submit(intent),
        None => Err("Git worker unavailable".to_owned()),
    });
    let open_worktree = {
        let host = host.clone();
        Rc::new(move |path: &Path| {
            host.dispatch(HostCommand::SwitchWorkspace(
                path.to_string_lossy().into_owned(),
            ));
        })
    };
    GitViewServices {
        connected: Rc::new(move || connected.get()),
        link_phase,
        request_reconnect: Rc::new(move || reconnect_host.dispatch(HostCommand::RequestReconnect)),
        copy: host.snapshot.locale,
        active: Rc::new(move || active),
        maximized: Rc::new(move || maximized),
        composing: Rc::new(move || composing),
        blocked,
        submit,
        open_panel: Rc::new(move |workspace: WorkspaceKey| {
            if let Some(source) = open_host
                .snapshot
                .active_resource
                .get_untracked()
                .filter(|resource| resource.kind != GIT_KIND && resource.kind != GIT_DRAWER_KIND)
            {
                state.remember_source(workspace.clone(), source);
            }
            let key = serde_json::to_string(&workspace).unwrap_or_default();
            open_host.dispatch(HostCommand::OpenPanel {
                slot: SurfaceSlot::Tiling,
                resource: ResourceKey::new(GIT_KIND, key),
                placement: PlacementHint::NewStage,
            });
            open_host.dispatch(HostCommand::CloseDrawer);
        }),
        open_worktree,
        toggle_maximized: Rc::new(move || toggle_host.dispatch(HostCommand::ToggleMaximizeSelf)),
        toast: Rc::new(move |message, level| {
            toast_host.dispatch(HostCommand::ShowToast { message, level });
        }),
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
        backend: octarium_api::BackendId::parse("local").expect("a backend id is a non-empty name"),
        workspace: WorkspaceId::new(),
    }
}

fn tile_header(
    host: &HostBridge,
    state: &Rc<GitState>,
    services: &GitViewServices,
    resource: &ResourceKey,
    workspace: &WorkspaceKey,
) -> GitHeader {
    let bounds = host.snapshot.bounds;
    let width = computed(move || bounds.get().map_or(0.0, |bounds| bounds[2]));
    let summary = {
        let state = state.clone();
        let workspace = workspace.clone();
        computed(move || state.summary_for(&workspace))
    };
    let head = {
        let state = state.clone();
        let workspace = workspace.clone();
        computed(move || {
            let view = state.view();
            view.scope
                .as_ref()
                .filter(|scope| scope.workspace == workspace)
                .and_then(|_| view.displayed_status().map(|status| status.head.clone()))
        })
    };
    let changed_paths = {
        let state = state.clone();
        let workspace = workspace.clone();
        computed(move || {
            let view = state.view();
            view.scope
                .as_ref()
                .filter(|scope| scope.workspace == workspace)?;
            view.displayed_status().map(|status| {
                let mut seen = std::collections::HashSet::new();
                status
                    .paths
                    .iter()
                    .filter(|entry| seen.insert(entry.path.as_bytes()))
                    .count()
            })
        })
    };
    let composing = (services.composing)();
    let activate = {
        let host = host.clone();
        let resource = resource.clone();
        Rc::new(move || host.dispatch(HostCommand::FocusPanel(resource.clone())))
    };
    GitHeader {
        pane: GitPaneBinding::new(workspace.clone(), state.panes.clone()),
        copy: services.copy,
        width,
        summary,
        head,
        changed_paths,
        connected: host.snapshot.connected,
        link_phase: host.snapshot.link_phase,
        composing,
        blocked: services.blocked,
        activate,
    }
}

struct GitInstance {
    state: Rc<GitState>,
    services: GitViewServices,
    /// `Some` for a tiled workspace Git panel, `None` for the right drawer.
    workspace: Option<WorkspaceKey>,
    visible: Memo<bool>,
    host: HostBridge,
    header: Option<GitHeader>,
    _demand: DemandHandle,
}

impl PanelInstance for GitInstance {
    fn mount(&self) -> AnyElement {
        let toast_host = self.host.clone();
        provide_context(GitFeedback(Rc::new(
            move |message: UiText, level: FeedbackLevel| {
                toast_host.dispatch(HostCommand::ShowToast { message, level });
            },
        )));
        provide_context(GitLinkState(self.services.link_phase));
        provide_context(GitReconnect(self.services.request_reconnect.clone()));
        let open_worktree = self.services.open_worktree.clone();
        provide_context(GitWorkspaceOpen(Rc::new(
            move |path: std::path::PathBuf| {
                open_worktree(&path);
                Ok(())
            },
        )));
        let Some(workspace) = self.workspace.clone() else {
            return self.drawer();
        };
        let tile = self.tile(&workspace);
        dock_props(
            self.state.clone(),
            self.services.clone(),
            self.services.copy,
            tile,
            workspace,
            (self.services.active)(),
            (self.services.maximized)(),
            (self.services.composing)(),
        )
        .mount()
    }

    fn header_leading(&self) -> Option<AnyElement> {
        let header = self.header.clone()?;
        Some(crate::view::git::header::leading(header))
    }

    fn header_badge(&self) -> Option<AnyElement> {
        let header = self.header.clone()?;
        Some(crate::view::git::header::badge(header))
    }

    fn tab_presentation(&self) -> Option<TabPresentation> {
        let workspace = self.workspace.clone()?;
        let state = self.state.clone();
        let title: Memo<String> = computed(move || {
            let scope = state.scope();
            let pane = state.panes.state(&workspace);
            git::tab::tab_parts(&pane, scope.as_ref()).title
        });
        Some(TabPresentation {
            title,
            close_title: title,
            accessibility: title,
            dirty: computed(|| false),
            decoration: Rc::new(|| style::icon("git-branch").into_element()),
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

impl GitInstance {
    fn tile(&self, workspace: &WorkspaceKey) -> Memo<Option<GitTile>> {
        let workspace = workspace.clone();
        let state = self.state.clone();
        computed(move || {
            let scope = state.scope()?;
            if scope.workspace != workspace {
                return None;
            }
            let pane = state.panes.state(&workspace);
            Some(GitTile {
                scope,
                target: pane.selected,
            })
        })
    }

    /// The drawer body: the standing Git panel, not a pane card.
    fn drawer(&self) -> AnyElement {
        provide_context(OpenGitTile(opener(
            self.state.clone(),
            self.services.clone(),
        )));
        provide_context(OpenGitBeside(beside_opener(
            self.state.clone(),
            self.services.clone(),
            self.host.clone(),
        )));
        let model = {
            let state = self.state.clone();
            Prop::bind(move || state.view())
        };
        let blocked = self.services.blocked;
        git::git_panel_localized(
            model,
            self.services.submit.clone(),
            blocked,
            self.visible,
            self.services.copy,
        )
        .into_element()
    }
}

/// Apply a commit/graph navigation to the feature-owned pane state for this
/// workspace. Selection survives switching to graph/topology and workspace
/// layout restores; only a different workspace, service or repository is
/// refused.
fn admit_pane_navigation(
    state: &GitState,
    scope: &crate::reader::GitScope,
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
    // Re-entering an already open Git pane only focuses it. It keeps the
    // current view, selection, filter and expansion instead of resetting.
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

fn opener(state: Rc<GitState>, services: GitViewServices) -> Open {
    let connected = services.connected.clone();
    let open = services.open_panel.clone();
    let toast = services.toast.clone();
    Rc::new(move |scope, target| {
        if !connected() {
            return;
        }
        let before = state.panes.state(&scope.workspace).graph_filter;
        if admit_pane_navigation(&state, &scope, target.clone()) {
            if target.is_some() && before != state.panes.state(&scope.workspace).graph_filter {
                toast(
                    UiText::message(MessageId::GitFilterClearedToLocate),
                    FeedbackLevel::Info,
                );
            }
            open(scope.workspace);
        }
    })
}

fn beside_opener(
    state: Rc<GitState>,
    services: GitViewServices,
    host: HostBridge,
) -> Rc<dyn Fn(GitScope, Option<GitCommitTarget>) -> Result<(), UiText>> {
    let connected = services.connected.clone();
    Rc::new(move |scope, target| {
        if !connected() {
            return Err(UiText::message(MessageId::GitUnavailable));
        }
        if !admit_pane_navigation(&state, &scope, target) {
            return Err(UiText::message(MessageId::GitStale));
        }
        let placements = host.snapshot.placements.get_untracked();
        let tucked = host.snapshot.tucked_resources.get_untracked();
        let remembered = state.source_for(&scope.workspace);
        let source = host
            .snapshot
            .active_resource
            .get_untracked()
            .filter(|resource| {
                resource.kind != GIT_KIND
                    && resource.kind != GIT_DRAWER_KIND
                    && placements.iter().any(|(known, _)| known == resource)
            })
            .or_else(|| {
                remembered
                    .clone()
                    .filter(|resource| placements.iter().any(|(known, _)| known == resource))
            })
            .ok_or_else(|| {
                if remembered.is_some() {
                    UiText::message(MessageId::GitSourceGone)
                } else {
                    UiText::message(MessageId::GitNoSource)
                }
            })?;
        if tucked.contains(&source) {
            return Err(UiText::message(MessageId::GitSourceTucked));
        }
        let key = serde_json::to_string(&scope.workspace).unwrap_or_default();
        let git = ResourceKey::new(GIT_KIND, key);
        state.remember_source(scope.workspace.clone(), source.clone());
        if placements.iter().any(|(resource, _)| resource == &git) {
            host.dispatch(HostCommand::CombineIntoSplit {
                source: git,
                target: source,
                edge: SplitEdge::Right,
            });
        } else {
            host.dispatch(HostCommand::FocusPanel(source));
            host.dispatch(HostCommand::OpenPanel {
                slot: SurfaceSlot::Tiling,
                resource: git,
                placement: PlacementHint::SplitRight,
            });
        }
        host.dispatch(HostCommand::CloseDrawer);
        Ok(())
    })
}

#[allow(clippy::too_many_arguments)]
fn dock_props(
    state: Rc<GitState>,
    services: GitViewServices,
    copy: GitCopy,
    tile: Memo<Option<GitTile>>,
    workspace: WorkspaceKey,
    active: Memo<bool>,
    maximized: Memo<bool>,
    composing: Memo<bool>,
) -> GitDockProps {
    let model_state = state.clone();
    let model = Prop::bind(move || model_state.view());
    let submit = services.submit.clone();
    let pane = GitPaneBinding::new(workspace, state.panes.clone());
    let open_state = state;
    let open: Open = Rc::new(move |scope, target| {
        let _ = admit_pane_navigation(&open_state, &scope, target);
    });
    let open_worktree = services.open_worktree.clone();
    let toggle = services.toggle_maximized.clone();
    GitDockProps {
        model,
        composing,
        blocked: services.blocked,
        tile,
        pane,
        submit,
        active,
        maximized,
        controls: TileControls {
            open,
            open_worktree: Rc::new(move |path| open_worktree(path)),
            toggle_maximized: toggle,
        },
        copy,
    }
}

#[cfg(test)]
mod tests;
