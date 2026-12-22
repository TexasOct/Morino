//! Application shell controller: window chrome state, Surface frame ownership,
//! layout persistence coordination, overlay arbitration, and close confirmation.

pub(in crate::nsh) mod closing;
pub(in crate::nsh) mod commands;
#[cfg(target_os = "macos")]
pub(in crate::nsh) mod desktop;
pub(in crate::nsh) mod layout;
pub(in crate::nsh) mod material;
pub(in crate::nsh) mod notifications;
pub(in crate::nsh) mod overlays;
pub(in crate::nsh) mod shortcuts;
pub(in crate::nsh) mod titlebar;

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    rc::Rc,
};

use nsh_core::prelude::*;
use octarium_api::WorkspaceKey;
use octarium_ui_kit::design::FeedbackLevel;
use octarium_ui_surface::{
    frame::{FrameLayoutDocument, FrameState, WorkspaceFrame, WorkspaceStatusRollup},
    plugin::{
        FailureDisposition, HostCommand, HostSnapshot, LinkPhase, PlacementHint, RequestKind,
        ResourceKey, SearchEntry, SurfaceSlot, evaluate_error_text,
    },
};

use super::app_host::{AppHost, ClientLink};
use crate::persistence::{layout::SurfaceLayoutStore, shell::ShellPreferences};

pub(in crate::nsh) type PendingWindowClose = Rc<RefCell<Option<(Rc<dyn Fn()>, Rc<dyn Fn()>)>>>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::nsh) struct PendingResourceFocus {
    pub workspace: WorkspaceKey,
    pub resource: ResourceKey,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::nsh) enum SidebarPresentation {
    Docked,
    Overlay,
    FullScreen,
}

#[derive(Clone)]
pub(in crate::nsh) struct ShellState {
    pub(super) owner: Owner,
    pub notifications: notifications::WindowNotifications,
    presentation: Option<octarium_ui_core::store::ClientStore>,
    pub(super) layout_store: Option<SurfaceLayoutStore>,
    pub(super) layouts: Rc<RefCell<HashMap<String, FrameLayoutDocument>>>,
    pub(super) active_layout_scope: Rc<RefCell<Option<String>>>,
    guards: octarium_ui_surface::plugin::GuardArbitrator,
    vcs: Option<Rc<octarium_ui_surface::plugin::WorkspaceVcsService>>,
    pub(super) frame: Rc<RefCell<WorkspaceFrame>>,
    pub(super) revision: Signal<u64>,
    pub(super) pending_window_close: PendingWindowClose,
    pub(super) window_close_cancelled: Cell<bool>,
    pub(super) pending_resource_focus: Rc<RefCell<Option<PendingResourceFocus>>>,
    pub(super) return_focus_trigger: Rc<RefCell<Option<ElementRef>>>,
    pub link: ClientLink,
    pub compact: Memo<bool>,
    pub sidebar_mode: Memo<SidebarPresentation>,
    pub sidebar_overlay: Memo<bool>,
    pub single_pane: Memo<bool>,
    pub keyboard_visible: Memo<bool>,
    pub(in crate::nsh) window_foreground: Signal<bool>,
    pub width: Signal<f32>,
    pub height: Signal<f32>,
    pub navigation: Signal<bool>,
    pub overlay: Signal<bool>,
    pub sidebar_search: Signal<String>,
    pub sidebar_search_focus_seq: Signal<u64>,
    pub nav_user_width: Signal<Option<f32>>,
    pub sessions_user_height: Signal<Option<f32>>,
    pub host_filter: Signal<Option<String>>,
}

impl ShellState {
    #[cfg(test)]
    pub fn new(
        copy: super::app::Locale,
        notifications: notifications::WindowNotifications,
        host: AppHost,
        connect: impl FnOnce(
            &mut AppHost,
            &mut HostSnapshot,
        ) -> (ClientLink, Option<SurfaceLayoutStore>),
    ) -> Self {
        Self::with_presentation(copy, notifications, host, None, connect)
    }

