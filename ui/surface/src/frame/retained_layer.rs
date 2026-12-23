//! The global flat retained layer.
//!
//! Native views (editors, terminals, sessions) are mounted here exactly once,
//! keyed by [`InstanceKey`], and only projected: moving a tab between leaves
//! changes its rectangle, never its mount. The host never keys by leaf.

use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
};

use nsh_core::{
    element::{EngineId, engine_id, reactive::create_root},
    prelude::{AnyElement, Owner},
};

use crate::{
    frame::state::{FrameState, LeafId},
    plugin::{InstanceKey, MountMode, SurfaceSlot},
};

/// One projected native view.
pub struct RetainedSlot {
    pub key: InstanceKey,
    /// Mounted once for the whole instance lifetime.
    pub(super) element: RefCell<Option<(Owner, AnyElement)>>,
    engine: Option<EngineId>,
    pub(super) mounts: Cell<u32>,
    pub leaf: LeafId,
    /// `None` hides it (unselected tab, maximized elsewhere).
    pub rect: Option<[f32; 4]>,
    pub visible: bool,
    pub header_visible: bool,
    pub clip_scope: Option<[f32; 4]>,
}

impl Drop for RetainedSlot {
    fn drop(&mut self) {
        // A panel may close before the next commit adopts its body.
        if let Some((owner, _)) = self.element.take()
            && self.engine.is_some()
            && engine_id() == self.engine
        {
            owner.dispose();
        }
    }
}

/// The render-facing copy of one slot, without the mounted element.
#[derive(Clone, Debug, PartialEq)]
pub struct RetainedProjection {
    pub key: InstanceKey,
    pub leaf: LeafId,
    pub rect: Option<[f32; 4]>,
    pub visible: bool,
    pub header_visible: bool,
    pub clip_scope: Option<[f32; 4]>,
}

/// The one retained layer of a frame.
#[derive(Default)]
pub struct RetainedLayerHost {
    slots: BTreeMap<InstanceKey, RetainedSlot>,
    live_mount: bool,
}

impl RetainedLayerHost {
    /// Defer retained mounting to the live NSH render tree so mounted bodies
    /// inherit the window's reactive `Owner` and contexts (`Occlusion`, fonts,
    /// shortcuts, native presentation).
    pub(super) fn enable_live_mount(&mut self) {
        self.live_mount = true;
        for slot in self.slots.values_mut() {
            if let Some((owner, _)) = slot.element.take() {
                if slot.engine.is_some() && engine_id() == slot.engine {
                    owner.dispose();
                }
                slot.mounts.set(0);
            }
        }
    }

    pub(super) fn record_mount(&self, key: &InstanceKey) {
        if let Some(slot) = self.slots.get(key) {
            slot.mounts.set(slot.mounts.get().saturating_add(1));
        }
    }

    /// Project the frame into the layer, mounting new instances once.
    pub fn sync(&mut self, frame: &FrameState) {
        for instance in frame.instances() {
            if instance.slot != SurfaceSlot::Tiling {
                continue;
            }
            let Some(descriptor) = frame.registry().descriptor(instance.kind) else {
                continue;
            };
            if descriptor.mount_mode != MountMode::RetainedLayer {
                continue;
            }
            if !self.slots.contains_key(&instance.key) {
                let (element, mounts) = if self.live_mount {
                    (None, 0)
                } else {
                    (Some(create_root(|| instance.instance.mount())), 1)
                };
                self.slots.insert(
                    instance.key.clone(),
                    RetainedSlot {
                        key: instance.key.clone(),
                        element: RefCell::new(element),
                        engine: engine_id(),
                        mounts: Cell::new(mounts),
                        leaf: instance.leaf,
                        rect: None,
                        visible: false,
                        header_visible: true,
                        clip_scope: None,
                    },
                );
            }

            let facts = frame.instance_facts(&instance.key);

            let slot = self.slots.get_mut(&instance.key).expect("just inserted");
            slot.leaf = instance.leaf;
            slot.rect = facts.bounds;
            slot.visible = facts.visible;
            slot.header_visible = facts.header_visible;
            slot.clip_scope = facts.clip_scope;
        }
        self.slots.retain(|key, _| frame.instance(key).is_some());
    }

    pub fn slots(&self) -> impl Iterator<Item = &RetainedSlot> {
        self.slots.values()
    }

    pub fn slot(&self, key: &InstanceKey) -> Option<&RetainedSlot> {
        self.slots.get(key)
    }

    /// How many times this instance's body was mounted. Always 1 while it
    /// lives, whatever the tiling does.
    pub fn mounts(&self, key: &InstanceKey) -> u32 {
        self.slots
            .get(key)
            .map(|slot| slot.mounts.get())
            .unwrap_or(0)
    }

    pub fn len(&self) -> usize {
        self.slots.len()
    }

    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    /// A cloneable projection of every slot, for the render tree.
    pub fn projections(&self) -> Vec<RetainedProjection> {
        self.slots
            .values()
            .map(|slot| RetainedProjection {
                key: slot.key.clone(),
                leaf: slot.leaf,
                rect: slot.rect,
                visible: slot.visible,
                header_visible: slot.header_visible,
                clip_scope: slot.clip_scope,
            })
            .collect()
    }
}
