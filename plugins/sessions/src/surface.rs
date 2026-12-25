//! Session panels share a scoped store and mailbox.
use morino_ui_kit::{
    brand::AgentMark,
    design::FeedbackLevel,
    style::{self, ColorRole, ModernStyled, StatusLight, shape, space, typography},
};
use morino_ui_surface::{
    frame::close::{CloseJob, CloseKind, ClosePromptItem},
    plugin::{
        AddMenuEntry, AddMenuIcon, AddMenuSection, ClientPreferencesService, DemandHandle,
        DemandKey, FailureDisposition, GuardKind, GuardLease, HostBridge, HostCommand,
        LifecycleEvent, MorinoPlugin, MountMode, PaneHeaderDivider, PanelDescriptor, PanelInstance,
        PanelProvider, PlacementHint, PluginRegistry, RequestKind, ResourceKey, SearchEntry,
        SurfaceSlot, TabInlineEditor, TabMenuEntry, TabPresentation, WorkspaceResourceSummary,
        WorkspaceVcsService,
    },
};

use crate::{
    composer::view::{ComposerFont, ComposerShortcuts},
    reading::row::SessionRow,
    store::SessionsStore,
    window::{identity, tab::SessionTab},
};
mod closing;
mod conversation;
mod draft;
mod launcher;
mod naming;
mod sidebar;
mod worker;

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};

pub use draft::{
    DraftWorktreeProvisioner, DraftWorktreeRequest,
    catalog::{BranchQuery, DraftBranch, DraftCatalog, DraftOrigin, SettingsQuery},
};
use morino_api::{SessionKey, WorkspaceKey};
use morino_domain::workspace::SessionTabLabel;
use morino_i18n::message::{MessageId, UiText};
use nsh_core::prelude::*;
use worker::{SessionBinding, SharedState, shared_state};

pub use crate::panel_kind::{SESSION_KIND, SUBAGENTS_DRAWER_KIND};

const MAX_INITIAL_HYDRATED_SESSIONS: usize = 4;

fn session_priority_tier(row: &SessionRow, preferred: Option<&SessionKey>) -> u8 {
    use morino_domain::RuntimeState;
    if preferred == Some(&row.key) {
        0
    } else if SessionBinding::awaiting_permission(row) || row.extension.is_some() {
        1
    } else if matches!(
        row.state,
        RuntimeState::Running
            | RuntimeState::Starting
            | RuntimeState::Compacting
            | RuntimeState::Retrying
            | RuntimeState::Stopping
    ) {
        2
    } else if matches!(row.state, RuntimeState::Crashed { .. }) {
        3
    } else {
        4
    }
}

fn prioritized_workspace_sessions(
    store: &SessionsStore,
    workspace: &WorkspaceKey,
    preferred: Option<&SessionKey>,
) -> Vec<(SessionKey, u8)> {
    use std::cmp::Reverse;
    let mut ranked: Vec<_> = store
        .rows
        .iter()
        .enumerate()
        .filter(|(_, row)| &row.key.workspace == workspace)
        .map(|(idx, row)| {
            let tier = session_priority_tier(row, preferred);
            let tab = store.session_tabs.get(&row.key);
            let last_activity = tab.and_then(|facts| facts.last_activity).unwrap_or(0);
            let unread = tab.is_some_and(|facts| facts.unread);
            (
                (tier, Reverse(last_activity), !unread, idx),
                row.key.clone(),
                tier,
            )
        })
        .collect();
    ranked.sort_by_key(|(rank, _, _)| *rank);
    ranked
        .into_iter()
        .map(|(_, key, tier)| (key, tier))
        .collect()
}

