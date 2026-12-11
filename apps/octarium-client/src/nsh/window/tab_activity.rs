//! One observer for the window, not one read receipt per mounted header.
use super::*;
use crate::nsh::window::feature_states;
pub(in crate::nsh) use activity::Indicator;
use octarium_api::{ServiceId, WorkspaceKey};
use octarium_ui_sessions::window::tab::SessionActivityTracker;
use octarium_ui_window::{
    plugin::{ResourceId, TabItem},
    window::tab::activity::{self, ClosedActivity},
};

#[cfg(test)]
mod tests;

type TabKey = (WorkspaceKey, ResourceId);
pub(super) type Ledger = activity::Ledger<TabKey, Scope>;

/// The kernel resource one backend identity stands for.
fn activity_resource(
    key: &octarium_api::identity::ResourceKey,
) -> octarium_ui_window::plugin::ResourceId {
    use octarium_api::identity::ResourceKey;
    match key {
        ResourceKey::Session(session) => octarium_ui_sessions::window::identity::item(session)
            .key
            .resource(),
        ResourceKey::File(file) => {
            octarium_ui_files::plugin::kernel::tab_key(&file.workspace, &file.file).resource()
        }
        ResourceKey::Workspace(workspace) => octarium_ui_window::plugin::ResourceId::new(
            octarium_ui_plugin_wire::KindId::from_static("workspace"),
            serde_json::to_string(workspace).unwrap_or_default(),
        ),
        ResourceKey::Backend(backend) => octarium_ui_window::plugin::ResourceId::new(
            octarium_ui_plugin_wire::KindId::from_static("backend"),
            serde_json::to_string(backend).unwrap_or_default(),
        ),
    }
}

fn group(key: &TabKey) -> &WorkspaceKey {
    &key.0
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Scope {
    Native(ServiceId, Option<u64>),
    /// One agent run or one program report, owned by the Terminal feature.
    Terminal(octarium_ui_terminal::view::ActivityScope),
}

impl ViewState {
    pub(in crate::nsh) fn observe_tab_foreground(&self) {
        octarium_ui_window::activity::observe_tab_foreground(
            self.tab_foreground,
            self.tab_foreground_revision,
        );
    }

    pub(in crate::nsh) fn tab_indicator(
        &self,
        workspace: &WorkspaceKey,
        item: &TabItem,
    ) -> Indicator {
        self.tab_activity
            .with(|ledger| ledger.indicator(&(workspace.clone(), item.key.resource())))
    }

    pub(super) fn observe_tab_activity(&self) {
        let state = self.clone();
        let tracker = std::cell::RefCell::new(SessionActivityTracker::default());
        effect(move || {
            let active = state.active();
            let workspace = state.model.with(|m| m.selected.clone());
            let item = if active.primary_surface.get() {
                active
                    .selected
                    .get()
                    .map(|key| octarium_ui_sessions::window::identity::item(&key))
            } else {
                workspace.as_ref().and_then(|workspace| {
                    state.placements.with(|p| {
                        p.destinations
                            .get(&(workspace.clone(), active.leaf_id()))
                            .and_then(|d| d.selected.clone())
                    })
                })
            };
            let available = state.model.with(|model| {
                model.connected
                    && model.service.is_some()
                    && matches!(model.status, crate::nsh::window::model::Status::Observing)
            });
            let reading = workspace
                .zip(item)
                .map(|(workspace, item)| (workspace, item.key.resource()))
                .filter(|_| available && state.tab_foreground.get());
            let closed: std::collections::HashSet<_> = state
                .closed_tabs
                .get()
                .into_iter()
                .map(|(workspace, item)| (workspace, item.key.resource()))
                .collect();
            let mut observations = Vec::new();
            let mut retired = Vec::new();
            if let Some(signal) = feature_states().sessions_store() {
                signal.with(|sessions| {
                    state.model.with(|model| {
                        tracker.borrow_mut().collect(
                            model.connected,
                            model.request,
                            model.service.as_ref(),
                            model.selected.as_ref(),
                            &sessions.rows,
                            &sessions.session_tabs,
                            |key| {
                                let resource = activity_resource(&key.1);
                                let key = (key.0.clone(), resource);
                                reading.as_ref() == Some(&key) || closed.contains(&key)
                            },
                            Scope::Native,
                            |key, observed| {
                                let resource = activity_resource(&key.1);
                                observations.push(((key.0, resource), observed))
                            },
                            |key| {
                                let resource = activity_resource(&key.1);
                                retired.push((key.0.clone(), resource))
                            },
                        );
                    });
                });
            }
            let mut released = Vec::new();
            octarium_ui_terminal::window::collect_activity(
                &feature_states().terminal().mounts(),
                Scope::Terminal,
                |key, observed| observations.push((key, observed)),
                |key| released.push(key),
            );
            let mut next = state.tab_activity.get_untracked();
            for (key, observed) in observations {
                // A closed logical tab still advances its read watermark, so
                // reopening it cannot replay an old backend unread flag.
                let is_reading = reading.as_ref() == Some(&key) || closed.contains(&key);
                next.observe(key, observed, is_reading);
            }
            for key in released {
                next.release(&key);
            }
            for key in retired {
                next.close(&key);
            }
            for key in closed {
                match super::kinds::closed_activity(&state, &key.1.kind) {
                    ClosedActivity::Release => next.close(&key),
                    ClosedActivity::Read => next.read(&key),
                }
            }
            let changed = next != state.tab_activity.get_untracked();
            let focused = state.selected_workspace.get_untracked();
            let observing = state.tab_foreground.get_untracked();
            let lights: std::collections::HashMap<_, _> = next
                .groups(group)
                .map(|workspace| {
                    let reading = observing && focused.as_ref() == Some(workspace);
                    (workspace.clone(), next.group(workspace, group, reading))
                })
                .collect();
            if changed {
                state.tab_activity.set(next);
            }
            if lights != state.workspace_status.get_untracked() {
                state.workspace_status.set(lights);
            }
        });
    }
}
