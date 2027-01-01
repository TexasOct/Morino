//! Surface provider and instance for dedicated tiling subagent panels.
//!
//! Subagent panels share the Sessions plugin worker and declare a
//! `session_reading` demand on their parent session so parent observation
//! details remain live while the child panel is visible. Closing a subagent
//! panel is always direct and never stops or prompts the child run.
use std::{cell::Cell, collections::HashSet, rc::Rc};

use morino_domain::session::subagents::SubagentState;
use morino_plugin_sdk::i18n::message::UiValue;
use morino_ui_kit::style::{self, StatusLight};
use morino_ui_surface::{
    frame::close::CloseKind,
    plugin::{
        DemandHandle, DemandKey, HostBridge, HostCommand, LifecycleEvent, MountMode,
        PaneHeaderDivider, PanelDescriptor, PanelInstance, PanelProvider, ResourceKey, SurfaceSlot,
        TabInlineEditor, TabMenuEntry, TabPresentation,
    },
};
use nsh_core::prelude::*;

use super::{SUBAGENT_KIND, SharedState, shared_state};
use crate::{
    subagents::model as subagent_model,
    window::identity::{self, SubagentPanelKey},
};

pub(super) struct SubagentProvider {
    pub(super) state: SharedState,
}

fn matched_row_and_title(
    store: &crate::window::SessionsStore,
    key: &SubagentPanelKey,
    fallback_title: &str,
    kind_fallback: &str,
) -> (Option<SubagentState>, String) {
    let Some(row) = store.row(&key.session) else {
        return (None, fallback_title.to_owned());
    };
    let view = &row.subagents;
    let collapsed = HashSet::new();
    let rows = if view.observed.is_some() {
        subagent_model::inventory_rows(
            view.inventory.as_deref(),
            view.observed.as_deref(),
            &collapsed,
        )
    } else {
        view.inventory
            .as_deref()
            .map(|snapshot| subagent_model::rows(snapshot, &collapsed))
            .unwrap_or_default()
    };
    let Some(child) = identity::match_subagent_row(&rows, &key.selector) else {
        return (None, fallback_title.to_owned());
    };
    let saved_task = child.observation.as_ref().and_then(|target| {
        view.saved
            .iter()
            .find(|saved| saved.identity.same_child(&target.identity))
            .and_then(|saved| saved.task.as_deref())
    });
    let label = subagent_model::display_label(child, saved_task, kind_fallback);
    (Some(child.state), label)
}

impl PanelProvider for SubagentProvider {
    fn descriptor(&self) -> PanelDescriptor {
        PanelDescriptor::new(SUBAGENT_KIND, SurfaceSlot::Tiling, MountMode::RetainedLayer)
            .persisted(false)
            .requires_backend(true)
            .close_order_weight(15)
            .primary_candidate(false)
            .listed_in_sidebar(false)
            .with_icon("bot")
    }

    fn accepts_persisted(
        &self,
        _resource: &ResourceKey,
        _workspace_scope: Option<&str>,
        _label: Option<&str>,
    ) -> bool {
        false
    }