/// Observed agent brand marks for the active workspace, published to the shell sidebar.
pub struct WorkspaceAgents(
    pub nsh_core::prelude::ReadSignal<Option<(WorkspaceKey, Vec<&'static AgentMark>)>>,
);

/// Queues an initial empty session to be created as soon as a freshly
/// provisioned workspace reaches observation on `select_request`.
pub struct WorkspaceInitialSession(Rc<dyn Fn(WorkspaceKey, u64)>);

impl WorkspaceInitialSession {
    pub(super) fn new(queue: Rc<dyn Fn(WorkspaceKey, u64)>) -> Self {
        Self(queue)
    }

    pub fn queue(&self, workspace: WorkspaceKey, select_request: u64) {
        (self.0)(workspace, select_request);
    }
}

/// Installs the Session panel.
#[derive(Default)]
pub struct SessionsPlugin {
    state: SharedState,
}

impl SessionsPlugin {
    pub fn new() -> Self {
        Self::default()
    }

    /// Seeds the workspace-scoped session projection for integration tests.
    #[cfg(feature = "test-support")]
    pub fn seed_test_sessions(
        &self,
        scope: morino_ui_core::runtime::scope::ScopeStamp,
        sessions: Vec<(SessionKey, String, morino_domain::RuntimeState)>,
        snapshot_ready: bool,
    ) {
        let state = shared_state(&self.state);
        state.scope.set(scope);
        state.window.store.update(|store| {
            store.rows.clear();
            for (key, title, runtime) in sessions {
                let mut snapshot = crate::controller::test_snapshot(&key);
                snapshot.summary.name = Some(title.clone());
                snapshot.summary.name_display = Some(title.clone().into());
                snapshot.runtime = runtime;
                let mut row = SessionRow::from_snapshot(&snapshot, Default::default(), 0);
                row.title = snapshot
                    .summary
                    .display_name_or("Untitled session")
                    .to_owned();
                row.state = snapshot.runtime.clone();
                row.incarnation = Some(1);
                store.rows.push(row);
            }
            store.snapshot_ready = snapshot_ready;
        });
    }
}

impl MorinoPlugin for SessionsPlugin {
    fn id(&self) -> &'static str {
        SESSION_KIND
    }

    fn register(&self, registry: &mut PluginRegistry) {
        registry
            .register_provider(Rc::new(SessionProvider {
                state: self.state.clone(),
            }))
            .expect("the session kind is registered once");
    }
}

fn provide_composer_preferences(host: &HostBridge) {
    if let Some(prefs) = host.service::<ClientPreferencesService>() {
        nsh_core::prelude::provide_context(ComposerFont(prefs.resolved_ui_font_family));
        nsh_core::prelude::provide_context(ComposerShortcuts(prefs.shortcuts));
    }
}

struct SessionProvider {
    state: SharedState,
}

impl PanelProvider for SessionProvider {
    fn descriptor(&self) -> PanelDescriptor {
        PanelDescriptor::new(SESSION_KIND, SurfaceSlot::Tiling, MountMode::RetainedLayer)
            .persisted(true)
            .requires_backend(true)
            .close_order_weight(10)
            .primary_candidate(true)
            .listed_in_sidebar(true)
            .with_icon("message")
    }

    fn mount_launcher(&self, host: HostBridge) -> Option<AnyElement> {
        let state = shared_state(&self.state);
        state.set_locale(host.snapshot.locale);
        Some(launcher::controls(state, host))
    }

    fn mount_sidebar_section(&self, host: HostBridge) -> Option<AnyElement> {
        let state = shared_state(&self.state);
        state.set_locale(host.snapshot.locale);
        Some(sidebar::section(state, host))
    }

    fn search_entries(&self, query: &str) -> Vec<SearchEntry> {
        self.state
            .get()
            .map(|state| state.search_entries(query))
            .unwrap_or_default()
    }

    fn persisted_title(&self, _resource: &ResourceKey, label: Option<&str>) -> Option<String> {
        let label = serde_json::from_str::<SessionTabLabel>(label?).ok()?;
        let trimmed = label.title.trim();
        (!trimmed.is_empty() && trimmed != "Untitled session").then_some(label.title)
    }

    fn mount_empty(&self, host: HostBridge, leaf: u64) -> Option<AnyElement> {
        provide_composer_preferences(&host);
        Some(draft::page(shared_state(&self.state), host, leaf))
    }

    fn mount_shell_overlay(&self, host: HostBridge) -> Option<AnyElement> {
        let state = shared_state(&self.state);
        launcher::install_create_follower(state.clone(), host.clone());
        Some(naming::guard_overlay(state, host))
    }

