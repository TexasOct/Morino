//! Dispatch workspace window callbacks in registration order.

use std::collections::HashSet;

use octarium_ui_plugin_wire::{KindId, PluginManifest};

use crate::api::workspace_window::{FramePhase, FrameServices, HostFacts, WorkspaceWindowPlugin};
use crate::slot::StoreSlotFactory;

pub struct WorkspaceWindowMount<C> {
    plugins: Vec<Box<dyn WorkspaceWindowPlugin<C>>>,
    ids: HashSet<String>,
    stores: Vec<Box<dyn StoreSlotFactory>>,
    manifests: Vec<PluginManifest>,
}

impl<C> Default for WorkspaceWindowMount<C> {
    fn default() -> Self {
        Self {
            plugins: Vec::new(),
            ids: HashSet::new(),
            stores: Vec::new(),
            manifests: Vec::new(),
        }
    }
}

impl<C> WorkspaceWindowMount<C> {
    /// Record what a plugin declared.
    ///
    /// This is the one place a plugin is deduplicated: the manifest names the
    /// plugin, so registering the same plugin twice is refused before any
    /// callback runs. It also keeps the declaration of a plugin that
    /// contributes no window callbacks.
    pub fn declare(&mut self, manifest: PluginManifest) {
        assert!(
            self.ids.insert(manifest.plugin.clone()),
            "duplicate workspace window plugin registration for '{}'",
            manifest.plugin
        );
        self.manifests.push(manifest);
    }

    /// Register a plugin's callbacks. Its manifest must be declared first.
    pub fn register(&mut self, plugin: Box<dyn WorkspaceWindowPlugin<C>>) {
        self.stores.extend(plugin.store_factories());
        self.plugins.push(plugin);
    }

    /// Every kind the registered plugins declared, in registration order.
    pub fn declared_kinds(&self) -> impl Iterator<Item = &KindId> {
        self.manifests.iter().flat_map(|manifest| &manifest.kinds)
    }
    /// Every registered manifest, in registration order.
    pub fn manifests(&self) -> &[PluginManifest] {
        &self.manifests
    }
    /// Every registered feature store factory, in registration order.
    pub fn store_factories(&self) -> &[Box<dyn StoreSlotFactory>] {
        &self.stores
    }

    pub fn pre_frame(&self, cx: &C, services: &FrameServices<'_>) {
        for plugin in &self.plugins {
            plugin.on_pre_frame(cx, services);
        }
    }

    pub fn before_snapshot(&self, cx: &C, services: &FrameServices<'_>) {
        for plugin in &self.plugins {
            plugin.on_before_snapshot(cx, services);
        }
    }

    pub fn apply_snapshot(&self, cx: &C, services: &FrameServices<'_>, facts: &HostFacts<'_>) {
        for plugin in &self.plugins {
            plugin.on_snapshot(cx, services, facts);
        }
    }

    pub fn publish(&self, cx: &C, services: &FrameServices<'_>, phase: FramePhase) {
        for plugin in &self.plugins {
            plugin.on_publish(cx, services, phase);
        }
    }

    /// Run every plugin's frame write and report whether any of them published.
    ///
    /// Plugins run in registration order, so a later plugin still sees the
    /// store an earlier one wrote.
    pub fn poll_frame(&self, cx: &C, services: &FrameServices<'_>, facts: &HostFacts<'_>) -> bool {
        self.plugins.iter().fold(false, |published, plugin| {
            plugin.on_frame(cx, services, facts) || published
        })
    }

    pub fn cleanup(&self, cx: &C, services: &FrameServices<'_>) {
        for plugin in &self.plugins {
            plugin.on_cleanup(cx, services);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use super::*;

    struct LogPlugin {
        events: Rc<RefCell<Vec<&'static str>>>,
    }

    impl WorkspaceWindowPlugin<()> for LogPlugin {
        fn on_pre_frame(&self, _: &(), _: &FrameServices<'_>) {
            self.events.borrow_mut().push("pre_frame");
        }

        fn on_before_snapshot(&self, _: &(), _: &FrameServices<'_>) {
            self.events.borrow_mut().push("before_snapshot");
        }

        fn on_snapshot(&self, _: &(), _: &FrameServices<'_>, _: &HostFacts<'_>) {
            self.events.borrow_mut().push("snapshot");
        }

        fn on_publish(&self, _: &(), _: &FrameServices<'_>, phase: FramePhase) {
            match phase {
                FramePhase::PublishBefore => self.events.borrow_mut().push("publish_before"),
                FramePhase::PublishAfter => self.events.borrow_mut().push("publish_after"),
                other => panic!("the mount only publishes, not {other:?}"),
            }
        }

        fn on_frame(&self, _: &(), _: &FrameServices<'_>, facts: &HostFacts<'_>) -> bool {
            self.events.borrow_mut().push(if facts.accepted_snapshot {
                "frame_accepted"
            } else {
                "frame_incremental"
            });
            facts.accepted_snapshot
        }

        fn on_cleanup(&self, _: &(), _: &FrameServices<'_>) {
            self.events.borrow_mut().push("cleanup");
        }
    }

    #[test]
    fn workspace_window_mount_dispatches_all_phases_in_registration_order() {
        let events = Rc::new(RefCell::new(Vec::new()));
        let mut mount = WorkspaceWindowMount::default();
        mount.declare(PluginManifest::builtin("first", []));
        mount.register(Box::new(LogPlugin {
            events: events.clone(),
        }));
        mount.declare(PluginManifest::builtin("second", []));
        mount.register(Box::new(LogPlugin {
            events: events.clone(),
        }));
        let services = FrameServices {
            stores: &crate::slot::StoreSlots::default(),
            features: &(),
            window: &crate::host::window::WindowFeatureHandles::default(),
        };
        let accepted = HostFacts {
            request: 1,
            service: None,
            selected: None,
            connected: true,
            observing: true,
            accepted_snapshot: true,
        };
        mount.pre_frame(&(), &services);
        mount.before_snapshot(&(), &services);
        mount.apply_snapshot(&(), &services, &accepted);
        mount.publish(&(), &services, FramePhase::PublishBefore);
        mount.publish(&(), &services, FramePhase::PublishAfter);
        mount.poll_frame(&(), &services, &accepted);
        mount.poll_frame(
            &(),
            &services,
            &HostFacts {
                accepted_snapshot: false,
                ..accepted
            },
        );
        mount.cleanup(&(), &services);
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
    #[should_panic(expected = "duplicate workspace window plugin registration for 'dup'")]
    fn workspace_window_mount_rejects_duplicate_manifests() {
        let mut mount = WorkspaceWindowMount::<()>::default();
        mount.declare(PluginManifest::builtin("dup", []));
        mount.declare(PluginManifest::builtin("dup", []));
    }

    #[test]
    fn declaring_a_manifest_keeps_the_plugin_name_and_its_kinds() {
        let mut mount = WorkspaceWindowMount::<()>::default();
        mount.declare(PluginManifest::builtin(
            "test.plugin",
            [KindId::from_static("demo")],
        ));
        assert_eq!(mount.manifests().len(), 1);
        assert_eq!(
            mount.declared_kinds().collect::<Vec<_>>(),
            [&KindId::from_static("demo")]
        );
    }
}
