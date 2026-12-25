//! Exercise the client shell and native presentation without a desktop window.
#![allow(dead_code)]
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use nsh_core::{
    ApproxTextEngine, Bounds, Core, EventKind, EventPayload, MountItem, NodeId, Points, Size,
    element::{JsEvent, Root},
};

pub struct Harness {
    keys: nsh_core::keymap::Keymap,
    pub core: Core<ApproxTextEngine>,
    pub frames: HashMap<NodeId, Bounds<Points>>,
    pub parents: HashMap<NodeId, NodeId>,
    pub styles: HashMap<NodeId, nsh_core::ViewStyle>,
    pub components: HashMap<NodeId, String>,
    pub component_props: HashMap<NodeId, HashMap<String, serde_json::Value>>,
    pub labels: HashMap<String, NodeId>,
    pub ids: HashMap<String, NodeId>,
    pub inputs: HashSet<NodeId>,
    pub context_hosts: HashSet<NodeId>,
    pub texts: HashMap<NodeId, String>,
    pub disabled: HashMap<NodeId, bool>,
}
impl Harness {
    pub fn new(root: &Root, width: f32, height: f32) -> Self {
        Self::with_motion(root, width, height, false)
    }

    pub fn without_motion(root: &Root, width: f32, height: f32) -> Self {
        Self::with_motion(root, width, height, true)
    }

    pub fn with_storage(
        root: &Root,
        width: f32,
        height: f32,
        storage: Arc<dyn nsh_core::storage::StorageBackend>,
    ) -> Self {
        Self::with_motion_and_storage(root, width, height, false, Some(storage))
    }

    pub fn phone(
        root: &Root,
        width: f32,
        height: f32,
        safe_area: nsh_core::EdgeInsets,
        keyboard_height: f32,
    ) -> Self {
        let size = Size::new(Points(width), Points(height));
        let mut core = Core::new(ApproxTextEngine, size);
        core.set_environment(nsh_core::element::Environment {
            window: size,
            os: nsh_core::platform::Os::Ios,
            idiom: nsh_core::platform::Idiom::Phone,
            safe_area,
            keyboard_height: Points(keyboard_height),
            ..Default::default()
        });
        core.set_components(nsh_base::registry());
        core.mount_root(root);
        let mut app = Self {
            core,
            keys: Default::default(),
            frames: HashMap::new(),
            parents: HashMap::new(),
            styles: HashMap::new(),
            components: HashMap::new(),
            component_props: HashMap::new(),
            labels: HashMap::new(),
            ids: HashMap::new(),
            inputs: HashSet::new(),
            context_hosts: HashSet::new(),
            texts: HashMap::new(),
            disabled: HashMap::new(),
        };
        app.settle();
        app
    }

    pub fn set_phone_env(
        &mut self,
        width: f32,
        height: f32,
        safe_area: nsh_core::EdgeInsets,
        keyboard_height: f32,
    ) {
        let size = Size::new(Points(width), Points(height));
        self.core.set_viewport(size);
        self.core.set_environment(nsh_core::element::Environment {
            window: size,
            os: nsh_core::platform::Os::Ios,
            idiom: nsh_core::platform::Idiom::Phone,
            safe_area,
            keyboard_height: Points(keyboard_height),
            ..Default::default()
        });
        self.settle();
    }

    pub fn back_press(&mut self) -> bool {
        let handled =
            self.core
                .component_event(nsh_core::ROOT_ID, EventKind::BackPress, &EventPayload::None);
        self.settle();
        handled
    }

    fn with_motion(root: &Root, width: f32, height: f32, reduce_motion: bool) -> Self {
        Self::with_motion_and_storage(root, width, height, reduce_motion, None)
    }

    fn with_motion_and_storage(
        root: &Root,
        width: f32,
        height: f32,
        reduce_motion: bool,
        storage: Option<Arc<dyn nsh_core::storage::StorageBackend>>,
    ) -> Self {
        let size = Size::new(Points(width), Points(height));
        let mut core = Core::new(ApproxTextEngine, size);
        if let Some(storage) = storage {
            core.set_storage(Some(storage));
        }
        core.set_environment(nsh_core::element::Environment {
            window: size,
            os: nsh_core::platform::Os::MacOs,
            idiom: nsh_core::platform::Idiom::Desktop,
            reduce_motion,
            ..Default::default()
        });
        core.set_components(nsh_base::registry());
        core.mount_root(root);
        let mut app = Self {
            core,
            keys: Default::default(),
            frames: HashMap::new(),
            parents: HashMap::new(),
            styles: HashMap::new(),
            components: HashMap::new(),
            component_props: HashMap::new(),
            labels: HashMap::new(),
            ids: HashMap::new(),
            inputs: HashSet::new(),
            context_hosts: HashSet::new(),
            texts: HashMap::new(),
            disabled: HashMap::new(),
        };
        app.settle();
        app
    }

    pub fn has_test_id(&self, id: &str) -> bool {
        self.ids.contains_key(id)
    }

