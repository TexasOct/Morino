use std::{cell::RefCell, rc::Rc};

use nsh_core::{
    element::reactive::Runtime,
    prelude::{AnyElement, IntoElement, Memo, Owner, computed, signal, view},
};
use octarium_i18n::message::MessageId;

use super::{
    bridge::{HostBridge, HostDependencies, test_snapshot},
    command::{HostCommand, PlacementHint},
    demand::{DemandKey, DemandLedger},
    descriptor::{DrawerSpec, DrawerWidthRange, MountMode, PanelDescriptor, SurfaceSlot},
    event::{DomainEvent, EventBus},
    guard::{GuardArbitrator, GuardKind},
    registry::{PluginRegistry, RegistryError},
    request::RequestBus,
    service::ServiceContainer,
    r#trait::{OctariumPlugin, PanelInstance, PanelProvider},
};
use crate::plugin::ResourceKey;

/// NSH signals need the engine's reactive runtime on this thread.
fn in_owner<T>(run: impl FnOnce() -> T) -> T {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    run()
}

struct MockInstance;

impl PanelInstance for MockInstance {
    fn mount(&self) -> AnyElement {
        view().into_element()
    }
}

struct MockProvider {
    descriptor: PanelDescriptor,
    merge: Option<&'static str>,
}

impl PanelProvider for MockProvider {
    fn descriptor(&self) -> PanelDescriptor {
        self.descriptor.clone()
    }

    fn merge_key(&self, _resource: &ResourceKey) -> Option<String> {
        self.merge.map(str::to_owned)
    }

    fn instantiate(&self, _resource: ResourceKey, _host: HostBridge) -> Box<dyn PanelInstance> {
        Box::new(MockInstance)
    }
}

struct MockPlugin {
    id: &'static str,
    providers: Vec<Rc<dyn PanelProvider>>,
}

impl OctariumPlugin for MockPlugin {
    fn id(&self) -> &'static str {
        self.id
    }

    fn register(&self, registry: &mut PluginRegistry) {
        for provider in &self.providers {
            registry.register_provider(provider.clone()).unwrap();
        }
    }
}

fn provider(kind: &'static str, slot: SurfaceSlot, mount: MountMode) -> Rc<dyn PanelProvider> {
    Rc::new(MockProvider {
        descriptor: PanelDescriptor::new(kind, slot, mount),
        merge: None,
    })
}

fn drawer_provider(kind: &'static str, id: &'static str, order: i32) -> Rc<dyn PanelProvider> {
    Rc::new(MockProvider {
        descriptor: PanelDescriptor::new(kind, SurfaceSlot::RightDrawer, MountMode::Inline)
            .with_drawer(DrawerSpec::new(
                id,
                MessageId::WorkspaceCloseTab,
                "files",
                order,
            )),
        merge: None,
    })
}

#[test]
fn a_plugin_registers_providers_and_drawers_in_order() {
    let mut registry = PluginRegistry::new();
    registry
        .install(&MockPlugin {
            id: "mock",
            providers: vec![
                provider("mock.inline", SurfaceSlot::Tiling, MountMode::Inline),
                drawer_provider("mock.drawer.late", "mock.drawer.late", 20),
                drawer_provider("mock.drawer.early", "mock.drawer.early", 10),
            ],
        })
        .unwrap();

    assert_eq!(registry.plugin_count(), 1);
    assert_eq!(registry.provider_count(), 3);
    let drawers: Vec<&'static str> = registry.drawers().iter().map(|drawer| drawer.id).collect();
    assert_eq!(drawers, ["mock.drawer.early", "mock.drawer.late"]);
    assert_eq!(registry.static_kind("mock.inline"), Some("mock.inline"));
}

#[test]
fn duplicate_plugin_kind_and_drawer_are_refused() {
    let mut registry = PluginRegistry::new();
    let plugin = MockPlugin {
        id: "mock",
        providers: vec![provider(
            "mock.inline",
            SurfaceSlot::Tiling,
            MountMode::Inline,
        )],
    };
    registry.install(&plugin).unwrap();
    assert_eq!(
        registry.install(&plugin).err(),
        Some(RegistryError::DuplicatePlugin("mock"))
    );

    let duplicate_kind = Rc::new(MockProvider {
        descriptor: PanelDescriptor::new("mock.inline", SurfaceSlot::Tiling, MountMode::Inline),
        merge: None,
    });
    assert_eq!(
        registry.register_provider(duplicate_kind).err(),
        Some(RegistryError::DuplicateKind("mock.inline"))
    );

    registry
        .register_provider(drawer_provider("mock.drawer", "mock.drawer", 0))
        .unwrap();
    assert_eq!(
        registry
            .register_provider(drawer_provider("mock.drawer.2", "mock.drawer", 1))
            .err(),
        Some(RegistryError::DuplicateDrawer("mock.drawer"))
    );
}