    fn add_menu_entries(&self, host: &HostBridge) -> Vec<AddMenuEntry> {
        let disabled = match self.state.get() {
            Some(state) => {
                let scope = state.scope.get_untracked();
                state.handle.is_none()
                    || !host.snapshot.connected.get_untracked()
                    || scope.workspace.is_none()
                    || scope.service.is_none()
                    || state.drafts.busy.get_untracked()
                    || state.awaiting_create.get_untracked().is_some()
                    || state.window.store.with_untracked(|s| s.creating.is_some())
            }
            None => true,
        };
        vec![AddMenuEntry {
            id: "create-session",
            section: AddMenuSection::Primary,
            order: 0,
            icon: AddMenuIcon::Named("message-square"),
            label: UiText::message(MessageId::ShellCreateSession),
            disabled,
        }]
    }

    fn invoke_add_menu(&self, id: &'static str, placement: PlacementHint, host: HostBridge) {
        if id != "create-session" {
            return;
        }
        let state = shared_state(&self.state);
        let (Some(handle), Some(workspace)) =
            (&state.handle, state.scope.get_untracked().workspace)
        else {
            return;
        };
        if state.drafts.busy.get_untracked()
            || state.awaiting_create.get_untracked().is_some()
            || state.window.store.with_untracked(|s| s.creating.is_some())
        {
            return;
        }
        state.awaiting_placement.set(Some(placement));
        if let Err(error) =
            crate::window::create_session(handle, workspace, state.awaiting_create, None, |_, _| {})
        {
            state.awaiting_placement.set(None);
            let phase = host.snapshot.link_phase.get_untracked();
            match morino_ui_surface::plugin::evaluate_error_text(
                RequestKind::Mutation,
                &error,
                phase,
            ) {
                FailureDisposition::Silent => {}
                FailureDisposition::WakeSilently => {
                    host.dispatch(HostCommand::RequestReconnect);
                }
                FailureDisposition::WakeAndNotify(message) => {
                    host.dispatch(HostCommand::RequestReconnect);
                    host.dispatch(HostCommand::ShowToast {
                        message,
                        level: FeedbackLevel::Error,
                    });
                }
                FailureDisposition::Notify(message) => {
                    host.dispatch(HostCommand::ShowToast {
                        message,
                        level: FeedbackLevel::Error,
                    });
                }
            }
        }
    }

    fn primary_resource(&self) -> Option<ResourceKey> {
        let state = shared_state(&self.state);
        let scope = state.scope.get();
        let workspace = scope.workspace.as_ref()?;
        if state.drafts.busy.get() || state.drafts.editing.get() {
            return None;
        }
        let preferred = state.drafts.preferred.get();
        state.window.store.with(|store| {
            prioritized_workspace_sessions(store, workspace, preferred.as_ref())
                .into_iter()
                .next()
                .map(|(key, _)| identity::resource(&key))
        })
    }

    fn initial_workspace_resources(&self) -> Vec<ResourceKey> {
        let state = shared_state(&self.state);
        let scope = state.scope.get();
        let Some(workspace) = scope.workspace.as_ref() else {
            return Vec::new();
        };
        if state.drafts.busy.get() || state.drafts.editing.get() {
            return Vec::new();
        }
        let preferred = state.drafts.preferred.get();
        state.window.store.with(|store| {
            let ranked = prioritized_workspace_sessions(store, workspace, preferred.as_ref());
            let Some((first, _)) = ranked.first() else {
                return Vec::new();
            };
            let mut resources = vec![identity::resource(first)];
            for (key, tier) in ranked.iter().skip(1) {
                if resources.len() >= MAX_INITIAL_HYDRATED_SESSIONS {
                    break;
                }
                if *tier <= 2 {
                    resources.push(identity::resource(key));
                }
            }
            resources
        })
    }

