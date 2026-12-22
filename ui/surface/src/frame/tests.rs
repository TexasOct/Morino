//! Mock-plugin integration tests for the frame engine.
//!
//! One inline plugin, one retained-layer plugin, two drawer plugins with
//! different width policies, a mergeable plugin, a guard-holding plugin and
//! two close-weight plugins exercise the whole contract headlessly.

use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, HashMap},
    rc::Rc,
};

use nsh_core::{
    AccessibilityRole, ApproxTextEngine, Core, MountItem, NodeId,
    element::{Root, Styled, reactive::Runtime},
    prelude::*,
};
use octarium_i18n::message::UiText;

use crate::{
    frame::close::{CloseJob, CloseKind, CloseProgress, ClosePrompt, ClosePromptItem},
    frame::{
        CloseOutcome, DragAnchor, DragTarget, DrawerLayoutMode, EscapeAction, EscapeSignals,
        FrameLayoutDocument, FrameServices, FrameState, MAX_PERSISTED_LABEL_BYTES,
        RetainedLayerHost, SinglePaneReason, SplitAxis, SplitEdge, TilingNode, pane_cards,
    },
    plugin::ResourceKey,
    plugin::{
        ContentFocus, DrawerSpec, DrawerWidthRange, GuardKind, HostBridge, HostCommand,
        InstanceKey, LifecycleEvent, MountMode, PanelDescriptor, PanelInstance, PanelProvider,
        PlacementHint, PluginRegistry, SurfaceSlot, TabPresentation, WindowFocusHook,
        test_snapshot, test_snapshot_with_compact,
    },
};

fn in_owner<T>(run: impl FnOnce() -> T) -> T {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    run()
}

fn kind_of(name: &str) -> &'static str {
    match name {
        "inline" => "mock.inline",
        "retained" => "mock.retained",
        "merge" => "mock.merge",
        "guard" => "mock.guard",
        "close.a" => "mock.close.a",
        "close.b" => "mock.close.b",
        "drawer.a" => "mock.drawer.a",
        "drawer.b" => "mock.drawer.b",
        other => panic!("unknown mock kind: {other}"),
    }
}

#[derive(Default)]
struct Recorder {
    mounts: RefCell<BTreeMap<String, u32>>,
    instantiations: RefCell<BTreeMap<String, u32>>,
    saved_labels: RefCell<BTreeMap<String, Option<String>>>,
    actions: RefCell<Vec<(String, String, serde_json::Value)>>,
    lifecycle: RefCell<Vec<(String, LifecycleEvent)>>,
}

impl Recorder {
    fn mount(&self, key: &str) {
        *self.mounts.borrow_mut().entry(key.to_owned()).or_default() += 1;
    }

    fn mounts(&self, key: &str) -> u32 {
        self.mounts.borrow().get(key).copied().unwrap_or(0)
    }

    fn instantiated(&self, key: &str) -> u32 {
        self.instantiations.borrow().get(key).copied().unwrap_or(0)
    }

    fn record_instantiation(&self, key: &str) {
        *self
            .instantiations
            .borrow_mut()
            .entry(key.to_owned())
            .or_default() += 1;
    }

    fn action(&self, key: &str, action: &str, payload: &serde_json::Value) {
        self.actions
            .borrow_mut()
            .push((key.to_owned(), action.to_owned(), payload.clone()));
    }

    fn actions_for(&self, key: &str) -> Vec<(String, serde_json::Value)> {
        self.actions
            .borrow()
            .iter()
            .filter(|(target, _, _)| target == key)
            .map(|(_, action, payload)| (action.clone(), payload.clone()))
            .collect()
    }

    fn lifecycle(&self, key: &str, event: LifecycleEvent) {
        self.lifecycle.borrow_mut().push((key.to_owned(), event));
    }

    fn events_for(&self, key: &str) -> Vec<LifecycleEvent> {
        self.lifecycle
            .borrow()
            .iter()
            .filter(|(target, _)| target == key)
            .map(|(_, event)| *event)
            .collect()
    }
}

struct MockCloseJob {
    confirmed: Cell<bool>,
    cancelled: Cell<bool>,
    outcome: Rc<RefCell<CloseProgress>>,
}

impl CloseJob for MockCloseJob {
    fn poll(&self) -> CloseProgress {
        if self.cancelled.get() {
            CloseProgress::Cancelled
        } else if !self.confirmed.get() {
            CloseProgress::Pending
        } else {
            self.outcome.borrow().clone()
        }
    }

    fn confirm(&self) -> Result<(), String> {
        self.confirmed.set(true);
        Ok(())
    }

    fn cancel(&self) -> Result<(), String> {
        self.cancelled.set(true);
        Ok(())
    }
}

struct MockInstance {
    key: ResourceKey,
    recorder: Rc<Recorder>,
    bridge: HostBridge,
    title: Option<Memo<String>>,
    dirty: Memo<bool>,
    compact_hidden: Memo<bool>,
    close_prompt: Option<ClosePrompt>,
    close_outcome: Option<Rc<RefCell<CloseProgress>>>,
    guard: RefCell<Option<crate::plugin::GuardLease>>,
}

impl PanelInstance for MockInstance {
    fn mount(&self) -> AnyElement {
        self.recorder.mount(&self.key.key);
        view().into_element()
    }

    fn tab_presentation(&self) -> Option<TabPresentation> {
        let title = self.title?;
        Some(TabPresentation {
            title,
            close_title: title,
            accessibility: title,
            dirty: self.dirty,
            decoration: Rc::new(|| view().into_element()),
        })
    }

    fn persisted_label(&self) -> Option<String> {
        self.title.map(|title| title.get_untracked())
    }

    fn hides_compact_header(&self) -> Option<Memo<bool>> {
        Some(self.compact_hidden)
    }

    fn close_kind(&self) -> CloseKind {
        match &self.close_prompt {
            Some(prompt) => CloseKind::Confirm(prompt.clone()),
            None => CloseKind::Direct,
        }
    }

    fn begin_close(&self) -> Result<Option<Box<dyn CloseJob>>, String> {
        Ok(self.close_outcome.as_ref().map(|outcome| {
            Box::new(MockCloseJob {
                confirmed: Cell::new(false),
                cancelled: Cell::new(false),
                outcome: outcome.clone(),
            }) as Box<dyn CloseJob>
        }))
    }

    fn handle_action(&self, action: &str, payload: &serde_json::Value) {
        match action {
            "open" => {
                let kind = kind_of(payload["kind"].as_str().expect("kind"));
                let key = payload["key"].as_str().expect("key");
                self.bridge.dispatch(HostCommand::OpenPanel {
                    slot: SurfaceSlot::Tiling,
                    resource: ResourceKey::new(kind, key),
                    placement: PlacementHint::SplitRight,
                });
            }
            "echo" => self.recorder.action(&self.key.key, action, payload),
            "release_guard" => {
                self.guard.borrow_mut().take();
            }
            "show_drawer" => {
                let id = match payload["id"].as_str().expect("drawer") {
                    "a" => "mock.drawer.a",
                    "b" => "mock.drawer.b",
                    other => panic!("unknown drawer: {other}"),
                };
                self.bridge.dispatch(HostCommand::ShowDrawer(id));
            }
            other => self.recorder.action(&self.key.key, other, payload),
        }
    }

    fn on_lifecycle(&self, event: LifecycleEvent) {
        self.recorder.lifecycle(&self.key.key, event);
    }
}

struct MockProvider {
    descriptor: PanelDescriptor,
    merge: Option<&'static str>,
    recorder: Rc<Recorder>,
    presentation: bool,
    close_outcome: Option<Rc<RefCell<CloseProgress>>>,
}

impl PanelProvider for MockProvider {
    fn descriptor(&self) -> PanelDescriptor {
        self.descriptor.clone()
    }

    fn merge_key(&self, _resource: &ResourceKey) -> Option<String> {
        self.merge.map(str::to_owned)
    }

    fn instantiate(&self, resource: ResourceKey, host: HostBridge) -> Box<dyn PanelInstance> {
        self.recorder.record_instantiation(&resource.key);
        self.recorder
            .saved_labels
            .borrow_mut()
            .insert(resource.key.clone(), host.saved_label().map(str::to_owned));
        let title = self.presentation.then(|| {
            let key = resource.key.clone();
            computed(move || key.clone())
        });
        let close_prompt = (self.descriptor.close_order_weight != 100).then(|| {
            ClosePrompt::new(
                UiText::verbatim("Close"),
                UiText::verbatim("Close"),
                UiText::verbatim("Keep"),
            )
            .with_items(vec![ClosePromptItem::new(
                UiText::verbatim(format!("close {}", self.descriptor.kind)),
                self.descriptor.close_order_weight,
            )])
        });
        let guard = (self.descriptor.kind == "mock.guard")
            .then(|| host.acquire_guard(GuardKind::ImeComposition));
        let compact = self.descriptor.kind == "mock.compact";
        Box::new(MockInstance {
            key: resource,
            recorder: self.recorder.clone(),
            bridge: host,
            title,
            dirty: computed(|| false),
            compact_hidden: computed(move || compact),
            close_prompt,
            close_outcome: self.close_outcome.clone(),
            guard: RefCell::new(guard),
        })
    }

    fn close_summary(&self, targets: &[&dyn PanelInstance]) -> Option<ClosePromptItem> {
        (self.descriptor.close_order_weight != 100).then(|| {
            ClosePromptItem::new(
                UiText::verbatim(format!("{} targets", targets.len())),
                self.descriptor.close_order_weight,
            )
        })
    }
}

fn provider(
    recorder: &Rc<Recorder>,
    kind: &'static str,
    slot: SurfaceSlot,
    mount: MountMode,
) -> MockProvider {
    MockProvider {
        descriptor: PanelDescriptor::new(kind, slot, mount),
        merge: None,
        recorder: recorder.clone(),
        presentation: true,
        close_outcome: None,
    }
}

fn mock_registry(
    recorder: &Rc<Recorder>,
    close_outcome: &Rc<RefCell<CloseProgress>>,
) -> PluginRegistry {
    let mut registry = PluginRegistry::new();
    registry
        .register_provider(Rc::new(provider(
            recorder,
            "mock.inline",
            SurfaceSlot::Tiling,
            MountMode::Inline,
        )))
        .unwrap();
    registry
        .register_provider(Rc::new(provider(
            recorder,
            "mock.retained",
            SurfaceSlot::Tiling,
            MountMode::RetainedLayer,
        )))
        .unwrap();
    registry
        .register_provider(Rc::new(MockProvider {
            descriptor: PanelDescriptor::new("mock.merge", SurfaceSlot::Tiling, MountMode::Inline),
            merge: Some("workspace"),
            recorder: recorder.clone(),
            presentation: true,
            close_outcome: None,
        }))
        .unwrap();
    registry
        .register_provider(Rc::new(provider(
            recorder,
            "mock.guard",
            SurfaceSlot::Tiling,
            MountMode::Inline,
        )))
        .unwrap();
    registry
        .register_provider(Rc::new(MockProvider {
            descriptor: PanelDescriptor::new(
                "mock.primary",
                SurfaceSlot::Tiling,
                MountMode::Inline,
            )
            .primary_candidate(true),
            merge: None,
            recorder: recorder.clone(),
            presentation: true,
            close_outcome: None,
        }))
        .unwrap();
    registry
        .register_provider(Rc::new(MockProvider {
            descriptor: PanelDescriptor::new("mock.main", SurfaceSlot::MainPage, MountMode::Inline),
            merge: None,
            recorder: recorder.clone(),
            presentation: true,
            close_outcome: None,
        }))
        .unwrap();

    for (kind, weight) in [("mock.close.a", 10), ("mock.close.b", 30)] {
        registry
            .register_provider(Rc::new(MockProvider {
                descriptor: PanelDescriptor::new(kind, SurfaceSlot::Tiling, MountMode::Inline)
                    .close_order_weight(weight)
                    .persisted(true),
                merge: None,
                recorder: recorder.clone(),
                presentation: true,
                close_outcome: Some(close_outcome.clone()),
            }))
            .unwrap();
    }

    let policy_a =
        Rc::new(|_: &crate::plugin::DrawerWidthContext| DrawerWidthRange::new(300.0, 200.0, 400.0));
    registry
        .register_provider(Rc::new(MockProvider {
            descriptor: PanelDescriptor::new(
                "mock.drawer.a",
                SurfaceSlot::RightDrawer,
                MountMode::Inline,
            )
            .with_drawer(
                DrawerSpec::new(
                    "mock.drawer.a",
                    octarium_i18n::message::MessageId::WorkspaceCloseTab,
                    "files",
                    10,
                )
                .with_width_policy(policy_a),
            ),
            merge: None,
            recorder: recorder.clone(),
            presentation: false,
            close_outcome: None,
        }))
        .unwrap();
    let policy_b =
        Rc::new(|_: &crate::plugin::DrawerWidthContext| DrawerWidthRange::new(500.0, 300.0, 700.0));
    registry
        .register_provider(Rc::new(MockProvider {
            descriptor: PanelDescriptor::new(
                "mock.drawer.b",
                SurfaceSlot::RightDrawer,
                MountMode::Inline,
            )
            .with_drawer(
                DrawerSpec::new(
                    "mock.drawer.b",
                    octarium_i18n::message::MessageId::WorkspaceCloseTab,
                    "git",
                    20,
                )
                .with_width_policy(policy_b),
            ),
            merge: None,
            recorder: recorder.clone(),
            presentation: false,
            close_outcome: None,
        }))
        .unwrap();
    registry
}

fn open(
    frame: &mut FrameState,
    kind: &'static str,
    key: &str,
    placement: PlacementHint,
) -> InstanceKey {
    frame
        .open_panel(SurfaceSlot::Tiling, ResourceKey::new(kind, key), placement)
        .unwrap()
}

#[test]
fn retained_layer_mounts_once_across_split_move_maximize_and_tab_switch() {
    in_owner(|| {
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let registry = mock_registry(&recorder, &outcome);
        let mut frame = FrameState::new(
            registry,
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        );
        let mut host = RetainedLayerHost::default();

        let retained = open(&mut frame, "mock.retained", "r1", PlacementHint::ActivePane);
        host.sync(&frame);
        assert_eq!(host.mounts(&retained), 1);
        assert_eq!(recorder.mounts("r1"), 1);

        let second = open(&mut frame, "mock.retained", "r2", PlacementHint::SplitRight);
        host.sync(&frame);
        assert_eq!(host.mounts(&retained), 1);
        assert_eq!(host.mounts(&second), 1);

        // Drag r1 from leaf 0 to the center of leaf 1: adaptive dodge swaps
        // both leaves in place without covering or remounting.
        let target = frame.leaf_rect(1).expect("second leaf");
        frame.begin_drag(&retained).unwrap();
        frame.update_drag([target[0] + target[2] / 2.0, target[1] + target[3] / 2.0]);
        assert!(frame.finish_drag().unwrap());
        assert_eq!(frame.tiling().leaves(), vec![1, 0]);
        assert_eq!(frame.instance(&retained).unwrap().leaf, 0);
        host.sync(&frame);
        assert_eq!(host.mounts(&retained), 1);
        assert_eq!(recorder.mounts("r1"), 1);

        // Maximize and restore: still the same mount.
        let extra = open(&mut frame, "mock.inline", "i1", PlacementHint::SplitRight);
        let extra_leaf = frame.instance(&extra).unwrap().leaf;
        assert!(frame.maximize(extra_leaf));
        host.sync(&frame);
        assert_eq!(host.mounts(&retained), 1);
        assert_eq!(host.mounts(&second), 1);
        frame.restore_maximize();
        host.sync(&frame);
        assert_eq!(host.mounts(&retained), 1);
        assert_eq!(recorder.mounts("r1"), 1);

        // Selecting another tab in the retained leaf hides it, never
        // unmounts it.
        frame.focus_instance(&retained);
        open(&mut frame, "mock.inline", "i9", PlacementHint::ActivePane);
        host.sync(&frame);
        let slot = host.slot(&retained).expect("retained slot");
        assert_eq!(slot.rect, None, "unselected retained tab is hidden");
        assert_eq!(host.mounts(&retained), 1);
    });
}

#[test]
fn command_bus_opens_panels_and_addresses_one_target() {
    in_owner(|| {
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let registry = mock_registry(&recorder, &outcome);
        let mut frame = FrameState::new(
            registry,
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        );
        let first = open(&mut frame, "mock.inline", "i1", PlacementHint::ActivePane);

        // The plugin dispatches OpenPanel through its HostBridge; the frame
        // drains the same command bus.
        frame
            .apply_command(
                Some(&first),
                HostCommand::SendToPanel {
                    resource: ResourceKey::new("mock.inline", "i1"),
                    action: "open".to_owned(),
                    payload: serde_json::json!({ "kind": "inline", "key": "i2" }),
                },
            )
            .unwrap();
        assert_eq!(frame.queued_commands(), 1);
        frame.drain_commands();
        assert!(frame.instance_count() >= 2);
        assert!(
            frame
                .instance_for_resource(&ResourceKey::new("mock.inline", "i2"))
                .is_some()
        );

        // A targeted message reaches exactly one instance.
        frame
            .apply_command(
                None,
                HostCommand::SendToPanel {
                    resource: ResourceKey::new("mock.inline", "i1"),
                    action: "echo".to_owned(),
                    payload: serde_json::json!(7),
                },
            )
            .unwrap();
        assert_eq!(recorder.actions_for("i1").len(), 1);
        assert!(recorder.actions_for("i2").is_empty());
    });
}

#[test]
fn merge_key_reuses_one_instance() {
    in_owner(|| {
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let registry = mock_registry(&recorder, &outcome);
        let mut frame = FrameState::new(
            registry,
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        );
        let first = open(&mut frame, "mock.merge", "m1", PlacementHint::ActivePane);
        let second = open(&mut frame, "mock.merge", "m2", PlacementHint::SplitRight);
        assert_eq!(first, second);
        assert_eq!(frame.instance_count(), 1);
        assert_eq!(recorder.instantiated("m1"), 1);
        assert_eq!(frame.tiling().leaves().len(), 1, "no new leaf for a merge");
    });
}

#[test]
fn guard_lease_blocks_escape_and_navigation_until_dropped() {
    in_owner(|| {
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let registry = mock_registry(&recorder, &outcome);
        let mut frame = FrameState::new(
            registry,
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        );
        open(&mut frame, "mock.guard", "g1", PlacementHint::ActivePane);
        assert!(frame.navigation_blocked());

        let overlay = EscapeSignals {
            overlay_open: true,
            ..EscapeSignals::default()
        };
        assert_eq!(frame.escape(overlay), EscapeAction::CancelImeComposition);

        // A modal guard also participates, after IME.
        let _modal = frame.guards().acquire(GuardKind::ModalConfirm);
        assert_eq!(frame.escape(overlay), EscapeAction::CancelImeComposition);

        frame
            .apply_command(
                None,
                HostCommand::SendToPanel {
                    resource: ResourceKey::new("mock.guard", "g1"),
                    action: "release_guard".to_owned(),
                    payload: serde_json::Value::Null,
                },
            )
            .unwrap();
        assert_eq!(frame.escape(overlay), EscapeAction::DismissModal);
    });
}

#[test]
fn escape_priority_puts_dialogs_before_guards_and_overlays() {
    in_owner(|| {
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let registry = mock_registry(&recorder, &outcome);
        let frame = FrameState::new(
            registry,
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        );
        let _ime = frame.guards().acquire(GuardKind::ImeComposition);
        let overlay = EscapeSignals {
            overlay_open: true,
            ..EscapeSignals::default()
        };
        assert_eq!(frame.escape(overlay), EscapeAction::CancelImeComposition);
        assert_eq!(
            frame.escape(EscapeSignals {
                tab_close_confirm: true,
                ..overlay
            }),
            EscapeAction::DismissTabClose
        );
        assert_eq!(
            frame.escape(EscapeSignals {
                window_close_confirm: true,
                tab_close_confirm: true,
                ..overlay
            }),
            EscapeAction::DismissWindowClose
        );
    });
}

#[test]
fn mobile_drawer_is_transient_across_workspace_restores_and_layout_changes() {
    in_owner(|| {
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let mut frame = FrameState::new(
            mock_registry(&recorder, &outcome),
            test_snapshot_with_compact(computed(|| false)),
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        );
        frame.show_drawer("mock.drawer.a").unwrap();
        let desktop = FrameLayoutDocument::capture(&frame);
        frame.set_mobile_drawer_layout(true);
        assert!(!frame.drawer_stage().visible);
        FrameLayoutDocument::restore(&mut frame, &desktop).unwrap();
        assert!(!frame.drawer_stage().visible);
        frame.show_drawer("mock.drawer.b").unwrap();
        frame.set_mobile_drawer_layout(false);
        assert!(frame.drawer_stage().visible);
        frame.close_drawer();
        let saved = FrameLayoutDocument::capture(&frame);
        assert!(!saved.drawer.visible);
        frame.set_mobile_drawer_layout(true);
        assert!(!frame.drawer_stage().visible);
        frame.show_drawer("mock.drawer.b").unwrap();
        assert!(frame.drawer_stage().visible);
        let saved = FrameLayoutDocument::capture(&frame);
        assert!(!saved.drawer.visible);
        let loaded = FrameLayoutDocument::from_json(&saved.to_json()).unwrap();
        FrameLayoutDocument::restore(&mut frame, &loaded).unwrap();
        assert!(!frame.drawer_stage().visible);
        frame.set_mobile_drawer_layout(false);
        assert!(!frame.drawer_stage().visible);
    });
}

#[test]
fn drawer_segments_width_policy_and_compact_presentation() {
    in_owner(|| {
        let compact = signal(false);
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let registry = mock_registry(&recorder, &outcome);
        let mut frame = FrameState::new(
            registry,
            test_snapshot_with_compact(computed(move || compact.get())),
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        );

        frame.show_drawer("mock.drawer.a").unwrap();
        let stage = frame.drawer_stage();
        assert_eq!(stage.mode, DrawerLayoutMode::Docked);
        let ids: Vec<&'static str> = stage.segments.iter().map(|segment| segment.id).collect();
        assert_eq!(ids, ["mock.drawer.a", "mock.drawer.b"]);
        assert!(stage.segment("mock.drawer.a").unwrap().active);
        assert_eq!(stage.width, 300.0);
        assert_eq!(stage.occupied_width(), 300.0 + crate::frame::DIVIDER_GAP);
        assert_eq!(
            frame.leaf_rect(0).unwrap()[2],
            1200.0 - 300.0 - crate::frame::DIVIDER_GAP
        );
        assert!(stage.visible);

        frame.set_drawer_width(Some(999.0));
        assert_eq!(frame.drawer_stage().width, 400.0, "clamped to policy max");
        frame.set_drawer_width(Some(100.0));
        assert_eq!(frame.drawer_stage().width, 200.0, "clamped to policy min");

        // Switching to another drawer retains the stored user width (clamped to B's policy).
        frame.show_drawer("mock.drawer.b").unwrap();
        assert_eq!(
            frame.drawer_stage().width,
            300.0,
            "switching preserves stored width clamped to active policy min"
        );
        frame.set_drawer_width(Some(450.0));
        frame.show_drawer("mock.drawer.b").unwrap();
        assert_eq!(
            frame.drawer_stage().width,
            450.0,
            "same drawer keeps its width"
        );
        frame
            .apply_command(None, HostCommand::ResizeDrawer(360.0))
            .unwrap();
        frame.show_drawer("mock.drawer.a").unwrap();
        assert_eq!(
            frame.drawer_stage().width,
            360.0,
            "switching drawers via HostCommand::ResizeDrawer preserves width"
        );
        frame.set_drawer_reveal(0.5);
        assert_eq!(frame.drawer_stage().effective_width(), 180.0);

        frame.set_viewport([0.0, 0.0, 800.0, 600.0]);
        assert_eq!(frame.drawer_stage().mode, DrawerLayoutMode::Overlay);
        compact.set(true);
        assert_eq!(frame.drawer_stage().mode, DrawerLayoutMode::Overlay);
        assert_eq!(frame.drawer_stage().width, 800.0);
        compact.set(false);

        frame.close_drawer();
        assert!(!frame.drawer_stage().visible);
        assert_eq!(
            frame.instance_count(),
            0,
            "closing disposes the drawer instance"
        );
        frame.show_drawer("mock.drawer.a").unwrap();
        assert_eq!(
            frame.drawer_stage().width,
            360.0,
            "reopening preserves user width"
        );
        frame.close_drawer();
    });
}

#[test]
fn close_jobs_confirm_cancel_and_fail() {
    in_owner(|| {
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let registry = mock_registry(&recorder, &outcome);
        let mut frame = FrameState::new(
            registry,
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        );
        let first = open(&mut frame, "mock.close.a", "c1", PlacementHint::ActivePane);
        let second = open(&mut frame, "mock.close.b", "c2", PlacementHint::SplitRight);
        frame.request_close(&first).unwrap();
        frame.request_close(&second).unwrap();
        assert_eq!(frame.close_queue().pending(), 2);

        let summary = frame.close_queue().summary().expect("one dialog");
        let weights: Vec<i32> = summary.items.iter().map(|item| item.weight).collect();
        assert_eq!(weights, [10, 30], "aggregate is sorted by weight");

        // Pending after confirm until the job settles.
        frame.confirm_close();
        assert_eq!(frame.close_queue().pending(), 2);
        *outcome.borrow_mut() = CloseProgress::Closed;
        let settled = frame.poll_close();
        assert_eq!(settled.len(), 2);
        assert!(
            settled
                .iter()
                .all(|outcome| matches!(outcome, CloseOutcome::Closed(_)))
        );
        assert!(frame.instance(&first).is_none());
        assert!(frame.instance(&second).is_none());
    });
}

#[test]
fn window_close_confirmation_keeps_panels_and_avoids_process_jobs() {
    in_owner(|| {
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let registry = mock_registry(&recorder, &outcome);
        let mut frame = FrameState::new(
            registry,
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        );
        let first = open(&mut frame, "mock.close.a", "c1", PlacementHint::ActivePane);
        let second = open(&mut frame, "mock.close.b", "c2", PlacementHint::SplitRight);
        let before = FrameLayoutDocument::capture(&frame);
        let prompt = ClosePrompt::new(
            UiText::verbatim("Quit"),
            UiText::verbatim("Quit"),
            UiText::verbatim("Cancel"),
        );

        frame
            .request_window_close_many(&[first.clone(), second.clone()], prompt)
            .unwrap();
        assert_eq!(frame.close_queue().pending(), 2);
        let summary = frame.close_queue().summary().expect("window dialog");
        assert_eq!(summary.title, UiText::verbatim("Quit"));
        assert!(!summary.items.is_empty(), "running work is summarized");

        frame.confirm_close();
        assert_eq!(frame.close_queue().pending(), 0);
        assert!(
            frame.instance(&first).is_some(),
            "window close keeps the tab"
        );
        assert!(
            frame.instance(&second).is_some(),
            "window close keeps every tab"
        );
        assert_eq!(FrameLayoutDocument::capture(&frame), before);
    });
}

#[test]
fn a_multi_target_close_asks_its_provider_once() {
    in_owner(|| {
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let registry = mock_registry(&recorder, &outcome);
        let mut frame = FrameState::new(
            registry,
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        );
        let first = open(&mut frame, "mock.close.a", "c1", PlacementHint::ActivePane);
        let second = open(&mut frame, "mock.close.a", "c2", PlacementHint::SplitRight);
        frame.request_close_many(&[first, second]).unwrap();

        let summary = frame.close_queue().summary().expect("one dialog");
        assert_eq!(summary.items.len(), 1, "one row for the whole group");
        assert_eq!(summary.items[0].weight, 10);
        assert!(matches!(
            &summary.items[0].label,
            UiText::Verbatim(text) if text == "2 targets"
        ));
    });
}

#[test]
fn a_cancelled_close_keeps_the_panel_and_a_failed_one_reports() {
    in_owner(|| {
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let registry = mock_registry(&recorder, &outcome);
        let mut frame = FrameState::new(
            registry,
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        );
        let first = open(&mut frame, "mock.close.a", "c1", PlacementHint::ActivePane);
        frame.request_close(&first).unwrap();
        frame.cancel_close();
        assert!(frame.instance(&first).is_some(), "cancel keeps the panel");
        assert!(frame.close_queue().is_empty());

        frame.request_close(&first).unwrap();
        frame.confirm_close();
        *outcome.borrow_mut() = CloseProgress::Failed("pty stuck".to_owned());
        let settled = frame.poll_close();
        assert!(
            matches!(settled.as_slice(), [CloseOutcome::Failed(_, error)] if error == "pty stuck"),
            "{settled:?}"
        );
        assert!(frame.instance(&first).is_some(), "failure keeps custody");
        assert_eq!(frame.close_errors().len(), 1);
    });
}

#[test]
fn layout_document_round_trips_and_refuses_other_versions() {
    in_owner(|| {
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let registry = mock_registry(&recorder, &outcome);
        let mut frame = FrameState::new(
            registry,
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        );
        open(&mut frame, "mock.inline", "i1", PlacementHint::ActivePane);
        open(&mut frame, "mock.retained", "r1", PlacementHint::SplitRight);
        open(&mut frame, "mock.inline", "i2", PlacementHint::ActivePane);
        frame.maximize(1);
        frame.show_drawer("mock.drawer.a").unwrap();
        frame.set_drawer_width(Some(333.0));

        let document = FrameLayoutDocument::capture(&frame);
        assert_eq!(document.schema_version, 2);
        assert!(document.maximized_leaf.is_some());

        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let registry = mock_registry(&recorder, &outcome);
        let mut restored = FrameState::new(
            registry,
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        );
        FrameLayoutDocument::restore(&mut restored, &document).unwrap();
        assert_eq!(FrameLayoutDocument::capture(&restored), document);
        assert_eq!(restored.drawer().active, Some("mock.drawer.a"));
        assert_eq!(restored.drawer().width, Some(333.0));
        assert_eq!(restored.maximized_leaf(), document.maximized_leaf);

        // JSON is the same document.
        let json = document.to_json();
        assert_eq!(FrameLayoutDocument::from_json(&json).unwrap(), document);

        // Another schema version is refused whole, and the frame is untouched.
        let mut stale = document.clone();
        stale.schema_version = 1;
        let before = FrameLayoutDocument::capture(&restored);
        assert!(FrameLayoutDocument::restore(&mut restored, &stale).is_err());
        assert_eq!(FrameLayoutDocument::capture(&restored), before);
    });
}

#[test]
fn layout_document_round_trips_persisted_panel_labels() {
    in_owner(|| {
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let recorder = Rc::new(Recorder::default());
        let registry = mock_registry(&recorder, &outcome);
        let mut frame = FrameState::new(
            registry,
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        );
        open(&mut frame, "mock.close.a", "c1", PlacementHint::ActivePane);
        let document = FrameLayoutDocument::capture(&frame);
        assert_eq!(document.panes[0].items[0].label.as_deref(), Some("c1"));
        let json = document.to_json();
        assert!(json.contains("\"label\":\"c1\""), "{json}");
        assert_eq!(FrameLayoutDocument::from_json(&json).unwrap(), document);

        let restored_recorder = Rc::new(Recorder::default());
        let registry = mock_registry(&restored_recorder, &outcome);
        let mut restored = FrameState::new(
            registry,
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        );
        FrameLayoutDocument::restore(&mut restored, &document).unwrap();
        assert_eq!(
            restored_recorder.saved_labels.borrow().get("c1"),
            Some(&Some("c1".to_owned()))
        );
        assert_eq!(FrameLayoutDocument::capture(&restored), document);

        let mut oversized = document.clone();
        oversized.panes[0].items[0].label = Some("x".repeat(MAX_PERSISTED_LABEL_BYTES + 1));
        let before = FrameLayoutDocument::capture(&restored);
        assert!(FrameLayoutDocument::restore(&mut restored, &oversized).is_err());
        assert_eq!(FrameLayoutDocument::capture(&restored), before);
    });
}

