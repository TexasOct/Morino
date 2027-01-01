//! Shared headless surface core for the TSX shell and plugin hosts.
//!
//! It owns the live `WorkspaceFrame` (`FrameState`), provider instances and
//! their lifecycle, layout persistence store, command queue, focus/visible
//! facts, host view geometry, and workspace resource projections.

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    rc::Rc,
    sync::{LazyLock, Mutex},
};

use morino_i18n::{I18n, message::UiText};
use morino_ui_kit::style::StatusLight;
use morino_ui_surface::frame::{FrameLayoutDocument, WorkspaceFrame};
use nsh_core::prelude::untracked;

use super::client::{HostUiSignals, WorkspaceResourceView};
use crate::persistence::layout::{LayoutCheckpoint, SurfaceLayoutStore};

mod actions;
mod close;
mod layout;
mod projection;
mod sync;
#[cfg(test)]
mod tests;
mod types;

pub(crate) use sync::install_surface_sync;
pub(crate) use types::CoreSurfaceSnapshot;
pub use types::CoreTabMenuEntry;
use types::{CloseCommand, HeadlessProvider, SurfaceViewState};

#[derive(Clone, Copy)]
pub(crate) struct HostViewUpdate {
    pub width: f32,
    pub height: f32,
    pub compact: bool,
    pub single_pane: bool,
    pub keyboard_visible: bool,
    pub window_foreground: bool,
}

pub(crate) struct SurfaceCore {
    pub(crate) frame: Rc<RefCell<WorkspaceFrame>>,
    resource_cache: RefCell<HashMap<String, Vec<WorkspaceResourceView>>>,
    workspace_key: RefCell<Option<String>>,
    pending_host_view: RefCell<Option<HostViewUpdate>>,
    pending_frame_size: RefCell<Option<(f32, f32)>>,
    layout_store: RefCell<Option<SurfaceLayoutStore>>,
    layout_writer: RefCell<Option<tokio::sync::watch::Sender<Option<LayoutCheckpoint>>>>,
    layouts: Rc<RefCell<HashMap<String, FrameLayoutDocument>>>,
    active_layout_scope: Rc<RefCell<Option<String>>>,
    saved_active_workspace: RefCell<Option<String>>,
    layout_loaded: Cell<bool>,
    layout_store_allowed: Cell<bool>,
    provisional_startup: Cell<bool>,
    display_workspace_scope: nsh_core::prelude::Signal<Option<String>>,
    window_close_pending: Cell<bool>,
    window_close_cancelled: Cell<bool>,
    window_close_result: Cell<i32>,
    locale_cell: Rc<RefCell<I18n>>,
    view_state: RefCell<SurfaceViewState>,
    headless_kinds: RefCell<HashSet<String>>,
    pending_actions: RefCell<Vec<(String, serde_json::Value)>>,
    pending_close_commands: RefCell<Vec<CloseCommand>>,
    mutation_signal: RefCell<Option<nsh_core::prelude::Signal<u64>>>,
    scope_revision: nsh_core::prelude::Signal<u64>,
    frame_revision: nsh_core::prelude::Signal<u64>,
    surface_sync_active: Cell<bool>,
}

static INTERNED_KINDS: LazyLock<Mutex<HashSet<&'static str>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));

pub(super) fn intern_kind_str(kind: &str) -> &'static str {
    let mut set = INTERNED_KINDS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(&existing) = set.get(kind) {
        return existing;
    }
    let leaked: &'static str = Box::leak(kind.to_owned().into_boxed_str());
    set.insert(leaked);
    leaked
}

pub(super) fn intern_panel_kind(
    state: &morino_ui_surface::frame::FrameState,
    kind: &str,
) -> &'static str {
    if let Some(desc) = state.registry().descriptor(kind) {
        return desc.kind;
    }
    intern_kind_str(kind)
}

impl SurfaceCore {
    pub(super) fn is_headless_kind(&self, kind: &str) -> bool {
        self.headless_kinds.borrow().contains(kind)
    }

    fn ensure_provider(&self, state: &mut morino_ui_surface::frame::FrameState, kind: &str) {
        if state.registry().provider(kind).is_some() {
            return;
        }
        let static_kind: &'static str = intern_kind_str(kind);
        let _ = state.register_provider(Rc::new(HeadlessProvider { kind: static_kind }));
        self.headless_kinds.borrow_mut().insert(kind.to_owned());
    }

    #[cfg(test)]
    pub(crate) fn new(frame: Rc<RefCell<WorkspaceFrame>>, locale_cell: Rc<RefCell<I18n>>) -> Self {
        Self::with_display_workspace_scope(
            frame,
            locale_cell,
            nsh_core::prelude::signal(None::<String>),
        )
    }