    fn workspace_resources(&self) -> Vec<WorkspaceResourceSummary> {
        let Some(state) = self.state.get() else {
            return Vec::new();
        };
        let scope = state.scope.get();
        let Some(workspace) = scope.workspace.as_ref() else {
            return Vec::new();
        };
        let preferred = state.drafts.preferred.get();
        let copy = *state.locale.borrow();
        state.window.store.with(|store| {
            prioritized_workspace_sessions(store, workspace, preferred.as_ref())
                .into_iter()
                .map(|(key, _)| {
                    let row = store.row(&key);
                    let title = SessionTab {
                        facts: store.tab_facts(&key, None),
                        state: row.map(|r| r.state.clone()),
                        copy,
                    }
                    .title();
                    let status = state
                        .activity
                        .try_with(|sig| sig.with(|ledger| ledger.indicator(&key).status))
                        .unwrap_or(StatusLight::Normal);
                    let attention = row.is_some_and(|r| {
                        SessionBinding::awaiting_permission(r) || r.extension.is_some()
                    });
                    WorkspaceResourceSummary {
                        resource: identity::resource(&key),
                        title,
                        icon: "message-square",
                        status,
                        attention,
                    }
                })
                .collect()
        })
    }

    fn close_summary(&self, targets: &[&dyn PanelInstance]) -> Option<ClosePromptItem> {
        let count = targets
            .iter()
            .filter(|panel| matches!(panel.close_kind(), CloseKind::Confirm(_)))
            .count();
        crate::window::tab::close_summary(count)
    }

    fn workspace_statuses(&self) -> HashMap<WorkspaceKey, StatusLight> {
        let Some(state) = self.state.get() else {
            return HashMap::new();
        };
        state.workspace_statuses()
    }

    fn accepts_persisted(
        &self,
        resource: &ResourceKey,
        workspace_scope: Option<&str>,
        _label: Option<&str>,
    ) -> bool {
        let Some(session_key) = identity::session(resource) else {
            return false;
        };
        if let Some(scope_raw) = workspace_scope {
            let Ok(target_ws) = serde_json::from_str::<WorkspaceKey>(scope_raw) else {
                return false;
            };
            if session_key.workspace != target_ws {
                return false;
            }
        }
        if let Some(state) = self.state.get()
            && state.scope.get_untracked().workspace.as_ref() == Some(&session_key.workspace)
            && state
                .window
                .store
                .with_untracked(|store| store.snapshot_ready && store.row(&session_key).is_none())
        {
            return false;
        }
        true
    }

    fn instantiate(&self, resource: ResourceKey, host: HostBridge) -> Box<dyn PanelInstance> {
        let state = shared_state(&self.state);
        let key = identity::session(&resource);
        let visible = host.snapshot.visible;
        let demand = host.declare_demand(
            DemandKey::new("session_reading", resource.key.clone()),
            computed(move || visible.get()),
        );
        let copy = host.snapshot.locale;
        let saved_label = host
            .saved_label()
            .and_then(|raw| serde_json::from_str::<SessionTabLabel>(raw).ok());
        let store = state.window.store;
        let session = key.clone();
        let facts = computed(move || {
            store.with(|store| {
                let Some(key) = &session else {
                    return (Default::default(), None);
                };
                (
                    store.tab_facts(key, saved_label.as_ref()),
                    store.row(key).map(|row| row.state.clone()),
                )
            })
        });
        let tab = Rc::new(move || {
            let (facts, state) = facts.get();
            SessionTab {
                facts,
                state,
                copy: Some(copy),
            }
        });
        let title = computed({
            let tab = tab.clone();
            move || tab().title()
        });
        let accessibility = computed({
            let tab = tab.clone();
            move || tab().accessibility()
        });
        let dirty = computed(|| false);
        let status = state.tab_status(key.clone());
        let reading_guard = Rc::new(Cell::new(true));
        if let Some(session_key) = key.clone() {
            let binding = state.clone();
            let bridge = host.clone();
            let res = resource.clone();
            let retired = Rc::new(Cell::new(false));
            let retire_guard = Rc::downgrade(&reading_guard);
            effect(move || {
                let Some(guard) = retire_guard.upgrade() else {
                    return;
                };
                if !guard.get() || retired.get() || !bridge.snapshot.connected.get() {
                    return;
                }
                let scope = binding.scope.get();
                if scope.workspace.as_ref() != Some(&session_key.workspace) {
                    return;
                }
                if !scope
                    .service
                    .as_ref()
                    .is_some_and(|service| service.backend == session_key.workspace.backend)
                {
                    return;
                }
                let missing_in_authoritative_snapshot = binding
                    .window
                    .store
                    .with(|store| store.snapshot_ready && store.row(&session_key).is_none());
                if missing_in_authoritative_snapshot {
                    retired.set(true);
                    binding.invalidate_visited_session(&session_key);
                    bridge.dispatch(HostCommand::RetirePanel(res.clone()));
                }
            });
        }
        if let Some(session_key) = key.clone() {
            let focused = host.snapshot.focused;
            let foreground = host.snapshot.window_foreground;
            let reading_state = state.clone();
            let guard_ref = Rc::downgrade(&reading_guard);
            effect(move || {
                let Some(guard) = guard_ref.upgrade() else {
                    return;
                };
                if !guard.get() {
                    return;
                }
                let is_reading = focused.get() && foreground.get();
                reading_state.set_reading(&session_key, is_reading);
            });
        }

        let hosts = state.window.hosts;
        let composing_key = key.clone();
        let composing = computed(move || {
            hosts.with(|hosts| {
                hosts.iter().any(|host| {
                    Some(&host.id.key) == composing_key.as_ref()
                        && host.live()
                        && host.composer.composing().get()
                })
            })
        });
        let lease = Rc::new(RefCell::new(None::<GuardLease>));
        let guard_owner = host.clone();
        let guard_slot = Rc::downgrade(&lease);
        effect(move || {
            let Some(guard_slot) = guard_slot.upgrade() else {
                return;
            };
            if composing.get() {
                if guard_slot.borrow().is_none() {
                    *guard_slot.borrow_mut() =
                        Some(guard_owner.acquire_guard(GuardKind::ImeComposition));
                }
            } else {
                guard_slot.borrow_mut().take();
            }
        });

        Box::new(SessionInstance {
            host,
            title,
            dirty,
            status,
            reading_guard,
            state,
            key,
            tab,
            accessibility,
            _demand: demand,
            _guard: lease,
        })
    }
}