#[test]
fn inline_stage_renders_a_body_only_for_inline_selection() {
    in_owner(|| {
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let registry = mock_registry(&recorder, &outcome);
        let mut frame = FrameState::new(
            registry,
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        );
        open(&mut frame, "mock.inline", "i1", PlacementHint::ActivePane);
        open(&mut frame, "mock.retained", "r1", PlacementHint::ActivePane);

        let cards = pane_cards(&frame);
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].tabs.len(), 2);
        assert!(
            cards[0].inline.is_none(),
            "retained selection renders in the retained layer"
        );

        frame.select(0, &ResourceKey::new("mock.inline", "i1"));
        let cards = pane_cards(&frame);
        assert_eq!(cards[0].inline, Some(ResourceKey::new("mock.inline", "i1")));
    });
}

#[test]
fn dropping_on_an_edge_splits_the_target_leaf_without_remounting() {
    in_owner(|| {
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let registry = mock_registry(&recorder, &outcome);
        let mut frame = FrameState::new(
            registry,
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        );
        let retained = open(&mut frame, "mock.retained", "r1", PlacementHint::ActivePane);
        open(&mut frame, "mock.inline", "i1", PlacementHint::SplitRight);
        let mut host = RetainedLayerHost::default();
        host.sync(&frame);
        assert_eq!(host.mounts(&retained), 1);

        let rect = frame.leaf_rect(1).unwrap();
        frame.begin_drag(&retained).unwrap();
        frame.update_drag([rect[0] + 2.0, rect[1] + rect[3] / 2.0]);
        assert!(matches!(
            frame.drag().state().unwrap().target,
            Some(DragTarget::Split {
                leaf: 1,
                edge: SplitEdge::Left,
            })
        ));
        let preview = frame.drag().preview(&frame).expect("left split preview");
        let dodged = frame.drag().live_preview().unwrap().leaf_rects[&1];
        assert!(
            preview[0] < rect[0] && dodged[0] >= preview[0] + preview[2],
            "left edge drop previews left of dodged target leaf: preview={preview:?}, dodged={dodged:?}"
        );
        assert!(frame.finish_drag().unwrap());
        // The target split adds a leaf and the emptied source leaf collapses.
        assert_eq!(frame.tiling().leaves().len(), 2);
        assert_eq!(frame.instance(&retained).unwrap().leaf, 2);
        host.sync(&frame);
        assert_eq!(host.mounts(&retained), 1, "the split never remounts");
    });
}

#[test]
fn workspace_frame_projects_every_layer() {
    in_owner(|| {
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let registry = mock_registry(&recorder, &outcome);
        let mut frame = FrameState::new(
            registry,
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        );
        open(&mut frame, "mock.inline", "i1", PlacementHint::ActivePane);
        let retained = open(&mut frame, "mock.retained", "r1", PlacementHint::SplitRight);
        frame.show_drawer("mock.drawer.a").unwrap();

        let mut workspace = crate::frame::WorkspaceFrame::new(frame);
        let layers = workspace.layers().clone();
        assert_eq!(layers.cards.len(), 2);
        assert_eq!(layers.retained.len(), 1);
        assert_eq!(layers.retained[0].key, retained);
        assert_eq!(layers.dividers.len(), 1);
        assert!(layers.drawer.visible);
        assert_eq!(layers.active_leaf, 1);

        let target = workspace.state().leaf_rect(0).unwrap();
        workspace.state_mut().begin_drag(&retained).unwrap();
        workspace
            .state_mut()
            .update_drag([target[0] + target[2] / 2.0, target[1] + target[3] / 2.0]);
        workspace.sync();
        assert!(workspace.layers().drag_preview.is_some());
        assert!(workspace.finish_drag().unwrap());
        assert_eq!(workspace.state().tiling().leaves(), vec![1, 0]);
        assert_eq!(workspace.state().instance(&retained).unwrap().leaf, 1);
        assert!(workspace.state().leaf_rect(1).unwrap()[0] < 1.0);
        assert_eq!(workspace.retained().mounts(&retained), 1);

        let document = workspace.layout_document();
        workspace.state_mut().set_drawer_width(Some(222.0));
        workspace.restore_layout(&document).unwrap();
        assert_eq!(workspace.layout_document(), document);

        // Resizing drawer width updates live width without bumping drawer_version (no remount).
        let version_before = workspace.drawer_version();
        workspace
            .state_mut()
            .apply_command(None, HostCommand::ResizeDrawer(345.0))
            .unwrap();
        workspace.sync();
        assert_eq!(workspace.layers().drawer.width, 345.0);
        assert_eq!(workspace.drawer_version(), version_before);
    });
}

#[test]
fn instance_snapshots_track_visibility_focus_and_bounds() {
    in_owner(|| {
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let registry = mock_registry(&recorder, &outcome);
        let mut frame = FrameState::new(
            registry,
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        );
        let inline = open(&mut frame, "mock.inline", "i1", PlacementHint::ActivePane);
        let retained = open(&mut frame, "mock.retained", "r1", PlacementHint::SplitRight);
        frame.sync_facts();

        let inline_snapshot = frame.snapshot_for(&inline);
        let retained_snapshot = frame.snapshot_for(&retained);
        assert_eq!(inline_snapshot.bounds.get(), frame.leaf_rect(0));
        assert!(!inline_snapshot.focused.get());
        assert!(retained_snapshot.focused.get());
        assert_eq!(retained_snapshot.bounds.get(), frame.leaf_rect(1));
        assert!(retained_snapshot.header_visible.get());
        assert_eq!(retained_snapshot.clip_scope.get(), frame.leaf_rect(1));

        frame.select(0, &ResourceKey::new("mock.inline", "i1"));
        assert!(inline_snapshot.focused.get());
        assert_eq!(
            inline_snapshot.active_resource.get(),
            Some(ResourceKey::new("mock.inline", "i1"))
        );
        assert_eq!(inline_snapshot.connection_epoch.get(), 0);
        assert_eq!(
            inline_snapshot.placements.get(),
            [
                (ResourceKey::new("mock.inline", "i1"), 0),
                (ResourceKey::new("mock.retained", "r1"), 1),
            ]
        );
        assert_eq!(inline_snapshot.leaves.get(), [0, 1]);
        assert!(!retained_snapshot.focused.get());

        frame.maximize(1);
        assert!(!inline_snapshot.visible.get());
        assert_eq!(inline_snapshot.bounds.get(), None);
        assert_eq!(inline_snapshot.clip_scope.get(), None);
        assert!(retained_snapshot.visible.get());
        assert!(retained_snapshot.maximized.get());
    });
}

#[test]
fn projection_reports_leaves_boundaries_and_placements() {
    in_owner(|| {
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let registry = mock_registry(&recorder, &outcome);
        let mut frame = FrameState::new(
            registry,
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        );
        let inline = open(&mut frame, "mock.inline", "i1", PlacementHint::ActivePane);
        let retained = open(&mut frame, "mock.retained", "r1", PlacementHint::SplitRight);

        let projection = frame.projection();
        assert_eq!(projection.leaves.len(), 2);
        assert_eq!(projection.boundaries.len(), 1);
        assert_eq!(projection.boundaries[0].axis, SplitAxis::Horizontal);
        let first = projection.leaf(0).unwrap();
        assert_eq!(
            projection.leaf_at([first.x + first.width / 2.0, first.y + first.height / 2.0]),
            Some(0)
        );

        let placements = frame.placements();
        assert_eq!(placements.leaf_of(&inline), Some(0));
        assert_eq!(placements.leaf_of(&retained), Some(1));
        assert_eq!(placements.canonical("mock.inline"), Some(&inline));
        assert!(placements.presents(&inline, 0));
        assert!(!placements.presents(&inline, 1));
        assert!(!placements.presents(&retained, 0));
        assert_eq!(placements.tabs(0), [ResourceKey::new("mock.inline", "i1")]);

        frame.maximize(1);
        assert!(frame.projection().boundaries.is_empty());
    });
}

#[component]
fn FrameHarness() -> impl IntoElement {
    let recorder = Rc::new(Recorder::default());
    let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
    let registry = mock_registry(&recorder, &outcome);
    let mut frame = FrameState::new(
        registry,
        test_snapshot(),
        FrameServices::default(),
        [0.0, 0.0, 800.0, 600.0],
    );
    frame
        .open_panel(
            SurfaceSlot::Tiling,
            ResourceKey::new("mock.inline", "i1"),
            PlacementHint::ActivePane,
        )
        .unwrap();
    frame
        .open_panel(
            SurfaceSlot::Tiling,
            ResourceKey::new("mock.retained", "r1"),
            PlacementHint::SplitRight,
        )
        .unwrap();
    frame.show_drawer("mock.drawer.a").unwrap();
    crate::frame::WorkspaceFrame::new(frame).render()
}

#[test]
fn the_workspace_frame_renders_its_layers_in_a_core_harness() {
    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(800.0), Points(600.0)),
    );
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<FrameHarness>(|| ()));
    core.commit().unwrap();
}

#[component]
fn ImeCompositionChromeHarness() -> impl IntoElement {
    let composing = signal(false);
    let recorder = Rc::new(Recorder::default());
    let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
    let registry = mock_registry(&recorder, &outcome);
    let mut frame = FrameState::new(
        registry,
        test_snapshot(),
        FrameServices::default(),
        [0.0, 0.0, 1000.0, 600.0],
    );
    frame
        .open_panel(
            SurfaceSlot::Tiling,
            ResourceKey::new("mock.inline", "i1"),
            PlacementHint::ActivePane,
        )
        .unwrap();
    frame
        .open_panel(
            SurfaceSlot::Tiling,
            ResourceKey::new("mock.retained", "r1"),
            PlacementHint::SplitRight,
        )
        .unwrap();
    frame.show_drawer("mock.drawer.a").unwrap();
    let guards = frame.guards().clone();
    let lease = Rc::new(RefCell::new(None::<crate::plugin::GuardLease>));
    effect(move || {
        if composing.get() {
            let mut slot = lease.borrow_mut();
            if slot.is_none() {
                *slot = Some(guards.acquire(GuardKind::ImeComposition));
            }
        } else {
            lease.borrow_mut().take();
        }
    });
    view()
        .flex_col()
        .w_full()
        .h_full()
        .child(
            nsh_base::button()
                .accessibility_label("Toggle IME")
                .on_press(move || composing.update(|v| *v = !*v)),
        )
        .child(crate::frame::WorkspaceFrame::new(frame).render())
}

#[test]
fn ime_composition_disables_tabs_without_dimming_or_hiding_drawer_indicator() {
    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(1000.0), Points(600.0)),
    );
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<ImeCompositionChromeHarness>(|| ()));

    let mut toggle_id: Option<NodeId> = None;
    let mut indicator_id: Option<NodeId> = None;
    let mut tab_ids: Vec<NodeId> = Vec::new();
    let mut disabled_by_id: HashMap<NodeId, bool> = HashMap::new();
    let mut opacity_by_id: HashMap<NodeId, f32> = HashMap::new();
    let mut frames_by_id: HashMap<NodeId, nsh_core::Bounds<Points>> = HashMap::new();

    for (transition, expect_disabled) in [(false, false), (true, true), (true, false)] {
        if transition {
            let id = toggle_id.expect("toggle button mounted");
            assert!(core.component_event(
                id,
                nsh_core::EventKind::Press,
                &nsh_core::EventPayload::None
            ));
            core.run_component_tasks();
        }
        // Segment on_layout records the indicator bounds after the first layout.
        let mut items = core.commit().unwrap().items;
        if !transition {
            for item in &items {
                if let MountItem::Frame { id, frame } = item {
                    core.component_event(
                        *id,
                        nsh_core::EventKind::Layout,
                        &nsh_core::EventPayload::Layout(*frame),
                    );
                }
            }
            core.run_component_tasks();
            if let Some(update) = core.commit() {
                items.extend(update.items);
            }
        }
        for item in items {
            match item {
                MountItem::ViewProps { id, props } => {
                    if props.accessibility.label.as_deref() == Some("Toggle IME") {
                        toggle_id = Some(id);
                    }
                    if props.test_id.as_deref() == Some("drawer-tab-indicator") {
                        indicator_id = Some(id);
                    }
                    if props.accessibility.role == AccessibilityRole::Tab {
                        if !tab_ids.contains(&id) {
                            tab_ids.push(id);
                        }
                        disabled_by_id.insert(id, props.accessibility.state.disabled);
                    }
                }
                MountItem::ViewStyle { id, style } => {
                    opacity_by_id.insert(id, style.opacity);
                }
                MountItem::Frame { id, frame } => {
                    frames_by_id.insert(id, frame);
                }
                _ => {}
            }
        }
        assert_eq!(tab_ids.len(), 4, "2 pane tabs and 2 drawer tabs");
        for &id in &tab_ids {
            assert_eq!(disabled_by_id[&id], expect_disabled);
            assert_eq!(
                opacity_by_id[&id], 1.0,
                "tabs must not dim during GuardKind::ImeComposition"
            );
        }
        let indicator = indicator_id.expect("drawer-tab-indicator mounted");
        let indicator_frame = frames_by_id[&indicator];
        assert!(
            indicator_frame.size.width.0 > 2.0 && indicator_frame.size.height.0 > 0.0,
            "drawer-tab-indicator must stay visible during IME composition"
        );
        assert_eq!(opacity_by_id[&indicator], 1.0);
    }
}

#[test]
fn focusing_an_already_active_panel_is_idempotent() {
    in_owner(|| {
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let registry = mock_registry(&recorder, &outcome);
        let mut frame = FrameState::new(
            registry,
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        );
        let first = open(&mut frame, "mock.inline", "i1", PlacementHint::ActivePane);
        let second = open(&mut frame, "mock.inline", "i2", PlacementHint::SplitRight);
        assert_eq!(frame.active_leaf(), 1);
        let lifecycle_before = recorder.lifecycle.borrow().len();

        frame.focus_instance(&second);
        frame.focus_leaf(1).unwrap();
        frame.focus_resource(&second.resource).unwrap();
        assert_eq!(frame.active_leaf(), 1);
        assert_eq!(
            recorder.lifecycle.borrow().len(),
            lifecycle_before,
            "refocusing the active panel must not churn instance lifecycle"
        );

        frame.focus_resource(&first.resource).unwrap();
        assert_eq!(frame.active_leaf(), 0);
        frame.focus_resource(&second.resource).unwrap();
        assert_eq!(frame.active_leaf(), 1);
    });
}

#[test]
fn a_window_focus_hook_can_observe_or_handle_content_focus() {
    in_owner(|| {
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let registry = mock_registry(&recorder, &outcome);
        let mut frame = FrameState::new(
            registry,
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        );
        let first = open(&mut frame, "mock.inline", "i1", PlacementHint::ActivePane);
        let second = open(&mut frame, "mock.inline", "i2", PlacementHint::SplitRight);
        assert_eq!(frame.active_leaf(), 1);
        frame.focus_resource(&first.resource).unwrap();
        assert_eq!(frame.active_leaf(), 0);

        struct Hook {
            allow: Cell<bool>,
            begins: RefCell<Vec<ContentFocus>>,
            observed: RefCell<Vec<ContentFocus>>,
        }
        impl WindowFocusHook for Hook {
            fn begin_content_focus(&self, target: &ContentFocus) -> bool {
                self.begins.borrow_mut().push(target.clone());
                self.allow.get()
            }
            fn content_focused(&self, target: &ContentFocus) {
                self.observed.borrow_mut().push(target.clone());
            }
        }
        let hook = Rc::new(Hook {
            allow: Cell::new(true),
            begins: RefCell::new(Vec::new()),
            observed: RefCell::new(Vec::new()),
        });
        frame.set_window_focus_hook(Some(hook.clone()));

        frame.content_focus(&second.resource).unwrap();
        assert_eq!(frame.active_leaf(), 1, "the default accepts the switch");
        assert_eq!(
            hook.begins.borrow().as_slice(),
            &[ContentFocus {
                leaf: 1,
                resource: second.resource.clone(),
            }]
        );
        assert_eq!(hook.observed.borrow().len(), 1);

        hook.allow.set(false);
        frame.content_focus(&first.resource).unwrap();
        assert_eq!(
            frame.active_leaf(),
            1,
            "a handled switch does not activate again"
        );
        assert_eq!(hook.begins.borrow().len(), 2);
        assert_eq!(
            hook.observed.borrow().len(),
            1,
            "handled switches are not observed as accepted"
        );
    });
}

#[test]
fn the_command_sink_feeds_the_frame_queue() {
    in_owner(|| {
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let registry = mock_registry(&recorder, &outcome);
        let mut frame = FrameState::new(
            registry,
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        );
        open(&mut frame, "mock.inline", "i1", PlacementHint::ActivePane);
        open(&mut frame, "mock.inline", "i2", PlacementHint::SplitRight);
        assert_eq!(frame.active_leaf(), 1);

        let sink = frame.command_sink();
        sink(HostCommand::FocusPanel(ResourceKey::new(
            "mock.inline",
            "i1",
        )));
        assert_eq!(frame.queued_commands(), 1);
        frame.drain_commands();
        assert_eq!(frame.active_leaf(), 0, "the sink drives the same queue");
    });
}

#[test]
fn an_empty_leaf_collapses_and_a_lone_empty_leaf_refills_with_the_primary() {
    in_owner(|| {
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let registry = mock_registry(&recorder, &outcome);
        let mut frame = FrameState::new(
            registry,
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        );
        let first = open(&mut frame, "mock.inline", "i1", PlacementHint::ActivePane);
        let second = open(&mut frame, "mock.inline", "i2", PlacementHint::SplitRight);
        assert_eq!(frame.tiling().leaves().len(), 2);

        frame.move_panel(&second, 0).unwrap();
        assert_eq!(frame.tiling().leaves(), [0], "the emptied leaf collapses");

        frame.request_close(&first).unwrap();
        frame.request_close(&second).unwrap();
        assert_eq!(frame.tiling().leaves(), [0]);
        assert!(
            frame
                .instance_for_resource(&ResourceKey::new("mock.primary", "primary"))
                .is_some(),
            "an empty lone leaf refills with the primary candidate"
        );
        frame
            .request_close_resource(&ResourceKey::new("mock.primary", "primary"))
            .unwrap();
        assert!(
            frame.panes()[&0].items.is_empty(),
            "closing the primary must not resurrect it"
        );
    });
}

#[test]
fn a_main_page_takes_the_center_lane() {
    in_owner(|| {
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let registry = mock_registry(&recorder, &outcome);
        let mut frame = FrameState::new(
            registry,
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        );
        let key = frame
            .open_panel(
                SurfaceSlot::MainPage,
                ResourceKey::new("mock.main", "settings"),
                PlacementHint::ReuseOrActive,
            )
            .unwrap();
        assert_eq!(frame.main_page(), Some(&key));
        let workspace = crate::frame::WorkspaceFrame::new(frame);
        let _element = workspace.render();
    });
}

#[component]
fn CompactFrameHarness() -> impl IntoElement {
    let compact = signal(true);
    let recorder = Rc::new(Recorder::default());
    let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
    let registry = mock_registry(&recorder, &outcome);
    let mut frame = FrameState::new(
        registry,
        test_snapshot_with_compact(computed(move || compact.get())),
        FrameServices::default(),
        [0.0, 0.0, 800.0, 600.0],
    );
    frame.show_drawer("mock.drawer.a").unwrap();
    crate::frame::WorkspaceFrame::new(frame).render()
}

#[test]
fn the_compact_drawer_renders_as_a_bottom_sheet() {
    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(800.0), Points(600.0)),
    );
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<CompactFrameHarness>(|| ()));
    core.commit().unwrap();
}

#[test]
fn lifecycle_events_follow_visibility_and_focus_transitions() {
    in_owner(|| {
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let registry = mock_registry(&recorder, &outcome);
        let mut frame = FrameState::new(
            registry,
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        );
        let first = open(&mut frame, "mock.inline", "i1", PlacementHint::ActivePane);
        assert_eq!(
            recorder.events_for("i1"),
            [LifecycleEvent::Shown, LifecycleEvent::Focused]
        );

        let second = open(&mut frame, "mock.inline", "i2", PlacementHint::SplitRight);
        assert_eq!(
            recorder.events_for("i1"),
            [
                LifecycleEvent::Shown,
                LifecycleEvent::Focused,
                LifecycleEvent::Blurred
            ]
        );
        assert_eq!(
            recorder.events_for("i2"),
            [LifecycleEvent::Shown, LifecycleEvent::Focused]
        );

        frame.select(0, &ResourceKey::new("mock.inline", "i1"));
        assert_eq!(
            recorder.events_for("i2").last(),
            Some(&LifecycleEvent::Blurred)
        );
        assert_eq!(
            recorder.events_for("i1").last(),
            Some(&LifecycleEvent::Focused)
        );

        frame.request_close(&first).unwrap();
        assert_eq!(
            recorder.events_for("i1").last(),
            Some(&LifecycleEvent::Disposed)
        );
        assert!(frame.instance(&second).is_some());
    });
}

#[test]
fn resizing_a_split_moves_the_divider() {
    in_owner(|| {
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let registry = mock_registry(&recorder, &outcome);
        let mut frame = FrameState::new(
            registry,
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1000.0, 600.0],
        );
        frame.split(SplitAxis::Horizontal);
        frame.split(SplitAxis::Vertical);
        assert_eq!(frame.tiling().ratios().len(), 2);

        let before = frame.leaf_rect(0).unwrap()[2];
        assert!(frame.set_split_ratio(0, 0.7));
        let after = frame.leaf_rect(0).unwrap()[2];
        assert!(after > before, "the first leaf grows with its split ratio");
        assert_eq!(frame.tiling().ratios()[0], 0.7);
        assert!(!frame.set_split_ratio(9, 0.5), "unknown split index");
    });
}

#[test]
fn a_frame_can_gain_a_provider_after_it_starts() {
    in_owner(|| {
        let recorder = Rc::new(Recorder::default());
        let mut frame = FrameState::new(
            PluginRegistry::new(),
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        );
        assert!(
            frame
                .open_panel(
                    SurfaceSlot::Tiling,
                    ResourceKey::new("mock.inline", "i1"),
                    PlacementHint::ActivePane,
                )
                .is_err()
        );
        frame
            .register_provider(Rc::new(MockProvider {
                descriptor: PanelDescriptor::new(
                    "mock.inline",
                    SurfaceSlot::Tiling,
                    MountMode::Inline,
                ),
                merge: None,
                recorder: recorder.clone(),
                presentation: true,
                close_outcome: None,
            }))
            .unwrap();
        let key = open(&mut frame, "mock.inline", "i1", PlacementHint::ActivePane);
        assert!(frame.instance(&key).is_some());
    });
}

#[test]
fn splitting_keeps_a_stable_tree_and_sizes() {
    in_owner(|| {
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let registry = mock_registry(&recorder, &outcome);
        let mut frame = FrameState::new(
            registry,
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1000.0, 600.0],
        );
        frame.split(SplitAxis::Horizontal);
        frame.split(SplitAxis::Vertical);
        let leaves = frame.tiling().leaves();
        assert_eq!(leaves.len(), 3);
        let rects = frame.leaf_rects();
        assert_eq!(rects.len(), 3);
        for rect in rects.values() {
            assert!(rect[2] > 0.0 && rect[3] > 0.0);
        }
    });
}

#[test]
fn host_commands_split_focus_maximize_and_close_leaves_and_other_tabs() {
    in_owner(|| {
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let mut frame = FrameState::new(
            mock_registry(&recorder, &outcome),
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        );
        let a = open(&mut frame, "mock.inline", "a", PlacementHint::ActivePane);
        let b = open(&mut frame, "mock.inline", "b", PlacementHint::ActivePane);
        let c = open(&mut frame, "mock.inline", "c", PlacementHint::ActivePane);
        assert_eq!(frame.pane(0).unwrap().items.len(), 3);

        let sink = frame.command_sink();
        sink(HostCommand::CloseOtherPanels(b.resource.clone()));
        assert!(frame.drain_commands().into_iter().all(|r| r.is_ok()));
        assert_eq!(frame.pane(0).unwrap().items, vec![b.resource.clone()]);
        assert_eq!(frame.pane(0).unwrap().selected.as_ref(), Some(&b.resource));
        assert!(frame.instance(&a).is_none());
        assert!(frame.instance(&c).is_none());

        sink(HostCommand::SplitLeaf {
            leaf: 0,
            axis: SplitAxis::Horizontal,
        });
        assert!(frame.drain_commands().into_iter().all(|r| r.is_ok()));
        assert_eq!(frame.panes().len(), 2);
        let second_leaf = frame.active_leaf();
        assert_ne!(second_leaf, 0);

        let d = open(&mut frame, "mock.inline", "d", PlacementHint::ActivePane);
        assert_eq!(frame.instance(&d).unwrap().leaf, second_leaf);

        sink(HostCommand::FocusLeaf(0));
        assert!(frame.drain_commands().into_iter().all(|r| r.is_ok()));
        assert_eq!(frame.active_leaf(), 0);

        sink(HostCommand::ToggleMaximizeLeaf(0));
        assert!(frame.drain_commands().into_iter().all(|r| r.is_ok()));
        assert_eq!(frame.maximized_leaf(), Some(0));
        sink(HostCommand::ToggleMaximizeLeaf(0));
        assert!(frame.drain_commands().into_iter().all(|r| r.is_ok()));
        assert_eq!(frame.maximized_leaf(), None);

        sink(HostCommand::CloseLeaf(second_leaf));
        assert!(frame.drain_commands().into_iter().all(|r| r.is_ok()));
        assert_eq!(frame.panes().len(), 1);
        assert!(frame.instance(&d).is_none());
        assert_eq!(frame.active_leaf(), 0);
    });
}

#[test]
fn resize_and_reset_split_commands_update_split_handles() {
    in_owner(|| {
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let mut frame = FrameState::new(
            mock_registry(&recorder, &outcome),
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1000.0 + crate::frame::DIVIDER_GAP, 600.0],
        );
        frame.split(SplitAxis::Horizontal);

        let handles = frame.split_handles();
        assert_eq!(handles.len(), 1);
        assert_eq!(handles[0].index, 0);
        assert_eq!(handles[0].axis, SplitAxis::Horizontal);
        assert_eq!(handles[0].ratio, 0.5);
        assert_eq!(handles[0].available, 1000.0);

        let sink = frame.command_sink();
        sink(HostCommand::ResizeSplit {
            index: 0,
            ratio: 0.72,
        });
        assert!(frame.drain_commands().into_iter().all(|r| r.is_ok()));
        assert!((frame.tiling().ratios()[0] - 0.72).abs() < 1e-5);
        assert!(
            (frame.split_handles()[0].ratio - 0.68).abs() < 1e-5,
            "clamped at second pane's 320pt minimum on 1006pt viewport"
        );
        frame.set_viewport([0.0, 0.0, 1400.0 + crate::frame::DIVIDER_GAP, 600.0]);
        assert!(
            (frame.split_handles()[0].ratio - 0.72).abs() < 1e-5,
            "preferred 0.72 restores intact once viewport widens"
        );
        frame.set_viewport([0.0, 0.0, 1000.0 + crate::frame::DIVIDER_GAP, 600.0]);

        frame.maximize(0);
        assert!(
            frame.split_handles().is_empty(),
            "maximizing hides dividers"
        );
        frame.restore_maximize();

        sink(HostCommand::ResetSplit(0));
        assert!(frame.drain_commands().into_iter().all(|r| r.is_ok()));
        assert!((frame.split_handles()[0].ratio - 0.5).abs() < 1e-5);
    });
}

#[test]
fn tab_drag_commands_move_split_cancel_and_reject_fixed() {
    struct FixedProvider(Rc<Recorder>);
    impl PanelProvider for FixedProvider {
        fn descriptor(&self) -> PanelDescriptor {
            PanelDescriptor::new("mock.fixed", SurfaceSlot::Tiling, MountMode::Inline)
        }
        fn drag_policy(&self) -> crate::plugin::DragPolicy {
            crate::plugin::DragPolicy::Fixed
        }
        fn instantiate(&self, resource: ResourceKey, bridge: HostBridge) -> Box<dyn PanelInstance> {
            Box::new(MockInstance {
                key: resource,
                bridge,
                recorder: self.0.clone(),
                title: None,
                dirty: computed(|| false),
                compact_hidden: computed(|| false),
                close_prompt: None,
                close_outcome: None,
                guard: RefCell::new(None),
            })
        }
    }

    in_owner(|| {
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let mut registry = mock_registry(&recorder, &outcome);
        registry
            .register_provider(Rc::new(FixedProvider(recorder.clone())))
            .unwrap();

        let mut frame = FrameState::new(
            registry,
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1000.0, 600.0],
        );
        let fixed = open(&mut frame, "mock.fixed", "f1", PlacementHint::ActivePane);
        let a = open(&mut frame, "mock.inline", "a", PlacementHint::ActivePane);
        let b = open(&mut frame, "mock.inline", "b", PlacementHint::SplitRight);
        let target_leaf = frame.active_leaf();
        assert_eq!(frame.instance(&a).unwrap().leaf, 0);
        assert_eq!(frame.instance(&b).unwrap().leaf, target_leaf);

        let sink = frame.command_sink();
        sink(HostCommand::BeginTabDrag(fixed.resource.clone()));
        let results = frame.drain_commands();
        assert!(results[0].is_err(), "fixed panels cannot be dragged");

        // Drag single tab from multi-tab leaf into occupied leaf center -> adaptively splits (never buries).
        let target_rect = frame.leaf_rect(target_leaf).unwrap();
        sink(HostCommand::BeginTabDrag(a.resource.clone()));
        sink(HostCommand::UpdateTabDrag([
            target_rect[0] + target_rect[2] * 0.5,
            target_rect[1] + target_rect[3] * 0.5,
        ]));
        sink(HostCommand::FinishTabDrag);
        assert!(frame.drain_commands().into_iter().all(|r| r.is_ok()));
        assert_eq!(frame.panes().len(), 3);
        let split_leaf = frame.instance(&a).unwrap().leaf;
        assert_ne!(split_leaf, 0);
        assert_ne!(split_leaf, target_leaf);

        // Cancel leaves panel where it is.
        let cancel_rect = frame.leaf_rect(target_leaf).unwrap();
        sink(HostCommand::BeginTabDrag(a.resource.clone()));
        sink(HostCommand::UpdateTabDrag([
            cancel_rect[0] + cancel_rect[2] - 4.0,
            cancel_rect[1] + cancel_rect[3] * 0.5,
        ]));
        sink(HostCommand::CancelTabDrag);
        assert!(frame.drain_commands().into_iter().all(|r| r.is_ok()));
        assert_eq!(frame.panes().len(), 3);

        // Edge drop splits target leaf and moves the dragged tab into the new leaf.
        let edge_rect = frame.leaf_rect(target_leaf).unwrap();
        sink(HostCommand::BeginTabDrag(a.resource.clone()));
        sink(HostCommand::UpdateTabDrag([
            edge_rect[0] + edge_rect[2] - 4.0,
            edge_rect[1] + edge_rect[3] * 0.5,
        ]));
        sink(HostCommand::FinishTabDrag);
        assert!(frame.drain_commands().into_iter().all(|r| r.is_ok()));
        assert_eq!(frame.panes().len(), 3);
        let final_leaf = frame.instance(&a).unwrap().leaf;
        assert_ne!(final_leaf, target_leaf);
        assert_ne!(final_leaf, split_leaf);
    });
}

