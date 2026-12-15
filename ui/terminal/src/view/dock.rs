//! Terminal bindings mounted at the Dock's stable content layer.
use nsh_core::prelude::*;
use octarium_api::WorkspaceKey;
use octarium_ui_kit::file_links::FileTarget;
use octarium_ui_surface::{
    frame::{LeafId, Placements, Projection, RetainedContent, retained_tile_body},
    plugin::InstanceKey,
    plugin::ResourceKey,
};
use std::{cell::RefCell, rc::Rc};

use super::{
    KIND, RetainedTerminalHost, TerminalFocus, TerminalFont, TerminalInputRecovery, WindowMounts,
};

type TerminalActions = Rc<dyn Fn(&WorkspaceKey, u64) -> TerminalDockActions>;

/// What the window reports about its workspace observation. The kind decides
/// whether a binding is visible; the window only supplies facts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Observation {
    Disconnected,
    Pending,
    Observing {
        workspace: WorkspaceKey,
        request: u64,
    },
}
type OpenFile = Box<dyn Fn(LeafId, &FileTarget) -> bool>;

pub struct TerminalDock {
    pub bindings: Box<dyn Fn() -> Option<Vec<crate::binding::BindingView>>>,
    pub mounts: WindowMounts,
    pub geometry: Memo<Projection>,
    pub placements: Signal<Placements>,
    pub workspace_visible: Memo<bool>,
    pub compact: Memo<bool>,
    pub font: Memo<TerminalFont>,
    pub copy: ReadSignal<Rc<RefCell<octarium_i18n::I18n>>>,
    pub observation: Rc<dyn Fn() -> Observation>,
    pub primary_surface: Rc<dyn Fn(LeafId) -> bool>,
    pub has_leaf: Rc<dyn Fn(LeafId) -> bool>,
    pub activate: Rc<dyn Fn(ResourceKey)>,
    pub native_clip_guard: Rc<dyn Fn() -> Box<dyn std::any::Any>>,
    pub actions: TerminalActions,
}

pub struct TerminalDockActions {
    pub focus: TerminalFocus,
    pub open_file: OpenFile,
    pub recover_input: Box<dyn FnOnce(TerminalInputRecovery)>,
    pub close_settled: Box<dyn Fn(LeafId)>,
}

impl RetainedContent for TerminalDock {
    type Reclaim<'a> = bool;

    fn can_reclaim(composing: bool) -> bool {
        !composing
    }

    fn mount(self) -> AnyElement {
        self.mount_dock()
    }
}

impl TerminalDock {
    pub fn mount_dock(self) -> AnyElement {
        let bindings = KIND.retained_bindings(self.mounts.composing(), self.bindings);
        each(
            move || bindings.get(),
            |binding| binding.request,
            move |live_binding, _| {
                let _guard = (self.native_clip_guard)();
                let binding = live_binding.get_untracked();
                let request = binding.request;
                let workspace = binding.scope.workspace().clone();
                let placements = self.placements;
                let instance = InstanceKey::new(
                    Some(serde_json::to_string(&workspace).unwrap_or_default()),
                    ResourceKey::new(crate::view::KIND_NAME, request.to_string()),
                );
                let placed = instance.clone();
                let owner = computed(move || placements.with(|p| p.leaf_of(&placed)));
                let mount = self.mounts.mount(request);
                let pin = mount.composing();
                let observation = self.observation.clone();
                let primary_surface = self.primary_surface.clone();
                let workspace_visible = self.workspace_visible;
                let actions = (self.actions)(&workspace, request);
                let keyboard = actions.focus.clone();
                let visible_instance = instance.clone();
                let visible = computed(move || {
                    if pin.get() {
                        return true;
                    }
                    if !workspace_visible.get() {
                        return false;
                    }
                    let Some(leaf) = owner.get() else {
                        return false;
                    };
                    matches!(
                        observation(),
                        Observation::Observing { workspace: observed, request: authority }
                            if observed == workspace && authority == live_binding.get().authority_request
                    ) && placements.with(|placements| {
                        placements.presents(&visible_instance, leaf)
                            || (primary_surface(leaf)
                                && placements.leaf_of(&visible_instance) == Some(leaf))
                    })
                });
                let geometry = self.geometry;
                let bounds = computed(move || {
                    owner
                        .get()
                        .and_then(|id| {
                            geometry.with(|g| {
                                g.leaves
                                    .iter()
                                    .find(|(leaf, _)| *leaf == id)
                                    .map(|(_, r)| *r)
                            })
                        })
                        .unwrap_or_default()
                });
                let has_leaf = self.has_leaf.clone();
                let font = self.font;
                let compact = self.compact;
                let body = KIND.retained_body(
                    binding,
                    |leaf| {
                        leaf.with_file_open(Rc::new(move |target| {
                            let Some(id) = owner.get_untracked() else {
                                return false;
                            };
                            untracked(|| visible.get() && !pin.get() && has_leaf(id))
                                && (actions.open_file)(id, target)
                        }))
                        .with_focus(actions.focus)
                        .with_composing(pin)
                        .with_visibility(move || visible.get())
                        .with_touch_keys(compact)
                        .with_font(move || font.get())
                    },
                    RetainedTerminalHost {
                        copy: self.copy,
                        recovery: actions.recover_input,
                        publish: Box::new(move |projection| mount.publish(projection)),
                        placement: owner,
                        close_settled: actions.close_settled,
                    },
                );
                let focus = element_ref();
                let activate = self.activate.clone();
                let leaving = keyboard.clone();
                focus.on_focus_out(move || leaving.left());
                focus.on_focus_in(move || {
                    if owner.get_untracked().is_some() && visible.get_untracked() {
                        keyboard.entered();
                        activate(ResourceKey::new(
                            crate::view::KIND_NAME,
                            request.to_string(),
                        ))
                    }
                });
                retained_tile_body(
                    &focus,
                    move || {
                        let rect = bounds.get();
                        [rect.x, rect.y, rect.width, rect.height]
                    },
                    move || visible.get(),
                )
                .child(octarium_ui_kit::native::clip_scope(focus, || 0.0, body))
            },
        )
    }
}
