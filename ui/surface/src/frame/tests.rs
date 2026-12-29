#![allow(clippy::type_complexity)]

//! Mock-plugin integration tests for the frame engine.
//!
//! One inline plugin, one retained-layer plugin, two drawer plugins with
//! different width policies, a mergeable plugin, a guard-holding plugin and
//! two close-weight plugins exercise the whole contract headlessly.

use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    rc::Rc,
};

use morino_i18n::message::{MessageId, UiText};
use nsh_core::{element::reactive::Runtime, prelude::*};
use serde_json::Value;

use crate::{
    frame::{
        CloseOutcome, DragAnchor, DragTarget, DrawerLayoutMode, DrawerSnapshot, EscapeAction,
        EscapeSignals, FrameLayoutDocument, FrameServices, FrameState, MAX_PERSISTED_LABEL_BYTES,
        SCHEMA_VERSION, SplitAxis, SplitEdge, TilingNode,
        close::{CloseJob, CloseKind, CloseProgress, ClosePrompt, ClosePromptItem},
    },
    plugin::{
        ContentFocus, DragPolicy, DrawerSpec, DrawerWidthContext, DrawerWidthRange, GuardKind,
        GuardLease, HostBridge, HostCommand, HostDependencies, InstanceKey, LifecycleEvent,
        MountMode, PanelDescriptor, PanelInstance, PanelProvider, PlacementHint, PluginRegistry,
        ResourceKey, SurfaceSlot, TabPresentation, WindowFocusHook, test_snapshot,
        test_snapshot_with_compact,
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
    actions: RefCell<Vec<(String, String, Value)>>,
    lifecycle: RefCell<Vec<(String, LifecycleEvent)>>,
}

impl Recorder {
    fn mount(&self, key: &str) {
        *self.mounts.borrow_mut().entry(key.to_owned()).or_default() += 1;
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

    fn action(&self, key: &str, action: &str, payload: &Value) {
        self.actions
            .borrow_mut()
            .push((key.to_owned(), action.to_owned(), payload.clone()));
    }

    fn actions_for(&self, key: &str) -> Vec<(String, Value)> {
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
    guard: RefCell<Option<GuardLease>>,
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

    fn handle_action(&self, action: &str, payload: &Value) {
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

    let policy_a = Rc::new(|_: &DrawerWidthContext| DrawerWidthRange::new(300.0, 200.0, 400.0));
    registry
        .register_provider(Rc::new(MockProvider {
            descriptor: PanelDescriptor::new(
                "mock.drawer.a",
                SurfaceSlot::RightDrawer,
                MountMode::Inline,
            )
            .with_drawer(
                DrawerSpec::new("mock.drawer.a", MessageId::WorkspaceCloseTab, "files", 10)
                    .with_width_policy(policy_a),
            ),
            merge: None,
            recorder: recorder.clone(),
            presentation: false,
            close_outcome: None,
        }))
        .unwrap();
    let policy_b = Rc::new(|_: &DrawerWidthContext| DrawerWidthRange::new(500.0, 300.0, 700.0));
    registry
        .register_provider(Rc::new(MockProvider {
            descriptor: PanelDescriptor::new(
                "mock.drawer.b",
                SurfaceSlot::RightDrawer,
                MountMode::Inline,
            )
            .with_drawer(
                DrawerSpec::new("mock.drawer.b", MessageId::WorkspaceCloseTab, "git", 20)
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
                    payload: Value::Null,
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
    });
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
        fn drag_policy(&self) -> DragPolicy {
            DragPolicy::Fixed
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
                bridge: HostBridge::new(test_snapshot(), HostDependencies::new(Rc::new(|_| {}))),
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

        fn drag_policy(&self) -> DragPolicy {
            DragPolicy::Fixed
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
            schema_version: SCHEMA_VERSION,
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
            schema_version: SCHEMA_VERSION,
            workspace_scope: Some("workspace".to_owned()),
            tiling: crate::frame::TilingSnapshot::Leaf { leaf_id: 0 },
            panes: vec![crate::frame::PaneSnapshot {
                leaf_id: 0,
                items: Vec::new(),
                selected: None,
            }],
            active_leaf: Some(0),
            drawer: DrawerSnapshot {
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
            schema_version: SCHEMA_VERSION,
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
fn split_leaf_creates_placeholder_and_add_menu_populates_it_in_place() {
    struct LaunchedInstance;
    impl PanelInstance for LaunchedInstance {
        fn mount(&self) -> AnyElement {
            view().into_element()
        }
    }
    struct LaunchProvider {
        calls: Rc<RefCell<Vec<(String, PlacementHint)>>>,
        kind: &'static str,
    }
    impl PanelProvider for LaunchProvider {
        fn descriptor(&self) -> PanelDescriptor {
            PanelDescriptor::new(self.kind, SurfaceSlot::Tiling, MountMode::Inline)
        }
        fn add_menu_entries(&self, _host: &HostBridge) -> Vec<crate::plugin::AddMenuEntry> {
            vec![crate::plugin::AddMenuEntry {
                id: "open-item".into(),
                section: crate::plugin::AddMenuSection::Primary,
                order: 0,
                icon: crate::plugin::AddMenuIcon::Named("plus"),
                label: UiText::verbatim("Open item"),
                disabled: false,
            }]
        }
        fn invoke_add_menu(&self, id: &str, placement: PlacementHint, host: HostBridge) {
            self.calls.borrow_mut().push((id.to_owned(), placement));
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
                    id: "open-item".into(),
                    placement: PlacementHint::Leaf(fresh),
                },
            )
            .unwrap();
        for result in frame.drain_commands() {
            result.unwrap();
        }
        assert_eq!(
            *calls.borrow(),
            vec![("open-item".to_owned(), PlacementHint::Leaf(fresh))]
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
                    id: "open-item".into(),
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

#[test]
fn new_stage_creates_independent_stage_and_focuses_it_from_split_group() {
    in_owner(|| {
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let mut frame = FrameState::new(
            mock_registry(&recorder, &outcome),
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        );
        let _a = open(&mut frame, "mock.inline", "a", PlacementHint::ActivePane);
        let _b = open(&mut frame, "mock.inline", "b", PlacementHint::AppendToStage);
        let split_stage = frame.active_stage();
        assert_eq!(frame.stages().len(), 1);
        assert_eq!(frame.panes().len(), 2);

        let c = open(&mut frame, "mock.inline", "c", PlacementHint::NewStage);
        let new_stage = frame.active_stage();
        assert_eq!(frame.stages().len(), 2);
        assert_ne!(new_stage, split_stage);
        let c_leaf = frame.instance(&c).unwrap().leaf;
        assert_eq!(frame.active_leaf(), c_leaf);
        assert_eq!(frame.panes().len(), 1);
    });
}

#[test]
fn append_to_stage_auto_tiles_with_spiral_rotation_and_balanced_ratios() {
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
        let b = open(&mut frame, "mock.inline", "b", PlacementHint::AppendToStage);
        assert_eq!(frame.stages().len(), 1);
        let geom2 = frame.stage_geometry();
        let ra2 = geom2.leaf_rects[&frame.instance(&a).unwrap().leaf];
        let rb2 = geom2.leaf_rects[&frame.instance(&b).unwrap().leaf];
        assert!(rb2[0] > ra2[0], "1->2 splits horizontally side by side");
        assert!((ra2[2] - rb2[2]).abs() < 2.0, "2 panes split 50/50");

        let c = open(&mut frame, "mock.inline", "c", PlacementHint::AppendToStage);
        let geom3 = frame.stage_geometry();
        let rb3 = geom3.leaf_rects[&frame.instance(&b).unwrap().leaf];
        let rc3 = geom3.leaf_rects[&frame.instance(&c).unwrap().leaf];
        assert!(
            (rb3[0] - rc3[0]).abs() < 2.0,
            "2->3 rotates vertically on right pane"
        );
        assert!(rc3[1] > rb3[1], "third pane stacks below second");

        let d = open(&mut frame, "mock.inline", "d", PlacementHint::AppendToStage);
        let geom4 = frame.stage_geometry();
        assert_eq!(geom4.leaf_rects.len(), 4);
        let ra4 = geom4.leaf_rects[&frame.instance(&a).unwrap().leaf];
        let rd4 = geom4.leaf_rects[&frame.instance(&d).unwrap().leaf];
        assert!(
            (ra4[0] - rd4[0]).abs() < 2.0,
            "3->4 splits largest left pane vertically"
        );
        for rect in geom4.leaf_rects.values() {
            assert!(
                (rect[2] - ra4[2]).abs() < 2.0,
                "4 panes form equal 2x2 widths"
            );
            assert!(
                (rect[3] - ra4[3]).abs() < 2.0,
                "4 panes form equal 2x2 heights"
            );
        }

        // Ultrawide 2400x800: 1 -> 2 -> 3 produces 3 equal horizontal columns.
        let wide_rec = Rc::new(Recorder::default());
        let wide_out = Rc::new(RefCell::new(CloseProgress::Pending));
        let mut wide = FrameState::new(
            mock_registry(&wide_rec, &wide_out),
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 2400.0, 800.0],
        );
        let wa = open(&mut wide, "mock.inline", "wa", PlacementHint::ActivePane);
        let wb = open(&mut wide, "mock.inline", "wb", PlacementHint::AppendToStage);
        let wc = open(&mut wide, "mock.inline", "wc", PlacementHint::AppendToStage);
        let wide_geom = wide.stage_geometry();
        let wra = wide_geom.leaf_rects[&wide.instance(&wa).unwrap().leaf];
        let wrb = wide_geom.leaf_rects[&wide.instance(&wb).unwrap().leaf];
        let wrc = wide_geom.leaf_rects[&wide.instance(&wc).unwrap().leaf];
        assert!(
            wra[3] > 790.0 && wrb[3] > 790.0 && wrc[3] > 790.0,
            "3 ultrawide columns stay full height"
        );
        assert!(
            (wra[2] - wrb[2]).abs() < 4.0 && (wrb[2] - wrc[2]).abs() < 4.0,
            "3 ultrawide columns rebalance to ~1/3 width each"
        );
    });
}

#[test]
fn combine_into_split_divides_panes_evenly_for_two_and_three_columns() {
    in_owner(|| {
        let recorder = Rc::new(Recorder::default());
        let outcome = Rc::new(RefCell::new(CloseProgress::Pending));
        let mut frame = FrameState::new(
            mock_registry(&recorder, &outcome),
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        );
        let p1 = open(&mut frame, "mock.primary", "p1", PlacementHint::ActivePane);
        let p2 = open(&mut frame, "mock.inline", "p2", PlacementHint::NewStage);
        let p3 = open(&mut frame, "mock.inline", "p3", PlacementHint::NewStage);

        frame
            .combine_into_split(&p2.resource, &p1.resource, SplitEdge::Right)
            .unwrap();
        assert!((frame.tiling().ratios()[0] - 0.5).abs() < 1e-5);
        let geom2 = frame.stage_geometry();
        let r1 = geom2.leaf_rects[&frame.instance(&p1).unwrap().leaf];
        let r2 = geom2.leaf_rects[&frame.instance(&p2).unwrap().leaf];
        assert!(
            (r1[2] - r2[2]).abs() < 2.0,
            "single-pane horizontal combine splits 50/50"
        );

        frame
            .combine_into_split(&p3.resource, &p2.resource, SplitEdge::Right)
            .unwrap();
        let geom3 = frame.stage_geometry();
        let w1 = geom3.leaf_rects[&frame.instance(&p1).unwrap().leaf][2];
        let w2 = geom3.leaf_rects[&frame.instance(&p2).unwrap().leaf][2];
        let w3 = geom3.leaf_rects[&frame.instance(&p3).unwrap().leaf][2];
        assert!(
            (w1 - w2).abs() < 4.0 && (w2 - w3).abs() < 4.0,
            "3-column horizontal combine rebalances to ~1/3 width each"
        );

        // Two-pane horizontal stage + split_root_edge + rebalance_splits -> ~1/3 each.
        let rec2 = Rc::new(Recorder::default());
        let out2 = Rc::new(RefCell::new(CloseProgress::Pending));
        let mut root_frame = FrameState::new(
            mock_registry(&rec2, &out2),
            test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 1200.0, 800.0],
        );
        let a = open(
            &mut root_frame,
            "mock.primary",
            "a",
            PlacementHint::ActivePane,
        );
        let b = open(
            &mut root_frame,
            "mock.inline",
            "b",
            PlacementHint::SplitRight,
        );
        let c = root_frame.split_root_edge(SplitEdge::Right);
        root_frame.rebalance_splits();
        let rg = root_frame.stage_geometry();
        let wa = rg.leaf_rects[&root_frame.instance(&a).unwrap().leaf][2];
        let wb = rg.leaf_rects[&root_frame.instance(&b).unwrap().leaf][2];
        let wc = rg.leaf_rects[&c][2];
        assert!(
            (wa - wb).abs() < 4.0 && (wb - wc).abs() < 4.0,
            "split_root_edge + rebalance_splits divides 3 columns evenly"
        );
    });
}
