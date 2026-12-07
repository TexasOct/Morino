//! Generic window lifecycle mount point for plugins hosted under a workspace window.

use std::collections::HashSet;

pub trait WorkspaceWindowPlugin<C, S> {
    fn id(&self) -> &'static str;

    fn on_pre_frame(&self, _cx: &C) {}

    fn on_before_snapshot(&self, _cx: &C) {}

    fn on_snapshot(&self, _cx: &C, _snapshot: &mut S) {}

    fn before_model_published(&self, _cx: &C, _model: &mut S) {}

    fn after_model_published(&self, _cx: &C) {}

    fn on_frame(&self, _cx: &C, _accepted_snapshot: bool) {}

    fn on_cleanup(&self, _cx: &C) {}
}

pub struct WorkspaceWindowMount<C, S> {
    plugins: Vec<Box<dyn WorkspaceWindowPlugin<C, S>>>,
    ids: HashSet<&'static str>,
}

impl<C, S> Default for WorkspaceWindowMount<C, S> {
    fn default() -> Self {
        Self {
            plugins: Vec::new(),
            ids: HashSet::new(),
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
        self.plugins.push(plugin);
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

    pub fn apply_snapshot(&self, cx: &C, snapshot: &mut S) {
        for plugin in &self.plugins {
            plugin.on_snapshot(cx, snapshot);
        }
    }

    pub fn before_model_published(&self, cx: &C, model: &mut S) {
        for plugin in &self.plugins {
            plugin.before_model_published(cx, model);
        }
    }

    pub fn after_model_published(&self, cx: &C) {
        for plugin in &self.plugins {
            plugin.after_model_published(cx);
        }
    }

    pub fn poll_frame(&self, cx: &C, accepted_snapshot: bool) {
        for plugin in &self.plugins {
            plugin.on_frame(cx, accepted_snapshot);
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

        fn on_snapshot(&self, _: &(), snapshot: &mut Vec<&'static str>) {
            self.events.borrow_mut().push("snapshot");
            snapshot.push(self.id);
        }

        fn before_model_published(&self, _: &(), model: &mut Vec<&'static str>) {
            self.events.borrow_mut().push("before_model_published");
            model.push("published");
        }

        fn after_model_published(&self, _: &()) {
            self.events.borrow_mut().push("after_model_published");
        }

        fn on_frame(&self, _: &(), accepted_snapshot: bool) {
            self.events.borrow_mut().push(if accepted_snapshot {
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
        mount.pre_frame(&());
        mount.before_snapshot(&());
        mount.apply_snapshot(&(), &mut snapshot);
        mount.before_model_published(&(), &mut snapshot);
        mount.after_model_published(&());
        mount.poll_frame(&(), true);
        mount.poll_frame(&(), false);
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
                "before_model_published",
                "before_model_published",
                "after_model_published",
                "after_model_published",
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
