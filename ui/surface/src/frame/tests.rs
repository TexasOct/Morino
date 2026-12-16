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
        CloseOutcome, DragTarget, DrawerLayoutMode, EscapeAction, EscapeSignals,
        FrameLayoutDocument, FrameServices, FrameState, MAX_PERSISTED_LABEL_BYTES,
        RetainedLayerHost, SplitAxis, SplitEdge, pane_cards,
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

        // Drag r1 from leaf 0 to leaf 1: the instance key never changes.
        let target = frame.leaf_rect(1).expect("second leaf");
        frame.begin_drag(&retained).unwrap();
        frame.update_drag([target[0] + target[2] / 2.0, target[1] + target[3] / 2.0]);
        assert!(frame.finish_drag().unwrap());
        assert_eq!(frame.instance(&retained).unwrap().leaf, 1);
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
        assert_eq!(frame.leaf_rect(0).unwrap()[2], 900.0);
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
        assert_eq!(frame.drawer_stage().mode, DrawerLayoutMode::BottomSheet);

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

        let rect = frame.leaf_rect(0).unwrap();
        frame.begin_drag(&retained).unwrap();
        frame.update_drag([rect[0] + 2.0, rect[1] + rect[3] / 2.0]);
        assert!(matches!(
            frame.drag().state().unwrap().target,
            Some(DragTarget::Split {
                edge: SplitEdge::Left,
                ..
            })
        ));
        let preview = frame.drag().preview(&frame).expect("left split preview");
        assert!(
            preview[2] < rect[2] * 0.6 && (preview[0] - rect[0]).abs() < 1.0,
            "left edge drop previews the left half of the target leaf: {preview:?} vs {rect:?}"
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
        assert_eq!(workspace.state().instance(&retained).unwrap().leaf, 0);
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
        for item in core.commit().unwrap().items {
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
            indicator_frame.size.width.0 > 0.0 && indicator_frame.size.height.0 > 0.0,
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
            [0.0, 0.0, 1001.0, 600.0],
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
        assert!((frame.split_handles()[0].ratio - 0.72).abs() < 1e-5);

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

        // Drag into target leaf center -> moves tab without new split.
        let target_rect = frame.leaf_rect(target_leaf).unwrap();
        sink(HostCommand::BeginTabDrag(a.resource.clone()));
        sink(HostCommand::UpdateTabDrag([
            target_rect[0] + target_rect[2] * 0.5,
            target_rect[1] + target_rect[3] * 0.5,
        ]));
        sink(HostCommand::FinishTabDrag);
        assert!(frame.drain_commands().into_iter().all(|r| r.is_ok()));
        assert_eq!(frame.instance(&a).unwrap().leaf, target_leaf);

        // Cancel leaves panel where it is.
        sink(HostCommand::BeginTabDrag(a.resource.clone()));
        sink(HostCommand::UpdateTabDrag([
            target_rect[0] + target_rect[2] - 4.0,
            target_rect[1] + target_rect[3] * 0.5,
        ]));
        sink(HostCommand::CancelTabDrag);
        assert!(frame.drain_commands().into_iter().all(|r| r.is_ok()));
        assert_eq!(frame.panes().len(), 2);

        // Edge drop splits target leaf and moves the dragged tab into the new leaf.
        sink(HostCommand::BeginTabDrag(a.resource.clone()));
        sink(HostCommand::UpdateTabDrag([
            target_rect[0] + target_rect[2] - 4.0,
            target_rect[1] + target_rect[3] * 0.5,
        ]));
        sink(HostCommand::FinishTabDrag);
        assert!(frame.drain_commands().into_iter().all(|r| r.is_ok()));
        assert_eq!(frame.panes().len(), 3);
        assert_ne!(frame.instance(&a).unwrap().leaf, target_leaf);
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
                PlacementHint::ActivePane,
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
        tab_a.size.width.0 < tabs_frame.size.width.0 / 2.0,
        "drawer tabs must remain content-sized rather than stretching to equal halves"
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
                PlacementHint::ActivePane,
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
        assert_eq!(frame.leaf_rect(0).unwrap()[2], 700.0);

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