#[test]
fn a_right_drawer_needs_a_spec_and_other_slots_refuse_one() {
    let mut registry = PluginRegistry::new();
    let missing = Rc::new(MockProvider {
        descriptor: PanelDescriptor::new(
            "mock.missing",
            SurfaceSlot::RightDrawer,
            MountMode::Inline,
        ),
        merge: None,
    });
    assert_eq!(
        registry.register_provider(missing).err(),
        Some(RegistryError::MissingDrawerSpec("mock.missing"))
    );

    let stray = Rc::new(MockProvider {
        descriptor: PanelDescriptor::new("mock.stray", SurfaceSlot::Tiling, MountMode::Inline)
            .with_drawer(DrawerSpec::new(
                "mock.stray",
                MessageId::WorkspaceCloseTab,
                "files",
                0,
            )),
        merge: None,
    });
    assert_eq!(
        registry.register_provider(stray).err(),
        Some(RegistryError::DrawerWithoutRightDrawSlot("mock.stray"))
    );
}

#[test]
fn a_merge_key_identifies_resources_that_share_one_instance() {
    let provider = MockProvider {
        descriptor: PanelDescriptor::new("mock.git", SurfaceSlot::Tiling, MountMode::Inline),
        merge: Some("workspace"),
    };
    let status = ResourceKey::new("mock.git", "status");
    let diff = ResourceKey::new("mock.git", "diff");
    assert_eq!(
        provider.merge_key(&status),
        provider.merge_key(&diff),
        "same workspace must merge"
    );
    assert_eq!(provider.merge_key(&status), Some("workspace".to_owned()));
}

#[test]
fn commands_route_to_the_client_sink() {
    in_owner(|| {
        let recorded = Rc::new(RefCell::new(Vec::new()));
        let sink = recorded.clone();
        let bridge = HostBridge::new(
            test_snapshot(),
            HostDependencies::new(Rc::new(move |command| sink.borrow_mut().push(command))),
        );

        bridge.dispatch(HostCommand::OpenPanel {
            slot: SurfaceSlot::Tiling,
            resource: ResourceKey::new("file", "src/lib.rs"),
            placement: PlacementHint::SplitRight,
        });
        bridge.dispatch(HostCommand::ShowDrawer("octarium.files"));
        bridge.dispatch(HostCommand::CloseDrawer);

        let commands = recorded.borrow();
        assert_eq!(commands.len(), 3);
        assert!(matches!(
            &commands[0],
            HostCommand::OpenPanel {
                slot: SurfaceSlot::Tiling,
                placement: PlacementHint::SplitRight,
                ..
            }
        ));
        assert_eq!(commands[1], HostCommand::ShowDrawer("octarium.files"));
        assert_eq!(commands[2], HostCommand::CloseDrawer);
    });
}

#[test]
fn events_broadcast_across_plugins_and_stop_on_unsubscribe() {
    let bus = EventBus::new();
    let first = Rc::new(RefCell::new(Vec::new()));
    let second = Rc::new(RefCell::new(Vec::new()));
    let first_sink = first.clone();
    let second_sink = second.clone();

    let subscription = bus.subscribe("session.active_changed", move |payload| {
        first_sink.borrow_mut().push(payload.clone());
    });
    let _second = bus.subscribe("session.active_changed", move |payload| {
        second_sink.borrow_mut().push(payload.clone());
    });

    bus.publish(DomainEvent::new(
        "session.active_changed",
        serde_json::json!({ "session": "a" }),
    ));
    assert_eq!(first.borrow().len(), 1);
    assert_eq!(second.borrow().len(), 1);
    assert_eq!(bus.subscriber_count("session.active_changed"), 2);

    drop(subscription);
    bus.publish(DomainEvent::empty("session.active_changed"));
    assert_eq!(first.borrow().len(), 1, "unsubscribed handler stopped");
    assert_eq!(second.borrow().len(), 2);
    assert_eq!(bus.subscriber_count("session.active_changed"), 1);
}