    pub fn with_presentation(
        copy: super::app::Locale,
        notifications: notifications::WindowNotifications,
        mut host: AppHost,
        presentation: Option<octarium_ui_core::store::ClientStore>,
        connect: impl FnOnce(
            &mut AppHost,
            &mut HostSnapshot,
        ) -> (ClientLink, Option<SurfaceLayoutStore>),
    ) -> Self {
        let wake = signal(0_u64);
        host.on_command(move || wake.update(|n| *n = n.wrapping_add(1)));
        let width = signal(1180.0);
        let height = signal(780.0);
        let compact = computed(move || {
            idiom() == nsh_core::platform::Idiom::Phone
                || width.get() <= octarium_ui_kit::design::breakpoint::COMPACT
        });
        let sidebar_mode = computed(move || {
            if compact.get() {
                SidebarPresentation::FullScreen
            } else if width.get() <= octarium_ui_kit::design::breakpoint::SIDEBAR_OVERLAY {
                SidebarPresentation::Overlay
            } else {
                SidebarPresentation::Docked
            }
        });
        let sidebar_overlay = computed(move || {
            compact.get() || width.get() <= octarium_ui_kit::design::breakpoint::SIDEBAR_OVERLAY
        });
        let single_pane = computed(move || {
            compact.get() || width.get() <= octarium_ui_kit::design::breakpoint::SINGLE_PANE
        });
        let keyboard_visible = computed(move || {
            keyboard_height().0 > octarium_ui_kit::design::breakpoint::MOBILE_TYPING_KEYBOARD
        });
        let window_foreground = signal(true);
        let mut snapshot = HostSnapshot::new(copy);
        snapshot.compact = compact;
        snapshot.single_pane = single_pane;
        snapshot.keyboard_visible = keyboard_visible;
        snapshot.window_foreground = computed(move || window_foreground.get());
        let (link, store) = connect(&mut host, &mut snapshot);
        let host_filter = signal::<Option<String>>(None);
        let filter_model = link.model;
        effect(move || {
            if let Some(selected) = host_filter.get()
                && !filter_model.with(|m| m.daemons.iter().any(|row| row.key == selected))
            {
                host_filter.set(None);
            }
        });
        let scope = snapshot.workspace_id;
        let (initial_active_workspace, initial_layouts) = store
            .as_ref()
            .and_then(|store| store.load_all().ok())
            .unwrap_or_default();
        let writer = store.as_ref().map(SurfaceLayoutStore::writer);
        let frame = host.into_frame_with_layout(snapshot, [0.0, 0.0, 0.0, 0.0], None);
        let guards = frame.state().guards().clone();
        let vcs = frame
            .state()
            .services()
            .services
            .service::<octarium_ui_surface::plugin::WorkspaceVcsService>();
        let empty = frame.layout_document();
        let local_storage = ShellPreferences::load();
        let sidebar_visible = local_storage.sidebar_visible.unwrap_or(true);
        let nav_user_width = signal(local_storage.nav_width);
        let sessions_user_height = signal(local_storage.sessions_height);
        let last_saved_preferences = Rc::new(RefCell::new(ShellPreferences::current(
            local_storage.nav_width,
            local_storage.sessions_height,
            sidebar_visible,
        )));
        let shell = Self {
            notifications,
            presentation,
            layout_store: store,
            layouts: Rc::new(RefCell::new(HashMap::new())),
            active_layout_scope: Rc::new(RefCell::new(None)),
            guards,
            vcs,
            owner: Owner::current(),
            frame: Rc::new(RefCell::new(frame)),
            revision: signal(0),
            pending_window_close: Rc::new(RefCell::new(None)),
            window_close_cancelled: Cell::new(false),
            pending_resource_focus: Rc::new(RefCell::new(None)),
            return_focus_trigger: Rc::new(RefCell::new(None)),
            link,
            compact,
            sidebar_mode,
            sidebar_overlay,
            single_pane,
            keyboard_visible,
            window_foreground,
            width,
            height,
            navigation: signal(sidebar_visible),
            overlay: signal(false),
            sidebar_search: signal(String::new()),
            sidebar_search_focus_seq: signal(0),
            nav_user_width,
            sessions_user_height,
            host_filter,
        };

        layout::install_effects(
            &shell,
            scope,
            initial_active_workspace,
            initial_layouts,
            empty,
            writer,
        );
        commands::install_command_drain(&shell, wake);
        closing::install_poller(&shell);

        let preferences_shell = shell.clone();
        effect(move || {
            let next = ShellPreferences::current(
                preferences_shell.nav_user_width.get(),
                preferences_shell.sessions_user_height.get(),
                preferences_shell.navigation.get(),
            );
            if *last_saved_preferences.borrow() == next {
                return;
            }
            *last_saved_preferences.borrow_mut() = next.clone();
            next.save();
        });

        let clear_overlay = shell.overlay;
        let clear_mode = shell.sidebar_mode;
        effect(move || {
            if clear_mode.get() == SidebarPresentation::Docked && clear_overlay.get_untracked() {
                clear_overlay.set(false);
            }
        });

        let sync_shell = shell.clone();
        let sync_compact = shell.compact;
        let sync_single = shell.single_pane;
        let initialized = std::cell::Cell::new(false);
        effect(move || {
            let _ = (sync_compact.get(), sync_single.get());
            if !initialized.replace(true) {
                return;
            }
            sync_shell.mutate(|_| {});
        });

        let scrim_shell = shell.clone();
        let scrim_overlay = shell.overlay;
        effect(move || {
            let drawer_overlay = scrim_shell.read(|s| {
                let stage = s.drawer_stage();
                stage.visible && stage.mode.is_overlay()
            });
            if drawer_overlay && scrim_overlay.get_untracked() {
                scrim_overlay.set(false);
            }
        });
        shell
    }