    pub fn change_text(&mut self, label: &str, text: &str) {
        let node = self.labels[label];
        self.core.input_changed(node, text, 1);
        assert!(self.core.component_event(
            node,
            EventKind::ChangeText,
            &EventPayload::Text {
                text: text.into(),
                count: 1,
            },
        ));
        self.settle();
    }

    pub fn press(&mut self, label: &str) {
        assert!(self.core.component_event(
            self.labels[label],
            EventKind::Press,
            &EventPayload::None
        ));
        self.settle();
    }

    pub fn context_menu(&mut self, label: &str) {
        let mut id = self.labels[label];
        while !self.context_hosts.contains(&id) {
            id = self.parents[&id];
        }
        assert!(self.core.component_event(
            id,
            EventKind::ContextMenu,
            &EventPayload::ContextMenu(nsh_core::ContextMenuEvent::new(
                nsh_core::Point::new(Points(4.0), Points(5.0)),
                nsh_core::Point::new(Points(140.0), Points(160.0)),
                nsh_core::keymap::Modifiers::default(),
                Some(nsh_core::PointerType::Mouse),
            )),
        ));
        self.settle();
    }

    pub fn escape(&mut self) {
        let key = nsh_core::keymap::Keystroke::parse_with("escape", true).unwrap();
        let binding = self
            .keys
            .find_in(nsh_core::ROOT_ID, key, false, false)
            .fired()
            .expect("dismissible overlay");
        assert!(self.core.component_event(
            nsh_core::ROOT_ID,
            EventKind::KeyCommand,
            &EventPayload::Value(nsh_core::PayloadValue::Number(binding as f64))
        ));
        self.settle();
    }

    pub fn shortcut(&mut self, chord: &str) -> bool {
        let key = nsh_core::keymap::Keystroke::parse_with(chord, true).unwrap();
        let Some(binding) = self
            .keys
            .find_in(nsh_core::ROOT_ID, key, false, false)
            .fired()
        else {
            return false;
        };
        assert!(self.core.component_event(
            nsh_core::ROOT_ID,
            EventKind::KeyCommand,
            &EventPayload::Value(nsh_core::PayloadValue::Number(binding as f64))
        ));
        self.settle();
        true
    }

    pub fn settle(&mut self) {
        for _ in 0..24 {
            let mut events = Vec::new();
            self.core.take_events(&mut events);
            for event in events {
                match event {
                    JsEvent::LayoutListener {
                        host,
                        id,
                        listener,
                        frame,
                    } => {
                        self.core.component_layout(host, id, &listener, frame);
                    }
                    JsEvent::Event(id, kind, payload) => {
                        self.core.component_event(id, kind, &payload);
                    }
                    _ => {}
                }
            }
            self.core.run_component_tasks();
            let Some(batch) = self.core.commit() else {
                continue;
            };
            for item in batch.items {
                match item {
                    MountItem::Keymap(keys) => self.keys = (*keys).clone(),
                    MountItem::Frame { id, frame } => {
                        self.frames.insert(id, frame);
                    }
                    MountItem::ViewStyle { id, style } => {
                        self.styles.insert(id, *style);
                    }
                    MountItem::Insert { parent, child, .. } => {
                        self.parents.insert(child, parent);
                    }
                    MountItem::Create { id, kind } => {
                        if kind == nsh_core::ViewKind::Input {
                            self.inputs.insert(id);
                        }
                    }
                    MountItem::Text { id, text, .. } => {
                        self.texts.insert(id, text.text.to_string());
                    }
                    MountItem::Component { id, name } => {
                        self.components.insert(id, name.to_string());
                    }
                    MountItem::ComponentProps { id, props } => {
                        let values = self.component_props.entry(id).or_default();
                        for (key, value) in props {
                            if let Some(value) = value {
                                values.insert(key.to_string(), value);
                            } else {
                                values.remove(key.as_ref());
                            }
                        }
                    }
                    MountItem::ViewProps { id, props } => {
                        self.ids.retain(|_, node| *node != id);
                        if let Some(key) = &props.test_id {
                            self.ids.insert(key.to_string(), id);
                        }
                        self.disabled.insert(id, props.accessibility.state.disabled);
                        self.label(id, props.accessibility.label.as_deref());
                    }
                    MountItem::AccessibilityLabel { id, label } => self.label(id, label.as_deref()),
                    MountItem::Events { id, events } => {
                        if events.contains(EventKind::ContextMenu) {
                            self.context_hosts.insert(id);
                        } else {
                            self.context_hosts.remove(&id);
                        }
                    }
                    MountItem::Delete { id } => {
                        self.frames.remove(&id);
                        self.parents.remove(&id);
                        self.styles.remove(&id);
                        self.components.remove(&id);
                        self.component_props.remove(&id);
                        self.inputs.remove(&id);
                        self.context_hosts.remove(&id);
                        self.texts.remove(&id);
                        self.disabled.remove(&id);
                        self.ids.retain(|_, node| *node != id);
                        self.label(id, None);
                    }
                    _ => {}
                }
            }
        }
    }
    fn label(&mut self, id: NodeId, label: Option<&str>) {
        self.labels.retain(|_, node| *node != id);
        if let Some(label) = label {
            self.labels.insert(label.into(), id);
        }
    }
}