struct SessionInstance {
    host: HostBridge,
    title: Memo<String>,
    dirty: Memo<bool>,
    status: Memo<StatusLight>,
    reading_guard: Rc<Cell<bool>>,
    state: Rc<SessionBinding>,
    key: Option<SessionKey>,
    tab: Rc<dyn Fn() -> SessionTab>,
    accessibility: Memo<String>,
    _demand: DemandHandle,
    _guard: Rc<RefCell<Option<GuardLease>>>,
}

impl Drop for SessionInstance {
    fn drop(&mut self) {
        self.reading_guard.set(false);
        if let Some(key) = &self.key {
            self.state.set_reading(key, false);
        }
    }
}

impl PanelInstance for SessionInstance {
    fn on_lifecycle(&self, event: LifecycleEvent) {
        if matches!(event, LifecycleEvent::Disposed) {
            self.reading_guard.set(false);
        }
    }

    fn mount(&self) -> AnyElement {
        provide_composer_preferences(&self.host);
        let Some(key) = self.key.clone() else {
            let copy = self.host.snapshot.locale;
            return morino_ui_kit::surface::pane_notice(ColorRole::Warning, move || {
                copy.with(|i| i.borrow_mut().tr(MessageId::ShellWorkspaceUnavailable, &[]))
            })
            .into_element();
        };
        conversation::conversation(conversation::ConversationContext {
            key,
            binding: self.state.clone(),
            host: self.host.clone(),
        })
    }

    fn tab_presentation(&self) -> Option<TabPresentation> {
        Some(TabPresentation {
            title: self.title,
            close_title: self.title,
            accessibility: self.accessibility,
            dirty: self.dirty,
            decoration: Rc::new({
                let tab = self.tab.clone();
                move || tab().decoration()
            }),
        })
    }

    fn header_divider(&self) -> PaneHeaderDivider {
        PaneHeaderDivider::None
    }

    fn hides_compact_header(&self) -> Option<Memo<bool>> {
        Some(computed(|| true))
    }