    pub(in crate::nsh) fn service<T: 'static>(&self) -> Option<Rc<T>> {
        self.frame
            .borrow()
            .state()
            .services()
            .services
            .service::<T>()
    }

    pub(super) fn refresh(&self, frame: &mut WorkspaceFrame) {
        if frame.state_mut().take_reconnect_request()
            && let Some(connection) = &self.link.connection
        {
            connection.probe_offline_daemons();
        }
        let link_phase = self.link.model.with_untracked(|m| {
            match octarium_ui_workspace::hosts::selected_link_phase(m) {
                octarium_ui_workspace::hosts::HostConnectionPhase::Connected => {
                    LinkPhase::Connected
                }
                octarium_ui_workspace::hosts::HostConnectionPhase::Syncing => LinkPhase::Syncing,
                octarium_ui_workspace::hosts::HostConnectionPhase::Connecting => {
                    LinkPhase::Connecting
                }
                octarium_ui_workspace::hosts::HostConnectionPhase::Reconnecting => {
                    LinkPhase::Reconnecting
                }
                octarium_ui_workspace::hosts::HostConnectionPhase::Disconnected
                | octarium_ui_workspace::hosts::HostConnectionPhase::Unsupported => {
                    LinkPhase::Disconnected
                }
            }
        });
        for (message, level) in frame.state_mut().take_toasts() {
            self.notifications.publish_at(message, level);
        }
        for (_, reason) in frame.state_mut().take_close_errors() {
            match evaluate_error_text(RequestKind::Mutation, &reason, link_phase) {
                FailureDisposition::Silent => {}
                FailureDisposition::WakeSilently => {
                    if let Some(connection) = &self.link.connection {
                        connection.probe_offline_daemons();
                    }
                }
                FailureDisposition::WakeAndNotify(text) => {
                    if let Some(connection) = &self.link.connection {
                        connection.probe_offline_daemons();
                    }
                    self.notifications.publish_at(text, FeedbackLevel::Error);
                }
                FailureDisposition::Notify(text) => {
                    self.notifications.publish_at(text, FeedbackLevel::Error);
                }
            }
        }
        if let Some(path) = frame.state_mut().take_workspace_switch() {
            commands::handle_workspace_switch(&self.link, &path);
        }
        frame.state_mut().sync_facts();
        frame.sync();
        self.revision.update(|n| *n += 1);
    }

    pub(super) fn mutate(&self, update: impl FnOnce(&mut WorkspaceFrame)) {
        self.owner.run(|| {
            untracked(|| {
                batch(|| {
                    let mut frame = self.frame.borrow_mut();
                    update(&mut frame);
                    self.refresh(&mut frame);
                })
            })
        });
    }

    pub fn read<T>(&self, read: impl FnOnce(&FrameState) -> T) -> T {
        self.revision.get();
        read(self.frame.borrow().state())
    }

    pub fn presentation(&self) -> Option<&octarium_ui_core::store::ClientStore> {
        self.presentation.as_ref()
    }

    pub fn reconnect(&self) {
        if let Some(connection) = &self.link.connection {
            let _ = connection.reconnect();
        }
    }

    pub fn guards(&self) -> &octarium_ui_surface::plugin::GuardArbitrator {
        &self.guards
    }

    pub fn vcs(&self) -> Option<&dyn octarium_ui_surface::plugin::WorkspaceVcsProvider> {
        self.vcs.as_deref().map(|service| service.0.as_ref())
    }

    pub fn workspace_statuses(&self) -> WorkspaceStatusRollup {
        self.read(FrameState::workspace_statuses)
    }

    pub fn unavailable(&self) -> bool {
        let guards = self.guards.snapshot().get();
        guards.is_active(octarium_ui_surface::plugin::GuardKind::NavigationBlock)
            || guards.is_active(octarium_ui_surface::plugin::GuardKind::ModalConfirm)
            || self.read(|s| s.close_queue().pending() != 0)
    }

    pub fn blocked(&self) -> bool {
        let guards = self.guards.snapshot().get();
        self.unavailable()
            || guards.is_active(octarium_ui_surface::plugin::GuardKind::ImeComposition)
    }

    pub fn checkpoint_for_install(&self) -> Result<(), String> {
        self.checkpoint_before_install(self.layout_store.as_ref())
    }

    pub fn shell_overlays(&self) -> Vec<AnyElement> {
        self.frame.borrow().state().mount_shell_overlays()
    }

    pub fn tab_strip(&self) -> AnyElement {
        WorkspaceFrame::mount_tab_strip(self.frame.clone(), self.revision.read_only())
    }

    pub fn mobile_tab_controls(&self) -> AnyElement {
        WorkspaceFrame::mount_mobile_tab_controls(self.frame.clone(), self.revision.read_only())
    }

    pub fn mobile_empty_workspace(&self) -> AnyElement {
        WorkspaceFrame::mount_mobile_empty_workspace(self.frame.clone(), self.revision.read_only())
    }

    pub fn mobile_drawer(&self) -> AnyElement {
        WorkspaceFrame::mount_mobile_drawer(self.frame.clone(), self.revision.read_only())
    }

    pub fn sidebar_sections(&self) -> Vec<AnyElement> {
        WorkspaceFrame::sidebar_sections(self.frame.clone())
    }

    pub fn set_return_focus_trigger(&self, trigger: ElementRef) {
        *self.return_focus_trigger.borrow_mut() = Some(trigger);
    }

    pub(super) fn take_return_focus_trigger(&self) -> Option<ElementRef> {
        self.return_focus_trigger.borrow_mut().take()
    }

    pub fn search_entries(&self, query: &str) -> Vec<SearchEntry> {
        let needle = query.trim().to_lowercase();
        if needle.is_empty() {
            return Vec::new();
        }
        let mut entries = self.frame.borrow().state().search_entries(query);
        let mut seen: HashSet<(WorkspaceKey, ResourceKey)> = entries
            .iter()
            .map(|entry| (entry.workspace.clone(), entry.resource.clone()))
            .collect();

        let workspace_titles: HashMap<WorkspaceKey, (String, String)> =
            self.link.model.with_untracked(|m| {
                m.all_connected_workspaces()
                    .map(|ws| (ws.key.clone(), (ws.title.clone(), ws.project.clone())))
                    .collect()
            });

        // Fill missing subtitles on provider entries from known workspaces.
        for entry in &mut entries {
            if entry.subtitle.is_none()
                && let Some((ws_title, project_title)) = workspace_titles.get(&entry.workspace)
            {
                entry.subtitle = Some(format!("{project_title} · {ws_title}"));
            }
        }

        let layouts = self.layouts.borrow();
        let frame = self.frame.borrow();
        let state = frame.state();
        for (scope_str, doc) in layouts.iter() {
            let Ok(ws_key) = serde_json::from_str::<WorkspaceKey>(scope_str) else {
                continue;
            };
            let Some((ws_title, project_title)) = workspace_titles.get(&ws_key) else {
                continue;
            };
            for pane in &doc.panes {
                for persisted in &pane.items {
                    let Some(kind) = state.registry().static_kind(&persisted.kind) else {
                        continue;
                    };
                    let resource = persisted.to_resource(kind);
                    if seen.contains(&(ws_key.clone(), resource.clone())) {
                        continue;
                    }
                    let Some(title) =
                        state.persisted_resource_title(&resource, persisted.label.as_deref())
                    else {
                        continue;
                    };
                    if !title.to_lowercase().contains(&needle)
                        && !resource.key.to_lowercase().contains(&needle)
                    {
                        continue;
                    }
                    let icon = state.registry().descriptor(kind).and_then(|d| d.icon);
                    seen.insert((ws_key.clone(), resource.clone()));
                    entries.push(SearchEntry {
                        workspace: ws_key.clone(),
                        resource,
                        title,
                        subtitle: Some(format!("{project_title} · {ws_title}")),
                        icon,
                        status: octarium_ui_kit::style::StatusLight::Normal,
                    });
                }
            }
        }
        entries
    }

    pub fn open_search_resource(&self, workspace: WorkspaceKey, resource: ResourceKey) {
        if self.blocked() {
            return;
        }
        let target_scope = serde_json::to_string(&workspace).ok();
        let already_active = target_scope.is_some()
            && *self.active_layout_scope.borrow() == target_scope
            && self
                .link
                .model
                .with_untracked(|m| m.selected.as_ref() == Some(&workspace));
        if already_active {
            self.pending_resource_focus.borrow_mut().take();
            self.close_page();
            self.overlay.set(false);
            self.read(|s| s.command_sink())(HostCommand::OpenPanel {
                slot: SurfaceSlot::Tiling,
                resource,
                placement: PlacementHint::NewStage,
            });
        } else {
            *self.pending_resource_focus.borrow_mut() = Some(PendingResourceFocus {
                workspace: workspace.clone(),
                resource,
            });
            self.select_workspace(workspace);
        }
    }

    pub fn mount(&self) -> impl IntoElement {
        let resize = self.clone();
        let compact = self.compact;
        let content = WorkspaceFrame::mount(self.frame.clone(), self.revision.read_only());
        view()
            .style_when(move || !compact.get(), |s| s.relative())
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .on_layout(move |bounds: &Bounds<Points>| {
                let rect = [0.0, 0.0, bounds.size.width.0, bounds.size.height.0];
                if resize.frame.borrow().state().viewport() != rect {
                    resize.mutate(|frame| frame.state_mut().set_viewport(rect));
                }
            })
            .child(content)
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests;
