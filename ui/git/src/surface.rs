//! Git as a surface plugin: the right drawer and the tiling pane.
//!
//! The plugin owns its shared frame state and worker attachment. Every Git
//! instance reads the same state, builds its view-facing services from
//! [`HostBridge`], and talks to the rest of the frame only through commands.

mod state;
mod worker;

use std::{path::Path, rc::Rc};

use nsh_core::prelude::{AnyElement, IntoElement, Memo, Prop, computed, provide_context};
use octarium_api::WorkspaceKey;
use octarium_domain::workspace::WorkspaceId;
use octarium_i18n::message::{MessageId, UiText};
use octarium_ui_kit::{design::FeedbackLevel, style};
use octarium_ui_surface::{
    frame::close::{CloseJob, CloseKind},
    plugin::{
        DemandHandle, DemandKey, DrawerSpec, GuardKind, HostBridge, HostCommand, MountMode,
        OctariumPlugin, PanelDescriptor, PanelInstance, PanelProvider, PlacementHint,
        PluginRegistry, ResourceKey, SurfaceSlot, TabPresentation,
    },
};

pub use state::{GitState, GitStore};
use worker::{GitBinding, SharedState, shared_state};

use crate::reader::GitIntent;

use crate::view::{
    GitFeedback,
    git::{
        self, GitCopy, GitDockProps, GitWorkspaceOpen, Submit,
        tab::GitTab,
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
    pub copy: GitCopy,
    pub active: Rc<dyn Fn() -> Memo<bool>>,
    pub maximized: Rc<dyn Fn() -> Memo<bool>>,
    pub composing: Rc<dyn Fn() -> Memo<bool>>,
    pub blocked: Memo<bool>,
    pub submit: Submit,
    pub open_tab: Rc<dyn Fn(GitTab)>,
    pub open_worktree: Rc<dyn Fn(&Path)>,
    pub toggle_maximized: Rc<dyn Fn()>,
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
            .with_drawer(DrawerSpec::new(
                GIT_DRAWER_KIND,
                MessageId::ShellInspectorGit,
                "git-branch",
                20,
            ))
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
            DemandKey::new("git_overview", resource.key),
            computed(|| true),
        );
        let services = view_services(&host, &binding);
        Box::new(GitInstance {
            state,
            services,
            tab: None,
            visible: host.snapshot.visible,
            host,
            _demand: demand,
        })
    }
}

struct GitTilingProvider {
    state: SharedState,
}

impl PanelProvider for GitTilingProvider {
    fn descriptor(&self) -> PanelDescriptor {
        PanelDescriptor::new(GIT_KIND, SurfaceSlot::Tiling, MountMode::Inline).persisted(true)
    }

    fn merge_key(&self, resource: &ResourceKey) -> Option<String> {
        Some(resource.key.clone())
    }

    fn accepts_persisted(&self, resource: &ResourceKey, workspace_scope: Option<&str>) -> bool {
        if let (Ok(resource_ws), Some(scope_raw)) = (
            serde_json::from_str::<WorkspaceKey>(&resource.key),
            workspace_scope,
        ) && let Ok(target_ws) = serde_json::from_str::<WorkspaceKey>(scope_raw)
        {
            return resource_ws == target_ws;
        }
        true
    }

    fn instantiate(&self, resource: ResourceKey, host: HostBridge) -> Box<dyn PanelInstance> {
        let binding = shared_state(&self.state);
        let state = binding.state.clone();
        let workspace = workspace_of(&resource, &state);
        // Keep the overview stream warm while the Git tab remains open in this
        // workspace; closing the tab or switching workspaces releases the demand.
        let demand = host.declare_demand(
            DemandKey::new("git_overview", resource.key),
            computed(|| true),
        );
        let services = view_services(&host, &binding);
        Box::new(GitInstance {
            state,
            services,
            tab: Some(GitTab::Graph(workspace)),
            visible: host.snapshot.visible,
            host,
            _demand: demand,
        })
    }
}

fn view_services(host: &HostBridge, binding: &GitBinding) -> GitViewServices {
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
        copy: host.snapshot.locale,
        active: Rc::new(move || active),
        maximized: Rc::new(move || maximized),
        composing: Rc::new(move || composing),
        blocked,
        submit,
        open_tab: Rc::new(move |tab: GitTab| {
            let key = serde_json::to_string(tab.workspace()).unwrap_or_default();
            open_host.dispatch(HostCommand::OpenPanel {
                slot: SurfaceSlot::Tiling,
                resource: ResourceKey::new(GIT_KIND, key),
                placement: PlacementHint::ActivePane,
            });
        }),
        open_worktree,
        toggle_maximized: Rc::new(move || toggle_host.dispatch(HostCommand::ToggleMaximizeSelf)),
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

struct GitInstance {
    state: Rc<GitState>,
    services: GitViewServices,
    tab: Option<GitTab>,
    visible: Memo<bool>,
    host: HostBridge,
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
        let open_worktree = self.services.open_worktree.clone();
        provide_context(GitWorkspaceOpen(Rc::new(
            move |path: std::path::PathBuf| {
                open_worktree(&path);
                Ok(())
            },
        )));
        if self.tab.is_none() {
            return self.drawer();
        }
        let tile = self.tile();
        dock_props(
            self.state.clone(),
            self.services.clone(),
            self.services.copy,
            tile,
            (self.services.active)(),
            (self.services.maximized)(),
            (self.services.composing)(),
        )
        .mount()
    }

    fn tab_presentation(&self) -> Option<TabPresentation> {
        let tab = self.tab.clone()?;
        let state = self.state.clone();
        let title: Memo<String> = computed(move || {
            let scope = state.scope();
            git::tab::tab_parts(&tab, scope.as_ref()).title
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
        Ok(None)
    }
}

impl GitInstance {
    fn tile(&self) -> Memo<Option<GitTile>> {
        match &self.tab {
            Some(tab) => {
                let tab = tab.clone();
                let state = self.state.clone();
                computed(move || {
                    let scope = state.scope()?;
                    tab.tile(&scope)
                })
            }
            None => computed(|| None),
        }
    }

    /// The drawer body: the standing Git panel, not a pane card.
    fn drawer(&self) -> AnyElement {
        provide_context(OpenGitTile(opener(
            self.state.clone(),
            self.services.clone(),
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

fn opener(state: Rc<GitState>, services: GitViewServices) -> Open {
    let connected = services.connected.clone();
    let open = services.open_tab.clone();
    Rc::new(move |scope, target| {
        if !connected() {
            return;
        }
        let view = state.view();
        if view.scope.as_ref() != Some(&scope) {
            return;
        }
        if target
            .as_ref()
            .is_some_and(|target| !view.knows_commit(target))
        {
            return;
        }
        open(GitTile { scope, target }.into());
    })
}

#[allow(clippy::too_many_arguments)]
fn dock_props(
    state: Rc<GitState>,
    services: GitViewServices,
    copy: GitCopy,
    tile: Memo<Option<GitTile>>,
    active: Memo<bool>,
    maximized: Memo<bool>,
    composing: Memo<bool>,
) -> GitDockProps {
    let model_state = state.clone();
    let model = Prop::bind(move || model_state.view());
    let submit = services.submit.clone();
    let open = opener(state.clone(), services.clone());
    let open_worktree = services.open_worktree.clone();
    let toggle = services.toggle_maximized.clone();
    GitDockProps {
        model,
        composing,
        tile,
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