    fn header_badge(&self) -> Option<AnyElement> {
        let vcs = self.host.service::<WorkspaceVcsService>()?;
        let state = self.state.clone();
        let session_ws = self.key.as_ref().map(|key| key.workspace.clone());
        let facts = computed(move || {
            let ws = session_ws.clone().or_else(|| state.scope.get().workspace)?;
            vcs.0.summary_for(&ws)
        });
        let branch = move || facts.get().and_then(|summary| summary.branch);
        let worktree = move || {
            facts.get().and_then(|summary| {
                summary.linked_worktree.then(|| {
                    summary
                        .worktree
                        .file_name()
                        .unwrap_or(summary.worktree.as_os_str())
                        .to_string_lossy()
                        .into_owned()
                })
            })
        };
        Some(
            view()
                .flex_row()
                .flex_none()
                .items_center()
                .gap(px(space::XXS))
                .child(when(
                    move || branch().is_some(),
                    move || {
                        view()
                            .test_id("pane-header-branch-chip")
                            .flex_row()
                            .flex_none()
                            .items_center()
                            .h(px(22.0))
                            .px(px(6.0))
                            .gap(px(space::XXS))
                            .rounded(px(shape::TAB_CLOSE))
                            .bg(style::wash_surface())
                            .child(
                                style::icon("git-branch")
                                    .size(px(12.0))
                                    .text_color(style::color(ColorRole::Muted))
                                    .flex_none(),
                            )
                            .child(
                                text(move || branch().unwrap_or_default())
                                    .truncate()
                                    .modern_type(typography::WORKSPACE_METADATA)
                                    .text_color(style::color(ColorRole::Muted)),
                            )
                    },
                ))
                .child(when(
                    move || worktree().is_some(),
                    move || {
                        view()
                            .test_id("pane-header-worktree-chip")
                            .flex_row()
                            .flex_none()
                            .items_center()
                            .h(px(22.0))
                            .px(px(6.0))
                            .gap(px(space::XXS))
                            .rounded(px(shape::TAB_CLOSE))
                            .bg(style::wash_surface())
                            .child(
                                style::icon("worktree")
                                    .size(px(12.0))
                                    .text_color(style::color(ColorRole::Link))
                                    .flex_none(),
                            )
                            .child(
                                text(move || worktree().unwrap_or_default())
                                    .truncate()
                                    .modern_type(typography::WORKSPACE_METADATA)
                                    .text_color(style::color(ColorRole::Link)),
                            )
                    },
                ))
                .into_element(),
        )
    }

    fn persisted_label(&self) -> Option<String> {
        let tab = (self.tab)();
        let (title, mark) = tab.facts.merged();
        let label = SessionTabLabel::new(&title, mark.and_then(|mark| mark.adapted))?;
        serde_json::to_string(&label).ok()
    }

    fn tab_menu_entries(&self) -> Vec<TabMenuEntry> {
        let Some(key) = self.key.clone() else {
            return Vec::new();
        };
        let disabled_state = self.state.clone();
        let disabled_key = key.clone();
        let disabled_host = self.host.clone();
        let guards = self.host.guards().snapshot();
        let select_state = self.state.clone();
        let select_host = self.host.clone();
        vec![TabMenuEntry {
            id: "rename",
            icon: "pencil",
            label: UiText::message(MessageId::NavigatorRenameOpen),
            disabled: Rc::new(move || {
                !naming::can_rename(&disabled_state, &disabled_key, &disabled_host, guards)
            }),
            on_select: Rc::new(move |trigger| {
                naming::open(&select_state, &key, trigger, &select_host);
            }),
        }]
    }

    fn tab_inline_editor(&self) -> Option<TabInlineEditor> {
        self.key
            .clone()
            .map(|key| naming::tab_editor(self.state.clone(), key, self.host.clone()))
    }

    fn tab_status(&self) -> Option<Memo<StatusLight>> {
        Some(self.status)
    }

    fn close_kind(&self) -> CloseKind {
        (self.tab)().close_kind()
    }

    fn begin_close(&self) -> Result<Option<Box<dyn CloseJob>>, String> {
        let Some(key) = &self.key else {
            return Ok(None);
        };
        self.state
            .begin_close(key, matches!(self.close_kind(), CloseKind::Confirm(_)))
    }
}

#[cfg(test)]
mod tests;