#[test]
fn closing_tabs_and_collapsing_splits_return_focus_cleanly() {
    in_owner(|| {
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let mut frame = FrameState::new(
            mock_registry(&recorder, &outcome),
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1000.0, 600.0],
        );
        let a = open(&mut frame, "mock.inline", "a", PlacementHint::ActivePane);
        let b = open(&mut frame, "mock.inline", "b", PlacementHint::ActivePane);
        let c = open(&mut frame, "mock.inline", "c", PlacementHint::SplitRight);
        frame.sync_facts();

        // Focus `b` in leaf 0, then close `b`: `a` regains selection & focus.
        frame.focus_instance(&b);
        assert_eq!(frame.active_leaf(), 0);
        frame.request_close(&b).unwrap();
        assert_eq!(frame.pane(0).unwrap().selected.as_ref(), Some(&a.resource));
        assert!(frame.instance(&a).unwrap().last_facts.focused);

        // Move focus to split leaf containing `c` and close `c`: leaf collapses back to `0` and `a` regains focus.
        frame.focus_instance(&c);
        assert!(!frame.instance(&a).unwrap().last_facts.focused);
        assert!(frame.instance(&c).unwrap().last_facts.focused);
        recorder.lifecycle.borrow_mut().clear();
        frame.request_close(&c).unwrap();
        assert_eq!(frame.panes().len(), 1);
        assert_eq!(frame.active_leaf(), 0);
        assert!(frame.instance(&a).unwrap().last_facts.focused);
        assert!(
            recorder.events_for("a").contains(&LifecycleEvent::Focused),
            "remaining leaf's selected tab receives LifecycleEvent::Focused"
        );
    });
}

#[test]
fn frame_rolls_up_tab_and_provider_statuses_and_renders_accessible_tab_light() {
    use octarium_api::{BackendId, WorkspaceKey};
    use octarium_domain::workspace::WorkspaceId;
    use octarium_ui_kit::style::StatusLight;

    struct StatusInstance {
        key: ResourceKey,
        status: Memo<StatusLight>,
    }

    impl PanelInstance for StatusInstance {
        fn mount(&self) -> AnyElement {
            view().into_element()
        }

        fn tab_presentation(&self) -> Option<TabPresentation> {
            let k1 = self.key.key.clone();
            let k2 = k1.clone();
            let k3 = k1.clone();
            Some(TabPresentation {
                title: computed(move || k1.clone()),
                close_title: computed(move || k2.clone()),
                accessibility: computed(move || k3.clone()),
                dirty: computed(|| false),
                decoration: Rc::new(|| view().into_element()),
            })
        }

        fn tab_status(&self) -> Option<Memo<StatusLight>> {
            Some(self.status)
        }
    }

    struct StatusProvider {
        kind: &'static str,
        tabs: RefCell<HashMap<String, Signal<StatusLight>>>,
        background: RefCell<HashMap<WorkspaceKey, StatusLight>>,
    }

    impl PanelProvider for StatusProvider {
        fn descriptor(&self) -> PanelDescriptor {
            PanelDescriptor::new(self.kind, SurfaceSlot::Tiling, MountMode::Inline)
        }

        fn instantiate(&self, resource: ResourceKey, _host: HostBridge) -> Box<dyn PanelInstance> {
            let sig = *self
                .tabs
                .borrow_mut()
                .entry(resource.key.clone())
                .or_insert_with(|| signal(StatusLight::Normal));
            Box::new(StatusInstance {
                key: resource,
                status: computed(move || sig.get()),
            })
        }

        fn workspace_statuses(&self) -> HashMap<WorkspaceKey, StatusLight> {
            self.background.borrow().clone()
        }
    }

    let backend = BackendId::parse("local").unwrap();
    let ws_active = WorkspaceKey {
        backend: backend.clone(),
        workspace: WorkspaceId::parse("ws-active").unwrap(),
    };
    let ws_other = WorkspaceKey {
        backend,
        workspace: WorkspaceId::parse("ws-other").unwrap(),
    };

    // 1. With 0 status-reporting tabs mounted, active_workspace_tab_status returns None.
    in_owner(|| {
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let mut snapshot = test_snapshot();
        let active_json = serde_json::to_string(&ws_active).unwrap();
        snapshot.workspace_id = computed(move || Some(active_json.clone()));
        let mut frame = FrameState::new(
            mock_registry(&recorder, &outcome),
            snapshot,
            FrameServices::default(),
            [0.0, 0.0, 1000.0, 600.0],
        );
        open(
            &mut frame,
            "mock.inline",
            "plain",
            PlacementHint::ActivePane,
        );
        assert_eq!(frame.active_workspace_tab_status(), None);
    });

    // 2. Rollup across multiple tabs & providers respects Error > Running > Done > Normal,
    //    and WorkspaceFrame exposes localized accessible status label for non-Normal tabs.
    thread_local! {
        static HARNESS_WORKSPACES: RefCell<Option<(WorkspaceKey, WorkspaceKey)>> =
            const { RefCell::new(None) };
    }

    #[component]
    fn StatusFrameHarness() -> impl IntoElement {
        let (ws_active, ws_other) = HARNESS_WORKSPACES
            .with(|cell| cell.borrow_mut().take())
            .expect("status harness workspaces");
        let s1 = signal(StatusLight::Done);
        let s2 = signal(StatusLight::Running);
        let provider_a = Rc::new(StatusProvider {
            kind: "mock.status.a",
            tabs: RefCell::new(HashMap::from([
                ("t1".to_owned(), s1),
                ("t2".to_owned(), s2),
            ])),
            background: RefCell::new(HashMap::from([(ws_other.clone(), StatusLight::Done)])),
        });
        let provider_b = Rc::new(StatusProvider {
            kind: "mock.status.b",
            tabs: RefCell::default(),
            background: RefCell::new(HashMap::from([(ws_other.clone(), StatusLight::Running)])),
        });
        let mut registry = PluginRegistry::new();
        registry.register_provider(provider_a).unwrap();
        registry.register_provider(provider_b).unwrap();
        let mut snapshot = test_snapshot();
        let active_json = serde_json::to_string(&ws_active).unwrap();
        snapshot.workspace_id = computed(move || Some(active_json.clone()));
        let mut state = FrameState::new(
            registry,
            snapshot,
            FrameServices::default(),
            [0.0, 0.0, 1000.0, 600.0],
        );
        state
            .open_panel(
                SurfaceSlot::Tiling,
                ResourceKey::new("mock.status.a", "t1"),
                PlacementHint::ActivePane,
            )
            .unwrap();
        state
            .open_panel(
                SurfaceSlot::Tiling,
                ResourceKey::new("mock.status.a", "t2"),
                PlacementHint::SplitRight,
            )
            .unwrap();

        let rollup = state.workspace_statuses();
        assert_eq!(
            rollup.active,
            Some((ws_active.clone(), StatusLight::Running))
        );
        assert_eq!(
            rollup.background.get(&ws_other),
            Some(&StatusLight::Running)
        );

        s1.set(StatusLight::Error);
        assert_eq!(
            state.active_workspace_tab_status(),
            Some((ws_active.clone(), StatusLight::Error))
        );
        s1.set(StatusLight::Done);
        s2.set(StatusLight::Normal);
        assert_eq!(
            state.active_workspace_tab_status(),
            Some((ws_active, StatusLight::Done))
        );

        crate::frame::WorkspaceFrame::new(state).render()
    }

    HARNESS_WORKSPACES.with(|cell| {
        *cell.borrow_mut() = Some((ws_active, ws_other));
    });

    let mut core = Core::new(ApproxTextEngine, Size::new(Points(1000.0), Points(600.0)));
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<StatusFrameHarness>(|| ()));

    core.run_component_tasks();
    let batch = core.commit().expect("initial commit");
    let mut labels = Vec::new();
    for item in batch.items {
        if let MountItem::ViewProps { props, .. } = item
            && let Some(label) = props.accessibility.label
        {
            labels.push(label.to_string());
        }
    }
    assert!(
        labels
            .iter()
            .any(|l| l.contains("t1") && l.contains("Done")),
        "expected accessible tab label to include Done status, got {labels:?}"
    );
}

#[test]
fn restore_drops_rejected_persisted_resources_and_collapses_empty_splits() {
    struct ScopedProvider;
    impl PanelProvider for ScopedProvider {
        fn descriptor(&self) -> PanelDescriptor {
            PanelDescriptor::new("mock.scoped", SurfaceSlot::Tiling, MountMode::Inline)
                .persisted(true)
        }

        fn accepts_persisted(
            &self,
            resource: &ResourceKey,
            workspace_scope: Option<&str>,
            _label: Option<&str>,
        ) -> bool {
            let expected = workspace_scope.unwrap_or_default();
            resource.key.starts_with(expected)
        }

        fn instantiate(&self, resource: ResourceKey, _host: HostBridge) -> Box<dyn PanelInstance> {
            Box::new(MockInstance {
                key: resource,
                recorder: Rc::new(Recorder::default()),
                bridge: HostBridge::new(
                    test_snapshot(),
                    crate::plugin::HostDependencies::new(Rc::new(|_| {})),
                ),
                title: None,
                dirty: computed(|| false),
                compact_hidden: computed(|| false),
                close_prompt: None,
                close_outcome: None,
                guard: RefCell::new(None),
            })
        }
    }

    in_owner(|| {
        let mut registry = PluginRegistry::new();
        registry.register_provider(Rc::new(ScopedProvider)).unwrap();

        let mut snap_a = test_snapshot();
        snap_a.workspace_id = computed(|| Some("ws-a".to_owned()));
        let mut frame_a = FrameState::new(
            registry,
            snap_a,
            FrameServices::default(),
            [0.0, 0.0, 1000.0, 600.0],
        );
        frame_a
            .open_panel(
                SurfaceSlot::Tiling,
                ResourceKey::new("mock.scoped", "ws-a:keep"),
                PlacementHint::ActivePane,
            )
            .unwrap();
        frame_a
            .open_panel(
                SurfaceSlot::Tiling,
                ResourceKey::new("mock.scoped", "ws-b:foreign"),
                PlacementHint::SplitRight,
            )
            .unwrap();
        assert_eq!(frame_a.panes().len(), 2);

        let poisoned = FrameLayoutDocument::capture(&frame_a);
        assert_eq!(poisoned.panes.len(), 2);

        FrameLayoutDocument::restore(&mut frame_a, &poisoned).unwrap();
        assert_eq!(
            frame_a.panes().len(),
            1,
            "emptied split leaf should collapse"
        );
        let remaining: Vec<_> = frame_a
            .panes()
            .values()
            .flat_map(|p| p.items.iter())
            .collect();
        assert_eq!(
            remaining,
            vec![&ResourceKey::new("mock.scoped", "ws-a:keep")]
        );
    });
}

#[test]
fn switching_workspaces_with_same_active_drawer_remounts_drawer_with_live_visibility() {
    type ProbeMounts = Rc<RefCell<Vec<(Option<String>, Memo<bool>)>>>;
    type ProbeVisibility = Rc<RefCell<Vec<(Option<String>, bool)>>>;
    type ProbeFrame = Rc<RefCell<crate::frame::WorkspaceFrame>>;

    struct DrawerProbeProvider {
        mounts: ProbeMounts,
    }

    struct DrawerProbeInstance {
        host: HostBridge,
        mounts: ProbeMounts,
    }

    impl PanelProvider for DrawerProbeProvider {
        fn descriptor(&self) -> PanelDescriptor {
            PanelDescriptor::new(
                "mock.drawer.probe",
                SurfaceSlot::RightDrawer,
                MountMode::Inline,
            )
            .with_drawer(DrawerSpec::new(
                "mock.drawer.probe",
                octarium_i18n::message::MessageId::FilePanelHeading,
                "files",
                10,
            ))
        }

        fn merge_key(&self, _resource: &ResourceKey) -> Option<String> {
            Some("probe.drawer".to_owned())
        }

        fn instantiate(&self, _resource: ResourceKey, host: HostBridge) -> Box<dyn PanelInstance> {
            Box::new(DrawerProbeInstance {
                host,
                mounts: self.mounts.clone(),
            })
        }
    }

    impl PanelInstance for DrawerProbeInstance {
        fn mount(&self) -> AnyElement {
            let scope = self.host.snapshot.workspace_id.get_untracked();
            let visible = self.host.snapshot.visible;
            self.mounts.borrow_mut().push((scope, visible));
            view()
                .test_id("probe-drawer-body")
                .style_when(move || !visible.get(), |s| s.hidden())
                .into_element()
        }
    }

    thread_local! {
        static PROBE_MOUNTS: RefCell<Option<ProbeMounts>> = const { RefCell::new(None) };
        static PROBE_VISIBILITY: RefCell<Option<ProbeVisibility>> = const { RefCell::new(None) };
        static PROBE_FRAME: RefCell<Option<ProbeFrame>> = const { RefCell::new(None) };
    }

    #[component]
    fn DrawerSwitchHarness() -> impl IntoElement {
        let workspace_id = signal(Some("ws-a".to_owned()));
        let mut snap = test_snapshot();
        snap.workspace_id = computed(move || workspace_id.get());
        let mounts = Rc::new(RefCell::new(Vec::new()));
        let visibility = Rc::new(RefCell::new(Vec::new()));
        PROBE_MOUNTS.with(|cell| *cell.borrow_mut() = Some(mounts.clone()));
        PROBE_VISIBILITY.with(|cell| *cell.borrow_mut() = Some(visibility.clone()));

        let mut registry = PluginRegistry::new();
        registry
            .register_provider(Rc::new(DrawerProbeProvider {
                mounts: mounts.clone(),
            }))
            .unwrap();
        let mut state = FrameState::new(
            registry,
            snap,
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        );
        state.show_drawer("mock.drawer.probe").unwrap();
        let doc_b = {
            let mut doc = FrameLayoutDocument::capture(&state);
            doc.workspace_scope = Some("ws-b".to_owned());
            doc
        };

        let frame = Rc::new(RefCell::new(crate::frame::WorkspaceFrame::new(state)));
        PROBE_FRAME.with(|cell| *cell.borrow_mut() = Some(frame.clone()));
        let revision = signal(0_u64);
        let switch_frame = frame.clone();
        view()
            .flex_col()
            .w_full()
            .h_full()
            .child(
                nsh_base::button()
                    .accessibility_label("Switch to ws-b")
                    .on_press(move || {
                        workspace_id.set(Some("ws-b".to_owned()));
                        switch_frame.borrow_mut().restore_layout(&doc_b).unwrap();
                        revision.update(|r| *r = r.wrapping_add(1));
                    }),
            )
            .child(
                nsh_base::button()
                    .accessibility_label("Verify visibility")
                    .on_press(move || {
                        *visibility.borrow_mut() = mounts
                            .borrow()
                            .iter()
                            .map(|(scope, visible)| (scope.clone(), visible.get_untracked()))
                            .collect();
                    }),
            )
            .child(crate::frame::WorkspaceFrame::mount(
                frame,
                revision.read_only(),
            ))
    }

    let mut core = Core::new(ApproxTextEngine, Size::new(Points(1200.0), Points(800.0)));
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<DrawerSwitchHarness>(|| ()));
    core.run_component_tasks();

    let mut switch_id = None;
    let mut verify_id = None;
    for item in core.commit().unwrap().items {
        if let MountItem::ViewProps { id, props } = item {
            if props.accessibility.label.as_deref() == Some("Switch to ws-b") {
                switch_id = Some(id);
            } else if props.accessibility.label.as_deref() == Some("Verify visibility") {
                verify_id = Some(id);
            }
        }
    }
    let mounts = PROBE_MOUNTS.with(|cell| cell.borrow_mut().take().unwrap());
    let visibility = PROBE_VISIBILITY.with(|cell| cell.borrow_mut().take().unwrap());
    let frame = PROBE_FRAME.with(|cell| cell.borrow_mut().take().unwrap());
    let version_before = frame.borrow().drawer_version();

    let verify = verify_id.expect("verify button mounted");
    assert!(core.component_event(
        verify,
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None
    ));
    core.run_component_tasks();
    let _ = core.commit();
    assert_eq!(*visibility.borrow(), vec![(Some("ws-a".to_owned()), true)]);

    let switch = switch_id.expect("switch button mounted");
    assert!(core.component_event(
        switch,
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None
    ));
    core.run_component_tasks();
    core.commit().unwrap();

    assert!(
        frame.borrow().drawer_version() > version_before,
        "drawer_version must advance when switching workspaces with same active drawer"
    );
    assert_eq!(
        mounts.borrow().len(),
        2,
        "drawer must remount when workspace instance changes"
    );

    assert!(core.component_event(
        verify,
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None
    ));
    core.run_component_tasks();
    let _ = core.commit();
    assert_eq!(
        *visibility.borrow(),
        vec![
            (Some("ws-a".to_owned()), false),
            (Some("ws-b".to_owned()), true),
        ],
        "retired ws-a drawer visible memo must drop to false and new ws-b drawer visible memo must be true"
    );

    let active_drawer_key = frame
        .borrow()
        .state()
        .instances()
        .find(|i| i.slot == SurfaceSlot::RightDrawer)
        .map(|i| i.key.clone())
        .unwrap();
    assert_eq!(active_drawer_key.workspace_scope.as_deref(), Some("ws-b"));
}

#[test]
fn drawer_tab_indicator_matches_active_content_sized_segment_bounds() {
    use nsh_core::{Bounds, Core, MountItem, NodeId, Points, Size};

    #[component]
    fn DrawerIndicatorHarness() -> impl IntoElement {
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let registry = mock_registry(&recorder, &outcome);
        let mut state = FrameState::new(
            registry,
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        );
        state.show_drawer("mock.drawer.a").unwrap();
        state.set_drawer_width(Some(360.0));
        let frame = Rc::new(RefCell::new(crate::frame::WorkspaceFrame::new(state)));
        let revision = signal(0_u64);
        let switch_frame = frame.clone();
        let resize_frame = frame.clone();
        view()
            .flex_col()
            .w_full()
            .h_full()
            .child(
                nsh_base::button()
                    .accessibility_label("Switch to drawer B")
                    .on_press(move || {
                        {
                            let mut frame = switch_frame.borrow_mut();
                            frame.state_mut().show_drawer("mock.drawer.b").unwrap();
                            frame.sync();
                        }
                        revision.update(|r| *r += 1);
                    }),
            )
            .child(
                nsh_base::button()
                    .accessibility_label("Narrow drawer")
                    .on_press(move || {
                        {
                            let mut frame = resize_frame.borrow_mut();
                            frame.state_mut().set_drawer_width(Some(200.0));
                            frame.sync();
                        }
                        revision.update(|r| *r += 1);
                    }),
            )
            .child(crate::frame::WorkspaceFrame::mount(
                frame,
                revision.read_only(),
            ))
    }

    let mut core = Core::new(ApproxTextEngine, Size::new(Points(1200.0), Points(800.0)));
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<DrawerIndicatorHarness>(|| ()));

    #[derive(Default)]
    struct Capture {
        switch_id: Option<NodeId>,
        narrow_id: Option<NodeId>,
        tabs_id: Option<NodeId>,
        indicator_id: Option<NodeId>,
        tab_a_id: Option<NodeId>,
        tab_b_id: Option<NodeId>,
        frames: HashMap<NodeId, Bounds<Points>>,
    }

    fn drain(core: &mut Core<ApproxTextEngine>, capture: &mut Capture) {
        // Native hosts deliver LayoutListener callbacks returned by Core::take_events
        // after each commit until layout settles.
        for _ in 0..8 {
            core.run_component_tasks();
            if let Some(batch) = core.commit() {
                for item in batch.items {
                    match item {
                        MountItem::ViewProps { id, props } => {
                            match props.accessibility.label.as_deref() {
                                Some("Switch to drawer B") => capture.switch_id = Some(id),
                                Some("Narrow drawer") => capture.narrow_id = Some(id),
                                _ => {}
                            }
                            match props.test_id.as_deref() {
                                Some("drawer-tabs") => capture.tabs_id = Some(id),
                                Some("drawer-tab-indicator") => capture.indicator_id = Some(id),
                                Some("drawer-tab-mock.drawer.a") => capture.tab_a_id = Some(id),
                                Some("drawer-tab-mock.drawer.b") => capture.tab_b_id = Some(id),
                                _ => {}
                            }
                        }
                        MountItem::Frame { id, frame } => {
                            capture.frames.insert(id, frame);
                        }
                        _ => {}
                    }
                }
            }
            let mut events = Vec::new();
            core.take_events(&mut events);
            if events.is_empty() {
                break;
            }
            for event in events {
                match event {
                    nsh_core::element::JsEvent::LayoutListener {
                        host,
                        id,
                        listener,
                        frame,
                    } => {
                        core.component_layout(host, id, &listener, frame);
                    }
                    nsh_core::element::JsEvent::Event(id, kind, payload) => {
                        core.component_event(id, kind, &payload);
                    }
                    _ => {}
                }
            }
        }
    }

    let mut capture = Capture::default();
    drain(&mut core, &mut capture);
    let tabs_frame = capture.frames[&capture.tabs_id.expect("drawer-tabs mounted")];
    let indicator = capture.frames[&capture.indicator_id.expect("drawer-tab-indicator mounted")];
    let tab_a = capture.frames[&capture.tab_a_id.expect("drawer tab A mounted")];
    let tab_b = capture.frames[&capture.tab_b_id.expect("drawer tab B mounted")];

    assert!(
        (tab_a.size.width.0 - tab_b.size.width.0).abs() <= 1.0,
        "drawer tabs must share equal width across the segmented track: a={tab_a:?}, b={tab_b:?}"
    );
    let inner_track = tabs_frame.size.width.0
        - 2.0 * octarium_ui_kit::design::dimension::SEGMENTED_TRACK_INSET
        - octarium_ui_kit::design::dimension::SEGMENTED_GROUP_GAP;
    assert!(
        ((tab_a.size.width.0 + tab_b.size.width.0) - inner_track).abs() <= 1.5,
        "drawer tabs must fill the segmented track without trailing dead space: a={tab_a:?}, b={tab_b:?}, track={tabs_frame:?}"
    );
    assert!(
        (indicator.origin.x.0 - tab_a.origin.x.0).abs() < 0.01
            && (indicator.size.width.0 - tab_a.size.width.0).abs() < 0.01,
        "indicator {indicator:?} must match active tab A {tab_a:?}"
    );
    assert!(
        indicator.origin.x.0 + indicator.size.width.0 <= tab_b.origin.x.0 + 0.01,
        "indicator {indicator:?} must not overflow onto sibling tab B {tab_b:?}"
    );

    assert!(core.component_event(
        capture.switch_id.expect("switch button"),
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None,
    ));
    core.run_component_tasks();
    drain(&mut core, &mut capture);
    let indicator_b = capture.frames[&capture.indicator_id.unwrap()];
    let tab_b_after = capture.frames[&capture.tab_b_id.unwrap()];
    assert!(
        (indicator_b.origin.x.0 - tab_b_after.origin.x.0).abs() < 0.01
            && (indicator_b.size.width.0 - tab_b_after.size.width.0).abs() < 0.01,
        "indicator {indicator_b:?} must track active tab B {tab_b_after:?} after switching"
    );

    assert!(core.component_event(
        capture.narrow_id.expect("narrow button"),
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None,
    ));
    core.run_component_tasks();
    drain(&mut core, &mut capture);
    let indicator_narrow = capture.frames[&capture.indicator_id.unwrap()];
    let tab_b_narrow = capture.frames[&capture.tab_b_id.unwrap()];
    assert!(
        (indicator_narrow.origin.x.0 - tab_b_narrow.origin.x.0).abs() < 0.01
            && (indicator_narrow.size.width.0 - tab_b_narrow.size.width.0).abs() < 0.01,
        "indicator {indicator_narrow:?} must stay aligned with active tab B {tab_b_narrow:?} after resize"
    );
}

#[test]
fn tab_renders_status_omits_generic_dot_while_keeping_accessible_label_and_rollup() {
    use nsh_core::{Core, MountItem, NodeId, Points, Size};
    use octarium_api::{BackendId, WorkspaceKey};
    use octarium_domain::workspace::WorkspaceId;
    use octarium_ui_kit::style::StatusLight;

    struct CustomStatusInstance {
        key: ResourceKey,
        status: Memo<StatusLight>,
        renders_status: bool,
    }

    impl PanelInstance for CustomStatusInstance {
        fn mount(&self) -> AnyElement {
            view().into_element()
        }

        fn tab_presentation(&self) -> Option<TabPresentation> {
            let title = self.key.key.clone();
            let close_title = title.clone();
            let accessibility = title.clone();
            let status = self.status;
            let renders_status = self.renders_status;
            Some(TabPresentation {
                title: computed(move || title.clone()),
                close_title: computed(move || close_title.clone()),
                accessibility: computed(move || accessibility.clone()),
                dirty: computed(|| false),
                decoration: Rc::new(move || {
                    if renders_status {
                        octarium_ui_kit::style::status_glyph(status, "terminal").into_element()
                    } else {
                        octarium_ui_kit::style::icon("bot").into_element()
                    }
                }),
            })
        }

        fn tab_status(&self) -> Option<Memo<StatusLight>> {
            Some(self.status)
        }

        fn tab_renders_status(&self) -> bool {
            self.renders_status
        }
    }

    struct CustomStatusProvider {
        kind: &'static str,
        renders_status: bool,
    }

    impl PanelProvider for CustomStatusProvider {
        fn descriptor(&self) -> PanelDescriptor {
            PanelDescriptor::new(self.kind, SurfaceSlot::Tiling, MountMode::Inline)
        }

        fn instantiate(&self, resource: ResourceKey, _host: HostBridge) -> Box<dyn PanelInstance> {
            Box::new(CustomStatusInstance {
                key: resource,
                status: computed(|| StatusLight::Running),
                renders_status: self.renders_status,
            })
        }
    }

    #[component]
    fn CustomStatusHarness() -> impl IntoElement {
        let mut registry = PluginRegistry::new();
        registry
            .register_provider(Rc::new(CustomStatusProvider {
                kind: "mock.dot",
                renders_status: false,
            }))
            .unwrap();
        registry
            .register_provider(Rc::new(CustomStatusProvider {
                kind: "mock.glyph",
                renders_status: true,
            }))
            .unwrap();
        let ws = WorkspaceKey {
            backend: BackendId::parse("local").unwrap(),
            workspace: WorkspaceId::parse("ws-custom").unwrap(),
        };
        let mut snapshot = test_snapshot();
        let ws_json = serde_json::to_string(&ws).unwrap();
        snapshot.workspace_id = computed(move || Some(ws_json.clone()));
        let mut state = FrameState::new(
            registry,
            snapshot,
            FrameServices::default(),
            [0.0, 0.0, 1000.0, 600.0],
        );
        state
            .open_panel(
                SurfaceSlot::Tiling,
                ResourceKey::new("mock.dot", "dot-tab"),
                PlacementHint::ActivePane,
            )
            .unwrap();
        state
            .open_panel(
                SurfaceSlot::Tiling,
                ResourceKey::new("mock.glyph", "glyph-tab"),
                PlacementHint::SplitRight,
            )
            .unwrap();
        assert_eq!(
            state.active_workspace_tab_status(),
            Some((ws, StatusLight::Running))
        );
        crate::frame::WorkspaceFrame::new(state).render()
    }

    let mut core = Core::new(ApproxTextEngine, Size::new(Points(1000.0), Points(600.0)));
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<CustomStatusHarness>(|| ()));
    core.run_component_tasks();

    let mut tab_labels = Vec::new();
    let mut children: HashMap<NodeId, Vec<NodeId>> = HashMap::new();
    let mut tab_nodes: HashMap<String, NodeId> = HashMap::new();
    let mut frames: HashMap<NodeId, nsh_core::Bounds<Points>> = HashMap::new();
    for item in core.commit().unwrap().items {
        match item {
            MountItem::Insert { parent, child, .. } => {
                children.entry(parent).or_default().push(child);
            }
            MountItem::ViewProps { id, props } => {
                if let Some(label) = props.accessibility.label {
                    let s = label.to_string();
                    if props.accessibility.role == AccessibilityRole::Tab {
                        tab_labels.push(s.clone());
                        if s.contains("dot-tab") {
                            tab_nodes.insert("dot-tab".into(), id);
                        } else if s.contains("glyph-tab") {
                            tab_nodes.insert("glyph-tab".into(), id);
                        }
                    }
                }
            }
            MountItem::Frame { id, frame } => {
                frames.insert(id, frame);
            }
            _ => {}
        }
    }

    assert!(
        tab_labels
            .iter()
            .any(|l| l.contains("glyph-tab") && l.contains("Running")),
        "custom-status tab must still include Running in its accessible label, got {tab_labels:?}"
    );

    let count_status_dots = |root: NodeId| -> usize {
        let mut stack = vec![root];
        let mut dots = 0;
        while let Some(node) = stack.pop() {
            if let Some(frame) = frames.get(&node)
                && (frame.size.width.0 - octarium_ui_kit::design::dimension::STATUS_DOT).abs()
                    < 0.01
                && (frame.size.height.0 - octarium_ui_kit::design::dimension::STATUS_DOT).abs()
                    < 0.01
            {
                dots += 1;
            }
            if let Some(kids) = children.get(&node) {
                stack.extend(kids.iter().copied());
            }
        }
        dots
    };

    assert_eq!(
        count_status_dots(tab_nodes["dot-tab"]),
        1,
        "default tab_renders_status=false should draw the generic 6pt status dot"
    );
    assert_eq!(
        count_status_dots(tab_nodes["glyph-tab"]),
        0,
        "tab_renders_status=true must omit the generic 6pt status dot"
    );
}

