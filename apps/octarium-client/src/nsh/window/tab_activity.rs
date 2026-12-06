//! One observer for the window, not one read receipt per mounted header.
use octarium_api::{ServiceId, WorkspaceKey};
use octarium_ui_surface::window::{resource::ResourceKey, tab::activity};

use super::{pane::item::PaneItem, *};
use crate::runtime::snapshot::SessionTabSnapshot;

#[cfg(test)]
mod tests;

pub(in crate::nsh) use activity::Indicator;
type TabKey = (WorkspaceKey, ResourceKey);
pub(super) type Ledger = activity::Ledger<TabKey, Scope>;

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
        let foreground = self.tab_foreground;
        let revision = self.tab_foreground_revision;
        effect(move || {
            let active = nsh_core::element::lifecycle() == nsh_core::platform::Lifecycle::Active
                && nsh_core::element::desktop::window_state()
                    .is_some_and(|window| window.focused && window.visible && !window.minimized);
            if foreground.get_untracked() != active {
                batch(|| {
                    revision.update(|value| *value += 1);
                    foreground.set(active);
                });
            }
        });
    }

    pub(in crate::nsh) fn tab_indicator(
        &self,
        workspace: &WorkspaceKey,
        item: &PaneItem,
    ) -> Indicator {
        self.tab_activity
            .with(|ledger| ledger.indicator(&(workspace.clone(), item.resource_key())))
    }

    pub(super) fn observe_tab_activity(&self) {
        let state = self.clone();
        let publications = std::cell::RefCell::new(std::collections::HashMap::new());
        let scope = std::cell::RefCell::new(None);
        effect(move || {
            let active = state.active();
            let workspace = state.model.with(|m| m.selected.clone());
            let item = if active.primary_surface.get() {
                active.selected.get().map(PaneItem::session)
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
                .map(|(workspace, item)| (workspace, item.resource_key()))
                .filter(|_| available && state.tab_foreground.get());
            let closed: std::collections::HashSet<_> = state
                .closed_tabs
                .get()
                .into_iter()
                .map(|(workspace, item)| (workspace, item.resource_key()))
                .collect();
            let mut observations = Vec::new();
            let mut retired = Vec::new();
            state.model.with(|model| {
                let current_scope = (model.request, model.service.clone(), model.selected.clone());
                let mut scope = scope.borrow_mut();
                let mut publications = publications.borrow_mut();
                if scope.as_ref() != Some(&current_scope) || model.sessions_reset {
                    publications.clear();
                    *scope = Some(current_scope);
                }
                if model.connected
                    && let Some(service) = &model.service
                {
                    // Native rows are published by dirty key: re-observing an
                    // unchanged row cannot learn a new fact, while the focused
                    // or closed tab still has to clear its read receipt.
                    let dirty = model
                        .sessions_dirty
                        .iter()
                        .collect::<std::collections::HashSet<_>>();
                    let mut present = std::collections::HashSet::new();
                    for row in &model.sessions {
                        present.insert(&row.key);
                        let key = (
                            row.key.workspace.clone(),
                            PaneItem::session(row.key.clone()).resource_key(),
                        );
                        let is_reading = reading.as_ref() == Some(&key) || closed.contains(&key);
                        // The observer can mount after the mailbox's dirty
                        // frame was consumed, and local row publishers do not
                        // necessarily use that mailbox. First sight and a new
                        // publication must still observe the row exactly once.
                        let publication_changed = publications
                            .insert(row.key.clone(), row.publication())
                            != Some(row.publication());
                        if !(model.sessions_reset
                            || dirty.contains(&row.key)
                            || is_reading
                            || publication_changed)
                        {
                            continue;
                        }
                        let fallback = SessionTabSnapshot::default();
                        let facts = model.session_tabs.get(&row.key).unwrap_or(&fallback);
                        observations.push((
                            key,
                            facts
                                .activity(service.clone(), row.incarnation, &row.state)
                                .map_scope(|(service, incarnation)| {
                                    Scope::Native(service, incarnation)
                                }),
                        ));
                    }
                    // A removed source row has no retained snapshot, so its
                    // dirty key is the only signal that its ledger entry has
                    // to be retired. This also applies to a reset scope, whose
                    // dirty set contains both the full replacement and any
                    // removed keys.
                    for key in &model.sessions_dirty {
                        if !present.contains(key) {
                            retired.push((
                                key.workspace.clone(),
                                PaneItem::session(key.clone()).resource_key(),
                            ));
                        }
                    }
                    publications.retain(|key, _| {
                        let retained = present.contains(key);
                        if !retained {
                            retired.push((
                                key.workspace.clone(),
                                PaneItem::session(key.clone()).resource_key(),
                            ));
                        }
                        retained
                    });
                }
            });
            let mut released = Vec::new();
            state.terminal_mounts.projections().with(|projections| {
                for (&binding, projection) in projections {
                    let agent = projection.agent.get();
                    let program = projection.program_status.and_then(|status| status.get());
                    let key = (
                        projection.workspace.clone(),
                        PaneItem::terminal(binding).resource_key(),
                    );
                    match octarium_ui_terminal::view::tab_activity(
                        agent.as_deref(),
                        program.as_ref(),
                    ) {
                        Some(observed) => {
                            observations.push((key, observed.map_scope(Scope::Terminal)))
                        }
                        // An interrupted program reports nothing. Without this
                        // the last "working" state would outlive its source.
                        None => released.push(key),
                    }
                }
            });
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
                if key.1.kind() == "terminal" {
                    next.close(&key);
                } else {
                    next.read(&key);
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
