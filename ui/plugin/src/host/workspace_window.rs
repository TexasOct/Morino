//! Dispatch workspace window callbacks in registration order.

use std::collections::HashSet;

use crate::api::workspace_window::{HostFacts, PublishPhase, WorkspaceWindowPlugin};
use crate::slot::StoreSlotFactory;

pub struct WorkspaceWindowMount<C, S> {
    plugins: Vec<Box<dyn WorkspaceWindowPlugin<C, S>>>,
    ids: HashSet<&'static str>,
    stores: Vec<Box<dyn StoreSlotFactory>>,
}

impl<C, S> Default for WorkspaceWindowMount<C, S> {
    fn default() -> Self {
        Self {
            plugins: Vec::new(),
            ids: HashSet::new(),
            stores: Vec::new(),
        }
    }
}

impl<C, S> WorkspaceWindowMount<C, S> {
    pub fn register(&mut self, plugin: Box<dyn WorkspaceWindowPlugin<C, S>>) {
        let id = plugin.id();
        assert!(
            self.ids.insert(id),
            "duplicate workspace window plugin registration for id '{id}'"
        );
        self.stores.extend(plugin.store_factories());
        self.plugins.push(plugin);
    }

    /// Every registered feature store factory, in registration order.
    pub fn store_factories(&self) -> &[Box<dyn StoreSlotFactory>] {
        &self.stores
    }

    pub fn pre_frame(&self, cx: &C) {
        for plugin in &self.plugins {
            plugin.on_pre_frame(cx);
        }
    }

    pub fn before_snapshot(&self, cx: &C) {
        for plugin in &self.plugins {
            plugin.on_before_snapshot(cx);
        }
    }

    pub fn apply_snapshot(&self, cx: &C, snapshot: &mut S, facts: &HostFacts<'_>) {
        for plugin in &self.plugins {
            plugin.on_snapshot(cx, snapshot, facts);
        }
    }

    pub fn publish(&self, cx: &C, model: &mut S, phase: PublishPhase) {
        for plugin in &self.plugins {
            plugin.on_publish(cx, model, phase);
        }
    }

    pub fn poll_frame(&self, cx: &C, facts: &HostFacts<'_>) {
        for plugin in &self.plugins {
            plugin.on_frame(cx, facts);
        }
    }

    pub fn cleanup(&self, cx: &C) {
        for plugin in &self.plugins {
            plugin.on_cleanup(cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use super::*;

    struct LogPlugin {
        id: &'static str,
        events: Rc<RefCell<Vec<&'static str>>>,
    }

    impl WorkspaceWindowPlugin<(), Vec<&'static str>> for LogPlugin {
        fn id(&self) -> &'static str {
            self.id
        }

        fn on_pre_frame(&self, _: &()) {
            self.events.borrow_mut().push("pre_frame");
        }

        fn on_before_snapshot(&self, _: &()) {
            self.events.borrow_mut().push("before_snapshot");
        }

        fn on_snapshot(&self, _: &(), snapshot: &mut Vec<&'static str>, _: &HostFacts<'_>) {
            self.events.borrow_mut().push("snapshot");
            snapshot.push(self.id);
        }

        fn on_publish(&self, _: &(), model: &mut Vec<&'static str>, phase: PublishPhase) {
            match phase {
                PublishPhase::Before => {
                    self.events.borrow_mut().push("publish_before");
                    model.push("published");
                }
                PublishPhase::After => {
                    self.events.borrow_mut().push("publish_after");
                }
            }
        }

        fn on_frame(&self, _: &(), facts: &HostFacts<'_>) {
            self.events.borrow_mut().push(if facts.accepted_snapshot {
                "frame_accepted"
            } else {
                "frame_incremental"
            });
        }

        fn on_cleanup(&self, _: &()) {
            self.events.borrow_mut().push("cleanup");
        }
    }

    #[test]
    fn workspace_window_mount_dispatches_all_phases_in_registration_order() {
        let events = Rc::new(RefCell::new(Vec::new()));
        let mut mount = WorkspaceWindowMount::default();
        mount.register(Box::new(LogPlugin {
            id: "first",
            events: events.clone(),
        }));
        mount.register(Box::new(LogPlugin {
            id: "second",
            events: events.clone(),
        }));
        let mut snapshot = Vec::new();
        let accepted = HostFacts {
            request: 1,
            service: None,
            selected: None,
            connected: true,
            observing: true,
            accepted_snapshot: true,
        };
        mount.pre_frame(&());
        mount.before_snapshot(&());
        mount.apply_snapshot(&(), &mut snapshot, &accepted);
        mount.publish(&(), &mut snapshot, PublishPhase::Before);
        mount.publish(&(), &mut snapshot, PublishPhase::After);
        mount.poll_frame(&(), &accepted);
        mount.poll_frame(
            &(),
            &HostFacts {
                accepted_snapshot: false,
                ..accepted
            },
        );
        mount.cleanup(&());
        assert_eq!(snapshot, vec!["first", "second", "published", "published"]);
        assert_eq!(
            *events.borrow(),
            vec![
                "pre_frame",
                "pre_frame",
                "before_snapshot",
                "before_snapshot",
                "snapshot",
                "snapshot",
                "publish_before",
                "publish_before",
                "publish_after",
                "publish_after",
                "frame_accepted",
                "frame_accepted",
                "frame_incremental",
                "frame_incremental",
                "cleanup",
                "cleanup",
            ]
        );
    }

    #[test]
    #[should_panic(expected = "duplicate workspace window plugin registration")]
    fn workspace_window_mount_rejects_duplicate_ids() {
        let events = Rc::new(RefCell::new(Vec::new()));
        let mut mount = WorkspaceWindowMount::<(), Vec<&'static str>>::default();
        mount.register(Box::new(LogPlugin {
            id: "dup",
            events: events.clone(),
        }));
        mount.register(Box::new(LogPlugin { id: "dup", events }));
    }
}