#[test]
fn tab_menu_entries_render_respect_disabled_and_invoke_on_select() {
    use nsh_core::{Core, EventKind, EventPayload, MountItem, NodeId, Points, Size};
    use octarium_i18n::message::UiText;

    struct MenuTabInstance {
        key: ResourceKey,
        disabled: Signal<bool>,
        calls: Rc<RefCell<Vec<(String, ElementRef)>>>,
    }

    impl PanelInstance for MenuTabInstance {
        fn mount(&self) -> AnyElement {
            view().into_element()
        }

        fn tab_presentation(&self) -> Option<TabPresentation> {
            let title = self.key.key.clone();
            let close_title = title.clone();
            let accessibility = title.clone();
            Some(TabPresentation {
                title: computed(move || title.clone()),
                close_title: computed(move || close_title.clone()),
                accessibility: computed(move || accessibility.clone()),
                dirty: computed(|| false),
                decoration: Rc::new(|| view().into_element()),
            })
        }

        fn tab_menu_entries(&self) -> Vec<crate::plugin::TabMenuEntry> {
            let disabled = self.disabled;
            let calls = self.calls.clone();
            let key = self.key.key.clone();
            vec![crate::plugin::TabMenuEntry {
                id: "custom-action",
                icon: "pencil",
                label: UiText::verbatim("Custom Tab Action"),
                disabled: Rc::new(move || disabled.get()),
                on_select: Rc::new(move |trigger| {
                    calls.borrow_mut().push((key.clone(), trigger));
                }),
            }]
        }
    }

    struct MenuTabProvider {
        disabled: Signal<bool>,
        calls: Rc<RefCell<Vec<(String, ElementRef)>>>,
    }

    impl PanelProvider for MenuTabProvider {
        fn descriptor(&self) -> PanelDescriptor {
            PanelDescriptor::new("mock.menu", SurfaceSlot::Tiling, MountMode::Inline)
        }

        fn instantiate(&self, resource: ResourceKey, _host: HostBridge) -> Box<dyn PanelInstance> {
            Box::new(MenuTabInstance {
                key: resource,
                disabled: self.disabled,
                calls: self.calls.clone(),
            })
        }
    }

    type MenuCallLog = Rc<RefCell<Vec<(String, ElementRef)>>>;

    thread_local! {
        static CALLS: RefCell<Option<MenuCallLog>> = const { RefCell::new(None) };
    }

    #[component]
    fn TabMenuHarness() -> impl IntoElement {
        let disabled = signal(false);
        let calls = Rc::new(RefCell::new(Vec::new()));
        CALLS.with(|slot| *slot.borrow_mut() = Some(calls.clone()));
        let mut registry = PluginRegistry::new();
        registry
            .register_provider(Rc::new(MenuTabProvider { disabled, calls }))
            .unwrap();
        let mut state = FrameState::new(
            registry,
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1000.0, 600.0],
        );
        state
            .open_panel(
                SurfaceSlot::Tiling,
                ResourceKey::new("mock.menu", "tab-one"),
                PlacementHint::ActivePane,
            )
            .unwrap();
        view()
            .flex_col()
            .child(
                nsh_base::button()
                    .accessibility_label(|| Some("Disable custom action".into()))
                    .on_press(move || disabled.set(true)),
            )
            .child(crate::frame::WorkspaceFrame::new(state).render())
    }

    let mut core = Core::new(ApproxTextEngine, Size::new(Points(1000.0), Points(600.0)));
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<TabMenuHarness>(|| ()));
    core.run_component_tasks();

    let mut parents: HashMap<NodeId, NodeId> = HashMap::new();
    let mut context_hosts: std::collections::HashSet<NodeId> = std::collections::HashSet::new();
    let mut labels: HashMap<NodeId, String> = HashMap::new();
    let mut disabled_state: HashMap<NodeId, bool> = HashMap::new();

    let apply = |core: &mut Core<ApproxTextEngine>,
                 parents: &mut HashMap<NodeId, NodeId>,
                 context_hosts: &mut std::collections::HashSet<NodeId>,
                 labels: &mut HashMap<NodeId, String>,
                 disabled_state: &mut HashMap<NodeId, bool>| {
        for item in core.commit().unwrap().items {
            match item {
                MountItem::Insert { parent, child, .. } => {
                    parents.insert(child, parent);
                }
                MountItem::Events { id, events } => {
                    if events.contains(EventKind::ContextMenu) {
                        context_hosts.insert(id);
                    }
                }
                MountItem::ViewProps { id, props } => {
                    if let Some(label) = props.accessibility.label {
                        labels.insert(id, label.to_string());
                    }
                    disabled_state.insert(id, props.accessibility.state.disabled);
                }
                MountItem::Remove { id } => {
                    parents.remove(&id);
                    context_hosts.remove(&id);
                    labels.remove(&id);
                    disabled_state.remove(&id);
                }
                _ => {}
            }
        }
    };

    apply(
        &mut core,
        &mut parents,
        &mut context_hosts,
        &mut labels,
        &mut disabled_state,
    );

    let tab_id = labels
        .iter()
        .find_map(|(id, label)| (label == "tab-one").then_some(*id))
        .expect("tab node");
    let mut host_id = tab_id;
    while !context_hosts.contains(&host_id) {
        host_id = parents[&host_id];
    }
    assert!(core.component_event(
        host_id,
        EventKind::ContextMenu,
        &EventPayload::ContextMenu(nsh_core::ContextMenuEvent::new(
            nsh_core::Point::new(Points(4.0), Points(5.0)),
            nsh_core::Point::new(Points(40.0), Points(20.0)),
            nsh_core::keymap::Modifiers::default(),
            Some(nsh_core::PointerType::Mouse),
        )),
    ));
    apply(
        &mut core,
        &mut parents,
        &mut context_hosts,
        &mut labels,
        &mut disabled_state,
    );

    let item_id = labels
        .iter()
        .find_map(|(id, label)| (label == "Custom Tab Action").then_some(*id))
        .expect("custom menu item");
    assert!(!disabled_state[&item_id]);
    assert!(core.component_event(item_id, EventKind::Press, &EventPayload::None));
    apply(
        &mut core,
        &mut parents,
        &mut context_hosts,
        &mut labels,
        &mut disabled_state,
    );

    CALLS.with(|slot| {
        let calls = slot.borrow();
        let calls = calls.as_ref().unwrap().borrow();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, "tab-one");
    });

    let toggle_id = labels
        .iter()
        .find_map(|(id, label)| (label == "Disable custom action").then_some(*id))
        .expect("toggle button");
    assert!(core.component_event(toggle_id, EventKind::Press, &EventPayload::None));
    core.run_component_tasks();
    assert!(core.component_event(
        host_id,
        EventKind::ContextMenu,
        &EventPayload::ContextMenu(nsh_core::ContextMenuEvent::new(
            nsh_core::Point::new(Points(4.0), Points(5.0)),
            nsh_core::Point::new(Points(40.0), Points(20.0)),
            nsh_core::keymap::Modifiers::default(),
            Some(nsh_core::PointerType::Mouse),
        )),
    ));
    apply(
        &mut core,
        &mut parents,
        &mut context_hosts,
        &mut labels,
        &mut disabled_state,
    );

    let item_id = labels
        .iter()
        .find_map(|(id, label)| (label == "Custom Tab Action").then_some(*id))
        .expect("disabled custom menu item");
    assert!(disabled_state[&item_id]);
    let _ = core.component_event(item_id, EventKind::Press, &EventPayload::None);
    apply(
        &mut core,
        &mut parents,
        &mut context_hosts,
        &mut labels,
        &mut disabled_state,
    );

    CALLS.with(|slot| {
        let calls = slot.borrow();
        let calls = calls.as_ref().unwrap().borrow();
        assert_eq!(calls.len(), 1, "disabled item must not invoke on_select");
    });
}

#[test]
fn switching_drawer_tabs_mounts_only_active_drawer_and_disposes_on_close() {
    use nsh_core::{Core, MountItem, Points, Size};

    type Counts = Rc<RefCell<HashMap<&'static str, usize>>>;
    type SwitchFrame = Rc<RefCell<crate::frame::WorkspaceFrame>>;

    struct CountingDrawerProvider {
        id: &'static str,
        order: i32,
        mounts: Counts,
    }

    struct CountingDrawerInstance {
        id: &'static str,
        mounts: Counts,
    }

    impl PanelProvider for CountingDrawerProvider {
        fn descriptor(&self) -> PanelDescriptor {
            PanelDescriptor::new(self.id, SurfaceSlot::RightDrawer, MountMode::Inline).with_drawer(
                DrawerSpec::new(
                    self.id,
                    octarium_i18n::message::MessageId::FilePanelHeading,
                    "files",
                    self.order,
                ),
            )
        }

        fn instantiate(&self, _resource: ResourceKey, _host: HostBridge) -> Box<dyn PanelInstance> {
            Box::new(CountingDrawerInstance {
                id: self.id,
                mounts: self.mounts.clone(),
            })
        }
    }

    impl PanelInstance for CountingDrawerInstance {
        fn mount(&self) -> AnyElement {
            *self.mounts.borrow_mut().entry(self.id).or_default() += 1;
            view().test_id(self.id).into_element()
        }
    }

    thread_local! {
        static DRAWER_MOUNTS: RefCell<Option<Counts>> = const { RefCell::new(None) };
        static DRAWER_FRAME: RefCell<Option<SwitchFrame>> = const { RefCell::new(None) };
    }

    #[component]
    fn DrawerKeepAliveHarness() -> impl IntoElement {
        let mounts: Counts = Rc::new(RefCell::new(HashMap::new()));
        DRAWER_MOUNTS.with(|slot| *slot.borrow_mut() = Some(mounts.clone()));

        let mut registry = PluginRegistry::new();
        registry
            .register_provider(Rc::new(CountingDrawerProvider {
                id: "mock.keep.a",
                order: 10,
                mounts: mounts.clone(),
            }))
            .unwrap();
        registry
            .register_provider(Rc::new(CountingDrawerProvider {
                id: "mock.keep.b",
                order: 20,
                mounts,
            }))
            .unwrap();

        let mut state = FrameState::new(
            registry,
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        );
        state.show_drawer("mock.keep.a").unwrap();
        let frame = Rc::new(RefCell::new(crate::frame::WorkspaceFrame::new(state)));
        DRAWER_FRAME.with(|slot| *slot.borrow_mut() = Some(frame.clone()));
        let revision = signal(0_u64);
        let to_a = frame.clone();
        let to_b = frame.clone();
        let close = frame.clone();
        view()
            .flex_col()
            .w_full()
            .h_full()
            .child(
                nsh_base::button()
                    .accessibility_label("Open drawer A")
                    .on_press(move || {
                        {
                            let mut frame = to_a.borrow_mut();
                            frame.state_mut().show_drawer("mock.keep.a").unwrap();
                            frame.sync();
                        }
                        revision.update(|r| *r += 1);
                    }),
            )
            .child(
                nsh_base::button()
                    .accessibility_label("Open drawer B")
                    .on_press(move || {
                        {
                            let mut frame = to_b.borrow_mut();
                            frame.state_mut().show_drawer("mock.keep.b").unwrap();
                            frame.sync();
                        }
                        revision.update(|r| *r += 1);
                    }),
            )
            .child(
                nsh_base::button()
                    .accessibility_label("Close drawer")
                    .on_press(move || {
                        {
                            let mut frame = close.borrow_mut();
                            frame.state_mut().close_drawer();
                            frame.sync();
                        }
                        revision.update(|r| *r += 1);
                    }),
            )
            .child(crate::frame::WorkspaceFrame::mount(
                frame,
                revision.read_only(),
            ))
    }

    let mut core = Core::new(ApproxTextEngine, Size::new(Points(1200.0), Points(800.0)));
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<DrawerKeepAliveHarness>(|| ()));
    core.run_component_tasks();

    let mut open_a = None;
    let mut open_b = None;
    let mut close_btn = None;
    for item in core.commit().unwrap().items {
        if let MountItem::ViewProps { id, props } = item {
            match props.accessibility.label.as_deref() {
                Some("Open drawer A") => open_a = Some(id),
                Some("Open drawer B") => open_b = Some(id),
                Some("Close drawer") => close_btn = Some(id),
                _ => {}
            }
        }
    }
    let mounts = DRAWER_MOUNTS.with(|slot| slot.borrow_mut().take().unwrap());
    let frame = DRAWER_FRAME.with(|slot| slot.borrow_mut().take().unwrap());

    assert_eq!(mounts.borrow().get("mock.keep.a").copied(), Some(1));
    assert_eq!(mounts.borrow().get("mock.keep.b").copied(), None);
    assert_eq!(frame.borrow().state().instance_count(), 1);

    // Switch A -> B: A's drawer view nodes are unmounted while B mounts cleanly.
    assert!(core.component_event(
        open_b.unwrap(),
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None
    ));
    core.run_component_tasks();
    let switch_to_b = core.commit().unwrap();
    assert!(
        switch_to_b
            .items
            .iter()
            .any(|item| matches!(item, MountItem::Delete { .. })),
        "switching drawer tabs should dispose inactive drawer nodes"
    );
    assert_eq!(mounts.borrow().get("mock.keep.a").copied(), Some(1));
    assert_eq!(mounts.borrow().get("mock.keep.b").copied(), Some(1));
    assert_eq!(frame.borrow().state().instance_count(), 2);

    // Switch B -> A: B's drawer view nodes are unmounted and A remounts.
    assert!(core.component_event(
        open_a.unwrap(),
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None
    ));
    core.run_component_tasks();
    let switch_to_a = core.commit().unwrap();
    assert!(
        switch_to_a
            .items
            .iter()
            .any(|item| matches!(item, MountItem::Delete { .. })),
        "switching drawer tabs should dispose previous active drawer nodes"
    );
    assert_eq!(mounts.borrow().get("mock.keep.a").copied(), Some(2));
    assert_eq!(mounts.borrow().get("mock.keep.b").copied(), Some(1));
    assert_eq!(frame.borrow().state().instance_count(), 2);

    // Closing the drawer disposes every mounted right-drawer instance.
    assert!(core.component_event(
        close_btn.unwrap(),
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None
    ));
    core.run_component_tasks();
    core.commit().unwrap();
    assert_eq!(frame.borrow().state().instance_count(), 0);
}

#[test]
fn drawer_close_lifecycle_supports_slide_out_interrupt_and_last_active_recall() {
    in_owner(|| {
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let registry = mock_registry(&recorder, &outcome);
        let mut frame = FrameState::new(
            registry,
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        );

        frame.show_drawer("mock.drawer.b").unwrap();
        assert_eq!(frame.drawer().active, Some("mock.drawer.b"));
        assert_eq!(frame.drawer().last_active, Some("mock.drawer.b"));
        assert!(frame.drawer_stage().visible);
        assert!(!frame.drawer_stage().closing);
        assert!(frame.drawer_stage().is_mounted());
        assert_eq!(
            frame.leaf_rect(0).unwrap()[2],
            1200.0 - 500.0 - crate::frame::DIVIDER_GAP
        );

        // CloseDrawer starts deferred slide-out: visible flips false and tiling
        // expands immediately while the drawer stays mounted at full width.
        frame.apply_command(None, HostCommand::CloseDrawer).unwrap();
        let closing = frame.drawer_stage();
        assert!(!closing.visible);
        assert!(closing.closing);
        assert!(closing.is_mounted());
        assert_eq!(closing.width, 500.0);
        assert_eq!(frame.instance_count(), 1);
        assert_eq!(frame.leaf_rect(0).unwrap()[2], 1200.0);

        // Interrupting mid-close reopens without re-instantiating and makes any
        // late FinishCloseDrawer from the cancelled timer a safe no-op.
        frame
            .apply_command(None, HostCommand::ShowDrawer("mock.drawer.b"))
            .unwrap();
        assert!(frame.drawer_stage().visible);
        assert!(!frame.drawer_stage().closing);
        frame
            .apply_command(None, HostCommand::FinishCloseDrawer)
            .unwrap();
        assert!(frame.drawer_stage().visible);
        assert_eq!(frame.instance_count(), 1);

        // Completing the slide-out disposes instances while remembering last_active.
        frame.apply_command(None, HostCommand::CloseDrawer).unwrap();
        assert!(frame.drawer_stage().closing);
        frame
            .apply_command(None, HostCommand::FinishCloseDrawer)
            .unwrap();
        let closed = frame.drawer_stage();
        assert!(!closed.visible);
        assert!(!closed.closing);
        assert!(!closed.is_mounted());
        assert_eq!(frame.instance_count(), 0);
        assert_eq!(frame.drawer().active, None);
        assert_eq!(frame.drawer().last_active, Some("mock.drawer.b"));

        // Persistence round-trip preserves last_active even when closed.
        let saved = FrameLayoutDocument::capture(&frame);
        assert!(!saved.drawer.visible);
        assert_eq!(saved.drawer.active_id.as_deref(), Some("mock.drawer.b"));
        let mut restored = FrameState::new(
            mock_registry(&recorder, &outcome),
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        );
        FrameLayoutDocument::restore(&mut restored, &saved).unwrap();
        assert!(!restored.drawer_stage().visible);
        assert_eq!(restored.drawer().last_active, Some("mock.drawer.b"));
    });
}

#[test]
fn docked_drawer_open_and_close_animate_layout_and_keep_drawer_mounted_while_exiting() {
    use nsh_core::{Core, MountItem, Points, Size};

    type AnimFrame = Rc<RefCell<crate::frame::WorkspaceFrame>>;

    thread_local! {
        static ANIM_FRAME: RefCell<Option<AnimFrame>> = const { RefCell::new(None) };
    }

    #[component]
    fn DrawerSlideHarness() -> impl IntoElement {
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let registry = mock_registry(&recorder, &outcome);
        let mut state = FrameState::new(
            registry,
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        );
        open(
            &mut state,
            "mock.inline",
            "doc-1",
            PlacementHint::ActivePane,
        );
        let frame = Rc::new(RefCell::new(crate::frame::WorkspaceFrame::new(state)));
        ANIM_FRAME.with(|slot| *slot.borrow_mut() = Some(frame.clone()));
        let revision = signal(0_u64);
        let open_frame = frame.clone();
        let close_frame = frame.clone();
        let finish_frame = frame.clone();
        view()
            .flex_col()
            .w_full()
            .h_full()
            .child(
                nsh_base::button()
                    .accessibility_label("Slide open")
                    .on_press(move || {
                        {
                            let mut frame = open_frame.borrow_mut();
                            frame
                                .state_mut()
                                .apply_command(None, HostCommand::ShowDrawer("mock.drawer.a"))
                                .unwrap();
                            frame.sync();
                        }
                        revision.update(|r| *r += 1);
                    }),
            )
            .child(
                nsh_base::button()
                    .accessibility_label("Slide close")
                    .on_press(move || {
                        {
                            let mut frame = close_frame.borrow_mut();
                            frame
                                .state_mut()
                                .apply_command(None, HostCommand::CloseDrawer)
                                .unwrap();
                            frame.sync();
                        }
                        revision.update(|r| *r += 1);
                    }),
            )
            .child(
                nsh_base::button()
                    .accessibility_label("Finish slide close")
                    .on_press(move || {
                        {
                            let mut frame = finish_frame.borrow_mut();
                            frame
                                .state_mut()
                                .apply_command(None, HostCommand::FinishCloseDrawer)
                                .unwrap();
                            frame.sync();
                        }
                        revision.update(|r| *r += 1);
                    }),
            )
            .child(crate::frame::WorkspaceFrame::mount(
                frame,
                revision.read_only(),
            ))
    }

    let mut core = Core::new(ApproxTextEngine, Size::new(Points(1200.0), Points(800.0)));
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<DrawerSlideHarness>(|| ()));
    core.run_component_tasks();

    let mut open_btn = None;
    let mut close_btn = None;
    let mut finish_btn = None;
    for item in core.commit().unwrap().items {
        if let MountItem::ViewProps { id, props } = item {
            match props.accessibility.label.as_deref() {
                Some("Slide open") => open_btn = Some(id),
                Some("Slide close") => close_btn = Some(id),
                Some("Finish slide close") => finish_btn = Some(id),
                _ => {}
            }
        }
    }
    let frame = ANIM_FRAME.with(|slot| slot.borrow_mut().take().unwrap());

    // Opening in Docked mode schedules a layout animation for the right-edge slide-in.
    assert!(core.component_event(
        open_btn.unwrap(),
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None
    ));
    core.run_component_tasks();
    let open_batch = core.commit().unwrap();
    assert!(
        open_batch
            .items
            .iter()
            .any(|item| matches!(item, MountItem::LayoutAnimation(_))),
        "opening docked drawer must emit LayoutAnimation for right-edge slide-in"
    );
    let drawer_ver_open = frame.borrow().drawer_version();

    // Closing starts slide-out: emits LayoutAnimation without bumping drawer_version
    // or disposing the mounted drawer instance until FinishCloseDrawer runs.
    assert!(core.component_event(
        close_btn.unwrap(),
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None
    ));
    core.run_component_tasks();
    let close_batch = core.commit().unwrap();
    assert!(
        close_batch
            .items
            .iter()
            .any(|item| matches!(item, MountItem::LayoutAnimation(_))),
        "closing docked drawer must emit LayoutAnimation for right-edge slide-out"
    );
    assert_eq!(
        frame.borrow().drawer_version(),
        drawer_ver_open,
        "drawer_version must stay stable during close slide-out so content stays painted"
    );
    assert!(frame.borrow().layers().drawer.closing);

    // Completing the slide-out disposes the drawer instance and advances drawer_version.
    assert!(core.component_event(
        finish_btn.unwrap(),
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None
    ));
    core.run_component_tasks();
    core.commit().unwrap();
    assert!(!frame.borrow().layers().drawer.is_mounted());
    assert!(frame.borrow().drawer_version() > drawer_ver_open);
}

#[test]
fn overlay_drawer_uses_translucent_scrim_and_popover_surface() {
    use nsh_core::{Core, MountItem, Points, Size};

    #[component]
    fn OverlayScrimHarness() -> impl IntoElement {
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let registry = mock_registry(&recorder, &outcome);
        let mut state = FrameState::new(
            registry,
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 800.0, 600.0],
        );
        open(
            &mut state,
            "mock.inline",
            "doc-1",
            PlacementHint::ActivePane,
        );
        state
            .apply_command(None, HostCommand::ShowDrawer("mock.drawer.a"))
            .unwrap();
        let frame = Rc::new(RefCell::new(crate::frame::WorkspaceFrame::new(state)));
        let revision = signal(0_u64);
        crate::frame::WorkspaceFrame::mount(frame, revision.read_only())
    }

    let mut core = Core::new(ApproxTextEngine, Size::new(Points(800.0), Points(600.0)));
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<OverlayScrimHarness>(|| ()));
    core.run_component_tasks();
    let mut scrim_id = None;
    let mut styles = HashMap::new();
    for item in core.commit().unwrap().items {
        match item {
            MountItem::ViewProps { id, props } => {
                if props.test_id.as_deref() == Some("drawer-backdrop-scrim") {
                    scrim_id = Some(id);
                }
            }
            MountItem::ViewStyle { id, style } => {
                styles.insert(id, *style);
            }
            _ => {}
        }
    }
    let scrim = scrim_id.expect("drawer-backdrop-scrim mounted");
    let alpha = styles[&scrim].background_color.0 & 0xff;
    assert!(
        alpha > 0 && alpha < 255,
        "overlay scrim must be translucent rather than opaque, got alpha={alpha}"
    );
}

#[test]
fn retained_slot_drop_outside_runtime_does_not_panic() {
    let runtime = Runtime::default();
    let entered = runtime.enter();
    let recorder = Rc::new(Recorder::default());
    let close_outcome = Rc::new(RefCell::new(CloseProgress::Pending));
    let mut frame = FrameState::new(
        mock_registry(&recorder, &close_outcome),
        test_snapshot(),
        FrameServices::default(),
        [0.0, 0.0, 1200.0, 800.0],
    );
    frame
        .open_panel(
            SurfaceSlot::Tiling,
            ResourceKey::new("mock.retained", "one"),
            PlacementHint::ReuseOrActive,
        )
        .unwrap();
    frame
        .open_panel(
            SurfaceSlot::Tiling,
            ResourceKey::new("mock.retained", "two"),
            PlacementHint::SplitRight,
        )
        .unwrap();
    let mut layer = RetainedLayerHost::default();
    layer.sync(&frame);
    assert_eq!(layer.slots().count(), 2);
    drop(entered);
    drop(runtime);

    // Dropping RetainedLayerHost (and its 2 RetainedSlots holding (Owner, AnyElement))
    // after Runtime::drop must not panic or abort in BTreeMap drop.
    drop(layer);
    drop(frame);
}

#[test]
fn core_teardown_dropping_frame_from_key_handler_does_not_abort() {
    use nsh_core::{
        Points, Size,
        element::{component, on_key_with},
        keymap::When,
    };

    use crate::plugin::DemandKey;

    struct DemandAndGuardProvider;
    struct DemandAndGuardInstance {
        _demand: crate::plugin::DemandHandle,
        _guard: crate::plugin::GuardLease,
    }
    impl PanelInstance for DemandAndGuardInstance {
        fn mount(&self) -> AnyElement {
            view().into_element()
        }
    }
    impl PanelProvider for DemandAndGuardProvider {
        fn descriptor(&self) -> PanelDescriptor {
            PanelDescriptor::new("mock.teardown", SurfaceSlot::Tiling, MountMode::Inline)
        }

        fn instantiate(&self, resource: ResourceKey, host: HostBridge) -> Box<dyn PanelInstance> {
            let active = computed(|| true);
            let demand = host.declare_demand(DemandKey::new("mock", resource.key), active);
            let guard = host.acquire_guard(GuardKind::ImeComposition);
            Box::new(DemandAndGuardInstance {
                _demand: demand,
                _guard: guard,
            })
        }
    }

    #[component]
    fn TeardownHarness() -> impl IntoElement {
        let mut registry = PluginRegistry::new();
        registry
            .register_provider(Rc::new(DemandAndGuardProvider))
            .unwrap();
        let mut state = FrameState::new(
            registry,
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        );
        state
            .open_panel(
                SurfaceSlot::Tiling,
                ResourceKey::new("mock.teardown", "first"),
                PlacementHint::ReuseOrActive,
            )
            .unwrap();
        state
            .open_panel(
                SurfaceSlot::Tiling,
                ResourceKey::new("mock.teardown", "second"),
                PlacementHint::SplitRight,
            )
            .unwrap();
        let frame = Rc::new(RefCell::new(crate::frame::WorkspaceFrame::new(state)));
        let revision = signal(0u64);
        let key_frame = frame.clone();
        // Mirrors apps/octarium-client/src/nsh/shell/shortcuts.rs holding the last
        // strong reference to WorkspaceFrame via Executor -> ViewKeys -> KeyHandler,
        // which drops during Runtime::drop after CURRENT becomes null.
        on_key_with(
            "mod+w",
            KeyOptions {
                when: When::Always,
                ..Default::default()
            },
            move |_| {
                let _ = key_frame.borrow().state().panes().len();
            },
        );
        crate::frame::WorkspaceFrame::mount(frame, revision.read_only())
    }

    let mut core = Core::new(ApproxTextEngine, Size::new(Points(1200.0), Points(800.0)));
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<TeardownHarness>(|| ()));
    core.run_component_tasks();
    let _ = core.commit().unwrap();

    // Drops Core -> Components -> Runtime::drop -> Graph.data -> Executor ->
    // ViewKeys -> KeyHandler -> Rc<RefCell<FrameState>> -> BTreeMap<InstanceKey, Instance>.
    drop(core);
}

#[test]
fn tiling_node_wrap_root_swap_flip_and_equalize() {
    let mut root = TilingNode::Leaf(0);
    root.replace_leaf(
        0,
        TilingNode::Split {
            axis: SplitAxis::Horizontal,
            ratio: 0.35,
            first: Box::new(TilingNode::Leaf(0)),
            second: Box::new(TilingNode::Leaf(1)),
        },
    );
    assert!(root.swap_leaves(0, 1));
    assert_eq!(root.leaves(), vec![1, 0]);
    assert!(root.flip_split(0));
    assert_eq!(
        root.boundaries([0.0, 0.0, 1000.0, 600.0], crate::frame::DIVIDER_GAP)[0].0,
        SplitAxis::Vertical
    );
    root.wrap_root(SplitEdge::Top, 2, 0.4);
    assert_eq!(root.leaves(), vec![2, 1, 0]);
    root.equalize_all();
    assert_eq!(root.ratios(), vec![0.5, 0.5]);
}

#[test]
fn live_drag_preview_supports_global_edge_swap_and_cross_dimension_parting_without_remount() {
    in_owner(|| {
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let registry = mock_registry(&recorder, &outcome);
        let mut frame = FrameState::new(
            registry,
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        );
        let r1 = open(&mut frame, "mock.retained", "r1", PlacementHint::ActivePane);
        let r2 = open(&mut frame, "mock.retained", "r2", PlacementHint::SplitRight);
        let i3 = open(&mut frame, "mock.inline", "i3", PlacementHint::SplitDown);
        let i3_leaf = frame.instance(&i3).unwrap().leaf;

        let mut host = RetainedLayerHost::default();
        host.sync(&frame);
        assert_eq!(host.mounts(&r1), 1);
        assert_eq!(host.mounts(&r2), 1);

        // Drag single-tab leaf i3 to global top outer edge spanning both top leaves (r1 & r2):
        // expects GlobalSplit(Top), source leaf collapses in live_preview,
        // and source leaf's instance is hidden during drag.
        frame.begin_drag(&i3).unwrap();
        frame.update_drag([600.0, 8.0]);
        assert_eq!(
            frame.drag().state().unwrap().target,
            Some(DragTarget::GlobalSplit {
                edge: SplitEdge::Top
            })
        );
        let preview = frame.drag().live_preview().expect("global top preview");
        assert!(preview.hide_source_leaf);
        assert!(!preview.leaf_rects.contains_key(&i3_leaf));
        assert!(!frame.instance(&i3).unwrap().last_facts.visible);
        assert!(frame.finish_drag().unwrap());

        assert_eq!(frame.tiling().leaves().len(), 3);
        assert_eq!(
            frame
                .tiling()
                .boundaries([0.0, 0.0, 1200.0, 800.0], crate::frame::DIVIDER_GAP)[0]
                .0,
            SplitAxis::Vertical,
            "root split becomes top-vs-bottom full-span"
        );
        host.sync(&frame);
        assert_eq!(host.mounts(&r1), 1);
        assert_eq!(host.mounts(&r2), 1);

        // Test in-place swap preserves both mounts.
        let leaf_a = frame.instance(&r1).unwrap().leaf;
        let leaf_b = frame.instance(&r2).unwrap().leaf;
        frame.swap_leaves(leaf_a, leaf_b).unwrap();
        host.sync(&frame);
        assert_eq!(host.mounts(&r1), 1);
        assert_eq!(host.mounts(&r2), 1);
    });
}

#[test]
fn flip_swap_and_equalize_host_commands_update_frame_layout() {
    in_owner(|| {
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let mut frame = FrameState::new(
            mock_registry(&recorder, &outcome),
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        );
        open(&mut frame, "mock.inline", "a", PlacementHint::ActivePane);
        open(&mut frame, "mock.inline", "b", PlacementHint::SplitRight);
        assert_eq!(frame.tiling().leaves(), vec![0, 1]);

        let sink = frame.command_sink();
        sink(HostCommand::ResizeSplit {
            index: 0,
            ratio: 0.7,
        });
        sink(HostCommand::FlipSplitAxis(0));
        sink(HostCommand::SwapSplitChildren(0));
        assert!(frame.drain_commands().into_iter().all(|r| r.is_ok()));
        assert_eq!(frame.tiling().leaves(), vec![1, 0]);
        assert_eq!(
            frame
                .tiling()
                .boundaries([0.0, 0.0, 1200.0, 800.0], crate::frame::DIVIDER_GAP)[0]
                .0,
            SplitAxis::Vertical
        );
        assert!((frame.tiling().ratios()[0] - 0.3).abs() < 1e-5);

        sink(HostCommand::EqualizeSplits);
        assert!(frame.drain_commands().into_iter().all(|r| r.is_ok()));
        assert!((frame.tiling().ratios()[0] - 0.5).abs() < 1e-5);
    });
}

#[test]
fn detach_leaf_to_stage_near_places_the_new_stage_before_or_after_the_target() {
    in_owner(|| {
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let mut frame = FrameState::new(
            mock_registry(&recorder, &outcome),
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        );
        let a = open(&mut frame, "mock.inline", "a", PlacementHint::ActivePane);
        let b = open(&mut frame, "mock.inline", "b", PlacementHint::SplitRight);
        let _c = open(&mut frame, "mock.inline", "c", PlacementHint::NewStage);
        let target = frame.active_stage();
        let b_leaf = frame.instance(&b).unwrap().leaf;
        let a_leaf = frame.instance(&a).unwrap().leaf;
        let group = frame.stages()[0].id;

        let before = frame
            .detach_leaf_to_stage_near(b_leaf, target, false)
            .unwrap();
        let ids: Vec<_> = frame.stages().iter().map(|s| s.id).collect();
        let before_pos = ids.iter().position(|id| *id == before).unwrap();
        let target_pos = ids.iter().position(|id| *id == target).unwrap();
        assert!(before_pos < target_pos, "new stage before target: {ids:?}");
        assert_eq!(frame.stages().len(), 3);
        assert!(
            !frame.stages()[ids.iter().position(|id| *id == group).unwrap()].contains_leaf(b_leaf)
        );
        assert!(
            frame.stages()[ids.iter().position(|id| *id == group).unwrap()].contains_leaf(a_leaf)
        );

        let after = frame
            .detach_leaf_to_stage_near(a_leaf, target, true)
            .unwrap();
        let ids: Vec<_> = frame.stages().iter().map(|s| s.id).collect();
        let after_pos = ids.iter().position(|id| *id == after).unwrap();
        let target_pos = ids.iter().position(|id| *id == target).unwrap();
        assert!(after_pos > target_pos, "new stage after target: {ids:?}");
    });
}

