//! Single-threaded UI window feature plugin registry and typed handle store.

use std::{
    any::{Any, TypeId},
    collections::{HashMap, HashSet},
};

use octarium_api::WorkspaceKey;

#[derive(Default)]
pub struct WindowFeatureHandles {
    handles: HashMap<TypeId, Box<dyn Any>>,
}

impl WindowFeatureHandles {
    pub fn insert<H: 'static>(&mut self, handle: H) {
        self.handles.insert(TypeId::of::<H>(), Box::new(handle));
    }

    pub fn get<H: 'static>(&self) -> Option<&H> {
        self.handles
            .get(&TypeId::of::<H>())
            .and_then(|boxed| boxed.downcast_ref::<H>())
    }

    pub fn get_mut<H: 'static>(&mut self) -> Option<&mut H> {
        self.handles
            .get_mut(&TypeId::of::<H>())
            .and_then(|boxed| boxed.downcast_mut::<H>())
    }
}

pub trait WindowFeature {
    fn id(&self) -> &'static str;

    fn blocks_navigation(&self) -> bool {
        false
    }

    fn on_poll(&mut self) {}

    fn on_workspace_selected(&mut self, _workspace: Option<&WorkspaceKey>) {}

    fn on_shutdown(&mut self) {}
}

#[derive(Default)]
pub struct WindowFeatureRegistry {
    features: Vec<Box<dyn WindowFeature>>,
    ids: HashSet<&'static str>,
}

impl WindowFeatureRegistry {
    pub fn register(&mut self, feature: Box<dyn WindowFeature>) {
        let id = feature.id();
        assert!(
            self.ids.insert(id),
            "duplicate window feature registration for id '{id}'"
        );
        self.features.push(feature);
    }

    pub fn any_blocks_navigation(&self) -> bool {
        self.features
            .iter()
            .any(|feature| feature.blocks_navigation())
    }

    pub fn poll_all(&mut self) {
        for feature in &mut self.features {
            feature.on_poll();
        }
    }

    pub fn notify_workspace_selected(&mut self, workspace: Option<&WorkspaceKey>) {
        for feature in &mut self.features {
            feature.on_workspace_selected(workspace);
        }
    }

    pub fn notify_shutdown(&mut self) {
        for feature in &mut self.features {
            feature.on_shutdown();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use octarium_api::BackendId;
    use octarium_domain::workspace::WorkspaceId;

    use super::*;

    struct LogFeature {
        id: &'static str,
        events: Rc<RefCell<Vec<&'static str>>>,
    }

    impl WindowFeature for LogFeature {
        fn id(&self) -> &'static str {
            self.id
        }

        fn on_poll(&mut self) {
            self.events.borrow_mut().push("poll");
        }

        fn on_workspace_selected(&mut self, _workspace: Option<&WorkspaceKey>) {
            self.events.borrow_mut().push("select");
        }

        fn on_shutdown(&mut self) {
            self.events.borrow_mut().push("shutdown");
        }
    }

    #[test]
    fn handles_and_registry_dispatch_in_order() {
        let mut handles = WindowFeatureHandles::default();
        handles.insert(42_u32);
        assert_eq!(handles.get::<u32>(), Some(&42));
        *handles.get_mut::<u32>().unwrap() = 7;
        assert_eq!(handles.get::<u32>(), Some(&7));

        let events = Rc::new(RefCell::new(Vec::new()));
        let mut registry = WindowFeatureRegistry::default();
        registry.register(Box::new(LogFeature {
            id: "alpha",
            events: events.clone(),
        }));
        let ws = WorkspaceKey {
            backend: BackendId::parse("local").unwrap(),
            workspace: WorkspaceId::parse("demo").unwrap(),
        };
        registry.notify_workspace_selected(Some(&ws));
        registry.poll_all();
        registry.notify_shutdown();
        assert_eq!(*events.borrow(), vec!["select", "poll", "shutdown"]);
    }

    #[test]
    fn registry_reports_navigation_blocks() {
        struct BlockingFeature {
            id: &'static str,
            blocked: bool,
        }
        impl WindowFeature for BlockingFeature {
            fn id(&self) -> &'static str {
                self.id
            }

            fn blocks_navigation(&self) -> bool {
                self.blocked
            }
        }

        let mut registry = WindowFeatureRegistry::default();
        assert!(!registry.any_blocks_navigation());
        registry.register(Box::new(BlockingFeature {
            id: "idle",
            blocked: false,
        }));
        assert!(!registry.any_blocks_navigation());
        registry.register(Box::new(BlockingFeature {
            id: "active",
            blocked: true,
        }));
        assert!(registry.any_blocks_navigation());
    }

    #[test]
    #[should_panic(expected = "duplicate window feature registration")]
    fn registry_rejects_duplicate_ids() {
        let events = Rc::new(RefCell::new(Vec::new()));
        let mut registry = WindowFeatureRegistry::default();
        registry.register(Box::new(LogFeature {
            id: "dup",
            events: events.clone(),
        }));
        registry.register(Box::new(LogFeature { id: "dup", events }));
    }
}