#[test]
fn nested_guard_leases_stack_and_release_on_drop() {
    in_owner(|| {
        let guards = GuardArbitrator::new();
        let snapshot = guards.snapshot();
        assert!(!snapshot.get().is_active(GuardKind::ImeComposition));

        let outer = guards.acquire(GuardKind::ImeComposition);
        let inner = guards.acquire(GuardKind::ImeComposition);
        assert!(guards.is_active(GuardKind::ImeComposition));
        assert_eq!(snapshot.get().ime_composition, 2);

        drop(outer);
        assert!(
            guards.is_active(GuardKind::ImeComposition),
            "one lease still held"
        );
        assert_eq!(snapshot.get().ime_composition, 1);

        drop(inner);
        assert!(!guards.is_active(GuardKind::ImeComposition));
        assert_eq!(snapshot.get().ime_composition, 0);
    });
}

#[test]
fn a_guard_lease_dropped_after_its_owner_is_safe() {
    in_owner(|| {
        let owner = Owner::current();
        let (guards, lease) = owner.run(|| {
            let guards = GuardArbitrator::new();
            let lease = guards.acquire(GuardKind::ModalConfirm);
            (guards, lease)
        });
        assert!(guards.is_active(GuardKind::ModalConfirm));
        owner.dispose();
        drop(lease);
        // The signal lived with the disposed owner; dropping must not panic
        // and the plain lease map is still consistent.
        assert!(!guards.is_active(GuardKind::ModalConfirm));
    });
}

#[test]
fn demand_handles_share_one_key_and_remove_it_at_zero() {
    in_owner(|| {
        let ledger = DemandLedger::new();
        let key = DemandKey::new("git", "workspace");
        let active = computed(|| true);
        let snapshot = ledger.snapshot();

        let first = ledger.declare(key.clone(), active);
        let second = ledger.declare(key.clone(), active);
        assert_eq!(ledger.references(&key), 2);
        assert!(snapshot.get().contains(&key));

        drop(first);
        assert_eq!(ledger.references(&key), 1);
        assert!(snapshot.get().contains(&key));

        drop(second);
        assert_eq!(ledger.references(&key), 0);
        assert!(ledger.is_empty());
        assert!(!snapshot.get().contains(&key));
    });
}

#[test]
fn a_demand_follows_its_active_memo() {
    in_owner(|| {
        let ledger = DemandLedger::new();
        let key = DemandKey::new("subagents", "session");
        let enabled = signal(false);
        let active: Memo<bool> = computed(move || enabled.get());
        let snapshot = ledger.snapshot();
        let _handle = ledger.declare(key.clone(), active);

        assert!(!snapshot.get().contains(&key));
        enabled.set(true);
        assert!(snapshot.get().contains(&key));
        enabled.set(false);
        assert!(!snapshot.get().contains(&key));
    });
}