#[test]
fn drag_ghost_tilt_tracks_pointer_velocity_with_limits() {
    use crate::frame::workspace::drag_tilt_target;

    assert_eq!(drag_tilt_target(0.0, 0.0), (0.0, 0.0, 0.0));
    assert_eq!(drag_tilt_target(f32::NAN, 0.0), (0.0, 0.0, 0.0));
    assert_eq!(drag_tilt_target(0.0, f32::INFINITY), (0.0, 0.0, 0.0));
    let (z, x, y) = drag_tilt_target(1000.0, -800.0);
    assert!(
        z > 0.0 && z <= 3.2,
        "rotate z follows horizontal velocity: {z}"
    );
    assert!(x > 0.0 && x <= 4.5, "tilt x follows vertical velocity: {x}");
    assert!(
        y > 0.0 && y <= 5.5,
        "tilt y follows horizontal velocity: {y}"
    );
    let (z, x, y) = drag_tilt_target(100_000.0, -100_000.0);
    assert_eq!((z, x, y), (3.2, 4.5, 5.5));
}

#[test]
fn drag_anchor_pins_tab_handle_and_header_to_pointer_without_edge_clamping() {
    let card_rect = [0.0, 0.0, 600.0, 400.0];
    let lane_origin = [260.0, 40.0];
    let tab_page_rect = Some([290.0, 44.0, 140.0, 26.0]);
    let grab_page = [335.0, 56.0];
    let tab_anchor = DragAnchor::for_tab(card_rect, tab_page_rect, grab_page, lane_origin);

    // At drag start, the handle point inside the ghost equals grab_page in stage coords.
    let start_origin = tab_anchor.ghost_origin(grab_page, lane_origin);
    assert!((start_origin[0] + tab_anchor.anchor_x - (grab_page[0] - lane_origin[0])).abs() < 1e-4);
    assert!((start_origin[1] + tab_anchor.anchor_y - (grab_page[1] - lane_origin[1])).abs() < 1e-4);

    // Moving all the way to (260, 40) (stage top-left edge) must NOT clamp away from cursor.
    let edge_page = [260.0, 40.0];
    let edge_origin = tab_anchor.ghost_origin(edge_page, lane_origin);
    assert!(edge_origin[0] < 0.0 && edge_origin[1] < 0.0);
    assert!((edge_origin[0] + tab_anchor.anchor_x).abs() < 1e-4);
    assert!((edge_origin[1] + tab_anchor.anchor_y).abs() < 1e-4);

    let header_anchor = DragAnchor::for_header(card_rect, [460.0, 54.0], lane_origin);
    let moved_page = [510.0, 120.0];
    let header_origin = header_anchor.ghost_origin(moved_page, lane_origin);
    assert!(
        (header_origin[0] + header_anchor.anchor_x - (moved_page[0] - lane_origin[0])).abs() < 1e-4
    );
    assert!(
        (header_origin[1] + header_anchor.anchor_y - (moved_page[1] - lane_origin[1])).abs() < 1e-4
    );

    in_owner(|| {
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let mut frame = FrameState::new(
            mock_registry(&recorder, &outcome),
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        );
        let a = open(&mut frame, "mock.inline", "a", PlacementHint::ActivePane);
        let _b = open(&mut frame, "mock.inline", "b", PlacementHint::SplitRight);
        frame.begin_drag(&a).unwrap();
        assert!(frame.drag_mut().update([900.0, 400.0]));
        assert!(
            !frame.drag_mut().update([905.0, 405.0]),
            "moving within the same drop zone must skip redundant preview/sync updates"
        );
        assert!(
            frame.drag_mut().update([1185.0, 400.0]),
            "crossing into split edge must recompute target"
        );
    });
}

#[test]
fn tiling_min_size_accumulates_horizontal_vertical_nested_and_custom_provider_constraints() {
    struct ConstrainedProvider(&'static str, f32, f32);
    impl PanelProvider for ConstrainedProvider {
        fn descriptor(&self) -> PanelDescriptor {
            PanelDescriptor::new(self.0, SurfaceSlot::Tiling, MountMode::Inline)
                .with_min_size(self.1, self.2)
        }
        fn instantiate(&self, resource: ResourceKey, bridge: HostBridge) -> Box<dyn PanelInstance> {
            Box::new(MockInstance {
                key: resource,
                bridge,
                recorder: Rc::new(Recorder::default()),
                title: None,
                dirty: computed(|| false),
                compact_hidden: computed(|| false),
                close_prompt: None,
                close_outcome: None,
                guard: RefCell::new(None),
            })
        }
    }

    in_owner(|| {
        let gap = crate::frame::DIVIDER_GAP;
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let mut registry = mock_registry(&recorder, &outcome);
        registry
            .register_provider(Rc::new(ConstrainedProvider("mock.wide", 420.0, 210.0)))
            .unwrap();
        let mut frame = FrameState::new(
            registry,
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1400.0, 900.0],
        );
        open(&mut frame, "mock.wide", "w1", PlacementHint::ActivePane);
        assert_eq!(frame.stage_geometry().tree_min_size, (420.0, 210.0));

        open(&mut frame, "mock.inline", "i1", PlacementHint::SplitRight);
        assert_eq!(
            frame.stage_geometry().tree_min_size,
            (420.0 + 320.0 + gap, 210.0)
        );

        open(&mut frame, "mock.inline", "i2", PlacementHint::SplitDown);
        assert_eq!(
            frame.stage_geometry().tree_min_size,
            (420.0 + 320.0 + gap, 180.0 + 180.0 + gap)
        );
    });
}

#[test]
fn drawer_dock_threshold_and_tree_min_width_switch_cleanly_at_exact_boundaries() {
    in_owner(|| {
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let gap = crate::frame::DIVIDER_GAP;
        let mut frame = FrameState::new(
            mock_registry(&recorder, &outcome),
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        );
        // Drawer A: default 300, min 200, max 400.
        frame.show_drawer("mock.drawer.a").unwrap();
        frame.set_drawer_width(Some(360.0));
        assert_eq!(frame.drawer_stage().mode, DrawerLayoutMode::Docked);

        // Single pane (tree_min = 320): 959 -> Overlay, 960 -> Docked, 961 -> Docked.
        frame.set_viewport([0.0, 0.0, 959.0, 800.0]);
        assert_eq!(frame.drawer_stage().mode, DrawerLayoutMode::Overlay);
        assert_eq!(frame.drawer_stage().occupied_width(), 0.0);
        assert_eq!(frame.leaf_rect(0).unwrap()[2], 959.0);

        frame.set_viewport([0.0, 0.0, 960.0, 800.0]);
        assert_eq!(frame.drawer_stage().mode, DrawerLayoutMode::Docked);
        assert_eq!(frame.drawer_stage().occupied_width(), 360.0 + gap);
        assert_eq!(frame.leaf_rect(0).unwrap()[2], 960.0 - 360.0 - gap);

        frame.set_viewport([0.0, 0.0, 961.0, 800.0]);
        assert_eq!(frame.drawer_stage().mode, DrawerLayoutMode::Docked);

        // Two leaves side-by-side: tree_min = 320 + 320 + 6 = 646.
        // With Drawer A min = 200 + 6 gap -> requires 852 (< 960).
        // With Drawer B min = 300 + 6 gap -> requires 952 (< 960), but clamping
        // width = min(450, 960 - 646 - 6 = 308).
        open(&mut frame, "mock.inline", "i1", PlacementHint::ActivePane);
        open(&mut frame, "mock.inline", "i2", PlacementHint::SplitRight);
        frame.show_drawer("mock.drawer.b").unwrap();
        frame.set_drawer_width(Some(420.0));
        frame.set_viewport([0.0, 0.0, 960.0, 800.0]);
        let stage = frame.drawer_stage();
        assert_eq!(stage.mode, DrawerLayoutMode::Docked);
        assert_eq!(stage.width, 960.0 - 646.0 - gap);

        // Stricter drawer min (e.g. 500 -> needs 646 + 6 + 500 = 1152) forces Overlay below 1152
        // even above 960, and maximizes back to single leaf (320) -> Docked!
        let mut frame = FrameState::new(
            mock_registry(&recorder, &outcome),
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1151.0, 800.0],
        );
        open(&mut frame, "mock.inline", "i1", PlacementHint::ActivePane);
        open(&mut frame, "mock.inline", "i2", PlacementHint::SplitRight);
        frame.show_drawer("mock.drawer.b").unwrap();
        // Split again -> 3 horizontal leaves: 320*3 + 12 = 972. Drawer B min 300 + 6 = 306 -> 1278.
        open(&mut frame, "mock.inline", "i3", PlacementHint::SplitRight);
        frame.set_viewport([0.0, 0.0, 1277.0, 800.0]);
        assert_eq!(
            frame.drawer_stage().mode,
            DrawerLayoutMode::Overlay,
            "insufficient remaining width for 3 leaves + drawer forces Overlay"
        );
        frame.maximize(0);
        assert_eq!(
            frame.drawer_stage().mode,
            DrawerLayoutMode::Docked,
            "maximizing shrinks visible tree min back to one leaf so drawer docks again"
        );
        frame.restore_maximize();
        frame.set_viewport([0.0, 0.0, 1278.0, 800.0]);
        assert_eq!(frame.drawer_stage().mode, DrawerLayoutMode::Docked);
        assert_eq!(
            frame.drawer().width,
            None,
            "user drawer width stays unmutated"
        );
    });
}

#[test]
fn narrow_stage_and_single_pane_fold_without_mutating_tree_or_remounting_retained_panels() {
    in_owner(|| {
        let compact = signal(false);
        let single_pane = signal(false);
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let mut frame = FrameState::new(
            mock_registry(&recorder, &outcome),
            crate::plugin::test_snapshot_with_breakpoints(
                computed(move || compact.get()),
                computed(move || single_pane.get()),
            ),
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        );
        let r1 = open(&mut frame, "mock.retained", "r1", PlacementHint::ActivePane);
        let r2 = open(&mut frame, "mock.retained", "r2", PlacementHint::SplitRight);
        frame.set_split_ratio(0, 0.62);
        frame.focus_resource(&r2.resource).unwrap();

        let mut host = RetainedLayerHost::default();
        host.sync(&frame);
        assert_eq!(host.mounts(&r1), 1);
        assert_eq!(host.mounts(&r2), 1);
        let baseline_doc = FrameLayoutDocument::capture(&frame);

        // Two leaves min_width = 646 (320 + 6 + 320). Test around 645 / 646 / 647.
        frame.set_viewport([0.0, 0.0, 647.0, 800.0]);
        assert_eq!(frame.single_pane_reason(), SinglePaneReason::None);
        assert_eq!(frame.leaf_rects().len(), 2);

        frame.set_viewport([0.0, 0.0, 646.0, 800.0]);
        assert_eq!(frame.single_pane_reason(), SinglePaneReason::None);
        assert_eq!(frame.leaf_rects().len(), 2);

        frame.set_viewport([0.0, 0.0, 645.0, 800.0]);
        assert_eq!(
            frame.single_pane_reason(),
            SinglePaneReason::NarrowViewport(1)
        );
        assert_eq!(frame.leaf_rects().len(), 1);
        assert!(frame.instance_facts(&r2).visible);
        assert!(!frame.instance_facts(&r1).visible);
        assert_eq!(frame.instance_facts(&r1).bounds, None);

        // Window-level single-pane breakpoint folds even when stage is wider.
        frame.set_viewport([0.0, 0.0, 760.0, 800.0]);
        single_pane.set(true);
        frame.sync_facts();
        assert_eq!(
            frame.single_pane_reason(),
            SinglePaneReason::NarrowViewport(1)
        );
        assert_eq!(frame.leaf_rects().len(), 1);

        // Degenerate zero / NaN / tiny viewports never yield negative sizes.
        for bad in [[0.0, 0.0, 0.0, 0.0], [0.0, 0.0, -50.0, f32::NAN]] {
            frame.set_viewport(bad);
            for rect in frame.leaf_rects().values() {
                assert!(rect[2].is_finite() && rect[2] >= 0.0);
                assert!(rect[3].is_finite() && rect[3] >= 0.0);
            }
        }

        // Round-trip back to wide desktop restores exact layout document and never remounts.
        single_pane.set(false);
        frame.set_viewport([0.0, 0.0, 1200.0, 800.0]);
        assert_eq!(frame.single_pane_reason(), SinglePaneReason::None);
        assert_eq!(frame.leaf_rects().len(), 2);
        host.sync(&frame);
        assert_eq!(host.mounts(&r1), 1);
        assert_eq!(host.mounts(&r2), 1);
        assert_eq!(FrameLayoutDocument::capture(&frame), baseline_doc);
    });
}

#[test]
fn narrow_viewport_pane_switcher_switches_active_leaf_without_altering_tree() {
    thread_local! {
        static SWITCH_FRAME: RefCell<Option<Rc<RefCell<crate::frame::WorkspaceFrame>>>> = const { RefCell::new(None) };
    }

    #[component]
    fn NarrowSwitcherHarness() -> impl IntoElement {
        let single_pane = signal(true);
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let mut state = FrameState::new(
            mock_registry(&recorder, &outcome),
            crate::plugin::test_snapshot_with_breakpoints(
                computed(|| false),
                computed(move || single_pane.get()),
            ),
            FrameServices::default(),
            [0.0, 0.0, 700.0, 800.0],
        );
        open(
            &mut state,
            "mock.inline",
            "Pane Alpha",
            PlacementHint::ActivePane,
        );
        open(
            &mut state,
            "mock.inline",
            "Pane Beta",
            PlacementHint::SplitRight,
        );
        let frame = Rc::new(RefCell::new(crate::frame::WorkspaceFrame::new(state)));
        SWITCH_FRAME.with(|slot| *slot.borrow_mut() = Some(frame.clone()));
        let revision = signal(0_u64);
        let drain_frame = frame.clone();
        view()
            .flex_col()
            .size_full()
            .child(crate::frame::WorkspaceFrame::mount(
                frame,
                revision.read_only(),
            ))
            .child(
                nsh_base::button()
                    .accessibility_label("Drain switcher commands")
                    .on_press(move || {
                        {
                            let mut f = drain_frame.borrow_mut();
                            f.drain_commands();
                        }
                        revision.update(|r| *r += 1);
                    }),
            )
    }

    fn drain_switcher(
        core: &mut Core<ApproxTextEngine>,
        switcher_node: &mut Option<NodeId>,
        labels: &mut HashMap<String, NodeId>,
    ) {
        for _ in 0..8 {
            core.run_component_tasks();
            if let Some(batch) = core.commit() {
                for item in batch.items {
                    if let MountItem::ViewProps { id, props } = item {
                        if props.test_id.as_deref() == Some("pane-narrow-switcher") {
                            *switcher_node = Some(id);
                        }
                        if let Some(lbl) = props.accessibility.label {
                            labels.insert(lbl.to_string(), id);
                        }
                    }
                }
            }
            let mut events = Vec::new();
            core.take_events(&mut events);
            if events.is_empty() {
                break;
            }
        }
    }

    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(700.0), Points(800.0)),
    );
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<NarrowSwitcherHarness>(|| ()));

    let mut switcher_node = None;
    let mut labels = HashMap::new();
    drain_switcher(&mut core, &mut switcher_node, &mut labels);

    let switcher = switcher_node.expect("pane-narrow-switcher mounts when single-pane folded");
    assert!(core.component_event(
        switcher,
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None,
    ));
    drain_switcher(&mut core, &mut switcher_node, &mut labels);

    let alpha = *labels
        .get("Pane Alpha")
        .expect("first leaf listed in switcher");
    assert!(core.component_event(
        alpha,
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None,
    ));
    assert!(core.component_event(
        labels["Drain switcher commands"],
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None,
    ));
    drain_switcher(&mut core, &mut switcher_node, &mut labels);

    SWITCH_FRAME.with(|slot| {
        let frame = slot.borrow();
        let frame = frame.as_ref().unwrap().borrow();
        assert_eq!(frame.state().active_leaf(), 0);
        assert_eq!(frame.state().panes().len(), 2, "tiling tree remains intact");
    });
}

#[test]
fn companion_placement_splits_44_56_replaces_inactive_primary_and_protects_non_primary_or_narrow() {
    struct FixedPrimaryInstance(ResourceKey);

    impl PanelInstance for FixedPrimaryInstance {
        fn mount(&self) -> AnyElement {
            view().into_element()
        }

        fn tab_presentation(&self) -> Option<TabPresentation> {
            let key = self.0.key.clone();
            let title = computed(move || key.clone());
            Some(TabPresentation {
                title,
                close_title: title,
                accessibility: title,
                dirty: computed(|| false),
                decoration: Rc::new(|| view().into_element()),
            })
        }
    }

    struct FixedPrimaryProvider;

    impl PanelProvider for FixedPrimaryProvider {
        fn descriptor(&self) -> PanelDescriptor {
            PanelDescriptor::new("mock.fixed_primary", SurfaceSlot::Tiling, MountMode::Inline)
                .primary_candidate(true)
        }

        fn drag_policy(&self) -> crate::plugin::DragPolicy {
            crate::plugin::DragPolicy::Fixed
        }

        fn instantiate(&self, resource: ResourceKey, _host: HostBridge) -> Box<dyn PanelInstance> {
            Box::new(FixedPrimaryInstance(resource))
        }
    }

    in_owner(|| {
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let mut registry = mock_registry(&recorder, &outcome);
        registry
            .register_provider(Rc::new(FixedPrimaryProvider))
            .unwrap();

        // 1. Wide 1-pane opens companion on a 44/56 right split, pushing secondary primary into leaf 1.
        let mut frame = FrameState::new(
            registry,
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        );
        let p1 = open(&mut frame, "mock.primary", "p1", PlacementHint::ActivePane);
        assert_eq!(frame.panes().len(), 1);
        let p2 = open(&mut frame, "mock.primary", "p2", PlacementHint::Companion);
        assert_eq!(frame.panes().len(), 2);
        assert_eq!(frame.tiling().leaves(), vec![0, 1]);
        assert!(
            (frame.tiling().ratios()[0] - crate::frame::DEFAULT_COMPANION_SPLIT_RATIO).abs() < 1e-5
        );
        assert_eq!(frame.instance(&p1).unwrap().leaf, 0);
        assert_eq!(frame.instance(&p2).unwrap().leaf, 1);
        assert_eq!(frame.active_leaf(), 1);

        // 2. Focus leaf 0, open p3 with Companion: replaces inactive primary leaf 1,
        //    promoting displaced p2 to its own standalone background stage cleanly without disposing it.
        frame.focus_leaf(0).unwrap();
        let p3 = open(&mut frame, "mock.primary", "p3", PlacementHint::Companion);
        assert_eq!(frame.panes().len(), 2);
        assert_eq!(frame.stages().len(), 2);
        assert_eq!(frame.instance(&p3).unwrap().leaf, 1);
        assert_eq!(frame.pane(1).unwrap().items, vec![p3.resource.clone()]);
        assert_eq!(frame.pane(1).unwrap().selected, Some(p3.resource.clone()));
        assert!(
            !recorder
                .events_for("p2")
                .contains(&LifecycleEvent::Disposed)
        );
        assert_ne!(frame.instance(&p2).unwrap().leaf, 1);

        // 3. Opening an already-open resource (p1 or p2) focuses & reveals it without splitting.
        let refocus_p1 = open(&mut frame, "mock.primary", "p1", PlacementHint::Companion);
        assert_eq!(refocus_p1, p1);
        assert_eq!(frame.active_leaf(), 0);
        assert_eq!(frame.panes().len(), 2);

        // 4. Non-primary inactive pane (mock.inline) is protected: falls back to active_leaf (leaf 0).
        let aux = open(&mut frame, "mock.inline", "aux1", PlacementHint::SplitRight);
        // Make it 2 panes cleanly: remove leaf 1 tabs first by recreating 2-pane [primary | inline].
        drop(aux);
        let mut reg2 = mock_registry(&recorder, &outcome);
        reg2.register_provider(Rc::new(FixedPrimaryProvider))
            .unwrap();
        let mut protect = FrameState::new(
            reg2,
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        );
        let _left = open(
            &mut protect,
            "mock.primary",
            "left",
            PlacementHint::ActivePane,
        );
        let _right_aux = open(
            &mut protect,
            "mock.inline",
            "term",
            PlacementHint::SplitRight,
        );
        protect.focus_leaf(0).unwrap();
        let next = open(
            &mut protect,
            "mock.primary",
            "next",
            PlacementHint::Companion,
        );
        assert_eq!(protect.instance(&next).unwrap().leaf, 0);
        assert_eq!(protect.panes().len(), 2);

        // 5. DragPolicy::Fixed primary inactive pane is protected: falls back to active_leaf.
        let mut reg3 = mock_registry(&recorder, &outcome);
        reg3.register_provider(Rc::new(FixedPrimaryProvider))
            .unwrap();
        let mut fixed_frame = FrameState::new(
            reg3,
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        );
        let _a = open(
            &mut fixed_frame,
            "mock.primary",
            "a",
            PlacementHint::ActivePane,
        );
        let _fixed = open(
            &mut fixed_frame,
            "mock.fixed_primary",
            "locked",
            PlacementHint::SplitRight,
        );
        fixed_frame.focus_leaf(0).unwrap();
        let in_active = open(
            &mut fixed_frame,
            "mock.primary",
            "b",
            PlacementHint::Companion,
        );
        assert_eq!(fixed_frame.instance(&in_active).unwrap().leaf, 0);
        assert_eq!(fixed_frame.panes().len(), 2);

        // 6. Three panes: companion falls back to active_leaf (no new 4th split).
        let _third = open(
            &mut protect,
            "mock.primary",
            "third",
            PlacementHint::SplitDown,
        );
        assert_eq!(protect.panes().len(), 3);
        let active_before = protect.active_leaf();
        let fourth = open(
            &mut protect,
            "mock.primary",
            "fourth",
            PlacementHint::Companion,
        );
        assert_eq!(protect.panes().len(), 3);
        assert_eq!(protect.instance(&fourth).unwrap().leaf, active_before);

        // 7. Narrow viewport: 1-pane companion falls back to active pane instead of splitting.
        let mut narrow = FrameState::new(
            mock_registry(&recorder, &outcome),
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 600.0, 800.0],
        );
        let _n1 = open(&mut narrow, "mock.primary", "n1", PlacementHint::ActivePane);
        let n2 = open(&mut narrow, "mock.primary", "n2", PlacementHint::Companion);
        assert_eq!(narrow.panes().len(), 1);
        assert_eq!(narrow.instance(&n2).unwrap().leaf, 0);
    });
}

#[test]
fn maximize_leaf_tucks_siblings_and_restores_without_disposing() {
    in_owner(|| {
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let mut frame = FrameState::new(
            mock_registry(&recorder, &outcome),
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        );
        let first = open(
            &mut frame,
            "mock.primary",
            "left",
            PlacementHint::ActivePane,
        );
        assert!(!frame.maximize(0));
        assert!(frame.tucked_tabs().is_empty());

        let second = open(
            &mut frame,
            "mock.primary",
            "right",
            PlacementHint::Companion,
        );
        let third = open(
            &mut frame,
            "mock.inline",
            "right-aux",
            PlacementHint::ActivePane,
        );
        assert_eq!(frame.instance(&third).unwrap().leaf, 1);
        assert!(frame.maximize(0));
        assert_eq!(frame.maximized_leaf(), Some(0));
        assert!(
            !recorder
                .events_for("right")
                .contains(&LifecycleEvent::Disposed)
        );
        assert!(
            !recorder
                .events_for("right-aux")
                .contains(&LifecycleEvent::Disposed)
        );

        let tucked = frame.tucked_tabs();
        assert_eq!(tucked.len(), 2);
        assert_eq!(tucked[0].resource, second.resource);
        assert_eq!(tucked[1].resource, third.resource);

        frame
            .apply_command(None, HostCommand::RestoreTucked(second.resource.clone()))
            .unwrap();
        assert_eq!(frame.maximized_leaf(), None);
        assert!(frame.tucked_tabs().is_empty());
        assert_eq!(frame.active_leaf(), 1);
        assert_eq!(
            frame.pane(1).unwrap().selected,
            Some(second.resource.clone())
        );
        assert!(
            (frame.tiling().ratios()[0] - crate::frame::DEFAULT_COMPANION_SPLIT_RATIO).abs() < 1e-5
        );

        // Maximize leaf 1 via HostCommand::ToggleMaximizeLeaf, then reveal first via OpenPanel/FocusPanel.
        frame.focus_leaf(1).unwrap();
        frame
            .apply_command(None, HostCommand::ToggleMaximizeLeaf(1))
            .unwrap();
        assert_eq!(frame.maximized_leaf(), Some(1));
        assert_eq!(frame.tucked_tabs().len(), 1);
        assert_eq!(frame.tucked_tabs()[0].resource, first.resource);

        frame
            .apply_command(None, HostCommand::FocusPanel(first.resource.clone()))
            .unwrap();
        assert_eq!(frame.maximized_leaf(), None);
        assert_eq!(frame.active_leaf(), 0);
        assert!(frame.tucked_tabs().is_empty());
    });
}

#[test]
fn header_drag_swaps_two_panes_carrying_leaf_identity_focus_and_ratio() {
    in_owner(|| {
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let mut frame = FrameState::new(
            mock_registry(&recorder, &outcome),
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        );
        let retained_left = open(
            &mut frame,
            "mock.retained",
            "r-left",
            PlacementHint::ActivePane,
        );
        let right = open(
            &mut frame,
            "mock.inline",
            "r-right",
            PlacementHint::SplitRight,
        );
        assert_eq!(frame.tiling().leaves(), vec![0, 1]);
        frame.set_split_ratio(0, 0.68);

        let mut host = RetainedLayerHost::default();
        host.sync(&frame);
        assert_eq!(host.mounts(&retained_left), 1);

        let target_rect = frame.leaf_rect(1).unwrap();
        frame.begin_drag(&retained_left).unwrap();
        frame.update_drag([target_rect[0] + 40.0, target_rect[1] + 16.0]);
        assert_eq!(
            frame.drag().state().unwrap().target,
            Some(DragTarget::Swap { leaf: 1 })
        );
        let preview = frame.drag().live_preview().expect("swap live preview");
        assert!(preview.hide_source_leaf);
        assert!(frame.finish_drag().unwrap());

        assert_eq!(frame.tiling().leaves(), vec![1, 0]);
        assert_eq!(frame.instance(&retained_left).unwrap().leaf, 0);
        assert_eq!(frame.instance(&right).unwrap().leaf, 1);
        assert_eq!(frame.active_leaf(), 0, "focus stays with the dragged leaf");
        assert!(
            (frame.tiling().ratios()[0] - 0.32).abs() < 1e-4,
            "inverted ratio keeps pane widths following content"
        );
        host.sync(&frame);
        assert_eq!(host.mounts(&retained_left), 1);
    });
}

#[test]
fn v2_persistence_restores_legacy_docs_three_pane_trees_and_degrades_invalid_entries() {
    in_owner(|| {
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));

        // 1. Legacy V2 document missing `stages` is rejected.
        let legacy_json = r#"{
            "schema_version": 2,
            "tiling": { "Leaf": { "leaf_id": 0 } },
            "panes": [{
                "leaf_id": 0,
                "items": [{ "kind": "mock.close.a", "key": "legacy-tab" }]
            }],
            "drawer": { "active_id": null, "visible": false, "width": null }
        }"#;
        assert_eq!(
            FrameLayoutDocument::from_json(legacy_json),
            Err(crate::frame::PersistError::InvalidDocument(
                "malformed json"
            ))
        );

        // 2. Three-pane nested tree + ratios + maximized_leaf + tucked_tabs + drawer.width round-trip.
        let mut frame = FrameState::new(
            mock_registry(&recorder, &outcome),
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        );
        let _a = open(&mut frame, "mock.close.a", "p-a", PlacementHint::ActivePane);
        let _b = open(&mut frame, "mock.close.b", "p-b", PlacementHint::SplitRight);
        let _c = open(&mut frame, "mock.close.a", "p-c", PlacementHint::SplitDown);
        frame.set_split_ratio(0, 0.44);
        frame.set_split_ratio(1, 0.62);
        frame.show_drawer("mock.drawer.a").unwrap();
        frame.set_drawer_width(Some(340.0));
        frame.focus_leaf(0).unwrap();
        assert!(frame.maximize(0));
        assert_eq!(frame.tucked_tabs().len(), 2);

        let captured = FrameLayoutDocument::capture(&frame);
        let json = captured.to_json();
        let parsed = FrameLayoutDocument::from_json(&json).unwrap();
        assert_eq!(parsed, captured);

        let mut restored = FrameState::new(
            mock_registry(&recorder, &outcome),
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        );
        FrameLayoutDocument::restore(&mut restored, &parsed).unwrap();
        assert_eq!(restored.tiling().leaves(), vec![0, 1, 2]);
        assert!((restored.tiling().ratios()[0] - 0.44).abs() < 1e-5);
        assert!((restored.tiling().ratios()[1] - 0.62).abs() < 1e-5);
        assert_eq!(restored.maximized_leaf(), Some(0));
        assert_eq!(restored.tucked_tabs().len(), 2);
        assert_eq!(restored.drawer().width, Some(340.0));

        // 3. Invalid entries (out-of-range ratios, negative drawer width, unknown panel kind in leaf 1,
        //    invalid active_leaf/maximized_leaf) degrade safely without panic or phantom empty pane.
        let dirty_json = r#"{
            "schema_version": 2,
            "tiling": {
                "Split": {
                    "axis": "Horizontal",
                    "ratio": 5.0,
                    "first": { "Leaf": { "leaf_id": 0 } },
                    "second": { "Leaf": { "leaf_id": 1 } }
                }
            },
            "panes": [
                {
                    "leaf_id": 0,
                    "items": [{ "kind": "mock.close.a", "key": "surviving" }],
                    "selected": { "kind": "mock.close.a", "key": "surviving" }
                },
                {
                    "leaf_id": 1,
                    "items": [{ "kind": "unknown.kind", "key": "gone" }]
                }
            ],
            "active_leaf": 999,
            "maximized_leaf": 999,
            "drawer": { "active_id": null, "visible": false, "width": -50.0 },
            "stages": [{
                "stage_id": 0,
                "tiling": {
                    "Split": {
                        "axis": "Horizontal",
                        "ratio": 5.0,
                        "first": { "Leaf": { "leaf_id": 0 } },
                        "second": { "Leaf": { "leaf_id": 1 } }
                    }
                },
                "panes": [
                    {
                        "leaf_id": 0,
                        "items": [{ "kind": "mock.close.a", "key": "surviving" }],
                        "selected": { "kind": "mock.close.a", "key": "surviving" }
                    },
                    {
                        "leaf_id": 1,
                        "items": [{ "kind": "unknown.kind", "key": "gone" }]
                    }
                ],
                "active_leaf": 999,
                "maximized_leaf": 999
            }],
            "active_stage": 0
        }"#;
        let dirty_doc = FrameLayoutDocument::from_json(dirty_json).unwrap();
        let mut degraded = FrameState::new(
            mock_registry(&recorder, &outcome),
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        );
        FrameLayoutDocument::restore(&mut degraded, &dirty_doc).unwrap();
        assert_eq!(degraded.panes().len(), 1);
        assert_eq!(degraded.tiling().leaves(), vec![0]);
        assert_eq!(degraded.active_leaf(), 0);
        assert_eq!(degraded.maximized_leaf(), None);
        assert_eq!(degraded.drawer().width, None);
    });
}