    pub(crate) fn with_display_workspace_scope(
        frame: Rc<RefCell<WorkspaceFrame>>,
        locale_cell: Rc<RefCell<I18n>>,
        display_workspace_scope: nsh_core::prelude::Signal<Option<String>>,
    ) -> Self {
        Self {
            frame,
            resource_cache: RefCell::new(HashMap::new()),
            workspace_key: RefCell::new(None),
            pending_host_view: RefCell::new(None),
            pending_frame_size: RefCell::new(None),
            layout_store: RefCell::new(None),
            layout_writer: RefCell::new(None),
            layouts: Rc::new(RefCell::new(HashMap::new())),
            active_layout_scope: Rc::new(RefCell::new(None)),
            saved_active_workspace: RefCell::new(None),
            layout_loaded: Cell::new(false),
            layout_store_allowed: Cell::new(true),
            provisional_startup: Cell::new(false),
            display_workspace_scope,
            window_close_pending: Cell::new(false),
            window_close_cancelled: Cell::new(false),
            window_close_result: Cell::new(0),
            locale_cell,
            view_state: RefCell::new(SurfaceViewState::default()),
            headless_kinds: RefCell::new(HashSet::new()),
            pending_actions: RefCell::new(Vec::new()),
            pending_close_commands: RefCell::new(Vec::new()),
            mutation_signal: RefCell::new(None),
            scope_revision: nsh_core::prelude::signal(0u64),
            frame_revision: nsh_core::prelude::signal(0u64),
            surface_sync_active: Cell::new(false),
        }
    }

    pub(crate) fn install_mutation_signal(&self, sig: Option<nsh_core::prelude::Signal<u64>>) {
        *self.mutation_signal.borrow_mut() = sig;
    }

    pub(crate) fn scope_revision_signal(&self) -> nsh_core::prelude::Signal<u64> {
        self.scope_revision
    }

    pub(crate) fn frame_revision_signal(&self) -> nsh_core::prelude::Signal<u64> {
        self.frame_revision
    }

    pub(crate) fn bump_scope_revision(&self) {
        untracked(|| self.scope_revision.update(|n| *n = n.wrapping_add(1)));
    }

    pub(crate) fn bump_frame_revision(&self) -> u64 {
        let mut next = 0u64;
        untracked(|| {
            self.frame_revision.update(|n| {
                *n = n.wrapping_add(1);
                next = *n;
            });
        });
        next
    }

    pub(crate) fn set_surface_sync_active(&self, active: bool) {
        self.surface_sync_active.set(active);
    }

    pub(crate) fn active_layout_scope(&self) -> Option<String> {
        self.active_layout_scope.borrow().clone()
    }

    pub(crate) fn display_workspace_scope_signal(
        &self,
    ) -> nsh_core::prelude::Signal<Option<String>> {
        self.display_workspace_scope
    }

    pub(crate) fn apply_remote_sync(&self, mutate: impl FnOnce(&mut WorkspaceFrame)) -> u64 {
        {
            let mut frame = self.frame.borrow_mut();
            mutate(&mut frame);
            self.sync_view_from_frame(&frame);
        }
        self.bump_revision();
        let rev = self.bump_frame_revision();
        self.persist_live_layout();
        self.notify_mutation();
        rev
    }

    pub(crate) fn notify_mutation(&self) {
        let sig = *self.mutation_signal.borrow();
        if let Some(sig) = sig {
            untracked(|| sig.update(|n| *n = n.wrapping_add(1)));
        }
    }

    pub(crate) fn revision(&self) -> u64 {
        self.view_state.borrow().revision
    }

    pub(crate) fn has_pending_close_jobs(&self) -> bool {
        if self.window_close_pending.get() {
            return true;
        }
        self.frame
            .try_borrow()
            .is_ok_and(|frame| frame.state().close_queue().pending() > 0)
    }

    pub(crate) fn queue_host_view(&self, update: HostViewUpdate) {
        *self.pending_host_view.borrow_mut() = Some(update);
    }

    pub(crate) fn queue_frame_size(&self, width: f32, height: f32) {
        *self.pending_frame_size.borrow_mut() = Some((width, height));
    }

