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

use std::{cell::RefCell, collections::HashMap, rc::Rc};

use nsh_core::prelude::*;
use octarium_i18n::message::UiText;
use octarium_ui_kit::design::FeedbackLevel;
use octarium_ui_surface::{
    frame::{FrameLayoutDocument, FrameState, WorkspaceFrame, WorkspaceStatusRollup},
    plugin::{HostSnapshot, WindowFocusHook},
};

use super::app_host::{AppHost, ClientLink};
use crate::persistence::layout::SurfaceLayoutStore;

pub(super) type PendingWindowClose = Rc<RefCell<Option<(Rc<dyn Fn()>, Rc<dyn Fn()>)>>>;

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
    pub(super) window_close_cancelled: std::cell::Cell<bool>,
    pub link: ClientLink,
    pub compact: Memo<bool>,
    pub(in crate::nsh) window_foreground: Signal<bool>,
    pub width: Signal<f32>,
    pub navigation: Signal<bool>,
    pub overlay: Signal<bool>,
    pub nav_user_width: Signal<Option<f32>>,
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
        let compact = computed(move || width.get() <= octarium_ui_kit::design::breakpoint::COMPACT);
        let window_foreground = signal(true);
        let mut snapshot = HostSnapshot::new(copy);
        snapshot.compact = compact;
        snapshot.window_foreground = computed(move || window_foreground.get());
        let (link, store) = connect(&mut host, &mut snapshot);
        let scope = snapshot.workspace_id;
        let initial_layouts = store
            .as_ref()
            .and_then(|store| store.load_all().ok())
            .map(|(_, map)| map)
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
            window_close_cancelled: std::cell::Cell::new(false),
            link,
            compact,
            window_foreground,
            width,
            navigation: signal(true),
            overlay: signal(false),
            nav_user_width: signal(None),
        };

        layout::install_effects(&shell, scope, initial_layouts, empty, writer);
        commands::install_command_drain(&shell, wake);
        closing::install_poller(&shell);
        shell
    }

    pub(in crate::nsh) fn register_service<T: 'static>(&self, service: Rc<T>) {
        self.frame
            .borrow()
            .state()
            .services()
            .services
            .register(service);
    }

    pub(super) fn refresh(&self, frame: &mut WorkspaceFrame) {
        for (message, level) in frame.state_mut().take_toasts() {
            self.notifications.publish_at(message, level);
        }
        for (_, reason) in frame.state_mut().take_close_errors() {
            self.notifications
                .publish_at(UiText::verbatim(reason), FeedbackLevel::Error);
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

    /// Optional window-owned focus hook.
    ///
    /// The surface already activates a pane from content focus without any
    /// window code. A window that keeps its own focus state can install a
    /// hook here; leaving it unset keeps the generic behavior.
    #[allow(dead_code)]
    pub(in crate::nsh) fn set_window_focus_hook(&self, hook: Option<Rc<dyn WindowFocusHook>>) {
        self.owner.run(|| {
            self.frame
                .borrow_mut()
                .state_mut()
                .set_window_focus_hook(hook);
        });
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

    pub fn mount(&self) -> impl IntoElement {
        let resize = self.clone();
        let content = WorkspaceFrame::mount(self.frame.clone(), self.revision.read_only());
        view()
            .relative()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .overflow_hidden()
            .on_layout(move |bounds: &Bounds<Points>| {
                let rect = [0.0, 0.0, bounds.size.width.0, bounds.size.height.0];
                if resize.frame.borrow().state().viewport() != rect {
                    resize.mutate(|frame| frame.state_mut().set_viewport(rect));
                }
            })
            .child(content)
    }
}