#[test]
fn tab_inline_editor_mounts_inside_tab_suppresses_drag_and_restores_on_exit() {
    use nsh_core::{Core, EventKind, EventPayload, MountItem, NodeId, Points, Size};

    struct InlineTabInstance {
        token: Signal<Option<Rc<()>>>,
        value: Signal<String>,
        composing: Signal<bool>,
    }

    impl PanelInstance for InlineTabInstance {
        fn mount(&self) -> AnyElement {
            view().into_element()
        }

        fn tab_presentation(&self) -> Option<TabPresentation> {
            let value = self.value;
            let title = computed(move || value.get());
            Some(TabPresentation {
                title,
                close_title: title,
                accessibility: title,
                dirty: computed(|| false),
                decoration: Rc::new(|| view().into_element()),
            })
        }

        fn tab_inline_editor(&self) -> Option<crate::plugin::TabInlineEditor> {
            let token_signal = self.token;
            let active = computed(move || token_signal.get());
            let value = self.value;
            let composing = self.composing;
            let mount: Rc<dyn Fn() -> AnyElement> = Rc::new(move || {
                crate::frame::tab_inline_naming(
                    crate::frame::NamingForm {
                        value,
                        composing,
                        title: Rc::new(|| "Rename".into()),
                        confirm_label: Rc::new(|| "Save".into()),
                        dismiss_label: Rc::new(|| "Cancel".into()),
                        check_label: Rc::new(|| "Check".into()),
                        status: Rc::new(|| {
                            (String::new(), octarium_ui_kit::style::ColorRole::Muted)
                        }),
                        editable: computed(|| true),
                        confirmable: computed(move || !value.get().trim().is_empty()),
                        cancellable: computed(|| true),
                        check_visible: computed(|| false),
                        check_enabled: computed(|| false),
                        current: Rc::new(move || token_signal.get_untracked().is_some()),
                        changed: Rc::new(move |next| value.set(next)),
                        confirm: Rc::new(move || token_signal.set(None)),
                        dismiss: Rc::new(move || token_signal.set(None)),
                        check: Rc::new(|| {}),
                    },
                    || "New name".into(),
                    None,
                )
                .into_element()
            });
            Some(crate::plugin::TabInlineEditor { active, mount })
        }
    }

    struct InlineTabProvider(Signal<Option<Rc<()>>>);

    impl PanelProvider for InlineTabProvider {
        fn descriptor(&self) -> PanelDescriptor {
            PanelDescriptor::new("mock.inline_tab", SurfaceSlot::Tiling, MountMode::Inline)
        }

        fn instantiate(&self, _resource: ResourceKey, _host: HostBridge) -> Box<dyn PanelInstance> {
            Box::new(InlineTabInstance {
                token: self.0,
                value: signal("Tab Alpha".to_owned()),
                composing: signal(false),
            })
        }
    }

    #[component]
    fn InlineTabHarness() -> impl IntoElement {
        nsh_core::element::set_tokens(octarium_ui_kit::style::tokens());
        let token = signal_with(None::<Rc<()>>, SignalEquals::Never);
        let mut registry = PluginRegistry::new();
        registry
            .register_provider(Rc::new(InlineTabProvider(token)))
            .unwrap();
        let mut state = FrameState::new(
            registry,
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 900.0, 600.0],
        );
        state
            .open_panel(
                SurfaceSlot::Tiling,
                ResourceKey::new("mock.inline_tab", "alpha"),
                PlacementHint::ActivePane,
            )
            .unwrap();
        let mut frame = crate::frame::WorkspaceFrame::new(state);
        frame.sync();
        view()
            .flex_col()
            .w_full()
            .h_full()
            .child(
                nsh_base::button()
                    .accessibility_label(|| Some("Start inline rename".into()))
                    .on_press(move || token.set(Some(Rc::new(())))),
            )
            .child(
                nsh_base::button()
                    .accessibility_label(|| Some("Cancel inline rename".into()))
                    .on_press(move || token.set(None)),
            )
            .child(frame.render())
    }

    let mut core = Core::new(ApproxTextEngine, Size::new(Points(900.0), Points(600.0)));
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<InlineTabHarness>(|| ()));

    let mut ids: HashMap<String, NodeId> = HashMap::new();
    let mut labels: HashMap<NodeId, String> = HashMap::new();
    let mut texts: HashMap<NodeId, String> = HashMap::new();
    fn drain_inline(
        core: &mut Core<ApproxTextEngine>,
        ids: &mut HashMap<String, NodeId>,
        labels: &mut HashMap<NodeId, String>,
        texts: &mut HashMap<NodeId, String>,
    ) {
        for _ in 0..8 {
            core.run_component_tasks();
            if let Some(batch) = core.commit() {
                for item in batch.items {
                    match item {
                        MountItem::ViewProps { id, props } => {
                            ids.retain(|_, node| *node != id);
                            if let Some(tid) = props.test_id {
                                ids.insert(tid.to_string(), id);
                            }
                            if let Some(lbl) = props.accessibility.label {
                                labels.insert(id, lbl.to_string());
                            }
                        }
                        MountItem::Text { id, text, .. } => {
                            texts.insert(id, text.text.to_string());
                        }
                        MountItem::Delete { id } => {
                            ids.retain(|_, node| *node != id);
                            labels.remove(&id);
                            texts.remove(&id);
                        }
                        _ => {}
                    }
                }
            }
            let mut events = Vec::new();
            core.take_events(&mut events);
            if events.is_empty() {
                break;
            }
        }
    }

    drain_inline(&mut core, &mut ids, &mut labels, &mut texts);
    assert!(!ids.contains_key("tab-inline-rename"));
    assert!(texts.values().any(|t| t == "Tab Alpha"));

    let start_btn = labels
        .iter()
        .find_map(|(id, l)| (l == "Start inline rename").then_some(*id))
        .unwrap();
    assert!(core.component_event(start_btn, EventKind::Press, &EventPayload::None));
    drain_inline(&mut core, &mut ids, &mut labels, &mut texts);

    assert!(ids.contains_key("tab-inline-rename"));
    assert!(ids.contains_key("shared-name-input"));
    assert!(!ids.contains_key("shared-naming-dialog"));

    let cancel_btn = labels
        .iter()
        .find_map(|(id, l)| (l == "Cancel inline rename").then_some(*id))
        .unwrap();
    assert!(core.component_event(cancel_btn, EventKind::Press, &EventPayload::None));
    drain_inline(&mut core, &mut ids, &mut labels, &mut texts);

    assert!(!ids.contains_key("tab-inline-rename"));
    assert!(!ids.contains_key("shared-name-input"));
}

#[test]
fn escape_priority_places_popup_above_overlay_and_below_modal_and_ime() {
    in_owner(|| {
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let registry = mock_registry(&recorder, &outcome);
        let frame = FrameState::new(
            registry,
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        );

        let popup_and_overlay = EscapeSignals {
            popup_open: true,
            overlay_open: true,
            ..EscapeSignals::default()
        };
        assert_eq!(frame.escape(popup_and_overlay), EscapeAction::DismissPopup);

        let modal = frame.guards().acquire(GuardKind::ModalConfirm);
        assert_eq!(frame.escape(popup_and_overlay), EscapeAction::DismissModal);

        let ime = frame.guards().acquire(GuardKind::ImeComposition);
        assert_eq!(
            frame.escape(popup_and_overlay),
            EscapeAction::CancelImeComposition
        );

        drop(ime);
        drop(modal);
        assert_eq!(
            frame.escape(EscapeSignals {
                popup_open: false,
                overlay_open: true,
                ..EscapeSignals::default()
            }),
            EscapeAction::CloseOverlay
        );
        assert_eq!(
            frame.escape(EscapeSignals::default()),
            EscapeAction::Ignored
        );
    });
}

#[test]
fn reset_layout_clears_stale_commands_and_drain_rejects_disposed_instance_commands() {
    in_owner(|| {
        let bridges: Rc<RefCell<Vec<HostBridge>>> = Rc::new(RefCell::new(Vec::new()));
        let captured = bridges.clone();

        struct CapturingProvider(Rc<RefCell<Vec<HostBridge>>>);
        struct DummyInstance;
        impl PanelInstance for DummyInstance {
            fn mount(&self) -> AnyElement {
                view().into_element()
            }
        }
        impl PanelProvider for CapturingProvider {
            fn descriptor(&self) -> PanelDescriptor {
                PanelDescriptor::new("mock.capturing", SurfaceSlot::Tiling, MountMode::Inline)
                    .persisted(true)
            }
            fn instantiate(&self, _: ResourceKey, host: HostBridge) -> Box<dyn PanelInstance> {
                self.0.borrow_mut().push(host);
                Box::new(DummyInstance)
            }
        }

        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let mut registry = mock_registry(&recorder, &outcome);
        registry
            .register_provider(Rc::new(CapturingProvider(captured)))
            .unwrap();
        let workspace = signal(Some("ws-a".to_owned()));
        let mut snapshot = test_snapshot();
        snapshot.workspace_id = computed(move || workspace.get());

        let mut frame = FrameState::new(
            registry,
            snapshot,
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        );
        frame
            .open_panel(
                SurfaceSlot::Tiling,
                ResourceKey::new("mock.capturing", "a"),
                PlacementHint::ActivePane,
            )
            .unwrap();
        assert_eq!(bridges.borrow().len(), 1);
        let bridge_a = bridges.borrow()[0].clone();

        // Queue a command in ws-a before switching to ws-b.
        bridge_a.dispatch(HostCommand::ShowDrawer("mock.drawer.a"));
        assert_eq!(frame.queued_commands(), 1);

        // Switching layout resets queued commands and disposes ws-a's instance.
        workspace.set(Some("ws-b".to_owned()));
        let blank_b = FrameLayoutDocument {
            schema_version: crate::frame::SCHEMA_VERSION,
            workspace_scope: Some("ws-b".to_owned()),
            tiling: crate::frame::TilingSnapshot::Leaf { leaf_id: 0 },
            panes: vec![crate::frame::PaneSnapshot {
                leaf_id: 0,
                items: Vec::new(),
                selected: None,
            }],
            active_leaf: Some(0),
            drawer: Default::default(),
            maximized_leaf: None,
            stages: vec![crate::frame::StageSnapshot {
                stage_id: 0,
                tiling: crate::frame::TilingSnapshot::Leaf { leaf_id: 0 },
                panes: vec![crate::frame::PaneSnapshot {
                    leaf_id: 0,
                    items: Vec::new(),
                    selected: None,
                }],
                active_leaf: Some(0),
                maximized_leaf: None,
            }],
            active_stage: Some(0),
        };
        FrameLayoutDocument::restore(&mut frame, &blank_b).unwrap();
        assert_eq!(frame.queued_commands(), 0);
        assert_eq!(frame.drawer().active, None);

        // A late callback from disposed ws-a instance attempting to open a drawer
        // or change selection in ws-b is dropped at drain time.
        bridge_a.dispatch(HostCommand::ShowDrawer("mock.drawer.b"));
        bridge_a.dispatch(HostCommand::OpenPanel {
            slot: SurfaceSlot::Tiling,
            resource: ResourceKey::new("mock.inline", "stale"),
            placement: PlacementHint::ActivePane,
        });
        assert!(frame.drain_commands().is_empty());
        assert_eq!(frame.drawer().active, None);
        assert!(frame.pane(0).unwrap().items.is_empty());
    });
}

#[test]
fn fast_drawer_tool_switch_and_interrupt_never_unmounts_new_tool_from_stale_close_callback() {
    use nsh_core::{Core, MountItem, Points, Size, time::Clock};

    let clock = Clock::manual(std::time::SystemTime::UNIX_EPOCH);
    let _guard = clock.enter();

    thread_local! {
        static DRAWER_FRAME: RefCell<Option<Rc<RefCell<crate::frame::WorkspaceFrame>>>> =
            const { RefCell::new(None) };
    }

    #[component]
    fn SwitchInterruptHarness() -> impl IntoElement {
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let registry = mock_registry(&recorder, &outcome);
        let mut state = FrameState::new(
            registry,
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 800.0, 600.0],
        );
        open(
            &mut state,
            "mock.inline",
            "doc-1",
            PlacementHint::ActivePane,
        );
        let frame = Rc::new(RefCell::new(crate::frame::WorkspaceFrame::new(state)));
        DRAWER_FRAME.with(|slot| *slot.borrow_mut() = Some(frame.clone()));
        let revision = signal(0_u64);
        let open_a = frame.clone();
        let close = frame.clone();
        let open_b = frame.clone();
        let sink_frame = frame.clone();
        view()
            .flex_col()
            .w_full()
            .h_full()
            .child(
                nsh_base::button()
                    .accessibility_label("Open A")
                    .on_press(move || {
                        {
                            let mut f = open_a.borrow_mut();
                            f.state_mut()
                                .apply_command(None, HostCommand::ShowDrawer("mock.drawer.a"))
                                .unwrap();
                            f.sync();
                        }
                        revision.update(|n| *n += 1);
                    }),
            )
            .child(
                nsh_base::button()
                    .accessibility_label("Close drawer")
                    .on_press(move || {
                        {
                            let mut f = close.borrow_mut();
                            f.state_mut()
                                .apply_command(None, HostCommand::CloseDrawer)
                                .unwrap();
                            f.sync();
                        }
                        revision.update(|n| *n += 1);
                    }),
            )
            .child(
                nsh_base::button()
                    .accessibility_label("Switch to B")
                    .on_press(move || {
                        {
                            let mut f = open_b.borrow_mut();
                            f.state_mut()
                                .apply_command(None, HostCommand::ShowDrawer("mock.drawer.b"))
                                .unwrap();
                            f.sync();
                        }
                        revision.update(|n| *n += 1);
                    }),
            )
            .child(
                nsh_base::button()
                    .accessibility_label("Drain queued")
                    .on_press(move || {
                        {
                            let mut f = sink_frame.borrow_mut();
                            let _ = f.state_mut().drain_commands();
                            f.sync();
                        }
                        revision.update(|n| *n += 1);
                    }),
            )
            .child(crate::frame::WorkspaceFrame::mount(
                frame,
                revision.read_only(),
            ))
    }

    let mut core = Core::new(ApproxTextEngine, Size::new(Points(800.0), Points(600.0)));
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<SwitchInterruptHarness>(|| ()));
    core.run_component_tasks();

    let mut btns = HashMap::new();
    for item in core.commit().unwrap().items {
        if let MountItem::ViewProps { id, props } = item
            && let Some(label) = props.accessibility.label
        {
            btns.insert(label.to_string(), id);
        }
    }
    let frame = DRAWER_FRAME.with(|slot| slot.borrow_mut().take().unwrap());

    assert!(core.component_event(
        btns["Open A"],
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None
    ));
    core.run_component_tasks();
    core.commit();
    assert_eq!(
        frame.borrow().state().drawer().active,
        Some("mock.drawer.a")
    );

    // Begin closing (starts exit timer), then immediately switch to B before the exit timer fires.
    assert!(core.component_event(
        btns["Close drawer"],
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None
    ));
    core.run_component_tasks();
    core.commit();
    let seq_after_close = frame.borrow().state().drawer_close_seq();

    assert!(core.component_event(
        btns["Switch to B"],
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None
    ));
    core.run_component_tasks();
    core.commit();
    assert!(frame.borrow().state().drawer_close_seq() > seq_after_close);
    assert_eq!(
        frame.borrow().state().drawer().active,
        Some("mock.drawer.b")
    );
    assert!(frame.borrow().layers().drawer.visible);

    // Advance past DRAWER_EXIT_MS and drain any queued commands: B must stay mounted and visible!
    clock.advance_to(clock.now() + std::time::Duration::from_millis(500));
    core.run_component_tasks();
    core.commit();
    assert!(core.component_event(
        btns["Drain queued"],
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None
    ));
    core.run_component_tasks();
    core.commit();
    assert_eq!(
        frame.borrow().state().drawer().active,
        Some("mock.drawer.b")
    );
    assert!(frame.borrow().layers().drawer.visible);
    assert!(!frame.borrow().layers().drawer.closing);
}

#[test]
fn frame_snapshot_projects_live_active_placements_and_tucked_resources() {
    in_owner(|| {
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let registry = mock_registry(&recorder, &outcome);
        let mut frame = FrameState::new(
            registry,
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1280.0, 800.0],
        );
        let bridge = frame.host_bridge();
        let left_res = ResourceKey::new("mock.inline", "left");
        let right_res = ResourceKey::new("mock.inline", "right");
        frame
            .open_panel(
                SurfaceSlot::Tiling,
                left_res.clone(),
                PlacementHint::ActivePane,
            )
            .unwrap();
        frame
            .open_panel(
                SurfaceSlot::Tiling,
                right_res.clone(),
                PlacementHint::Companion,
            )
            .unwrap();
        assert_eq!(
            bridge.snapshot.active_resource.get(),
            Some(right_res.clone())
        );
        assert_eq!(bridge.snapshot.placements.get().len(), 2);
        assert_eq!(
            bridge.snapshot.visible_resources.get(),
            vec![left_res.clone(), right_res.clone()]
        );
        assert!(bridge.snapshot.tucked_resources.get().is_empty());

        let right_leaf = frame.active_leaf();
        let left_leaf = frame
            .tiling()
            .leaves()
            .into_iter()
            .find(|&leaf| leaf != right_leaf)
            .unwrap();
        assert!(frame.maximize(left_leaf));
        assert_eq!(
            bridge.snapshot.tucked_resources.get(),
            vec![right_res.clone()]
        );
        assert_eq!(bridge.snapshot.visible_resources.get(), vec![left_res]);
    });
}

#[test]
fn restore_layout_degrades_cleanly_when_persisted_drawer_id_is_unregistered() {
    in_owner(|| {
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let registry = mock_registry(&recorder, &outcome);
        let mut frame = FrameState::new(
            registry,
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        );
        let doc = FrameLayoutDocument {
            schema_version: crate::frame::SCHEMA_VERSION,
            workspace_scope: Some("workspace".to_owned()),
            tiling: crate::frame::TilingSnapshot::Leaf { leaf_id: 0 },
            panes: vec![crate::frame::PaneSnapshot {
                leaf_id: 0,
                items: Vec::new(),
                selected: None,
            }],
            active_leaf: Some(0),
            drawer: crate::frame::DrawerSnapshot {
                active_id: Some("mock.unregistered.drawer".to_owned()),
                visible: true,
                width: Some(360.0),
            },
            maximized_leaf: None,
            stages: vec![crate::frame::StageSnapshot {
                stage_id: 0,
                tiling: crate::frame::TilingSnapshot::Leaf { leaf_id: 0 },
                panes: vec![crate::frame::PaneSnapshot {
                    leaf_id: 0,
                    items: Vec::new(),
                    selected: None,
                }],
                active_leaf: Some(0),
                maximized_leaf: None,
            }],
            active_stage: Some(0),
        };
        FrameLayoutDocument::restore(&mut frame, &doc).unwrap();
        assert!(!frame.drawer_stage().visible);
        assert_eq!(frame.drawer().active, None);
        assert_eq!(frame.drawer().last_active, None);
        assert_eq!(frame.drawer().width, Some(360.0));
    });
}

#[test]
fn multi_stage_workspace_retains_retained_instances_across_split_groups_and_standalone_stages() {
    in_owner(|| {
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let registry = mock_registry(&recorder, &outcome);
        let mut frame = crate::frame::WorkspaceFrame::new(FrameState::new(
            registry,
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1280.0, 800.0],
        ));

        let a1 = ResourceKey::new("mock.retained", "a1");
        let a2 = ResourceKey::new("mock.retained", "a2");
        let b1 = ResourceKey::new("mock.retained", "b1");
        let b2 = ResourceKey::new("mock.retained", "b2");
        let c1 = ResourceKey::new("mock.retained", "c1");

        frame
            .state_mut()
            .open_panel(SurfaceSlot::Tiling, a1.clone(), PlacementHint::ActivePane)
            .unwrap();
        frame
            .state_mut()
            .open_panel(SurfaceSlot::Tiling, a2.clone(), PlacementHint::SplitRight)
            .unwrap();
        let stage_a = frame.state().active_stage();

        frame
            .state_mut()
            .open_panel(SurfaceSlot::Tiling, b1.clone(), PlacementHint::NewStage)
            .unwrap();
        frame
            .state_mut()
            .open_panel(SurfaceSlot::Tiling, b2.clone(), PlacementHint::SplitDown)
            .unwrap();
        let stage_b = frame.state().active_stage();

        frame
            .state_mut()
            .open_panel(SurfaceSlot::Tiling, c1.clone(), PlacementHint::NewStage)
            .unwrap();
        let stage_c = frame.state().active_stage();
        frame.sync();

        assert_eq!(frame.state().stages().len(), 3);
        assert!(frame.state().stage(stage_a).unwrap().is_split());
        assert!(frame.state().stage(stage_b).unwrap().is_split());
        assert!(!frame.state().stage(stage_c).unwrap().is_split());

        let placements = frame
            .state()
            .host_bridge()
            .snapshot
            .stage_placements
            .get_untracked();
        assert_eq!(placements.len(), 5);
        assert!(
            placements
                .iter()
                .any(|p| p.resource == a1 && p.in_split_group && !p.active_stage)
        );
        assert!(
            placements
                .iter()
                .any(|p| p.resource == c1 && !p.in_split_group && p.active_stage)
        );

        // Switch back to Split Group A, then Split Group B, then Standalone C:
        // every retained slot stays mounted exactly once with zero premature disposal.
        frame.state_mut().activate_stage(stage_a);
        frame.sync();
        assert!(!frame.layers().cards.is_empty());
        assert!(frame.layers().retained.iter().filter(|r| r.visible).count() == 2);

        frame.state_mut().activate_stage(stage_b);
        frame.sync();
        assert!(frame.layers().retained.iter().filter(|r| r.visible).count() == 2);

        frame.state_mut().activate_stage(stage_c);
        frame.sync();
        assert!(frame.layers().retained.iter().filter(|r| r.visible).count() == 1);

        for id in ["a1", "a2", "b1", "b2", "c1"] {
            let res = ResourceKey::new("mock.retained", id);
            let key = frame
                .state()
                .instance_for_resource(&res)
                .unwrap()
                .key
                .clone();
            assert_eq!(frame.retained().mounts(&key), 1);
            assert!(!recorder.events_for(id).contains(&LifecycleEvent::Disposed));
        }
    });
}

#[test]
fn top_strip_drag_targets_merge_swap_reorder_and_detach_stages() {
    use crate::frame::{SplitEdge, TopStripGeometry, TopStripStageRect};

    in_owner(|| {
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let mut frame = FrameState::new(
            mock_registry(&recorder, &outcome),
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1280.0, 800.0],
        );

        let r1 = ResourceKey::new("mock.retained", "s1");
        let r2 = ResourceKey::new("mock.retained", "s2");
        let r3 = ResourceKey::new("mock.retained", "s3");

        frame
            .open_panel(SurfaceSlot::Tiling, r1.clone(), PlacementHint::ActivePane)
            .unwrap();
        let st1 = frame.active_stage();
        let k2 = frame
            .open_panel(SurfaceSlot::Tiling, r2.clone(), PlacementHint::NewStage)
            .unwrap();
        let st2 = frame.active_stage();
        let k3 = frame
            .open_panel(SurfaceSlot::Tiling, r3.clone(), PlacementHint::NewStage)
            .unwrap();
        let st3 = frame.active_stage();

        // Merge standalone stage st2 onto st1 via top strip drop.
        frame.drag_mut().set_top_strip_geometry(TopStripGeometry {
            strip_rect: Some([0.0, -40.0, 700.0, 40.0]),
            stages: vec![
                TopStripStageRect {
                    stage_id: st1,
                    rect: [10.0, -34.0, 160.0, 31.0],
                    single_resource: Some(r1.clone()),
                    leaf_rects: Vec::new(),
                },
                TopStripStageRect {
                    stage_id: st2,
                    rect: [180.0, -34.0, 160.0, 31.0],
                    single_resource: Some(r2.clone()),
                    leaf_rects: Vec::new(),
                },
                TopStripStageRect {
                    stage_id: st3,
                    rect: [350.0, -34.0, 160.0, 31.0],
                    single_resource: Some(r3.clone()),
                    leaf_rects: Vec::new(),
                },
            ],
        });

        frame.begin_drag(&k2).unwrap();
        frame.update_drag([120.0, -20.0]);
        assert_eq!(
            frame.drag().state().and_then(|d| d.target.clone()),
            Some(DragTarget::TopStageMerge {
                target: r1.clone(),
                edge: SplitEdge::Right,
            })
        );
        assert!(frame.finish_drag().unwrap());
        assert_eq!(frame.stages().len(), 2);
        let split_stage = frame.stages()[0].id;
        let leaves = frame.stages()[0].leaf_order();
        assert_eq!(leaves.len(), 2);

        // Merge standalone stage st3 into the split group via TopSplitMerge.
        frame.drag_mut().set_top_strip_geometry(TopStripGeometry {
            strip_rect: Some([0.0, -40.0, 700.0, 40.0]),
            stages: vec![
                TopStripStageRect {
                    stage_id: split_stage,
                    rect: [10.0, -34.0, 300.0, 32.0],
                    single_resource: None,
                    leaf_rects: vec![
                        (leaves[0], [12.0, -31.0, 140.0, 26.0]),
                        (leaves[1], [156.0, -31.0, 140.0, 26.0]),
                    ],
                },
                TopStripStageRect {
                    stage_id: st3,
                    rect: [320.0, -34.0, 160.0, 31.0],
                    single_resource: Some(r3.clone()),
                    leaf_rects: Vec::new(),
                },
            ],
        });
        frame.begin_drag(&k3).unwrap();
        frame.update_drag([260.0, -20.0]);
        assert_eq!(
            frame.drag().state().and_then(|d| d.target.clone()),
            Some(DragTarget::TopSplitMerge {
                target_leaf: leaves[1],
                edge: SplitEdge::Right,
            })
        );
        assert!(frame.finish_drag().unwrap());
        assert_eq!(frame.stages().len(), 1);
        assert_eq!(frame.stages()[0].leaf_order().len(), 3);

        // Swap leaves & reorder inside the split group, then detach a leaf back into its own stage.
        let group_leaves = frame.stages()[0].leaf_order();
        assert!(frame.swap_stage_leaves(split_stage, group_leaves[0], group_leaves[2]));
        assert_eq!(frame.stages()[0].leaf_order()[0], group_leaves[2]);

        let detached_stage = frame.detach_leaf_to_stage(group_leaves[2]).unwrap();
        assert_eq!(frame.stages().len(), 2);
        assert_ne!(detached_stage, split_stage);
        assert!(frame.reorder_stages(detached_stage, 0));
        assert_eq!(frame.stages()[0].id, detached_stage);
    });
}

#[test]
fn top_tab_strip_renders_split_groups_standalone_tucked_and_switches_stages() {
    use nsh_core::{Core, EventKind, EventPayload, MountItem, NodeId, Points, Size};

    thread_local! {
        static STRIP_STATE: RefCell<Option<(Rc<RefCell<crate::frame::WorkspaceFrame>>, crate::frame::StageId, crate::frame::StageId)>> =
            const { RefCell::new(None) };
    }

    #[component]
    fn TopStripHarness() -> impl IntoElement {
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let mut state = FrameState::new(
            mock_registry(&recorder, &outcome),
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1280.0, 800.0],
        );
        state
            .open_panel(
                SurfaceSlot::Tiling,
                ResourceKey::new("mock.inline", "LeftPane"),
                PlacementHint::ActivePane,
            )
            .unwrap();
        state
            .open_panel(
                SurfaceSlot::Tiling,
                ResourceKey::new("mock.inline", "RightPane"),
                PlacementHint::SplitRight,
            )
            .unwrap();
        let split_stage = state.active_stage();
        let active = state.active_leaf();
        let survivor = state
            .tiling()
            .leaves()
            .into_iter()
            .find(|&leaf| leaf != active)
            .unwrap();
        assert!(state.maximize(survivor));
        state
            .open_panel(
                SurfaceSlot::Tiling,
                ResourceKey::new("mock.inline", "SoloPane"),
                PlacementHint::NewStage,
            )
            .unwrap();
        let solo_stage = state.active_stage();

        let frame = Rc::new(RefCell::new(crate::frame::WorkspaceFrame::new(state)));
        STRIP_STATE
            .with(|slot| *slot.borrow_mut() = Some((frame.clone(), split_stage, solo_stage)));

        let revision = signal(0_u64);
        let drain_frame = frame.clone();
        view()
            .flex_col()
            .size_full()
            .child(crate::frame::WorkspaceFrame::mount_tab_strip(
                frame.clone(),
                revision.read_only(),
            ))
            .child(crate::frame::WorkspaceFrame::mount(
                frame.clone(),
                revision.read_only(),
            ))
            .child(
                nsh_base::button()
                    .accessibility_label("Sync strip commands")
                    .on_press(move || {
                        drain_frame.borrow_mut().drain_commands();
                        revision.update(|n| *n += 1);
                    }),
            )
    }

    let mut core = Core::new(ApproxTextEngine, Size::new(Points(1280.0), Points(800.0)));
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<TopStripHarness>(|| ()));

    let mut ids: HashMap<String, Vec<NodeId>> = HashMap::new();
    let mut labels: HashMap<String, NodeId> = HashMap::new();
    let mut window_drags: HashMap<NodeId, Option<bool>> = HashMap::new();
    let drain = |core: &mut Core<ApproxTextEngine>,
                 ids: &mut HashMap<String, Vec<NodeId>>,
                 labels: &mut HashMap<String, NodeId>,
                 window_drags: &mut HashMap<NodeId, Option<bool>>| {
        for _ in 0..8 {
            core.run_component_tasks();
            if let Some(batch) = core.commit() {
                for item in batch.items {
                    match item {
                        MountItem::ViewProps { id, props } => {
                            window_drags.insert(id, props.window_drag);
                            if let Some(tid) = props.test_id {
                                let list = ids.entry(tid.to_string()).or_default();
                                if !list.contains(&id) {
                                    list.push(id);
                                }
                            }
                            if let Some(lbl) = props.accessibility.label {
                                labels.insert(lbl.to_string(), id);
                            }
                        }
                        MountItem::Delete { id } => {
                            window_drags.remove(&id);
                            for list in ids.values_mut() {
                                list.retain(|node| *node != id);
                            }
                            labels.retain(|_, node| *node != id);
                        }
                        _ => {}
                    }
                }
            }
            let mut events = Vec::new();
            core.take_events(&mut events);
            if events.is_empty() {
                break;
            }
        }
    };

    drain(&mut core, &mut ids, &mut labels, &mut window_drags);
    let (frame, split_stage, solo_stage) = STRIP_STATE
        .with(|slot| slot.borrow_mut().take())
        .expect("strip state");
    assert_eq!(ids.get("top-tab-split-group").map_or(0, Vec::len), 1);
    assert_eq!(ids.get("top-tab-split-segment").map_or(0, Vec::len), 2);
    assert_eq!(ids.get("top-tab-standalone").map_or(0, Vec::len), 1);
    assert_eq!(ids.get("top-tab-close-overlay").map_or(0, Vec::len), 1);
    let solo_tab_frame = core.measure(ids["top-tab-standalone"][0]).unwrap().frame;
    let close_overlay_frame = core.measure(ids["top-tab-close-overlay"][0]).unwrap().frame;
    assert!(
        ((close_overlay_frame.origin.x.0 + close_overlay_frame.size.width.0)
            - (solo_tab_frame.size.width.0 - octarium_ui_kit::design::dimension::BORDER))
            .abs()
            <= 1.5,
        "close overlay must align flush to the right edge of the standalone tab: tab={solo_tab_frame:?}, overlay={close_overlay_frame:?}"
    );
    assert_eq!(ids.get("top-tab-split-menu").map_or(0, Vec::len), 1);
    assert_eq!(ids.get("top-tab-new-button").map_or(0, Vec::len), 1);
    assert_eq!(ids.get("pane-split-menu").map_or(0, Vec::len), 1);
    assert_eq!(ids.get("pane-close-button").map_or(0, Vec::len), 1);
    let spacer_id = ids["titlebar-drag-spacer"][0];
    assert_eq!(window_drags.get(&spacer_id).copied().flatten(), Some(true));
    assert!(core.measure(spacer_id).unwrap().frame.size.width.0 >= 72.0);
    assert_eq!(
        window_drags
            .get(&ids["top-tab-standalone"][0])
            .copied()
            .flatten(),
        Some(false)
    );
    assert_eq!(
        window_drags
            .get(&ids["top-tab-split-group"][0])
            .copied()
            .flatten(),
        Some(false)
    );

    // Click the LeftPane segment inside the split group to switch stage + focus leaf.
    let left_btn = *labels.get("LeftPane").expect("LeftPane segment");
    assert!(core.component_event(left_btn, EventKind::Press, &EventPayload::None));
    assert!(core.component_event(
        labels["Sync strip commands"],
        EventKind::Press,
        &EventPayload::None,
    ));
    drain(&mut core, &mut ids, &mut labels, &mut window_drags);
    assert_ne!(frame.borrow().state().active_stage(), solo_stage);
    assert_eq!(frame.borrow().state().active_stage(), split_stage);
    assert_eq!(ids.get("titlebar-tucked-strip").map_or(0, Vec::len), 1);
    assert_eq!(ids.get("titlebar-tucked-item").map_or(0, Vec::len), 1);
}