#[test]
fn daemon_bridge_is_one_generic_control_and_data_channel() {
    let runtime = nsh_core::element::reactive::Runtime::default();
    let _entered = runtime.enter();
    use std::{cell::Cell, collections::VecDeque};

    use nsh_core::prelude::{Signal, SignalEquals, signal_with};

    use super::{
        BinaryStream, DaemonBridge, DaemonTransport, PendingRpc, RpcError, RpcEvent,
        RpcSubscription,
    };

    struct MockStream {
        sent: Rc<RefCell<Vec<Vec<u8>>>>,
        received: RefCell<VecDeque<Result<Vec<u8>, RpcError>>>,
        closed: Rc<Cell<bool>>,
    }

    impl BinaryStream for MockStream {
        fn send(&self, chunk: Vec<u8>) -> Result<(), RpcError> {
            self.sent.borrow_mut().push(chunk);
            Ok(())
        }

        fn poll_recv(&self) -> Option<Result<Vec<u8>, RpcError>> {
            self.received.borrow_mut().pop_front()
        }

        fn close(&self) {
            self.closed.set(true);
        }
    }

    struct MockTransport {
        calls: RefCell<Vec<(String, serde_json::Value)>>,
        reply: Signal<Option<Result<serde_json::Value, RpcError>>>,
        events: Signal<Vec<RpcEvent>>,
        cancelled: Rc<Cell<u32>>,
        sent: Rc<RefCell<Vec<Vec<u8>>>>,
        closed: Rc<Cell<bool>>,
    }

    impl DaemonTransport for MockTransport {
        fn call(&self, method: &str, params: serde_json::Value) -> PendingRpc {
            self.calls.borrow_mut().push((method.to_owned(), params));
            let cancel_flag = self.cancelled.clone();
            PendingRpc::new(
                1,
                self.reply.read_only(),
                Rc::new(move || cancel_flag.set(cancel_flag.get() + 1)),
            )
        }

        fn subscribe(&self, topic: &str, params: serde_json::Value) -> RpcSubscription {
            self.calls.borrow_mut().push((topic.to_owned(), params));
            let cancel_flag = self.cancelled.clone();
            RpcSubscription::new(
                2,
                topic,
                self.events.read_only(),
                Rc::new(move || cancel_flag.set(cancel_flag.get() + 1)),
            )
        }

        fn open_stream(
            &self,
            endpoint: &str,
            params: serde_json::Value,
        ) -> Result<Box<dyn BinaryStream>, RpcError> {
            self.calls.borrow_mut().push((endpoint.to_owned(), params));
            Ok(Box::new(MockStream {
                sent: self.sent.clone(),
                received: RefCell::new(VecDeque::from([Ok(vec![3, 4])])),
                closed: self.closed.clone(),
            }))
        }
    }

    let reply = signal_with(
        None::<Result<serde_json::Value, RpcError>>,
        SignalEquals::Never,
    );
    let events = signal_with(Vec::<RpcEvent>::new(), SignalEquals::Never);
    let cancelled = Rc::new(Cell::new(0));
    let sent = Rc::new(RefCell::new(Vec::new()));
    let closed = Rc::new(Cell::new(false));
    let bridge = DaemonBridge::new(Rc::new(MockTransport {
        calls: RefCell::new(Vec::new()),
        reply,
        events,
        cancelled: cancelled.clone(),
        sent: sent.clone(),
        closed: closed.clone(),
    }));
    assert!(bridge.is_available());

    let pending = bridge.call("fs.read", serde_json::json!({ "path": "a" }));
    assert!(!pending.is_settled());
    reply.set(Some(Ok(serde_json::json!({ "ok": true }))));
    assert_eq!(
        pending.settle(),
        Some(Ok(serde_json::json!({ "ok": true })))
    );

    // A typed client wraps the same channel.
    let typed = bridge.call_with("fs.read", &serde_json::json!({ "path": "b" }));
    reply.set(Some(Ok(serde_json::json!({ "ok": false }))));
    #[derive(Debug, PartialEq, serde::Deserialize)]
    struct Reply {
        ok: bool,
    }
    assert_eq!(typed.decode::<Reply>(), Some(Ok(Reply { ok: false })));

    let subscription = bridge.subscribe("git.events", serde_json::json!({}));
    events.set(vec![RpcEvent::new(
        "git.events",
        serde_json::json!({ "n": 1 }),
    )]);
    assert_eq!(subscription.events().len(), 1);

    let stream = bridge
        .open_stream("pty.io", serde_json::json!({ "id": 3 }))
        .unwrap();
    stream.send(vec![1, 2]).unwrap();
    assert_eq!(*sent.borrow(), [vec![1, 2]]);
    assert_eq!(stream.poll_recv(), Some(Ok(vec![3, 4])));
    assert_eq!(stream.poll_recv(), None);
    stream.close();
    assert!(closed.get());

    drop(subscription);
    assert_eq!(cancelled.get(), 1, "dropping cancels the subscription");
}

#[test]
fn link_facts_describe_the_connection_generically() {
    in_owner(|| {
        use super::{DaemonBridge, LinkFacts};

        let connected = signal(true);
        let bridge = DaemonBridge::disconnected().with_facts(
            LinkFacts::default()
                .service("backend")
                .epoch(3)
                .connected(connected.read_only()),
        );
        assert_eq!(bridge.service(), Some("backend"));
        assert_eq!(bridge.epoch(), Some(3));
        assert!(bridge.is_connected());
        connected.set(false);
        assert!(!bridge.is_connected());
        assert!(
            !bridge.is_available(),
            "the transport itself is still absent"
        );
    });
}