    pub(crate) fn apply_pending_geometry(&self, host_ui: &HostUiSignals) {
        if let Some(update) = self.pending_host_view.borrow_mut().take() {
            host_ui.width.set(update.width);
            host_ui.height.set(update.height);
            host_ui.window_foreground.set(update.window_foreground);
            host_ui.compact_override.set(Some(update.compact));
            host_ui.single_pane_override.set(Some(update.single_pane));
            host_ui.keyboard_signal.set(update.keyboard_visible);
            host_ui.keyboard_override.set(None);
        }
        if let Some((width, height)) = self.pending_frame_size.borrow_mut().take() {
            self.frame.borrow_mut().state_mut().set_viewport([
                0.0,
                0.0,
                width.max(0.0),
                height.max(0.0),
            ]);
        }
    }

    /// Refreshes host geometry, selected workspace and provider resources.
    fn render_text(&self, text: &UiText) -> String {
        self.locale_cell.borrow_mut().render(text)
    }

    fn bump_revision(&self) {
        let mut view = self.view_state.borrow_mut();
        view.revision = view.revision.wrapping_add(1);
    }

    pub(crate) fn refresh(&self, host_ui: &HostUiSignals) {
        self.process_close_commands();
        self.drain_pending_actions();
        self.apply_pending_geometry(host_ui);
        self.poll_close_jobs();
        self.hydrate_primary_if_empty();
        self.sync_panel_presentations();
        let frame = self.frame.borrow();
        let state = frame.state();
        *self.workspace_key.borrow_mut() = state.snapshot().workspace_id.get_untracked();
        let mut next = HashMap::new();
        for provider in state.registry().providers() {
            let kind = provider.descriptor().kind.to_owned();
            let resources = untracked(|| provider.workspace_resources());
            next.insert(
                kind,
                resources
                    .into_iter()
                    .map(|resource| WorkspaceResourceView {
                        resource_key: resource.resource.to_string(),
                        kind: resource.resource.kind.to_owned(),
                        key: resource.resource.key.clone(),
                        title: resource.title,
                        icon: resource.icon.to_owned(),
                        status: match resource.status {
                            StatusLight::Normal => "normal",
                            StatusLight::Running => "running",
                            StatusLight::Done => "done",
                            StatusLight::Error => "error",
                        }
                        .to_owned(),
                        attention: resource.attention,
                    })
                    .collect(),
            );
        }
        drop(frame);
        *self.resource_cache.borrow_mut() = next;
    }

    pub(crate) fn has_workspace(&self) -> bool {
        self.workspace_key.borrow().is_some()
    }

    pub(crate) fn refresh_reactive(&self, host_ui: &HostUiSignals) {
        self.process_close_commands();
        self.drain_pending_actions();
        self.apply_pending_geometry(host_ui);
        self.poll_close_jobs();
        self.hydrate_primary_if_empty();
        self.sync_panel_presentations();
        let frame = self.frame.borrow();
        let state = frame.state();
        *self.workspace_key.borrow_mut() = state.snapshot().workspace_id.get_untracked();
        let mut next = HashMap::new();
        for provider in state.registry().providers() {
            let kind = provider.descriptor().kind.to_owned();
            let resources = untracked(|| provider.workspace_resources());
            next.insert(
                kind,
                resources
                    .into_iter()
                    .map(|resource| WorkspaceResourceView {
                        resource_key: resource.resource.to_string(),
                        kind: resource.resource.kind.to_owned(),
                        key: resource.resource.key.clone(),
                        title: resource.title,
                        icon: resource.icon.to_owned(),
                        status: match resource.status {
                            StatusLight::Normal => "normal",
                            StatusLight::Running => "running",
                            StatusLight::Done => "done",
                            StatusLight::Error => "error",
                        }
                        .to_owned(),
                        attention: resource.attention,
                    })
                    .collect(),
            );
        }
        drop(frame);
        *self.resource_cache.borrow_mut() = next;
    }

    pub(crate) fn workspace_statuses_tracked(
        &self,
    ) -> morino_ui_surface::frame::WorkspaceStatusRollup {
        let Ok(frame) = self.frame.try_borrow() else {
            return morino_ui_surface::frame::WorkspaceStatusRollup::default();
        };
        frame.state().workspace_statuses()
    }

    pub(crate) fn workspace_statuses(&self) -> morino_ui_surface::frame::WorkspaceStatusRollup {
        let Ok(frame) = self.frame.try_borrow() else {
            return morino_ui_surface::frame::WorkspaceStatusRollup::default();
        };
        untracked(|| frame.state().workspace_statuses())
    }

    pub(crate) fn workspace_resources(&self, kind: &str) -> Vec<WorkspaceResourceView> {
        self.resource_cache
            .borrow()
            .get(kind)
            .cloned()
            .unwrap_or_default()
    }
}