#[test]
fn layout_document_v2_round_trips_multiple_stages_and_promotes_legacy_stacked_tabs() {
    in_owner(|| {
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let mut frame = FrameState::new(
            mock_registry(&recorder, &outcome),
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1280.0, 800.0],
        );

        let a1 = ResourceKey::new("mock.inline", "a1");
        let a2 = ResourceKey::new("mock.inline", "a2");
        let b1 = ResourceKey::new("mock.inline", "b1");
        frame
            .open_panel(SurfaceSlot::Tiling, a1.clone(), PlacementHint::ActivePane)
            .unwrap();
        frame
            .open_panel(SurfaceSlot::Tiling, a2.clone(), PlacementHint::SplitRight)
            .unwrap();
        frame
            .open_panel(SurfaceSlot::Tiling, b1.clone(), PlacementHint::NewStage)
            .unwrap();

        let doc = FrameLayoutDocument::capture(&frame);
        assert_eq!(doc.stages.len(), 2);
        let mut restored = FrameState::new(
            mock_registry(&recorder, &outcome),
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1280.0, 800.0],
        );
        FrameLayoutDocument::restore(&mut restored, &doc).unwrap();
        assert_eq!(restored.stages().len(), 2);
        assert_eq!(FrameLayoutDocument::capture(&restored), doc);

        // Documents without explicit stages are rejected.
        let invalid = FrameLayoutDocument {
            schema_version: crate::frame::SCHEMA_VERSION,
            workspace_scope: Some("ws".to_owned()),
            tiling: crate::frame::TilingSnapshot::Leaf { leaf_id: 0 },
            panes: vec![crate::frame::PaneSnapshot {
                leaf_id: 0,
                items: vec![
                    crate::frame::PersistedResource {
                        kind: "mock.inline".to_owned(),
                        key: "legacy-1".to_owned(),
                        label: None,
                    },
                    crate::frame::PersistedResource {
                        kind: "mock.inline".to_owned(),
                        key: "legacy-2".to_owned(),
                        label: None,
                    },
                ],
                selected: Some(crate::frame::PersistedResource {
                    kind: "mock.inline".to_owned(),
                    key: "legacy-2".to_owned(),
                    label: None,
                }),
            }],
            active_leaf: Some(0),
            drawer: Default::default(),
            maximized_leaf: None,
            stages: Vec::new(),
            active_stage: None,
        };
        assert_eq!(
            FrameLayoutDocument::restore(&mut restored, &invalid),
            Err(crate::frame::PersistError::InvalidDocument(
                "missing stages"
            ))
        );
    });
}

#[test]
fn dragging_tab_onto_existing_window_center_adaptively_dodges_into_split() {
    in_owner(|| {
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let mut frame = FrameState::new(
            mock_registry(&recorder, &outcome),
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        );
        let r1 = open(&mut frame, "mock.retained", "r1", PlacementHint::ActivePane);
        let stage_a = frame.active_stage();
        let leaf_a = frame.instance(&r1).unwrap().leaf;
        let r2 = open(&mut frame, "mock.retained", "r2", PlacementHint::NewStage);
        assert!(frame.activate_stage(stage_a));
        let rect_a = frame.leaf_rect(leaf_a).unwrap();

        frame.begin_drag(&r2).unwrap();
        frame.update_drag([rect_a[0] + rect_a[2] * 0.65, rect_a[1] + rect_a[3] * 0.5]);
        assert!(matches!(
            frame.drag().state().and_then(|d| d.target.as_ref()),
            Some(DragTarget::Split {
                leaf,
                edge: SplitEdge::Right,
            }) if *leaf == leaf_a
        ));
        let preview = frame.drag().live_preview().expect("adaptive dodge preview");
        let dodged = preview.leaf_rects[&leaf_a];
        assert!(
            dodged[2] < rect_a[2] * 0.6,
            "target pane must shrink/dodge rather than be covered: {dodged:?} vs {rect_a:?}"
        );
        assert!(!preview.hide_source_leaf);

        assert!(frame.finish_drag().unwrap());
        assert_eq!(frame.stages().len(), 1);
        let leaves = frame.tiling().leaves();
        assert_eq!(leaves.len(), 2);
        for leaf in leaves {
            assert_eq!(frame.pane(leaf).unwrap().items.len(), 1);
        }
    });
}

#[test]
fn dragging_split_pane_onto_sibling_center_swaps_and_orthogonal_rim_flips_axis() {
    in_owner(|| {
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let mut frame = FrameState::new(
            mock_registry(&recorder, &outcome),
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        );
        let r1 = open(&mut frame, "mock.retained", "r1", PlacementHint::ActivePane);
        let _r2 = open(&mut frame, "mock.inline", "i1", PlacementHint::SplitRight);
        let target_rect = frame.leaf_rect(1).unwrap();

        frame.begin_drag(&r1).unwrap();
        frame.update_drag([
            target_rect[0] + target_rect[2] * 0.5,
            target_rect[1] + target_rect[3] * 0.5,
        ]);
        assert_eq!(
            frame.drag().state().and_then(|d| d.target.as_ref()),
            Some(&DragTarget::Swap { leaf: 1 })
        );
        let swap_preview = frame.drag().live_preview().expect("swap preview");
        assert!(swap_preview.hide_source_leaf);

        // Moving to the bottom outer rim of a 2-pane horizontal split flips to bottom GlobalSplit.
        frame.update_drag([600.0, 760.0]);
        assert_eq!(
            frame.drag().state().and_then(|d| d.target.as_ref()),
            Some(&DragTarget::GlobalSplit {
                edge: SplitEdge::Bottom,
            })
        );
        assert!(frame.finish_drag().unwrap());
        assert_eq!(
            frame
                .tiling()
                .boundaries([0.0, 0.0, 1200.0, 800.0], crate::frame::DIVIDER_GAP)[0]
                .0,
            SplitAxis::Vertical
        );
    });
}

#[test]
fn top_tab_strip_updates_rendered_titles_reactively_without_frame_sync() {
    use nsh_core::{Core, MountItem, NodeId, Points, Size};

    struct LiveTitleInstance {
        title: Memo<String>,
    }

    impl PanelInstance for LiveTitleInstance {
        fn mount(&self) -> AnyElement {
            view().into_element()
        }

        fn tab_presentation(&self) -> Option<TabPresentation> {
            Some(TabPresentation {
                title: self.title,
                close_title: self.title,
                accessibility: self.title,
                dirty: computed(|| false),
                decoration: Rc::new(|| view().into_element()),
            })
        }
    }

    struct LiveTitleProvider {
        titles: Rc<RefCell<HashMap<String, Signal<String>>>>,
    }

    impl PanelProvider for LiveTitleProvider {
        fn descriptor(&self) -> PanelDescriptor {
            PanelDescriptor::new("mock.live_title", SurfaceSlot::Tiling, MountMode::Inline)
        }

        fn instantiate(&self, resource: ResourceKey, _host: HostBridge) -> Box<dyn PanelInstance> {
            let sig = signal(resource.key.clone());
            self.titles.borrow_mut().insert(resource.key.clone(), sig);
            Box::new(LiveTitleInstance {
                title: computed(move || sig.get()),
            })
        }
    }

    #[component]
    fn LiveTitleHarness() -> impl IntoElement {
        let titles = Rc::new(RefCell::new(HashMap::new()));
        let update_titles = titles.clone();
        let mut registry = PluginRegistry::new();
        registry
            .register_provider(Rc::new(LiveTitleProvider { titles }))
            .unwrap();
        let mut state = FrameState::new(
            registry,
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1280.0, 800.0],
        );
        state
            .open_panel(
                SurfaceSlot::Tiling,
                ResourceKey::new("mock.live_title", "InitialSolo"),
                PlacementHint::ActivePane,
            )
            .unwrap();
        state
            .open_panel(
                SurfaceSlot::Tiling,
                ResourceKey::new("mock.live_title", "SplitLeft"),
                PlacementHint::NewStage,
            )
            .unwrap();
        state
            .open_panel(
                SurfaceSlot::Tiling,
                ResourceKey::new("mock.live_title", "SplitRight"),
                PlacementHint::SplitRight,
            )
            .unwrap();
        let active = state.active_leaf();
        let survivor = state
            .tiling()
            .leaves()
            .into_iter()
            .find(|&leaf| leaf != active)
            .unwrap();
        assert!(state.maximize(survivor));

        let frame = Rc::new(RefCell::new(crate::frame::WorkspaceFrame::new(state)));
        let revision = signal(0_u64);
        view()
            .flex_col()
            .size_full()
            .child(crate::frame::WorkspaceFrame::mount_tab_strip(
                frame,
                revision.read_only(),
            ))
            .child(
                nsh_base::button()
                    .accessibility_label("Update OSC titles")
                    .on_press(move || {
                        let map = update_titles.borrow();
                        map["InitialSolo"].set("OSC-Solo-Updated-Long-Title".into());
                        map["SplitLeft"].set("OSC-Left".into());
                        map["SplitRight"].set("OSC-Right".into());
                    }),
            )
    }

    let mut core = Core::new(ApproxTextEngine, Size::new(Points(1280.0), Points(800.0)));
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<LiveTitleHarness>(|| ()));

    let mut texts: HashMap<NodeId, String> = HashMap::new();
    let mut labels: HashMap<String, NodeId> = HashMap::new();
    let drain = |core: &mut Core<ApproxTextEngine>,
                 texts: &mut HashMap<NodeId, String>,
                 labels: &mut HashMap<String, NodeId>| {
        for _ in 0..8 {
            core.run_component_tasks();
            if let Some(batch) = core.commit() {
                for item in batch.items {
                    match item {
                        MountItem::Text { id, text, .. } => {
                            texts.insert(id, text.text.to_string());
                        }
                        MountItem::ViewProps { id, props } => {
                            if let Some(lbl) = props.accessibility.label {
                                labels.insert(lbl.to_string(), id);
                            }
                        }
                        MountItem::Remove { id } => {
                            texts.remove(&id);
                            labels.retain(|_, node| *node != id);
                        }
                        _ => {}
                    }
                }
            }
        }
    };
    drain(&mut core, &mut texts, &mut labels);
    assert!(
        texts.values().any(|t| t == "InitialSolo"),
        "expected InitialSolo in {texts:?}"
    );
    assert!(
        texts.values().any(|t| t == "SplitLeft"),
        "expected SplitLeft in {texts:?}"
    );
    assert!(
        texts.values().any(|t| t == "SplitRight"),
        "expected SplitRight in {texts:?}"
    );

    // Mutate titles via their reactive Signals WITHOUT calling frame.sync() or bumping revision.
    let btn = labels["Update OSC titles"];
    assert!(core.component_event(
        btn,
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None,
    ));
    drain(&mut core, &mut texts, &mut labels);

    assert!(
        texts.values().any(|t| t == "OSC-Solo-Updated-Long-Title"),
        "standalone tab title must update reactively: {texts:?}"
    );
    assert!(
        texts.values().any(|t| t == "OSC-Left"),
        "split segment title must update reactively: {texts:?}"
    );
    assert!(
        texts.values().any(|t| t == "OSC-Right") && !texts.values().any(|t| t == "SplitRight"),
        "both split segment and tucked chip must update reactively (no stale SplitRight): {texts:?}"
    );
}

#[test]
fn header_divider_policy_controls_per_pane_header_boundary_and_tab_switches() {
    use std::collections::HashSet;

    use nsh_core::{Core, EventKind, EventPayload, MountItem, NodeId, Points, Size};

    use crate::plugin::PaneHeaderDivider;

    #[derive(Clone, Copy)]
    enum DividerMode {
        Hairline,
        None,
        Custom,
    }

    struct HeaderDividerInstance {
        mode: DividerMode,
    }

    impl PanelInstance for HeaderDividerInstance {
        fn mount(&self) -> AnyElement {
            view().into_element()
        }

        fn header_divider(&self) -> PaneHeaderDivider {
            match self.mode {
                DividerMode::Hairline => PaneHeaderDivider::Hairline,
                DividerMode::None => PaneHeaderDivider::None,
                DividerMode::Custom => {
                    PaneHeaderDivider::custom(view().test_id("plugin-custom-edge").h(px(2.0)))
                }
            }
        }
    }

    struct HeaderDividerProvider {
        kind: &'static str,
        mode: DividerMode,
    }

    impl PanelProvider for HeaderDividerProvider {
        fn descriptor(&self) -> PanelDescriptor {
            PanelDescriptor::new(self.kind, SurfaceSlot::Tiling, MountMode::Inline)
        }

        fn instantiate(&self, _resource: ResourceKey, _host: HostBridge) -> Box<dyn PanelInstance> {
            Box::new(HeaderDividerInstance { mode: self.mode })
        }
    }

    #[component]
    fn SplitDividerHarness() -> impl IntoElement {
        let mut registry = PluginRegistry::new();
        for (kind, mode) in [
            ("mock.hairline", DividerMode::Hairline),
            ("mock.borderless", DividerMode::None),
            ("mock.custom", DividerMode::Custom),
        ] {
            registry
                .register_provider(Rc::new(HeaderDividerProvider { kind, mode }))
                .unwrap();
        }
        let mut state = FrameState::new(
            registry,
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1440.0, 720.0],
        );
        state
            .open_panel(
                SurfaceSlot::Tiling,
                ResourceKey::new("mock.hairline", "pane-hairline"),
                PlacementHint::ActivePane,
            )
            .unwrap();
        state
            .open_panel(
                SurfaceSlot::Tiling,
                ResourceKey::new("mock.borderless", "pane-borderless"),
                PlacementHint::SplitRight,
            )
            .unwrap();
        state
            .open_panel(
                SurfaceSlot::Tiling,
                ResourceKey::new("mock.custom", "pane-custom"),
                PlacementHint::SplitRight,
            )
            .unwrap();
        crate::frame::WorkspaceFrame::new(state).render()
    }

    let mut core = Core::new(ApproxTextEngine, Size::new(Points(1440.0), Points(720.0)));
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<SplitDividerHarness>(|| ()));
    core.run_component_tasks();

    let mut headers = HashSet::new();
    let mut dividers = HashSet::new();
    let mut custom_wrappers = HashSet::new();
    let mut custom_edges = HashSet::new();
    let mut parents: HashMap<NodeId, NodeId> = HashMap::new();
    let mut frames: HashMap<NodeId, nsh_core::Bounds<Points>> = HashMap::new();
    for item in core.commit().unwrap().items {
        match item {
            MountItem::Insert { parent, child, .. } => {
                parents.insert(child, parent);
            }
            MountItem::ViewProps { id, props } => match props.test_id.as_deref() {
                Some("pane-header") => {
                    headers.insert(id);
                }
                Some("pane-header-divider") => {
                    dividers.insert(id);
                }
                Some("pane-header-custom-divider") => {
                    custom_wrappers.insert(id);
                }
                Some("plugin-custom-edge") => {
                    custom_edges.insert(id);
                }
                _ => {}
            },
            MountItem::Frame { id, frame } => {
                frames.insert(id, frame);
            }
            _ => {}
        }
    }

    assert_eq!(headers.len(), 3, "all three split panes mount a header");
    assert_eq!(
        dividers.len(),
        1,
        "only the default Hairline pane should mount pane-header-divider"
    );
    let divider_id = *dividers.iter().next().unwrap();
    assert_eq!(
        frames[&divider_id].size.height.0,
        octarium_ui_kit::design::dimension::BORDER
    );
    assert_eq!(custom_wrappers.len(), 1);
    assert_eq!(custom_edges.len(), 1);
    let custom_wrapper_id = *custom_wrappers.iter().next().unwrap();
    let custom_edge_id = *custom_edges.iter().next().unwrap();
    assert_eq!(
        parents.get(&custom_edge_id).copied(),
        Some(custom_wrapper_id)
    );
    assert!(headers.contains(&parents[&divider_id]));
    assert!(headers.contains(&parents[&custom_wrapper_id]));
    assert_ne!(parents[&divider_id], parents[&custom_wrapper_id]);

    // Switching tabs in a single leaf between None and Hairline updates the header boundary.
    #[component]
    fn TabSwitchDividerHarness() -> impl IntoElement {
        let mut registry = PluginRegistry::new();
        for (kind, mode) in [
            ("mock.hairline", DividerMode::Hairline),
            ("mock.borderless", DividerMode::None),
        ] {
            registry
                .register_provider(Rc::new(HeaderDividerProvider { kind, mode }))
                .unwrap();
        }
        let mut state = FrameState::new(
            registry,
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1000.0, 600.0],
        );
        state
            .open_panel(
                SurfaceSlot::Tiling,
                ResourceKey::new("mock.borderless", "tab-borderless"),
                PlacementHint::ActivePane,
            )
            .unwrap();
        state
            .open_panel(
                SurfaceSlot::Tiling,
                ResourceKey::new("mock.hairline", "tab-hairline"),
                PlacementHint::ActivePane,
            )
            .unwrap();
        // Select the borderless tab first.
        let sink = state.command_sink();
        sink(HostCommand::FocusPanel(ResourceKey::new(
            "mock.borderless",
            "tab-borderless",
        )));
        state.drain_commands();

        let frame = Rc::new(RefCell::new(crate::frame::WorkspaceFrame::new(state)));
        let revision = signal(0_u64);
        let focus_hairline = frame.clone();
        let focus_borderless = frame.clone();
        view()
            .flex_col()
            .size_full()
            .child(crate::frame::WorkspaceFrame::mount(
                frame,
                revision.read_only(),
            ))
            .child(
                nsh_base::button()
                    .accessibility_label("Focus hairline tab")
                    .on_press(move || {
                        let sink = focus_hairline.borrow().state().command_sink();
                        sink(HostCommand::FocusPanel(ResourceKey::new(
                            "mock.hairline",
                            "tab-hairline",
                        )));
                        focus_hairline.borrow_mut().drain_commands();
                        revision.update(|n| *n = n.wrapping_add(1));
                    }),
            )
            .child(
                nsh_base::button()
                    .accessibility_label("Focus borderless tab")
                    .on_press(move || {
                        let sink = focus_borderless.borrow().state().command_sink();
                        sink(HostCommand::FocusPanel(ResourceKey::new(
                            "mock.borderless",
                            "tab-borderless",
                        )));
                        focus_borderless.borrow_mut().drain_commands();
                        revision.update(|n| *n = n.wrapping_add(1));
                    }),
            )
    }

    let mut switch_core = Core::new(ApproxTextEngine, Size::new(Points(1000.0), Points(600.0)));
    switch_core.set_components(nsh_base::registry());
    switch_core.mount_root(&Root::new::<TabSwitchDividerHarness>(|| ()));
    let mut live_dividers: HashSet<NodeId> = HashSet::new();
    let mut children: HashMap<NodeId, Vec<NodeId>> = HashMap::new();
    let mut labels: HashMap<String, NodeId> = HashMap::new();
    let remove_subtree = |root: NodeId,
                          children: &mut HashMap<NodeId, Vec<NodeId>>,
                          live_dividers: &mut HashSet<NodeId>,
                          labels: &mut HashMap<String, NodeId>| {
        let mut stack = vec![root];
        while let Some(node) = stack.pop() {
            live_dividers.remove(&node);
            labels.retain(|_, id| *id != node);
            if let Some(kids) = children.remove(&node) {
                stack.extend(kids);
            }
        }
    };
    let drain_switch = |core: &mut Core<ApproxTextEngine>,
                        children: &mut HashMap<NodeId, Vec<NodeId>>,
                        live_dividers: &mut HashSet<NodeId>,
                        labels: &mut HashMap<String, NodeId>| {
        for _ in 0..8 {
            core.run_component_tasks();
            if let Some(batch) = core.commit() {
                for item in batch.items {
                    match item {
                        MountItem::Insert { parent, child, .. } => {
                            children.entry(parent).or_default().push(child);
                        }
                        MountItem::ViewProps { id, props } => {
                            if props.test_id.as_deref() == Some("pane-header-divider") {
                                live_dividers.insert(id);
                            }
                            if let Some(lbl) = props.accessibility.label {
                                labels.insert(lbl.to_string(), id);
                            }
                        }
                        MountItem::Remove { id } | MountItem::Delete { id } => {
                            remove_subtree(id, children, live_dividers, labels);
                        }
                        _ => {}
                    }
                }
            }
        }
    };
    drain_switch(
        &mut switch_core,
        &mut children,
        &mut live_dividers,
        &mut labels,
    );
    assert!(
        live_dividers.is_empty(),
        "borderless tab initially omits pane-header-divider"
    );

    assert!(switch_core.component_event(
        labels["Focus hairline tab"],
        EventKind::Press,
        &EventPayload::None,
    ));
    drain_switch(
        &mut switch_core,
        &mut children,
        &mut live_dividers,
        &mut labels,
    );
    assert_eq!(
        live_dividers.len(),
        1,
        "switching to hairline tab mounts pane-header-divider"
    );

    assert!(switch_core.component_event(
        labels["Focus borderless tab"],
        EventKind::Press,
        &EventPayload::None,
    ));
    drain_switch(
        &mut switch_core,
        &mut children,
        &mut live_dividers,
        &mut labels,
    );
    assert!(
        live_dividers.is_empty(),
        "switching back to borderless tab removes pane-header-divider"
    );
}

#[test]
fn split_leaf_creates_placeholder_and_add_menu_populates_it_in_place() {
    struct LaunchedInstance;
    impl PanelInstance for LaunchedInstance {
        fn mount(&self) -> AnyElement {
            view().into_element()
        }
    }
    struct LaunchProvider {
        calls: Rc<RefCell<Vec<(&'static str, PlacementHint)>>>,
        kind: &'static str,
    }
    impl PanelProvider for LaunchProvider {
        fn descriptor(&self) -> PanelDescriptor {
            PanelDescriptor::new(self.kind, SurfaceSlot::Tiling, MountMode::Inline)
        }
        fn add_menu_entries(&self, _host: &HostBridge) -> Vec<crate::plugin::AddMenuEntry> {
            vec![crate::plugin::AddMenuEntry {
                id: "open-item",
                section: crate::plugin::AddMenuSection::Primary,
                order: 0,
                icon: crate::plugin::AddMenuIcon::Named("plus"),
                label: UiText::verbatim("Open item"),
                disabled: false,
            }]
        }
        fn invoke_add_menu(&self, id: &'static str, placement: PlacementHint, host: HostBridge) {
            self.calls.borrow_mut().push((id, placement));
            let suffix = self.calls.borrow().len();
            host.dispatch(HostCommand::OpenPanel {
                slot: SurfaceSlot::Tiling,
                resource: ResourceKey::new(self.kind, format!("launched-{suffix}")),
                placement,
            });
        }
        fn instantiate(&self, _resource: ResourceKey, _host: HostBridge) -> Box<dyn PanelInstance> {
            Box::new(LaunchedInstance)
        }
    }
    in_owner(|| {
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let mut registry = mock_registry(&recorder, &outcome);
        let calls = Rc::new(RefCell::new(Vec::new()));
        registry
            .register_provider(Rc::new(LaunchProvider {
                calls: calls.clone(),
                kind: "mock.launcher",
            }))
            .unwrap();
        let mut frame = FrameState::new(
            registry,
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        );
        let first = open(&mut frame, "mock.inline", "a", PlacementHint::ActivePane);
        let fresh = frame.split_leaf(0, SplitAxis::Horizontal).unwrap();
        assert_eq!(frame.panes().len(), 2);
        assert!(frame.pane(fresh).unwrap().items.is_empty());

        // Queue and drain InvokeAddMenu targeting the empty split leaf.
        frame
            .apply_command(
                None,
                HostCommand::InvokeAddMenu {
                    kind: "mock.launcher",
                    id: "open-item",
                    placement: PlacementHint::Leaf(fresh),
                },
            )
            .unwrap();
        for result in frame.drain_commands() {
            result.unwrap();
        }
        assert_eq!(
            *calls.borrow(),
            vec![("open-item", PlacementHint::Leaf(fresh))]
        );
        assert_eq!(
            frame.stages().len(),
            1,
            "should stay in the same split stage"
        );
        assert_eq!(frame.pane(0).unwrap().items, vec![first.resource.clone()]);
        assert_eq!(
            frame.pane(fresh).unwrap().items,
            vec![ResourceKey::new("mock.launcher", "launched-1")]
        );

        // AppendToStage appends a new pane into the active split stage.
        frame
            .apply_command(
                None,
                HostCommand::InvokeAddMenu {
                    kind: "mock.launcher",
                    id: "open-item",
                    placement: PlacementHint::AppendToStage,
                },
            )
            .unwrap();
        for result in frame.drain_commands() {
            result.unwrap();
        }
        assert_eq!(
            frame.stages().len(),
            1,
            "AppendToStage keeps focused split stage"
        );
        assert_eq!(frame.panes().len(), 3, "AppendToStage splits focused pane");

        // Opening an already-open singleton into a new empty leaf relocates it and collapses its old stage.
        let merge_key = open(&mut frame, "mock.merge", "m1", PlacementHint::NewStage);
        assert_eq!(frame.stages().len(), 2);
        let fresh2 = frame
            .split_leaf(frame.active_leaf(), SplitAxis::Vertical)
            .unwrap();
        assert!(frame.pane(fresh2).unwrap().items.is_empty());
        let moved = frame
            .open_panel(
                SurfaceSlot::Tiling,
                ResourceKey::new("mock.merge", "m2"),
                PlacementHint::Leaf(fresh2),
            )
            .unwrap();
        assert_eq!(moved, merge_key);
        assert_eq!(frame.pane(fresh2).unwrap().items, vec![merge_key.resource]);

        // Compact mode: AppendToStage opens a new stage instead of splitting.
        let compact_frame_rec = Rc::new(Recorder::default());
        let compact_frame_out = Rc::new(RefCell::new(CloseProgress::Pending));
        let mut compact_frame = FrameState::new(
            mock_registry(&compact_frame_rec, &compact_frame_out),
            test_snapshot_with_compact(computed(|| true)),
            FrameServices::default(),
            [0.0, 0.0, 390.0, 844.0],
        );
        open(
            &mut compact_frame,
            "mock.inline",
            "c1",
            PlacementHint::ActivePane,
        );
        open(
            &mut compact_frame,
            "mock.inline",
            "c2",
            PlacementHint::AppendToStage,
        );
        assert_eq!(compact_frame.stages().len(), 2);
        assert_eq!(compact_frame.panes().len(), 1);
    });
}

#[test]
fn empty_split_leaf_mounts_placeholder_header_and_add_menu() {
    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(1200.0), Points(800.0)),
    );
    core.set_components(nsh_base::registry());
    #[component]
    fn PlaceholderFixture() -> impl IntoElement {
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let mut state = FrameState::new(
            mock_registry(&recorder, &outcome),
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        );
        state
            .open_panel(
                SurfaceSlot::Tiling,
                ResourceKey::new("mock.inline", "Left"),
                PlacementHint::ActivePane,
            )
            .unwrap();
        state.split_leaf(0, SplitAxis::Horizontal).unwrap();
        crate::frame::WorkspaceFrame::new(state).render()
    }
    core.mount_root(&Root::new::<PlaceholderFixture>(|| ()));
    core.run_component_tasks();
    let mut ids = std::collections::HashSet::new();
    for item in core.commit().unwrap().items {
        if let MountItem::ViewProps { props, .. } = item
            && let Some(id) = props.test_id
        {
            ids.insert(id.to_string());
        }
    }
    assert!(ids.contains("pane-placeholder"), "ids: {ids:?}");
    assert!(ids.contains("pane-placeholder-header"), "ids: {ids:?}");
    assert!(ids.contains("pane-placeholder-add-menu"), "ids: {ids:?}");
}

#[test]
fn bottom_sheet_height_scales_and_caps_at_mobile_limit() {
    assert_eq!(super::workspace::bottom_sheet_height(0.0), 0.0);
    assert_eq!(super::workspace::bottom_sheet_height(f32::NAN), 0.0);
    assert_eq!(
        super::workspace::bottom_sheet_height(844.0),
        (844.0_f32 * 0.80).min(690.0)
    );
    assert_eq!(super::workspace::bottom_sheet_height(1000.0), 690.0);
    assert_eq!(super::workspace::bottom_sheet_height(100.0), 80.0);
}