#[test]
fn a_disconnected_daemon_bridge_fails_cleanly() {
    let runtime = nsh_core::element::reactive::Runtime::default();
    let _entered = runtime.enter();
    let bridge = crate::plugin::DaemonBridge::disconnected();
    assert!(!bridge.is_available());
    let pending = bridge.call("fs.read", serde_json::Value::Null);
    assert!(matches!(pending.settle(), Some(Err(error)) if error.code == "unavailable"));
    assert!(
        bridge
            .open_stream("pty.io", serde_json::Value::Null)
            .is_err()
    );
}

#[test]
fn workers_register_by_id_and_start_once() {
    use std::any::Any;

    use super::{Worker, WorkerCx, WorkerHandle, WorkerRegistry};

    struct FakeEnv(u32);
    struct Started(Rc<RefCell<Vec<&'static str>>>);

    impl WorkerHandle for Started {
        fn shutdown(&self) {
            self.0.borrow_mut().push("shutdown");
        }
    }

    struct FakeWorker {
        id: &'static str,
        log: Rc<RefCell<Vec<&'static str>>>,
    }

    impl Worker for FakeWorker {
        fn start(self: Box<Self>, cx: WorkerCx) -> Box<dyn WorkerHandle> {
            assert_eq!(cx.environment::<FakeEnv>().expect("env").0, 7);
            self.log.borrow_mut().push(self.id);
            Box::new(Started(self.log))
        }
    }

    let mut registry = WorkerRegistry::new();
    let log = Rc::new(RefCell::new(Vec::new()));
    assert!(!registry.register(
        "b",
        FakeWorker {
            id: "b",
            log: log.clone()
        }
    ));
    assert!(!registry.register(
        "a",
        FakeWorker {
            id: "a",
            log: log.clone()
        }
    ));
    assert!(
        registry.register(
            "a",
            FakeWorker {
                id: "a2",
                log: log.clone()
            }
        ),
        "a second registration replaces the first"
    );
    assert_eq!(registry.ids(), ["a", "b"]);

    let cx = WorkerCx::new(
        Rc::new(FakeEnv(7)) as Rc<dyn Any>,
        super::ServiceContainer::new(),
    );
    let handles = registry.start(cx);
    assert_eq!(handles.len(), 2);
    assert_eq!(*log.borrow(), ["a2", "b"], "stable order, one start each");
    for (_, handle) in handles {
        handle.shutdown();
    }
    assert_eq!(
        log.borrow()
            .iter()
            .filter(|entry| **entry == "shutdown")
            .count(),
        2
    );
}

#[test]
fn native_bodies_register_by_opaque_id() {
    use super::{InstanceKey, NativeBodyCx, NativeHost};

    in_owner(|| {
        fn body_cx() -> NativeBodyCx {
            NativeBodyCx {
                key: InstanceKey::new(
                    Some("workspace".to_owned()),
                    ResourceKey::new("mock", "one"),
                ),
                bounds: computed(|| Some([0.0, 0.0, 100.0, 50.0])),
                visible: computed(|| true),
                clip: computed(|| None),
            }
        }

        let host = NativeHost::new();
        let mounted = Rc::new(RefCell::new(Vec::new()));
        let log = mounted.clone();
        assert!(!host.register("mock.body", move |cx: NativeBodyCx| {
            log.borrow_mut().push(cx.key.resource.key.clone());
            view().into_element()
        }));
        assert!(host.contains("mock.body"));
        assert_eq!(host.ids(), ["mock.body"]);
        assert!(host.mount("mock.body", body_cx()).is_some());
        assert_eq!(*mounted.borrow(), ["one"]);
        assert!(host.mount("missing", body_cx()).is_none());

        assert!(
            host.register("mock.body", |_| view().into_element()),
            "a second registration replaces the first"
        );
        assert_eq!(host.len(), 1);
        let clipped = Rc::new(RefCell::new(0));
        let counter = clipped.clone();
        assert!(!host.set_clip_guard(move || {
            *counter.borrow_mut() += 1;
            Box::new(()) as Box<dyn std::any::Any>
        }));
        assert!(host.clip_guard().is_some());
        assert_eq!(*clipped.borrow(), 1);
        assert!(host.remove("mock.body"));
        assert!(host.is_empty());
    });
}

#[test]
fn requests_have_one_handler_and_a_typed_answer() {
    struct Question(&'static str);

    let bus = RequestBus::new();
    assert!(!bus.answers::<Question>());
    assert_eq!(bus.ask::<Question, usize>(&Question("x")), None);

    bus.request::<Question, usize>(Rc::new(|question| question.0.len()));
    assert!(bus.answers::<Question>());
    assert_eq!(bus.ask::<Question, usize>(&Question("abcd")), Some(4));

    // A second registration replaces the first; one question, one answer.
    bus.request::<Question, usize>(Rc::new(|_| 9));
    assert_eq!(bus.ask::<Question, usize>(&Question("abcd")), Some(9));
    assert_eq!(bus.len(), 1);

    assert!(bus.withdraw::<Question>());
    assert!(!bus.answers::<Question>());
    assert!(bus.is_empty());
}

#[test]
fn services_are_found_by_type_and_replaced() {
    struct FilesPort(u32);
    struct GitPort;

    let services = ServiceContainer::new();
    assert!(!services.contains::<FilesPort>());
    assert!(services.service::<FilesPort>().is_none());

    services.register(Rc::new(FilesPort(1)));
    services.register(Rc::new(GitPort));
    assert_eq!(services.service::<FilesPort>().unwrap().0, 1);
    assert!(services.service::<GitPort>().is_some());
    assert_eq!(services.len(), 2);

    let previous = services.register(Rc::new(FilesPort(2))).unwrap();
    assert_eq!(previous.0, 1);
    assert_eq!(services.service::<FilesPort>().unwrap().0, 2);
    assert!(services.remove::<GitPort>().is_some());
    assert_eq!(services.len(), 1);
}

#[test]
fn drawer_width_policies_are_dynamic() {
    let policy = Rc::new(|context: &super::descriptor::DrawerWidthContext| {
        if context.has_maximized_leaf {
            DrawerWidthRange::new(500.0, 400.0, 600.0)
        } else {
            DrawerWidthRange::new(300.0, 200.0, 400.0)
        }
    });
    let spec =
        DrawerSpec::new("mock", MessageId::WorkspaceCloseTab, "files", 0).with_width_policy(policy);

    let normal = super::descriptor::DrawerWidthContext::new(1280.0, false, |_| false);
    let maximized = super::descriptor::DrawerWidthContext::new(1280.0, true, |_| false);
    assert_eq!(
        spec.width(&normal),
        DrawerWidthRange::new(300.0, 200.0, 400.0)
    );
    assert_eq!(spec.width(&maximized).default_width, 500.0);
    assert_eq!(spec.width(&normal).clamp(900.0), 400.0);
}

#[test]
fn rpc_router_dispatches_registered_calls_and_rejects_unknown_methods() {
    use super::{DaemonTransport, PendingRpc, RpcRouter, next_rpc_id};
    use nsh_core::prelude::{SignalEquals, signal_with};

    in_owner(|| {
        let router = RpcRouter::new();
        assert!(!router.has_call("demo.echo"));
        let missing = router.call("demo.echo", serde_json::json!({}));
        let err = missing.settle().expect("settled error").unwrap_err();
        assert_eq!(err.code, "unsupported");

        router.register_call("demo.echo", |params| {
            let reply = signal_with(Some(Ok(params)), SignalEquals::Never);
            PendingRpc::new(next_rpc_id(), reply.read_only(), Rc::new(|| {}))
        });
        assert!(router.has_call("demo.echo"));
        let settled = router
            .call("demo.echo", serde_json::json!({"ok": true}))
            .settle()
            .expect("settled reply")
            .expect("ok reply");
        assert_eq!(settled["ok"], serde_json::json!(true));
    });
}

#[test]
fn frame_tracks_main_page_occlusion_and_mounts_provider_overlays() {
    use super::{
        MountMode, PanelDescriptor, PanelInstance, PanelProvider, PlacementHint, SurfaceSlot,
    };
    use crate::frame::{FrameServices, FrameState};

    struct OverlayProvider {
        occludes: bool,
    }

    struct DummyInstance;
    impl PanelInstance for DummyInstance {
        fn mount(&self) -> AnyElement {
            view().into_element()
        }
    }

    impl PanelProvider for OverlayProvider {
        fn descriptor(&self) -> PanelDescriptor {
            PanelDescriptor::new("demo.page", SurfaceSlot::MainPage, MountMode::Inline)
                .occludes_native(self.occludes)
        }

        fn mount_shell_overlay(&self, _host: super::HostBridge) -> Option<AnyElement> {
            Some(view().into_element())
        }

        fn instantiate(
            &self,
            _resource: ResourceKey,
            _host: super::HostBridge,
        ) -> Box<dyn PanelInstance> {
            Box::new(DummyInstance)
        }
    }

    in_owner(|| {
        let mut registry = super::PluginRegistry::new();
        registry
            .register_provider(Rc::new(OverlayProvider { occludes: true }))
            .unwrap();
        let mut frame = FrameState::new(
            registry,
            super::test_snapshot(),
            FrameServices::default(),
            [0.0, 0.0, 800.0, 600.0],
        );
        assert!(!frame.main_page_occludes_native());
        assert_eq!(frame.mount_shell_overlays().len(), 1);
        frame
            .open_panel(
                SurfaceSlot::MainPage,
                ResourceKey::new("demo.page", "main"),
                PlacementHint::ReuseOrActive,
            )
            .unwrap();
        assert!(frame.main_page_occludes_native());
    });
}

#[test]
fn demand_handle_drop_outside_runtime_updates_ledger_without_panicking() {
    use std::collections::BTreeMap;

    let runtime = Runtime::default();
    let entered = runtime.enter();
    let ledger = DemandLedger::new();
    let active = computed(|| true);
    let key = DemandKey::new("mock", "workspace");
    let h_unentered = ledger.declare(key.clone(), active);
    let h_other_rt = ledger.declare(key.clone(), active);
    let mut after_rt = BTreeMap::new();
    after_rt.insert(1u8, ledger.declare(key.clone(), active));
    after_rt.insert(2u8, ledger.declare(key.clone(), active));
    assert_eq!(ledger.references(&key), 4);
    drop(entered);

    // 1) Drop while originating runtime is alive, but no runtime is entered.
    drop(h_unentered);
    assert_eq!(ledger.references(&key), 3);

    // 2) Drop while a different runtime is entered on the same thread.
    let other_runtime = Runtime::default();
    let other_entered = other_runtime.enter();
    drop(h_other_rt);
    assert_eq!(ledger.references(&key), 2);
    drop(other_entered);
    drop(other_runtime);

    // 3) Drop multiple handles from a BTreeMap after originating runtime has dropped.
    drop(runtime);
    drop(after_rt);
    assert_eq!(ledger.references(&key), 0);
    assert!(ledger.is_empty());
}

#[test]
fn guard_lease_drop_outside_runtime_releases_leases_without_panicking() {
    use std::collections::BTreeMap;

    let runtime = Runtime::default();
    let entered = runtime.enter();
    let guards = GuardArbitrator::new();
    let l_unentered = guards.acquire(GuardKind::ModalConfirm);
    let l_other_rt = guards.acquire(GuardKind::ModalConfirm);
    let mut after_rt = BTreeMap::new();
    after_rt.insert(1u8, guards.acquire(GuardKind::ImeComposition));
    after_rt.insert(2u8, guards.acquire(GuardKind::NavigationBlock));
    assert_eq!(guards.counts().total(), 4);
    drop(entered);

    // 1) Drop while originating runtime is alive, but no runtime is entered.
    drop(l_unentered);
    assert_eq!(guards.counts().total(), 3);

    // 2) Drop while a different runtime is entered on the same thread.
    let other_runtime = Runtime::default();
    let other_entered = other_runtime.enter();
    drop(l_other_rt);
    assert_eq!(guards.counts().total(), 2);
    assert!(!guards.is_active(GuardKind::ModalConfirm));
    drop(other_entered);
    drop(other_runtime);

    // 3) Drop multiple leases from a BTreeMap after originating runtime has dropped.
    drop(runtime);
    drop(after_rt);
    assert_eq!(guards.counts().total(), 0);
    assert!(!guards.is_active(GuardKind::ImeComposition));
    assert!(!guards.is_active(GuardKind::NavigationBlock));
}

#[test]
fn guard_lease_stored_inside_runtime_tears_down_cleanly() {
    use nsh_core::prelude::stored;

    let runtime = Runtime::default();
    let entered = runtime.enter();
    let guards = GuardArbitrator::new();
    let lease = guards.acquire(GuardKind::ModalConfirm);
    let _holder = stored(RefCell::new(Some(lease)));
    assert!(guards.is_active(GuardKind::ModalConfirm));
    drop(entered);

    // Runtime::drop frees graph nodes via free_all(); dropping the Stored
    // RefCell holding GuardLease must not touch the graph mid-free_all.
    drop(runtime);
    assert!(!guards.is_active(GuardKind::ModalConfirm));
}