    fn instantiate(&self, resource: ResourceKey, host: HostBridge) -> Box<dyn PanelInstance> {
        let state = shared_state(&self.state);
        state.set_locale(host.snapshot.locale);
        let panel_key = identity::subagent(&resource);
        let copy = host.snapshot.locale;
        let visible = host.snapshot.visible;
        let parent_demand_target = panel_key
            .as_ref()
            .map(|key| identity::key_text(&key.session))
            .unwrap_or_else(|| resource.key.clone());
        let demand = host.declare_demand(
            DemandKey::new("session_reading", parent_demand_target),
            computed(move || visible.get()),
        );
        let store = state.window.store;
        let key_for_info = panel_key.clone();
        let info = computed(move || {
            let fallback_title = copy.with(|i18n| {
                i18n.borrow_mut().tr_ref(
                    crate::i18n::SessionsMessage::SubagentsPanelFallbackTitle,
                    &[],
                )
            });
            let kind_fallback = copy.with(|i18n| {
                i18n.borrow_mut()
                    .tr_ref(crate::i18n::SessionsMessage::SubagentsKindSubagent, &[])
            });
            let Some(key) = key_for_info.as_ref() else {
                return (None, fallback_title);
            };
            store.with(|store| matched_row_and_title(store, key, &fallback_title, &kind_fallback))
        });
        let title = computed(move || info.get().1);
        let accessibility = computed(move || {
            let (child_state, label) = info.get();
            let state_text = child_state.map_or_else(String::new, |st| {
                let msg = match st {
                    SubagentState::Queued => crate::i18n::SessionsMessage::SubagentsQueued,
                    SubagentState::Running => crate::i18n::SessionsMessage::SubagentsRunning,
                    SubagentState::Complete => crate::i18n::SessionsMessage::SubagentsComplete,
                    SubagentState::Failed => crate::i18n::SessionsMessage::SubagentsFailed,
                    SubagentState::Partial => crate::i18n::SessionsMessage::SubagentsPartial,
                    SubagentState::Paused => crate::i18n::SessionsMessage::SubagentsPaused,
                    SubagentState::Stopped => crate::i18n::SessionsMessage::SubagentsStopped,
                    SubagentState::Rejected => crate::i18n::SessionsMessage::SubagentsRejected,
                };
                copy.with(|i18n| i18n.borrow_mut().tr_ref(msg, &[]))
            });
            copy.with(|i18n| {
                i18n.borrow_mut().tr_ref(
                    crate::i18n::SessionsMessage::SessionsOpen,
                    &[
                        ("title", UiValue::Text(label)),
                        ("state", UiValue::Text(state_text)),
                    ],
                )
            })
        });
        let dirty = computed(|| false);
        let status = computed(move || match info.get().0 {
            Some(SubagentState::Queued | SubagentState::Running) => StatusLight::Running,
            Some(SubagentState::Failed | SubagentState::Rejected) => StatusLight::Error,
            Some(SubagentState::Complete) => StatusLight::Done,
            _ => StatusLight::Normal,
        });

        let alive_guard = Rc::new(Cell::new(true));
        if let Some(key) = panel_key {
            let parent_key = key.session;
            let binding = state.clone();
            let bridge = host.clone();
            let res = resource.clone();
            let restored = host.restored();
            let seen_parent = Rc::new(Cell::new(false));
            let retired = Rc::new(Cell::new(false));
            let guard_ref = Rc::downgrade(&alive_guard);
            effect(move || {
                let Some(guard) = guard_ref.upgrade() else {
                    return;
                };
                if !guard.get() || retired.get() || !bridge.snapshot.connected.get() {
                    return;
                }
                let scope = binding.scope.get();
                if scope.workspace.as_ref() != Some(&parent_key.workspace) {
                    return;
                }
                if !scope
                    .service
                    .as_ref()
                    .is_some_and(|service| service.backend == parent_key.workspace.backend)
                {
                    return;
                }
                let (snapshot_ready, present) = binding
                    .window
                    .store
                    .with(|store| (store.snapshot_ready, store.row(&parent_key).is_some()));
                if !snapshot_ready {
                    return;
                }
                if present {
                    seen_parent.set(true);
                    return;
                }
                if restored || seen_parent.get() {
                    retired.set(true);
                    bridge.dispatch(HostCommand::RetirePanel(res.clone()));
                }
            });
        }

        Box::new(SubagentInstance {
            title,
            accessibility,
            dirty,
            status,
            alive_guard,
            _demand: demand,
        })
    }
}

struct SubagentInstance {
    title: Memo<String>,
    accessibility: Memo<String>,
    dirty: Memo<bool>,
    status: Memo<StatusLight>,
    alive_guard: Rc<Cell<bool>>,
    _demand: DemandHandle,
}

impl Drop for SubagentInstance {
    fn drop(&mut self) {
        self.alive_guard.set(false);
    }
}

impl PanelInstance for SubagentInstance {
    fn on_lifecycle(&self, event: LifecycleEvent) {
        if matches!(event, LifecycleEvent::Disposed) {
            self.alive_guard.set(false);
        }
    }

    fn mount(&self) -> AnyElement {
        view().flex_1().into_element()
    }

    fn tab_presentation(&self) -> Option<TabPresentation> {
        Some(TabPresentation {
            title: self.title,
            close_title: self.title,
            accessibility: self.accessibility,
            dirty: self.dirty,
            decoration: Rc::new(|| style::icon("bot").into_element()),
        })
    }

    fn header_divider(&self) -> PaneHeaderDivider {
        PaneHeaderDivider::None
    }

    fn hides_compact_header(&self) -> Option<Memo<bool>> {
        Some(computed(|| true))
    }

    fn tab_menu_entries(&self) -> Vec<TabMenuEntry> {
        Vec::new()
    }

    fn tab_inline_editor(&self) -> Option<TabInlineEditor> {
        None
    }

    fn tab_status(&self) -> Option<Memo<StatusLight>> {
        Some(self.status)
    }

    fn close_kind(&self) -> CloseKind {
        CloseKind::Direct
    }
}