#[test]
fn bottom_sheet_drawer_mounts_grabber_and_close_button_dismisses() {
    thread_local! {
        static CAPTURED: RefCell<Option<Rc<RefCell<crate::frame::WorkspaceFrame>>>> =
            const { RefCell::new(None) };
    }
    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(402.0), Points(844.0)),
    );
    core.set_environment(nsh_core::element::Environment {
        window: nsh_core::Size::new(Points(402.0), Points(844.0)),
        os: nsh_core::platform::Os::Ios,
        idiom: nsh_core::platform::Idiom::Phone,
        ..Default::default()
    });
    core.set_components(nsh_base::registry());
    #[component]
    fn SheetFixture() -> impl IntoElement {
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let mut state = FrameState::new(
            mock_registry(&recorder, &outcome),
            test_snapshot_with_compact(computed(|| true)),
            FrameServices::default(),
            [0.0, 0.0, 402.0, 844.0],
        );
        state
            .open_panel(
                SurfaceSlot::RightDrawer,
                ResourceKey::new("mock.drawer.a", "D"),
                PlacementHint::ActivePane,
            )
            .unwrap();
        let revision = signal(0_u64);
        let frame = Rc::new(RefCell::new(crate::frame::WorkspaceFrame::new(state)));
        let drain_frame = frame.clone();
        CAPTURED.with(|slot| *slot.borrow_mut() = Some(frame.clone()));
        view()
            .w_full()
            .h_full()
            .child(crate::frame::WorkspaceFrame::mount(
                frame,
                revision.read_only(),
            ))
            .child(
                nsh_base::button()
                    .test_id("test-drain-commands")
                    .on_press(move || {
                        let results = drain_frame.borrow_mut().drain_commands();
                        assert!(results.iter().all(Result::is_ok), "results: {results:?}");
                        revision.update(|n| *n += 1);
                    }),
            )
    }
    core.mount_root(&Root::new::<SheetFixture>(|| ()));
    let mut ids = HashMap::<String, NodeId>::new();
    for _ in 0..8 {
        core.run_component_tasks();
        let Some(batch) = core.commit() else { continue };
        for item in batch.items {
            if let MountItem::ViewProps { id, props } = item
                && let Some(test_id) = props.test_id
            {
                ids.insert(test_id.to_string(), id);
            }
        }
    }
    assert!(ids.contains_key("drawer-right-overlay"), "ids: {ids:?}");
    assert!(!ids.contains_key("drawer-bottom-sheet"), "ids: {ids:?}");
    let overlay_frame = core
        .measure(ids["drawer-right-overlay"])
        .expect("drawer-right-overlay frame");
    assert_eq!(
        overlay_frame.frame.size.width.0, 402.0,
        "mobile right drawer should fill full viewport width"
    );
    let close_id = ids["drawer-sheet-close"];
    assert!(core.component_event(
        close_id,
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None,
    ));
    let frame = CAPTURED
        .with(|slot| slot.borrow_mut().take())
        .expect("frame captured");
    assert_eq!(frame.borrow().state.queued_commands(), 1);
    assert!(core.component_event(
        ids["test-drain-commands"],
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None,
    ));
    core.run_component_tasks();
    let _ = core.commit();
    assert!(
        !frame.borrow().layers.drawer.visible,
        "close button must close right overlay drawer"
    );
}

#[test]
fn hides_compact_header_hides_pane_header_only_in_compact_mode() {
    thread_local! {
        static COMPACT_FLAG: Cell<bool> = const { Cell::new(false) };
    }
    fn header_height(compact_flag: bool) -> f32 {
        COMPACT_FLAG.with(|flag| flag.set(compact_flag));
        let mut core = Core::new(
            ApproxTextEngine,
            nsh_core::Size::new(Points(402.0), Points(844.0)),
        );
        core.set_components(nsh_base::registry());
        #[component]
        fn CompactHeaderFixture() -> impl IntoElement {
            let compact_flag = COMPACT_FLAG.with(Cell::get);
            let recorder = Rc::new(Recorder::default());
            let mut reg = PluginRegistry::new();
            reg.register_provider(Rc::new(provider(
                &recorder,
                "mock.compact",
                SurfaceSlot::Tiling,
                MountMode::Inline,
            )))
            .unwrap();
            let mut state = FrameState::new(
                reg,
                test_snapshot_with_compact(computed(move || compact_flag)),
                FrameServices::default(),
                [0.0, 0.0, 402.0, 844.0],
            );
            state
                .open_panel(
                    SurfaceSlot::Tiling,
                    ResourceKey::new("mock.compact", "Chat"),
                    PlacementHint::ActivePane,
                )
                .unwrap();
            crate::frame::WorkspaceFrame::new(state).render()
        }
        core.mount_root(&Root::new::<CompactHeaderFixture>(|| ()));
        let mut header_id = None;
        let mut height = None;
        for _ in 0..8 {
            core.run_component_tasks();
            let Some(batch) = core.commit() else { continue };
            for item in batch.items {
                match item {
                    MountItem::ViewProps { id, props }
                        if props.test_id.as_deref() == Some("pane-header") =>
                    {
                        header_id = Some(id);
                    }
                    MountItem::Frame { id, frame } if Some(id) == header_id => {
                        height = Some(frame.size.height.0);
                    }
                    _ => {}
                }
            }
        }
        height.expect("pane-header frame")
    }
    assert_eq!(header_height(true), 0.0);
    assert!(header_height(false) > 0.0);
}

#[test]
fn mobile_tab_controls_list_open_stages_and_switch_without_mutating_tree() {
    thread_local! {
        static CAPTURED: RefCell<Option<Rc<RefCell<crate::frame::WorkspaceFrame>>>> =
            const { RefCell::new(None) };
    }
    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(402.0), Points(844.0)),
    );
    core.set_environment(nsh_core::element::Environment {
        window: nsh_core::Size::new(Points(402.0), Points(844.0)),
        os: nsh_core::platform::Os::Ios,
        idiom: nsh_core::platform::Idiom::Phone,
        ..Default::default()
    });
    core.set_components(nsh_base::registry());
    core.set_content_culling(false);
    #[component]
    fn MobileTabsFixture() -> impl IntoElement {
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let mut state = FrameState::new(
            mock_registry(&recorder, &outcome),
            test_snapshot_with_compact(computed(|| true)),
            FrameServices::default(),
            [0.0, 0.0, 402.0, 844.0],
        );
        state
            .open_panel(
                SurfaceSlot::Tiling,
                ResourceKey::new("mock.inline", "First"),
                PlacementHint::NewStage,
            )
            .unwrap();
        state
            .open_panel(
                SurfaceSlot::Tiling,
                ResourceKey::new("mock.inline", "Second"),
                PlacementHint::NewStage,
            )
            .unwrap();
        let revision = signal(0_u64);
        let frame = Rc::new(RefCell::new(crate::frame::WorkspaceFrame::new(state)));
        let drain_frame = frame.clone();
        CAPTURED.with(|slot| *slot.borrow_mut() = Some(frame.clone()));
        view()
            .w_full()
            .h_full()
            .child(crate::frame::WorkspaceFrame::mount_mobile_tab_controls(
                frame,
                revision.read_only(),
            ))
            .child(
                nsh_base::button()
                    .test_id("test-drain-commands")
                    .on_press(move || {
                        let results = drain_frame.borrow_mut().drain_commands();
                        assert!(results.iter().all(Result::is_ok), "results: {results:?}");
                        revision.update(|n| *n += 1);
                    }),
            )
    }
    let clock = nsh_core::time::Clock::manual(std::time::SystemTime::UNIX_EPOCH);
    let _clock_guard = clock.enter();
    core.mount_root(&Root::new::<MobileTabsFixture>(|| ()));
    let mut switcher_id = None;
    let mut tab_ids = Vec::<(NodeId, String)>::new();
    let mut drain_id = None;
    let mut has_bar = false;
    let mut saw_count_two = false;
    let mut saw_sheet = false;
    for _ in 0..8 {
        core.run_component_tasks();
        let Some(batch) = core.commit() else { continue };
        for item in batch.items {
            match item {
                MountItem::ViewProps { id, props } => match props.test_id.as_deref() {
                    Some("mobile-tab-bar") => has_bar = true,
                    Some("mobile-tab-switcher") => switcher_id = Some(id),
                    Some("test-drain-commands") => drain_id = Some(id),
                    _ => {}
                },
                MountItem::Text { text, .. } if text.text == "2" => {
                    saw_count_two = true;
                }
                _ => {}
            }
        }
    }
    assert!(!has_bar, "second-row mobile-tab-bar must not mount");
    assert!(
        saw_count_two,
        "mobile-tab-switcher badge should display open count '2'"
    );
    assert!(core.component_event(
        switcher_id.expect("mobile-tab-switcher"),
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None,
    ));
    clock.advance_to(nsh_core::time::now() + std::time::Duration::from_millis(300));
    for _ in 0..10 {
        let mut events = Vec::new();
        core.take_events(&mut events);
        for event in events {
            match event {
                nsh_core::element::JsEvent::LayoutListener {
                    host,
                    id,
                    listener,
                    frame,
                } => core.component_layout(host, id, &listener, frame),
                nsh_core::element::JsEvent::Event(id, kind, payload) => {
                    core.component_event(id, kind, &payload);
                }
                _ => {}
            }
        }
        core.run_component_tasks();
        let Some(batch) = core.commit() else { continue };
        for item in batch.items {
            if let MountItem::ViewProps { id, props } = item {
                if props.test_id.as_deref() == Some("mobile-tabs-sheet") {
                    saw_sheet = true;
                }
                if props.test_id.as_deref() == Some("mobile-tab-item")
                    && !tab_ids.iter().any(|(existing, _)| *existing == id)
                {
                    let label = props
                        .accessibility
                        .label
                        .as_deref()
                        .unwrap_or_default()
                        .to_owned();
                    tab_ids.push((id, label));
                }
            }
        }
    }
    assert!(saw_sheet, "mobile-tabs-sheet should open on press");
    assert_eq!(
        tab_ids.len(),
        2,
        "two open stages should appear in tabs sheet"
    );
    let frame = CAPTURED
        .with(|slot| slot.borrow_mut().take())
        .expect("frame");
    let stages_before = frame.borrow().state.stages().len();
    let panes_before = frame.borrow().state.panes().len();
    let active_before = frame.borrow().state.active_stage();
    let stage_ids: Vec<_> = frame.borrow().state.stages().iter().map(|s| s.id).collect();
    let (target_tab, _) = tab_ids
        .iter()
        .find(|(_, label)| label.contains("First"))
        .expect("First tab in mobile tabs sheet");
    let target_tab = *target_tab;
    assert!(core.component_event(
        target_tab,
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None,
    ));
    let queued = frame.borrow().state.queued_commands();
    core.run_component_tasks();
    let _ = core.commit();
    assert!(core.component_event(
        drain_id.expect("drain button"),
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None,
    ));
    core.run_component_tasks();
    let _ = core.commit();
    assert_ne!(
        frame.borrow().state.active_stage(),
        active_before,
        "pressing non-active mobile tab in sheet should switch active stage (stages={stage_ids:?}, tab_ids={tab_ids:?}, target={target_tab:?}, queued_after_press={queued}, active_before={active_before})"
    );
    assert_eq!(frame.borrow().state.stages().len(), stages_before);
    assert_eq!(frame.borrow().state.panes().len(), panes_before);
}

#[test]
fn mobile_tab_items_left_align_content_inside_sheet_rows() {
    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(402.0), Points(844.0)),
    );
    core.set_environment(nsh_core::element::Environment {
        window: nsh_core::Size::new(Points(402.0), Points(844.0)),
        os: nsh_core::platform::Os::Ios,
        idiom: nsh_core::platform::Idiom::Phone,
        ..Default::default()
    });
    core.set_components(nsh_base::registry());
    let clock = nsh_core::time::Clock::manual(std::time::SystemTime::UNIX_EPOCH);
    let _clock_guard = clock.enter();
    #[component]
    fn MobileLeftAlignTabsFixture() -> impl IntoElement {
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let mut state = FrameState::new(
            mock_registry(&recorder, &outcome),
            test_snapshot_with_compact(computed(|| true)),
            FrameServices::default(),
            [0.0, 0.0, 402.0, 844.0],
        );
        state
            .open_panel(
                SurfaceSlot::Tiling,
                ResourceKey::new("mock.inline", "Pending"),
                PlacementHint::NewStage,
            )
            .unwrap();
        let revision = signal(0_u64);
        let frame = Rc::new(RefCell::new(crate::frame::WorkspaceFrame::new(state)));
        view()
            .w_full()
            .h_full()
            .child(crate::frame::WorkspaceFrame::mount_mobile_tab_controls(
                frame,
                revision.read_only(),
            ))
    }
    core.mount_root(&Root::new::<MobileLeftAlignTabsFixture>(|| ()));
    let mut switcher_id = None;
    let mut tab_id = None;
    let mut text_id = None;
    for _ in 0..8 {
        core.run_component_tasks();
        let Some(batch) = core.commit() else { continue };
        for item in batch.items {
            if let MountItem::ViewProps { id, props } = item
                && props.test_id.as_deref() == Some("mobile-tab-switcher")
            {
                switcher_id = Some(id);
            }
        }
    }
    assert!(core.component_event(
        switcher_id.expect("mobile-tab-switcher"),
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None,
    ));
    clock.advance_to(nsh_core::time::now() + std::time::Duration::from_millis(300));
    for _ in 0..10 {
        let mut events = Vec::new();
        core.take_events(&mut events);
        for event in events {
            match event {
                nsh_core::element::JsEvent::LayoutListener {
                    host,
                    id,
                    listener,
                    frame,
                } => core.component_layout(host, id, &listener, frame),
                nsh_core::element::JsEvent::Event(id, kind, payload) => {
                    core.component_event(id, kind, &payload);
                }
                _ => {}
            }
        }
        core.run_component_tasks();
        let Some(batch) = core.commit() else { continue };
        for item in batch.items {
            match item {
                MountItem::ViewProps { id, props }
                    if props.test_id.as_deref() == Some("mobile-tab-item") =>
                {
                    tab_id = Some(id);
                }
                MountItem::Text { id, text, .. } if text.text.contains("Pending") => {
                    text_id = Some(id);
                }
                _ => {}
            }
        }
    }
    let tab = core.measure(tab_id.expect("mobile-tab-item")).unwrap();
    let label = core.measure(text_id.expect("tab label")).unwrap();
    let leading_offset = label.page.x.0 - tab.page.x.0;
    assert!(
        leading_offset < tab.frame.size.width.0 / 4.0,
        "mobile tab sheet row content should be left-aligned: tab={tab:?}, label={label:?}, leading_offset={leading_offset}"
    );
}

#[test]
fn mobile_tab_controls_exclude_unopened_history_and_expose_desktop_add_entries() {
    struct ResourceListProvider {
        resources: Rc<RefCell<Vec<crate::plugin::WorkspaceResourceSummary>>>,
    }
    impl PanelProvider for ResourceListProvider {
        fn descriptor(&self) -> PanelDescriptor {
            PanelDescriptor::new("mock.list", SurfaceSlot::Tiling, MountMode::Inline)
                .primary_candidate(true)
                .with_launcher(
                    octarium_i18n::message::MessageId::WorkspaceNewTab,
                    "message-square",
                )
        }
        fn workspace_resources(&self) -> Vec<crate::plugin::WorkspaceResourceSummary> {
            self.resources.borrow().clone()
        }
        fn instantiate(&self, resource: ResourceKey, _host: HostBridge) -> Box<dyn PanelInstance> {
            Box::new(InlinePanel {
                title: computed(move || resource.key.clone()),
            })
        }
    }
    struct InlinePanel {
        title: Memo<String>,
    }
    impl PanelInstance for InlinePanel {
        fn tab_presentation(&self) -> Option<TabPresentation> {
            Some(TabPresentation {
                title: self.title,
                close_title: self.title,
                accessibility: self.title,
                dirty: computed(|| false),
                decoration: Rc::new(|| view().into_element()),
            })
        }
        fn mount(&self) -> AnyElement {
            view().into_element()
        }
    }

    thread_local! {
        static CAPTURED: RefCell<Option<Rc<RefCell<crate::frame::WorkspaceFrame>>>> =
            const { RefCell::new(None) };
    }
    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(402.0), Points(844.0)),
    );
    core.set_environment(nsh_core::element::Environment {
        window: nsh_core::Size::new(Points(402.0), Points(844.0)),
        os: nsh_core::platform::Os::Ios,
        idiom: nsh_core::platform::Idiom::Phone,
        ..Default::default()
    });
    core.set_components(nsh_base::registry());
    let clock = nsh_core::time::Clock::manual(std::time::SystemTime::UNIX_EPOCH);
    let _clock_guard = clock.enter();
    #[component]
    fn MobileOverflowFixture() -> impl IntoElement {
        let mut registry = PluginRegistry::new();
        let resources = Rc::new(RefCell::new(vec![
            crate::plugin::WorkspaceResourceSummary {
                resource: ResourceKey::new("mock.list", "active"),
                title: "Active session".into(),
                icon: "message-square",
                status: octarium_ui_kit::style::StatusLight::Normal,
                attention: false,
            },
            crate::plugin::WorkspaceResourceSummary {
                resource: ResourceKey::new("mock.list", "pending"),
                title: "Pending approval session".into(),
                icon: "message-square",
                status: octarium_ui_kit::style::StatusLight::Running,
                attention: true,
            },
        ]));
        registry
            .register_provider(Rc::new(ResourceListProvider { resources }))
            .unwrap();
        let mut state = FrameState::new(
            registry,
            test_snapshot_with_compact(computed(|| true)),
            FrameServices::default(),
            [0.0, 0.0, 402.0, 844.0],
        );
        state
            .open_panel(
                SurfaceSlot::Tiling,
                ResourceKey::new("mock.list", "active"),
                PlacementHint::ActivePane,
            )
            .unwrap();
        let revision = signal(0_u64);
        let frame = Rc::new(RefCell::new(crate::frame::WorkspaceFrame::new(state)));
        let drain_frame = frame.clone();
        CAPTURED.with(|slot| *slot.borrow_mut() = Some(frame.clone()));
        view()
            .w_full()
            .h_full()
            .child(crate::frame::WorkspaceFrame::mount_mobile_tab_controls(
                frame,
                revision.read_only(),
            ))
            .child(
                nsh_base::button()
                    .test_id("test-drain-commands")
                    .on_press(move || {
                        let results = drain_frame.borrow_mut().drain_commands();
                        assert!(results.iter().all(Result::is_ok), "results: {results:?}");
                        revision.update(|n| *n += 1);
                    }),
            )
    }
    core.mount_root(&Root::new::<MobileOverflowFixture>(|| ()));
    let mut switcher_id = None;
    let mut add_id = None;
    let mut drain_id = None;
    let mut saw_pending_history = false;
    let mut add_item_id = None;
    for _ in 0..8 {
        core.run_component_tasks();
        let Some(batch) = core.commit() else { continue };
        for item in batch.items {
            if let MountItem::ViewProps { id, props } = item {
                match props.test_id.as_deref() {
                    Some("mobile-tab-switcher") => switcher_id = Some(id),
                    Some("mobile-tab-add") => add_id = Some(id),
                    Some("test-drain-commands") => drain_id = Some(id),
                    _ => {}
                }
            }
        }
    }
    assert!(core.component_event(
        switcher_id.expect("mobile-tab-switcher"),
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None,
    ));
    clock.advance_to(nsh_core::time::now() + std::time::Duration::from_millis(300));
    for _ in 0..10 {
        core.run_component_tasks();
        let Some(batch) = core.commit() else { continue };
        for item in batch.items {
            if let MountItem::Text { text, .. } = item
                && text.text == "Pending approval session"
            {
                saw_pending_history = true;
            }
        }
    }
    assert!(
        !saw_pending_history,
        "unopened history resources must not appear in mobile tabs sheet"
    );
    assert!(core.component_event(
        add_id.expect("mobile-tab-add"),
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None,
    ));
    clock.advance_to(nsh_core::time::now() + std::time::Duration::from_millis(300));
    for _ in 0..10 {
        core.run_component_tasks();
        let Some(batch) = core.commit() else { continue };
        for item in batch.items {
            if let MountItem::ViewProps { id, props } = item
                && props.test_id.as_deref() == Some("mobile-add-menu-item")
            {
                add_item_id = Some(id);
            }
        }
    }
    assert!(core.component_event(
        add_item_id.expect("mobile-add-menu-item should mount in add sheet"),
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None,
    ));
    core.run_component_tasks();
    let _ = core.commit();
    assert!(core.component_event(
        drain_id.expect("drain button"),
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None,
    ));
    core.run_component_tasks();
    let _ = core.commit();
    let frame = CAPTURED
        .with(|slot| slot.borrow_mut().take())
        .expect("frame");
    assert_eq!(
        frame.borrow().state.stages().len(),
        2,
        "selecting item in mobile add sheet should open a new stage"
    );
}

#[test]
fn mobile_tab_controls_show_zero_without_placeholder_bar_when_empty() {
    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(402.0), Points(844.0)),
    );
    core.set_environment(nsh_core::element::Environment {
        window: nsh_core::Size::new(Points(402.0), Points(844.0)),
        os: nsh_core::platform::Os::Ios,
        idiom: nsh_core::platform::Idiom::Phone,
        ..Default::default()
    });
    core.set_components(nsh_base::registry());
    #[component]
    fn MobileEmptyTabBarFixture() -> impl IntoElement {
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let state = FrameState::new(
            mock_registry(&recorder, &outcome),
            test_snapshot_with_compact(computed(|| true)),
            FrameServices::default(),
            [0.0, 0.0, 402.0, 844.0],
        );
        let revision = signal(0_u64);
        let frame = Rc::new(RefCell::new(crate::frame::WorkspaceFrame::new(state)));
        view()
            .w_full()
            .h_full()
            .child(crate::frame::WorkspaceFrame::mount_mobile_tab_controls(
                frame,
                revision.read_only(),
            ))
    }
    core.mount_root(&Root::new::<MobileEmptyTabBarFixture>(|| ()));
    let mut saw_add = false;
    let mut saw_switcher = false;
    let mut saw_bar = false;
    let mut saw_zero = false;
    let mut saw_placeholder = false;
    for _ in 0..8 {
        core.run_component_tasks();
        let Some(batch) = core.commit() else { continue };
        for item in batch.items {
            match item {
                MountItem::ViewProps { props, .. } => match props.test_id.as_deref() {
                    Some("mobile-tab-add") => saw_add = true,
                    Some("mobile-tab-switcher") => saw_switcher = true,
                    Some("mobile-tab-bar") => saw_bar = true,
                    _ => {}
                },
                MountItem::Text { text, .. } => {
                    if text.text == "0" {
                        saw_zero = true;
                    }
                    if text.text.contains("No sessions yet") {
                        saw_placeholder = true;
                    }
                }
                _ => {}
            }
        }
    }
    assert!(saw_add, "empty mobile header must keep the more/add button");
    assert!(
        saw_switcher,
        "empty mobile header must keep the tab-count switcher button"
    );
    assert!(saw_zero, "empty mobile tab-count badge must show '0'");
    assert!(!saw_bar, "second-row mobile-tab-bar must not mount");
    assert!(
        !saw_placeholder,
        "empty mobile controls must not render 'No sessions yet'"
    );
}

#[test]
fn mobile_empty_workspace_renders_centered_actions_and_dispatches_launch() {
    struct EmptyDraftProvider {
        calls: Rc<RefCell<Vec<(&'static str, PlacementHint)>>>,
        kind: &'static str,
    }
    impl PanelProvider for EmptyDraftProvider {
        fn descriptor(&self) -> PanelDescriptor {
            PanelDescriptor::new(self.kind, SurfaceSlot::Tiling, MountMode::Inline)
                .primary_candidate(true)
        }
        fn mount_empty(&self, _host: HostBridge, _leaf: u64) -> Option<AnyElement> {
            Some(view().test_id("desktop-empty-draft").into_element())
        }
        fn add_menu_entries(&self, _host: &HostBridge) -> Vec<crate::plugin::AddMenuEntry> {
            vec![
                crate::plugin::AddMenuEntry {
                    id: "create-session",
                    section: crate::plugin::AddMenuSection::Primary,
                    order: 0,
                    icon: crate::plugin::AddMenuIcon::Named("message-square"),
                    label: UiText::verbatim("Create session"),
                    disabled: false,
                },
                crate::plugin::AddMenuEntry {
                    id: "open-terminal",
                    section: crate::plugin::AddMenuSection::Primary,
                    order: 10,
                    icon: crate::plugin::AddMenuIcon::Named("terminal"),
                    label: UiText::verbatim("Open terminal"),
                    disabled: false,
                },
            ]
        }
        fn invoke_add_menu(&self, id: &'static str, placement: PlacementHint, _host: HostBridge) {
            self.calls.borrow_mut().push((id, placement));
        }
        fn instantiate(&self, _resource: ResourceKey, _host: HostBridge) -> Box<dyn PanelInstance> {
            struct Blank;
            impl PanelInstance for Blank {
                fn mount(&self) -> AnyElement {
                    view().into_element()
                }
            }
            Box::new(Blank)
        }
    }

    thread_local! {
        static CALLS: RefCell<Option<Rc<RefCell<Vec<(&'static str, PlacementHint)>>>>> =
            const { RefCell::new(None) };
        static FRAME: RefCell<Option<Rc<RefCell<crate::frame::WorkspaceFrame>>>> =
            const { RefCell::new(None) };
    }

    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(402.0), Points(844.0)),
    );
    core.set_environment(nsh_core::element::Environment {
        window: nsh_core::Size::new(Points(402.0), Points(844.0)),
        os: nsh_core::platform::Os::Ios,
        idiom: nsh_core::platform::Idiom::Phone,
        ..Default::default()
    });
    core.set_components(nsh_base::registry());

    #[component]
    fn MobileEmptyWorkspaceFixture() -> impl IntoElement {
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let mut registry = mock_registry(&recorder, &outcome);
        let calls = Rc::new(RefCell::new(Vec::new()));
        registry
            .register_provider(Rc::new(EmptyDraftProvider {
                calls: calls.clone(),
                kind: "mock.empty",
            }))
            .unwrap();
        let state = FrameState::new(
            registry,
            test_snapshot_with_compact(computed(|| true)),
            FrameServices::default(),
            [0.0, 0.0, 402.0, 844.0],
        );
        let revision = signal(0_u64);
        let frame = Rc::new(RefCell::new(crate::frame::WorkspaceFrame::new(state)));
        CALLS.with(|slot| *slot.borrow_mut() = Some(calls));
        FRAME.with(|slot| *slot.borrow_mut() = Some(frame.clone()));
        view()
            .w_full()
            .h_full()
            .child(crate::frame::WorkspaceFrame::mount_mobile_empty_workspace(
                frame.clone(),
                revision.read_only(),
            ))
            .child(
                nsh_base::button()
                    .test_id("drain-commands")
                    .hidden()
                    .on_press(move || {
                        frame.borrow_mut().state.drain_commands();
                    }),
            )
    }

    core.mount_root(&Root::new::<MobileEmptyWorkspaceFixture>(|| ()));
    let mut saw_root = false;
    let mut saw_draft = false;
    let mut primary_id = None;
    let mut secondary_id = None;
    let mut drain_id = None;
    for _ in 0..8 {
        core.run_component_tasks();
        let Some(batch) = core.commit() else { continue };
        for item in batch.items {
            if let MountItem::ViewProps { id, props } = item {
                match props.test_id.as_deref() {
                    Some("mobile-empty-workspace") => saw_root = true,
                    Some("desktop-empty-draft") => saw_draft = true,
                    Some("mobile-empty-primary-action") => primary_id = Some(id),
                    Some("mobile-empty-secondary-action") => secondary_id = Some(id),
                    Some("drain-commands") => drain_id = Some(id),
                    _ => {}
                }
            }
        }
    }
    assert!(saw_root, "mobile empty workspace root should mount");
    assert!(!saw_draft, "mobile empty workspace must not mount desktop draft composer");
    let primary_id = primary_id.expect("primary launch action");
    let secondary_id = secondary_id.expect("secondary launch action");
    let drain_id = drain_id.expect("drain commands button");
    assert!(
        core.component_event(
            primary_id,
            nsh_core::EventKind::Press,
            &nsh_core::EventPayload::None,
        ),
        "primary launch action should be pressable"
    );
    assert!(
        core.component_event(
            secondary_id,
            nsh_core::EventKind::Press,
            &nsh_core::EventPayload::None,
        ),
        "secondary launch action should be pressable"
    );
    core.run_component_tasks();
    let _ = core.commit();
    assert!(
        core.component_event(
            drain_id,
            nsh_core::EventKind::Press,
            &nsh_core::EventPayload::None,
        ),
        "drain button should be pressable"
    );
    core.run_component_tasks();
    let _ = core.commit();
    CALLS.with(|slot| {
        let calls = slot.borrow().as_ref().unwrap().borrow().clone();
        assert_eq!(
            calls,
            vec![
                ("create-session", PlacementHint::NewStage),
                ("open-terminal", PlacementHint::NewStage),
            ]
        );
    });
}

#[test]
fn retire_panel_removes_panel_and_clears_close_prompt_without_begin_close() {
    in_owner(|| {
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let registry = mock_registry(&recorder, &outcome);
        let mut frame = FrameState::new(
            registry,
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        );
        let resource = ResourceKey::new("mock.close.a", "peer-closed");
        frame
            .open_panel(
                SurfaceSlot::Tiling,
                resource.clone(),
                PlacementHint::ActivePane,
            )
            .unwrap();
        frame.request_close_resource(&resource).unwrap();
        assert_eq!(frame.close_queue().pending(), 1);
        assert!(frame.instance_for_resource(&resource).is_some());

        frame
            .apply_command(None, HostCommand::RetirePanel(resource.clone()))
            .unwrap();
        assert!(frame.instance_for_resource(&resource).is_none());
        assert_eq!(frame.close_queue().pending(), 0);
        assert!(frame.poll_close().is_empty());

        // Idempotent when called again after the panel is already gone.
        frame
            .apply_command(None, HostCommand::RetirePanel(resource))
            .unwrap();
    });
}

#[test]
fn retire_resources_relocates_focus_by_mru_and_coalesces_background_commands() {
    in_owner(|| {
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let registry = mock_registry(&recorder, &outcome);
        let mut frame = FrameState::new(
            registry,
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        );
        let a = ResourceKey::new("mock.close.a", "a");
        let b = ResourceKey::new("mock.close.a", "b");
        let c = ResourceKey::new("mock.close.a", "c");
        let d = ResourceKey::new("mock.close.a", "d");
        for res in [&a, &b, &c, &d] {
            frame
                .open_panel(SurfaceSlot::Tiling, res.clone(), PlacementHint::ActivePane)
                .unwrap();
        }
        // Visit b most recently before focusing d, so MRU order is d > b > c > a.
        frame.focus_resource(&a).unwrap();
        frame.focus_resource(&c).unwrap();
        frame.focus_resource(&b).unwrap();
        frame.focus_resource(&d).unwrap();

        let sink = frame.command_sink();
        sink(HostCommand::RetirePanel(d.clone()));
        sink(HostCommand::RetirePanel(c.clone()));
        let (results, has_user_command) = frame.drain_commands_with_navigation();
        assert_eq!(results.len(), 2);
        assert!(results.iter().all(Result::is_ok));
        assert!(!has_user_command, "peer retirements are background sync");
        let active = frame.pane(frame.active_leaf()).unwrap().selected.clone();
        assert_eq!(active, Some(b.clone()), "must relocate to MRU tab b");

        // User command marks navigation explicitly.
        sink(HostCommand::FocusPanel(a.clone()));
        let (_, has_user_command) = frame.drain_commands_with_navigation();
        assert!(has_user_command);

        // Retiring all panels on a registry without a primary leaves the pane defocused.
        let mut no_primary = PluginRegistry::new();
        no_primary
            .register_provider(Rc::new(provider(
                &recorder,
                "mock.close.a",
                SurfaceSlot::Tiling,
                MountMode::Inline,
            )))
            .unwrap();
        let mut empty_frame = FrameState::new(
            no_primary,
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        );
        for res in [&a, &b] {
            empty_frame
                .open_panel(SurfaceSlot::Tiling, res.clone(), PlacementHint::ActivePane)
                .unwrap();
        }
        empty_frame.command_sink()(HostCommand::RetirePanels(vec![a, b]));
        let (results, has_user_command) = empty_frame.drain_commands_with_navigation();
        assert_eq!(results.len(), 1);
        assert!(results[0].is_ok());
        assert!(!has_user_command);
        assert_eq!(
            empty_frame
                .pane(empty_frame.active_leaf())
                .unwrap()
                .selected,
            None
        );
    });
}
