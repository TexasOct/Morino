//! Contract tests for the surface-shaped Terminal plugin.

use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    rc::Rc,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use morino_api::{
    BackendId, ServiceId, WorkspaceKey,
    terminal_agents::{
        TerminalAgentCoverage, TerminalAgentLifecycle, TerminalAgentRunId, TerminalAgentSnapshot,
        TerminalAgentTurn, TerminalAgentWork,
    },
};
use morino_domain::{
    settings::locale::SupportedLocale,
    workspace::{TerminalAgentKind, WorkspaceId, WorkspaceTerminalId},
};
use morino_plugin_sdk::i18n::I18n;
use morino_ui_core::runtime::scope::ScopeStamp;
use morino_ui_surface::{
    frame::{
        FramePhase, Task, TaskCx, TaskPoll,
        close::{CloseJob, CloseKind, CloseProgress},
    },
    plugin::{
        FontTokens, GuardKind, HostBridge, HostCommand, HostDependencies, HostSnapshot, LinkPhase,
        MountMode, PaneHeaderDivider, PluginRegistry, ResourceKey, SurfaceSlot,
    },
};
use nsh_core::{
    ApproxTextEngine, Core, Size,
    element::{Root, reactive::Runtime},
    prelude::{IntoElement, Points, ReadSignal, SignalEquals, component, computed, signal_with},
};

use super::{
    TERMINAL_KIND, TerminalPlugin,
    worker::{TerminalBackend, TerminalBinding},
};
use crate::{
    binding::SavedTerminal,
    controller::TerminalState,
    view::{TabProjection, TerminalActions, TerminalTabState},
};

fn snapshot() -> HostSnapshot {
    let locale: ReadSignal<Rc<RefCell<I18n>>> = signal_with(
        Rc::new(RefCell::new(I18n::new(SupportedLocale::default()))),
        SignalEquals::Never,
    )
    .read_only();
    HostSnapshot {
        compact: computed(|| false),
        single_pane: computed(|| false),
        keyboard_visible: computed(|| false),
        connected: computed(|| true),
        link_phase: computed(|| LinkPhase::Connected),
        visible: computed(|| true),
        focused: computed(|| true),
        window_foreground: computed(|| true),
        maximized: computed(|| false),
        bounds: computed(|| Some([0.0, 0.0, 1200.0, 800.0])),
        header_visible: computed(|| true),
        clip_scope: computed(|| Some([0.0, 0.0, 1200.0, 800.0])),
        leaf_id: computed(|| Some(3)),
        connection_epoch: computed(|| 7),
        active_resource: computed(|| None),
        placements: computed(Vec::new),
        leaves: computed(Vec::new),
        visible_resources: computed(Vec::new),
        tucked_resources: computed(Vec::new),
        stage_placements: computed(Vec::new),
        workspace_id: computed(|| {
            Some(
                serde_json::to_string(&WorkspaceKey {
                    backend: BackendId::parse("backend").unwrap(),
                    workspace: WorkspaceId::new(),
                })
                .unwrap(),
            )
        }),
        locale,
        font_tokens: computed(FontTokens::default),
    }
}

struct MockCloseJob {
    decided: Rc<RefCell<Vec<&'static str>>>,
    progress: Rc<RefCell<CloseProgress>>,
}

impl CloseJob for MockCloseJob {
    fn poll(&self) -> CloseProgress {
        self.progress.borrow().clone()
    }

    fn confirm(&self) -> Result<(), String> {
        self.decided.borrow_mut().push("confirm");
        Ok(())
    }

    fn cancel(&self) -> Result<(), String> {
        self.decided.borrow_mut().push("cancel");
        Ok(())
    }
}

struct MockBackend {
    decisions: Rc<RefCell<Vec<&'static str>>>,
    prompts: Rc<RefCell<Vec<bool>>>,
    progress: Rc<RefCell<CloseProgress>>,
    running: bool,
}

impl TerminalBackend for MockBackend {
    fn create(
        &self,
        _agent: Option<TerminalAgentKind>,
    ) -> Result<crate::binding::BindingView, String> {
        Err("unused".into())
    }

    fn launch_if_idle(&self, _request: u64) -> Result<(), String> {
        Ok(())
    }

    fn saved(&self, _request: u64) -> Option<SavedTerminal> {
        None
    }

    fn restore(
        &self,
        _binding_request: u64,
        _authority_request: u64,
        _workspace: &WorkspaceKey,
        _observation_service: &ServiceId,
        _saved: SavedTerminal,
    ) -> Result<Option<crate::binding::BindingView>, String> {
        Err("unused".into())
    }

    fn binding(&self, _request: u64) -> Option<crate::binding::BindingView> {
        None
    }

    fn active_bindings(&self) -> Vec<crate::binding::BindingView> {
        Vec::new()
    }

    fn close_state(&self, _request: u64) -> Option<TerminalState> {
        Some(if self.running {
            TerminalState::Running
        } else {
            TerminalState::Idle
        })
    }

    fn unopened(&self, _request: u64) -> bool {
        !self.running
    }

    fn admit_close(
        &self,
        _request: u64,
        prompt: bool,
    ) -> Result<Option<Box<dyn CloseJob>>, String> {
        self.prompts.borrow_mut().push(prompt);
        Ok(Some(Box::new(MockCloseJob {
            decided: self.decisions.clone(),
            progress: self.progress.clone(),
        })))
    }
}

#[test]
fn the_terminal_plugin_registers_a_retained_tiling_panel() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();

    let mut registry = PluginRegistry::new();
    registry.install(&TerminalPlugin::new()).unwrap();
    let descriptor = registry.descriptor(TERMINAL_KIND).unwrap();
    assert_eq!(descriptor.slot, SurfaceSlot::Tiling);
    assert_eq!(descriptor.mount_mode, MountMode::RetainedLayer);
    assert!(descriptor.persisted);
    assert!(descriptor.requires_backend);
    assert_eq!(descriptor.close_order_weight, 20);
    assert_eq!(registry.drawers().len(), 0);
}

#[test]
fn the_terminal_plugin_owns_guard_presentation_and_close_custody() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();

    let plugin = TerminalPlugin::new();
    let decisions = Rc::new(RefCell::new(Vec::new()));
    let prompts = Rc::new(RefCell::new(Vec::new()));
    let progress = Rc::new(RefCell::new(CloseProgress::Pending));
    let binding = TerminalBinding::new(Some(Rc::new(MockBackend {
        decisions: decisions.clone(),
        prompts: prompts.clone(),
        progress: progress.clone(),
        running: true,
    })));
    assert!(plugin.state.set(binding.clone()).is_ok());

    let mut registry = PluginRegistry::new();
    registry.install(&plugin).unwrap();
    let host = HostBridge::new(snapshot(), HostDependencies::new(Rc::new(|_command| {})));
    let instance = registry
        .provider(TERMINAL_KIND)
        .unwrap()
        .instantiate(ResourceKey::new(TERMINAL_KIND, "7"), host.clone());

    assert!(matches!(instance.header_divider(), PaneHeaderDivider::None));
    let presentation = instance.tab_presentation().expect("terminal tab");
    assert!(!presentation.title.get().is_empty());
    assert!(matches!(instance.close_kind(), CloseKind::Confirm(_)));
    let provider = registry.provider(TERMINAL_KIND).unwrap();
    let summary = provider
        .close_summary(&[&*instance])
        .expect("running terminal summary");
    assert_eq!(summary.weight, 20);

    let job = instance.begin_close().unwrap().expect("backend close job");
    assert_eq!(job.poll(), CloseProgress::Pending);
    assert_eq!(*prompts.borrow(), [true]);
    job.confirm().unwrap();
    assert_eq!(*decisions.borrow(), ["confirm"]);

    // The IME guard follows the native composition pin.
    let pin = binding.mounts.mount(7);
    pin.composing().set(true);
    assert!(host.guards().is_active(GuardKind::ImeComposition));
    pin.composing().set(false);
    assert!(!host.guards().is_active(GuardKind::ImeComposition));

    // Publishing a projection updates the reactive tab label.
    pin.publish(TabProjection {
        request: 7,
        workspace: WorkspaceKey {
            backend: BackendId::parse("backend").unwrap(),
            workspace: WorkspaceId::new(),
        },
        actions: TerminalActions {
            can_launch: computed(|| false),
            can_attach: computed(|| false),
            can_close: computed(|| true),
            confirmation_open: computed(|| false),
            close_decision: computed(|| None),
            can_confirm_close: computed(|| false),
            can_cancel_close: computed(|| false),
            confirm_close: Rc::new(|| {}),
            cancel_close: Rc::new(|| {}),
            launch: Rc::new(|| {}),
            attach: Rc::new(|| {}),
            close: Rc::new(|| {}),
        },
        state: computed(|| TerminalTabState::Running),
        agent_kind: Some(TerminalAgentKind::Codex),
        agent: computed(|| None),
        title: computed(|| "user@host: ~/project".to_owned()),
        program_status: None,
    });
    assert_eq!(presentation.title.get(), "user@host: ~/project");
    assert!(!presentation.accessibility.get().is_empty());

    instance.handle_action("focus", &serde_json::json!(7));
}

#[component]
fn TerminalHarness() -> impl IntoElement {
    let mut registry = PluginRegistry::new();
    registry.install(&TerminalPlugin::new()).unwrap();
    let host = HostBridge::new(snapshot(), HostDependencies::new(Rc::new(|_| {})));
    registry
        .provider(TERMINAL_KIND)
        .unwrap()
        .instantiate(ResourceKey::new(TERMINAL_KIND, "7"), host)
        .mount()
}

#[test]
fn the_terminal_panel_mounts_in_a_core_harness() {
    let mut core = Core::new(ApproxTextEngine, Size::new(Points(800.0), Points(600.0)));
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<TerminalHarness>(|| ()));
    core.commit().unwrap();
}

#[test]
fn a_close_job_is_polled_once_per_frame_as_a_task() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let job = MockCloseJob {
        decided: Rc::new(RefCell::new(Vec::new())),
        progress: Rc::new(RefCell::new(CloseProgress::Pending)),
    };
    let cancel = || false;
    let cx = TaskCx {
        phase: FramePhase::Poll,
        cancelled: &cancel,
    };
    assert_eq!(Task::poll(&job, &cx), TaskPoll::Pending);
    *job.progress.borrow_mut() = CloseProgress::Closed;
    assert_eq!(
        Task::poll(&job, &cx),
        TaskPoll::Ready(CloseProgress::Closed)
    );
}

#[test]
fn terminal_file_links_delegate_through_file_open_service() {
    use morino_ui_kit::file_links::{FileOpenHost, FileTarget};

    let runtime = Runtime::default();
    let _entered = runtime.enter();

    let commands: Rc<RefCell<Vec<HostCommand>>> = Rc::default();
    let recorded_commands = commands.clone();
    let host = HostBridge::new(
        snapshot(),
        HostDependencies::new(Rc::new(move |cmd| {
            recorded_commands.borrow_mut().push(cmd);
        })),
    );
    let target = FileTarget {
        original: "src/main.rs#L12".into(),
        path: "src/main.rs".into(),
        line: Some(12),
        column: None,
        anchor: None,
    };

    assert!(!super::open_file_link(&host, &target));
    assert!(commands.borrow().is_empty());

    let opened: Rc<RefCell<Vec<std::path::PathBuf>>> = Rc::default();
    let recorded_paths = opened.clone();
    host.services().register(Rc::new(FileOpenHost {
        label: "files".into(),
        anchor: None,
        base: None,
        open: Rc::new(move |file| {
            recorded_paths.borrow_mut().push(file.path.clone());
            true
        }),
    }));

    assert!(super::open_file_link(&host, &target));
    assert_eq!(
        opened.borrow().as_slice(),
        &[std::path::PathBuf::from("src/main.rs")]
    );
    assert!(commands.borrow().is_empty());
}

#[test]
fn terminal_tab_status_lights_cover_agent_osc7501_read_decay_and_workspace_rollup() {
    use morino_ui_kit::style::StatusLight;
    use nsh_core::prelude::signal;

    use crate::pty::{ProgramState, ProgramStatus};

    struct UnusedOpener;
    impl crate::pty::PtyOpen for UnusedOpener {
        fn open_terminal(
            &self,
            _size: crate::runtime::TerminalSize,
            _terminal: &WorkspaceTerminalId,
        ) -> Result<Box<dyn crate::pty::Pty>, String> {
            Err("unused".into())
        }

        fn attach(&self, _terminal: u64) -> Result<Box<dyn crate::pty::Pty>, String> {
            Err("unused".into())
        }
    }

    struct ScopedBackend(HashMap<u64, crate::binding::BindingView>);
    impl TerminalBackend for ScopedBackend {
        fn create(
            &self,
            _agent: Option<TerminalAgentKind>,
        ) -> Result<crate::binding::BindingView, String> {
            Err("unused".into())
        }
        fn launch_if_idle(&self, _request: u64) -> Result<(), String> {
            Ok(())
        }
        fn saved(&self, _request: u64) -> Option<SavedTerminal> {
            None
        }
        fn restore(
            &self,
            _binding_request: u64,
            _authority_request: u64,
            _workspace: &WorkspaceKey,
            _observation_service: &ServiceId,
            _saved: SavedTerminal,
        ) -> Result<Option<crate::binding::BindingView>, String> {
            Err("unused".into())
        }
        fn binding(&self, request: u64) -> Option<crate::binding::BindingView> {
            self.0.get(&request).cloned()
        }
        fn active_bindings(&self) -> Vec<crate::binding::BindingView> {
            self.0.values().cloned().collect()
        }
        fn close_state(&self, _request: u64) -> Option<TerminalState> {
            None
        }
        fn unopened(&self, _request: u64) -> bool {
            false
        }
        fn admit_close(
            &self,
            _request: u64,
            _prompt: bool,
        ) -> Result<Option<Box<dyn CloseJob>>, String> {
            Ok(None)
        }
    }

    let runtime = Runtime::default();
    let _entered = runtime.enter();

    let backend = BackendId::parse("local").unwrap();
    let ws_a = WorkspaceKey {
        backend: backend.clone(),
        workspace: WorkspaceId::parse("ws-a").unwrap(),
    };
    let ws_b = WorkspaceKey {
        backend,
        workspace: WorkspaceId::parse("ws-b").unwrap(),
    };

    let ctrl_1 = crate::controller::TerminalController::start().unwrap();
    let mut map = HashMap::new();
    map.insert(
        10,
        crate::binding::BindingView {
            request: 10,
            incarnation: 1,
            authority_request: 1,
            controller: ctrl_1,
            scope: crate::controller::TerminalScope::new(
                ws_a.clone(),
                std::path::PathBuf::from("/tmp/a"),
                WorkspaceTerminalId::new(),
            ),
            opener: Arc::new(UnusedOpener),
            agent_intent: None,
        },
    );

    let plugin = TerminalPlugin::new();
    let binding = TerminalBinding::new(Some(Rc::new(ScopedBackend(map))));
    assert!(plugin.state.set(binding.clone()).is_ok());

    let mut registry = PluginRegistry::new();
    registry.install(&plugin).unwrap();
    let provider = registry.provider(TERMINAL_KIND).unwrap();

    // accepts_persisted accepts live same-workspace binding and a valid saved label.
    let ws_a_json = serde_json::to_string(&ws_a).unwrap();
    let ws_b_json = serde_json::to_string(&ws_b).unwrap();
    assert!(provider.accepts_persisted(
        &ResourceKey::new(TERMINAL_KIND, "10"),
        Some(&ws_a_json),
        None
    ));
    assert!(!provider.accepts_persisted(
        &ResourceKey::new(TERMINAL_KIND, "10"),
        Some(&ws_b_json),
        None
    ));
    assert!(!provider.accepts_persisted(
        &ResourceKey::new(TERMINAL_KIND, "999"),
        Some(&ws_a_json),
        None
    ));
    let saved = WorkspaceTerminalId::new();
    let label = super::encode_saved_terminal(&ws_a, SavedTerminal::Shell(saved.clone())).unwrap();
    assert!(provider.accepts_persisted(
        &ResourceKey::new(TERMINAL_KIND, "999"),
        Some(&ws_a_json),
        Some(&label)
    ));
    assert!(!provider.accepts_persisted(
        &ResourceKey::new(TERMINAL_KIND, "999"),
        Some(&ws_b_json),
        Some(&label)
    ));
    assert!(!provider.accepts_persisted(
        &ResourceKey::new(TERMINAL_KIND, "999"),
        Some(&ws_a_json),
        Some("not-json")
    ));
    let restored = super::restored_terminal(Some(&label)).expect("restored label");
    assert_eq!(restored.workspace, ws_a);
    let (id, restore) = restored.saved.into_parts();
    assert_eq!(id, saved);
    assert!(restore.is_none());

    let focused_sig = signal(false);
    let foreground_sig = signal(true);
    let mut snap = snapshot();
    snap.focused = computed(move || focused_sig.get());
    snap.window_foreground = computed(move || foreground_sig.get());
    let host = HostBridge::new(snap, HostDependencies::new(Rc::new(|_| {})));

    let inst_10 = provider.instantiate(ResourceKey::new(TERMINAL_KIND, "10"), host.clone());
    let light_10 = inst_10.tab_status().expect("terminal tab status");
    assert_eq!(light_10.get(), StatusLight::Normal);

    let agent_sig = signal(None::<Arc<TerminalAgentSnapshot>>);
    let program_sig = signal(None::<ProgramStatus>);
    let mount_10 = binding.mounts.mount(10);
    mount_10.publish(TabProjection {
        request: 10,
        workspace: ws_a.clone(),
        actions: TerminalActions {
            can_launch: computed(|| false),
            can_attach: computed(|| false),
            can_close: computed(|| true),
            confirmation_open: computed(|| false),
            close_decision: computed(|| None),
            can_confirm_close: computed(|| false),
            can_cancel_close: computed(|| false),
            confirm_close: Rc::new(|| {}),
            cancel_close: Rc::new(|| {}),
            launch: Rc::new(|| {}),
            attach: Rc::new(|| {}),
            close: Rc::new(|| {}),
        },
        state: computed(|| TerminalTabState::Running),
        agent_kind: Some(TerminalAgentKind::Codex),
        agent: computed(move || agent_sig.get()),
        title: computed(|| "shell".to_owned()),
        program_status: Some(computed(move || program_sig.get())),
    });

    // Native agent transition: Working -> Ended -> focused read -> Normal.
    let terminal_id = WorkspaceTerminalId::new();
    let run = TerminalAgentRunId::new(
        ServiceId {
            backend: ws_a.backend.clone(),
            epoch: 1,
        },
        terminal_id.clone(),
        1,
    );
    let mut working =
        TerminalAgentSnapshot::starting(run.clone(), ws_a.clone(), TerminalAgentKind::Codex);
    working.lifecycle = TerminalAgentLifecycle::Alive;
    working.work = TerminalAgentWork::Working;
    working.coverage = TerminalAgentCoverage::Healthy;
    working.last_turn = TerminalAgentTurn::InProgress;
    agent_sig.set(Some(Arc::new(working)));
    assert_eq!(light_10.get(), StatusLight::Running);
    assert_eq!(
        provider.workspace_statuses().get(&ws_a),
        Some(&StatusLight::Running)
    );

    let mut ended = TerminalAgentSnapshot::starting(run, ws_a.clone(), TerminalAgentKind::Codex);
    ended.lifecycle = TerminalAgentLifecycle::Alive;
    ended.work = TerminalAgentWork::Ready;
    ended.coverage = TerminalAgentCoverage::Healthy;
    ended.last_turn = TerminalAgentTurn::Ended;
    agent_sig.set(Some(Arc::new(ended)));
    assert_eq!(light_10.get(), StatusLight::Done);

    focused_sig.set(true);
    assert_eq!(light_10.get(), StatusLight::Normal);

    // OSC 7501 ProgramStatus on an unfocused second terminal tab in ws_b.
    let prog_b = signal(Some(ProgramStatus {
        app: Some("codex".into()),
        state: ProgramState::Working,
        progress: Some(50),
    }));
    let mount_20 = binding.mounts.mount(20);
    mount_20.publish(TabProjection {
        request: 20,
        workspace: ws_b.clone(),
        actions: TerminalActions {
            can_launch: computed(|| false),
            can_attach: computed(|| false),
            can_close: computed(|| true),
            confirmation_open: computed(|| false),
            close_decision: computed(|| None),
            can_confirm_close: computed(|| false),
            can_cancel_close: computed(|| false),
            confirm_close: Rc::new(|| {}),
            cancel_close: Rc::new(|| {}),
            launch: Rc::new(|| {}),
            attach: Rc::new(|| {}),
            close: Rc::new(|| {}),
        },
        state: computed(|| TerminalTabState::Running),
        agent_kind: None,
        agent: computed(|| None),
        title: computed(|| "shell".to_owned()),
        program_status: Some(computed(move || prog_b.get())),
    });

    let inst_20 = binding.tab_status(20);
    assert_eq!(inst_20.get(), StatusLight::Running);
    assert_eq!(
        provider.workspace_statuses().get(&ws_b),
        Some(&StatusLight::Running)
    );

    prog_b.set(Some(ProgramStatus {
        app: Some("codex".into()),
        state: ProgramState::Error,
        progress: None,
    }));
    assert_eq!(inst_20.get(), StatusLight::Error);
    assert_eq!(
        provider.workspace_statuses().get(&ws_b),
        Some(&StatusLight::Error)
    );

    // Interrupted / returned shell (None) releases live state while keeping unread Error.
    prog_b.set(None);
    assert_eq!(inst_20.get(), StatusLight::Error);
    assert!(
        inst_10.tab_renders_status(),
        "terminal tabs render their own status_glyph indicator instead of a generic leading dot"
    );
}

struct RestoreBackend {
    calls: Rc<RefCell<Vec<(u64, u64, WorkspaceKey)>>>,
}

struct NoopOpener;
impl crate::pty::PtyOpen for NoopOpener {
    fn open_terminal(
        &self,
        _size: crate::runtime::TerminalSize,
        _terminal: &WorkspaceTerminalId,
    ) -> Result<Box<dyn crate::pty::Pty>, String> {
        Err("unused".into())
    }

    fn attach(&self, _terminal: u64) -> Result<Box<dyn crate::pty::Pty>, String> {
        Err("unused".into())
    }
}

impl TerminalBackend for RestoreBackend {
    fn create(
        &self,
        _agent: Option<TerminalAgentKind>,
    ) -> Result<crate::binding::BindingView, String> {
        Err("unused".into())
    }

    fn launch_if_idle(&self, _request: u64) -> Result<(), String> {
        Ok(())
    }

    fn saved(&self, _request: u64) -> Option<SavedTerminal> {
        None
    }

    fn restore(
        &self,
        binding_request: u64,
        authority_request: u64,
        workspace: &WorkspaceKey,
        _observation_service: &ServiceId,
        _saved: SavedTerminal,
    ) -> Result<Option<crate::binding::BindingView>, String> {
        self.calls
            .borrow_mut()
            .push((binding_request, authority_request, workspace.clone()));
        let controller = crate::controller::TerminalController::start().unwrap();
        Ok(Some(crate::binding::BindingView {
            request: binding_request,
            incarnation: 1,
            authority_request,
            controller,
            scope: crate::controller::TerminalScope::new(
                workspace.clone(),
                std::path::PathBuf::from("/tmp/restore"),
                WorkspaceTerminalId::new(),
            ),
            opener: Arc::new(NoopOpener),
            agent_intent: None,
        }))
    }

    fn binding(&self, _request: u64) -> Option<crate::binding::BindingView> {
        None
    }

    fn active_bindings(&self) -> Vec<crate::binding::BindingView> {
        Vec::new()
    }

    fn close_state(&self, _request: u64) -> Option<TerminalState> {
        None
    }

    fn unopened(&self, _request: u64) -> bool {
        false
    }

    fn admit_close(
        &self,
        _request: u64,
        _prompt: bool,
    ) -> Result<Option<Box<dyn CloseJob>>, String> {
        Ok(None)
    }
}

type RestoreCase = (
    WorkspaceKey,
    ServiceId,
    Rc<RefCell<Vec<(u64, u64, WorkspaceKey)>>>,
);

thread_local! {
    static RESTORE_CASE: RefCell<Option<RestoreCase>> = const { RefCell::new(None) };
}

#[component]
fn RestoreHarness() -> impl IntoElement {
    let (workspace, service, calls) = RESTORE_CASE
        .with(|slot| slot.borrow_mut().take())
        .expect("restore case");
    let label =
        super::encode_saved_terminal(&workspace, SavedTerminal::Shell(WorkspaceTerminalId::new()))
            .unwrap();
    let plugin = TerminalPlugin::new();
    let binding = TerminalBinding::new(Some(Rc::new(RestoreBackend {
        calls: calls.clone(),
    })));
    binding.scope.set(ScopeStamp {
        request: 9,
        service: Some(service),
        workspace: Some(workspace.clone()),
    });
    assert!(plugin.state.set(binding).is_ok());
    let mut registry = PluginRegistry::new();
    registry.install(&plugin).unwrap();
    let mut snap = snapshot();
    let workspace_json = serde_json::to_string(&workspace).unwrap();
    snap.workspace_id = computed(move || Some(workspace_json.clone()));
    let host =
        HostBridge::new(snap, HostDependencies::new(Rc::new(|_| {}))).with_saved_label(Some(label));
    registry
        .provider(TERMINAL_KIND)
        .unwrap()
        .instantiate(ResourceKey::new(TERMINAL_KIND, "777"), host)
        .mount()
}

#[test]
fn a_restored_terminal_tab_requests_its_saved_binding_at_the_persisted_request() {
    let backend = BackendId::parse("backend").unwrap();
    let workspace = WorkspaceKey {
        backend: backend.clone(),
        workspace: WorkspaceId::new(),
    };
    let service = ServiceId { backend, epoch: 1 };
    let calls = Rc::new(RefCell::new(Vec::new()));
    RESTORE_CASE.with(|slot| {
        *slot.borrow_mut() = Some((workspace.clone(), service, calls.clone()));
    });
    let mut core = Core::new(ApproxTextEngine, Size::new(Points(800.0), Points(600.0)));
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<RestoreHarness>(|| ()));
    core.commit().unwrap();
    assert_eq!(
        calls.borrow().as_slice(),
        &[(777, 9, workspace)],
        "restored tab asks for its persisted request on the active authority"
    );
}

#[test]
fn osc_0_and_2_title_updates_propagate_live_from_pty_to_tab_presentation() {
    use nsh_core::{MountItem, prelude::*};

    use crate::{
        binding::BindingView,
        controller::{TerminalController, TerminalScope},
        pty::{Pty, PtyOpen, PtyRead, PtyStatus},
        runtime::TerminalSize,
    };

    #[derive(Default)]
    struct SharedPty {
        output: Mutex<VecDeque<PtyRead>>,
        wake: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
        next: Mutex<u64>,
    }

    impl SharedPty {
        fn push(&self, bytes: &[u8]) {
            let mut next = self.next.lock().unwrap();
            *next += bytes.len() as u64;
            let cursor = *next;
            drop(next);
            self.output.lock().unwrap().push_back(PtyRead {
                bytes: bytes.to_vec(),
                next: cursor,
                status: PtyStatus::Running,
                gap: false,
                replay_prelude: Vec::new(),
                program_status: None,
                agent: None,
                focus_owned: true,
                size: None,
            });
            if let Some(wake) = self.wake.lock().unwrap().clone() {
                wake();
            }
        }
    }

    struct LivePty(Arc<SharedPty>);

    impl Pty for LivePty {
        fn id(&self) -> u64 {
            1
        }
        fn mapped_cursor(&self) -> u64 {
            0
        }
        fn read(&self, _: u64) -> Result<PtyRead, String> {
            unreachable!("event-driven")
        }
        fn try_pull(&self, _: u64) -> Result<Option<PtyRead>, String> {
            Ok(self.0.output.lock().unwrap().pop_front())
        }
        fn set_wake(&self, wake: Arc<dyn Fn() + Send + Sync>) {
            *self.0.wake.lock().unwrap() = Some(wake);
        }
        fn event_driven(&self) -> bool {
            true
        }
        fn parsed(&self, _: u64) -> Result<(), String> {
            Ok(())
        }
        fn split_control(&self) -> Option<Box<dyn Pty>> {
            Some(Box::new(Self(self.0.clone())))
        }
        fn write(&self, _: &[u8]) -> Result<(), String> {
            Ok(())
        }
        fn resize(&self, _: TerminalSize) -> Result<(), String> {
            Ok(())
        }
        fn close(&self) -> Result<(), String> {
            Ok(())
        }
    }

    struct LiveOpener(Arc<SharedPty>);
    impl PtyOpen for LiveOpener {
        fn open_terminal(
            &self,
            _: TerminalSize,
            _: &WorkspaceTerminalId,
        ) -> Result<Box<dyn Pty>, String> {
            Ok(Box::new(LivePty(self.0.clone())))
        }
        fn attach(&self, _: u64) -> Result<Box<dyn Pty>, String> {
            unreachable!()
        }
    }

    struct LiveBackend {
        binding: BindingView,
    }
    impl TerminalBackend for LiveBackend {
        fn create(&self, _: Option<TerminalAgentKind>) -> Result<BindingView, String> {
            Ok(self.binding.clone())
        }
        fn launch_if_idle(&self, _: u64) -> Result<(), String> {
            let _ = self.binding.controller.launch_once(
                1,
                self.binding.scope.clone(),
                self.binding.opener.clone(),
            );
            Ok(())
        }
        fn restore(
            &self,
            _: u64,
            _: u64,
            _: &WorkspaceKey,
            _: &ServiceId,
            _: SavedTerminal,
        ) -> Result<Option<BindingView>, String> {
            Ok(None)
        }
        fn saved(&self, _: u64) -> Option<SavedTerminal> {
            None
        }
        fn binding(&self, request: u64) -> Option<BindingView> {
            (request == self.binding.request).then(|| self.binding.clone())
        }
        fn active_bindings(&self) -> Vec<BindingView> {
            vec![self.binding.clone()]
        }
        fn close_state(&self, _: u64) -> Option<TerminalState> {
            Some(TerminalState::Running)
        }
        fn unopened(&self, _: u64) -> bool {
            false
        }
        fn admit_close(&self, _: u64, _: bool) -> Result<Option<Box<dyn CloseJob>>, String> {
            Ok(None)
        }
    }

    thread_local! {
        static LIVE_CASE: RefCell<Option<BindingView>> = const { RefCell::new(None) };
    }

    #[component]
    fn LiveOscHarness() -> impl IntoElement {
        let binding_view = LIVE_CASE
            .with(|slot| slot.borrow_mut().take())
            .expect("live binding");
        let plugin = TerminalPlugin::new();
        let binding = TerminalBinding::new(Some(Rc::new(LiveBackend {
            binding: binding_view,
        })));
        assert!(plugin.state.set(binding).is_ok());
        let mut registry = PluginRegistry::new();
        registry.install(&plugin).unwrap();
        let host = HostBridge::new(snapshot(), HostDependencies::new(Rc::new(|_| {})));
        let instance = registry
            .provider(TERMINAL_KIND)
            .unwrap()
            .instantiate(ResourceKey::new(TERMINAL_KIND, "42"), host);
        let pres = instance.tab_presentation().expect("presentation");
        let title = pres.title;
        let body = instance.mount();
        view()
            .flex_col()
            .size_full()
            .child(morino_ui_kit::style::tab().child(text(move || title.get())))
            .child(body)
    }

    let shared = Arc::new(SharedPty::default());
    let controller = TerminalController::start().unwrap();
    let workspace = WorkspaceKey {
        backend: BackendId::parse("local").unwrap(),
        workspace: WorkspaceId::new(),
    };
    let binding_view = BindingView {
        request: 42,
        incarnation: 1,
        authority_request: 1,
        scope: TerminalScope::new(workspace, std::env::temp_dir(), WorkspaceTerminalId::new()),
        opener: Arc::new(LiveOpener(shared.clone())),
        controller: controller.clone(),
        agent_intent: None,
    };
    LIVE_CASE.with(|slot| *slot.borrow_mut() = Some(binding_view));

    let mut core = Core::new(ApproxTextEngine, Size::new(Points(800.0), Points(600.0)));
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<LiveOscHarness>(|| ()));

    let mut texts: HashMap<nsh_core::NodeId, String> = HashMap::new();
    let mut wait_for_text = |expected: &str| {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            core.run_component_tasks();
            if let Some(batch) = core.commit() {
                for item in batch.items {
                    if let MountItem::Text { id, text, .. } = item {
                        texts.insert(id, text.text.to_string());
                    }
                }
            }
            if texts.values().any(|t| t == expected) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for rendered tab title {expected:?}; controller={:?}, texts={texts:?}",
                controller.latest().map(|v| (v.state, v.title.clone())),
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    };

    wait_for_text("Terminal");

    shared.push(b"\x1b]0;first-osc0\x07");
    wait_for_text("first-osc0");

    shared.push(b"\x1b]2;second-osc2\x1b\\");
    wait_for_text("second-osc2");

    shared.push(b"\x1b]0;\x07");
    wait_for_text("Terminal");
}

#[test]
fn persisted_label_uses_binding_workspace_over_host_snapshot_workspace() {
    struct UnusedOpener;
    impl crate::pty::PtyOpen for UnusedOpener {
        fn open_terminal(
            &self,
            _: crate::runtime::TerminalSize,
            _: &WorkspaceTerminalId,
        ) -> Result<Box<dyn crate::pty::Pty>, String> {
            Err("unused".into())
        }
        fn attach(&self, _: u64) -> Result<Box<dyn crate::pty::Pty>, String> {
            Err("unused".into())
        }
    }

    struct LabelBackend(crate::binding::BindingView);
    impl TerminalBackend for LabelBackend {
        fn create(
            &self,
            _: Option<TerminalAgentKind>,
        ) -> Result<crate::binding::BindingView, String> {
            Err("unused".into())
        }
        fn launch_if_idle(&self, _: u64) -> Result<(), String> {
            Ok(())
        }
        fn saved(&self, request: u64) -> Option<SavedTerminal> {
            (request == self.0.request)
                .then(|| SavedTerminal::Shell(self.0.scope.terminal().clone()))
        }
        fn restore(
            &self,
            _: u64,
            _: u64,
            _: &WorkspaceKey,
            _: &ServiceId,
            _: SavedTerminal,
        ) -> Result<Option<crate::binding::BindingView>, String> {
            Err("unused".into())
        }
        fn binding(&self, request: u64) -> Option<crate::binding::BindingView> {
            (request == self.0.request).then(|| self.0.clone())
        }
        fn active_bindings(&self) -> Vec<crate::binding::BindingView> {
            vec![self.0.clone()]
        }
        fn close_state(&self, _: u64) -> Option<TerminalState> {
            None
        }
        fn unopened(&self, _: u64) -> bool {
            false
        }
        fn admit_close(&self, _: u64, _: bool) -> Result<Option<Box<dyn CloseJob>>, String> {
            Ok(None)
        }
    }

    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let backend = BackendId::parse("backend").unwrap();
    let ws_a = WorkspaceKey {
        backend: backend.clone(),
        workspace: WorkspaceId::parse("ws-binding").unwrap(),
    };
    let ws_b = WorkspaceKey {
        backend,
        workspace: WorkspaceId::parse("ws-host").unwrap(),
    };
    let terminal_id = WorkspaceTerminalId::new();
    let ctrl = crate::controller::TerminalController::start().unwrap();
    let view = crate::binding::BindingView {
        request: 77,
        incarnation: 1,
        authority_request: 1,
        controller: ctrl,
        scope: crate::controller::TerminalScope::new(
            ws_a.clone(),
            std::path::PathBuf::from("/tmp/binding"),
            terminal_id.clone(),
        ),
        opener: Arc::new(UnusedOpener),
        agent_intent: None,
    };
    let plugin = TerminalPlugin::new();
    let binding = TerminalBinding::new(Some(Rc::new(LabelBackend(view))));
    assert!(plugin.state.set(binding).is_ok());
    let mut registry = PluginRegistry::new();
    registry.install(&plugin).unwrap();
    let provider = registry.provider(TERMINAL_KIND).unwrap();

    let mut host_snap = snapshot();
    let ws_b_json = serde_json::to_string(&ws_b).unwrap();
    host_snap.workspace_id = nsh_core::prelude::computed(move || Some(ws_b_json.clone()));
    let host_bridge = HostBridge::new(host_snap, HostDependencies::new(Rc::new(|_| {})));
    let inst = provider.instantiate(ResourceKey::new(TERMINAL_KIND, "77"), host_bridge);
    let encoded = inst.persisted_label().expect("persisted label");
    let decoded = super::restored_terminal(Some(&encoded)).expect("decodable label");
    assert_eq!(decoded.workspace, ws_a);
    assert_eq!(decoded.saved.into_parts(), (terminal_id, None));
}

#[test]
fn canonical_terminal_id_accepts_and_retires_when_missing_from_authoritative_list() {
    use std::collections::HashSet;

    struct UnusedOpener;
    impl crate::pty::PtyOpen for UnusedOpener {
        fn open_terminal(
            &self,
            _: crate::runtime::TerminalSize,
            _: &WorkspaceTerminalId,
        ) -> Result<Box<dyn crate::pty::Pty>, String> {
            Err("unused".into())
        }
        fn attach(&self, _: u64) -> Result<Box<dyn crate::pty::Pty>, String> {
            Err("unused".into())
        }
    }

    struct ListBackend {
        view: crate::binding::BindingView,
        live: RefCell<Option<HashSet<WorkspaceTerminalId>>>,
        retired: RefCell<Vec<u64>>,
    }

    impl TerminalBackend for ListBackend {
        fn create(
            &self,
            _: Option<TerminalAgentKind>,
        ) -> Result<crate::binding::BindingView, String> {
            Err("unused".into())
        }
        fn launch_if_idle(&self, _: u64) -> Result<(), String> {
            Ok(())
        }
        fn saved(&self, _: u64) -> Option<SavedTerminal> {
            None
        }
        fn restore(
            &self,
            _: u64,
            _: u64,
            _: &WorkspaceKey,
            _: &ServiceId,
            _: SavedTerminal,
        ) -> Result<Option<crate::binding::BindingView>, String> {
            Ok(None)
        }
        fn binding(&self, request: u64) -> Option<crate::binding::BindingView> {
            (self.view.request == request).then(|| self.view.clone())
        }
        fn binding_by_terminal(
            &self,
            id: &WorkspaceTerminalId,
        ) -> Option<crate::binding::BindingView> {
            (self.view.scope.terminal() == id).then(|| self.view.clone())
        }
        fn retire_binding(&self, request: u64) {
            self.retired.borrow_mut().push(request);
        }
        fn authoritative_live_terminals(
            &self,
            _: &WorkspaceKey,
            _: &ServiceId,
        ) -> Option<HashSet<WorkspaceTerminalId>> {
            self.live.borrow().clone()
        }
        fn active_bindings(&self) -> Vec<crate::binding::BindingView> {
            vec![self.view.clone()]
        }
        fn close_state(&self, _: u64) -> Option<TerminalState> {
            None
        }
        fn unopened(&self, _: u64) -> bool {
            false
        }
        fn admit_close(&self, _: u64, _: bool) -> Result<Option<Box<dyn CloseJob>>, String> {
            Ok(None)
        }
    }

    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let backend_id = BackendId::parse("backend").unwrap();
    let workspace = WorkspaceKey {
        backend: backend_id.clone(),
        workspace: WorkspaceId::parse("ws-term-sync").unwrap(),
    };
    let service = ServiceId {
        backend: backend_id,
        epoch: 1,
    };
    let live_id = WorkspaceTerminalId::new();
    let other_id = WorkspaceTerminalId::new();
    let req = crate::binding::stable_mount_key(&live_id);
    let ctrl = crate::controller::TerminalController::start().unwrap();
    let view = crate::binding::BindingView {
        request: req,
        incarnation: 1,
        authority_request: 1,
        controller: ctrl,
        scope: crate::controller::TerminalScope::new(
            workspace.clone(),
            std::path::PathBuf::from("/tmp/term"),
            live_id.clone(),
        ),
        opener: Arc::new(UnusedOpener),
        agent_intent: None,
    };
    let list_backend = Rc::new(ListBackend {
        view,
        live: RefCell::new(Some(HashSet::from([live_id.clone()]))),
        retired: RefCell::new(Vec::new()),
    });
    let plugin = TerminalPlugin::new();
    let binding = TerminalBinding::new(Some(list_backend.clone()));
    binding.scope.set(ScopeStamp {
        request: 1,
        service: Some(service),
        workspace: Some(workspace.clone()),
    });
    assert!(plugin.state.set(binding.clone()).is_ok());

    let mut registry = PluginRegistry::new();
    registry.install(&plugin).unwrap();
    let provider = registry.provider(TERMINAL_KIND).unwrap();

    let ws_json = serde_json::to_string(&workspace).unwrap();
    let resource = ResourceKey::new(TERMINAL_KIND, live_id.as_str());
    let label = super::encode_saved_terminal(&workspace, SavedTerminal::Shell(live_id)).unwrap();
    let mismatched_label =
        super::encode_saved_terminal(&workspace, SavedTerminal::Shell(other_id)).unwrap();
    assert!(provider.accepts_persisted(&resource, Some(&ws_json), Some(&label)));
    assert!(!provider.accepts_persisted(
        &ResourceKey::new(TERMINAL_KIND, WorkspaceTerminalId::new().as_str()),
        Some(&ws_json),
        Some(&mismatched_label),
    ));

    let commands: Rc<RefCell<Vec<HostCommand>>> = Rc::new(RefCell::new(Vec::new()));
    let sink = commands.clone();
    let mut host_snap = snapshot();
    host_snap.connected = nsh_core::prelude::computed(|| true);
    let host_bridge = HostBridge::new(
        host_snap,
        HostDependencies::new(Rc::new(move |cmd| sink.borrow_mut().push(cmd))),
    );
    let _inst = provider.instantiate(resource.clone(), host_bridge);
    assert!(commands.borrow().is_empty());

    // Authoritative list drops this idle terminal -> panel retires once.
    *list_backend.live.borrow_mut() = Some(HashSet::new());
    binding.binding_version.update(|v| *v += 1);
    assert_eq!(*commands.borrow(), vec![HostCommand::RetirePanel(resource)]);
    assert_eq!(*list_backend.retired.borrow(), vec![req]);
}

#[test]
fn poll_skips_binding_version_bump_when_scope_and_revision_are_unchanged() {
    use std::cell::Cell;

    struct RevisionBackend(Cell<u64>);
    impl TerminalBackend for RevisionBackend {
        fn revision(&self) -> u64 {
            self.0.get()
        }
        fn create(
            &self,
            _agent: Option<TerminalAgentKind>,
        ) -> Result<crate::binding::BindingView, String> {
            Err("unused".into())
        }
        fn launch_if_idle(&self, _request: u64) -> Result<(), String> {
            Ok(())
        }
        fn saved(&self, _request: u64) -> Option<SavedTerminal> {
            None
        }
        fn restore(
            &self,
            _binding_request: u64,
            _authority_request: u64,
            _workspace: &WorkspaceKey,
            _observation_service: &ServiceId,
            _saved: SavedTerminal,
        ) -> Result<Option<crate::binding::BindingView>, String> {
            Err("unused".into())
        }
        fn binding(&self, _request: u64) -> Option<crate::binding::BindingView> {
            None
        }
        fn active_bindings(&self) -> Vec<crate::binding::BindingView> {
            Vec::new()
        }
        fn close_state(&self, _request: u64) -> Option<TerminalState> {
            None
        }
        fn unopened(&self, _request: u64) -> bool {
            false
        }
        fn admit_close(
            &self,
            _request: u64,
            _prompt: bool,
        ) -> Result<Option<Box<dyn CloseJob>>, String> {
            Ok(None)
        }
    }

    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let backend_id = BackendId::parse("local").unwrap();
    let scope = ScopeStamp {
        request: 1,
        service: Some(ServiceId {
            backend: backend_id.clone(),
            epoch: 1,
        }),
        workspace: Some(WorkspaceKey {
            backend: backend_id,
            workspace: WorkspaceId::parse("ws-rev").unwrap(),
        }),
    };
    let backend = Rc::new(RevisionBackend(Cell::new(5)));
    let binding = TerminalBinding::new(Some(backend.clone()));

    let before = binding.binding_version.get_untracked();
    binding.poll(&scope);
    let after_scope = binding.binding_version.get_untracked();
    assert_eq!(after_scope, before + 1);

    // Same scope and same backend revision -> no bump.
    binding.poll(&scope);
    binding.poll(&scope);
    assert_eq!(binding.binding_version.get_untracked(), after_scope);

    // Backend revision advances -> single bump.
    backend.0.set(6);
    binding.poll(&scope);
    assert_eq!(binding.binding_version.get_untracked(), after_scope + 1);
}

#[test]
fn add_menu_entries_respect_host_agents_enabled_order_and_empty_list() {
    use morino_ui_surface::plugin::{AddMenuSection, HostAgentsCache};
    use morino_wire::{
        WIRE_SCHEMA_VERSION,
        host_agents::{
            WireAgentEntryKind, WireAgentProbe, WireHostAgentsSnapshot, WireTerminalAgentConfig,
        },
    };

    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let backend_id = BackendId::parse("local").unwrap();
    let workspace = WorkspaceKey {
        backend: backend_id.clone(),
        workspace: WorkspaceId::parse("ws-term-agents").unwrap(),
    };
    let ws_json = serde_json::to_string(&workspace).unwrap();
    let plugin = TerminalPlugin::new();
    let binding = TerminalBinding::new(None);
    binding.scope.set(ScopeStamp {
        request: 1,
        service: Some(ServiceId {
            backend: backend_id.clone(),
            epoch: 1,
        }),
        workspace: Some(workspace),
    });
    assert!(plugin.state.set(binding).is_ok());

    let cache = Rc::new(HostAgentsCache::new());
    let mut host_snap = snapshot();
    host_snap.connected = nsh_core::prelude::computed(|| true);
    host_snap.workspace_id = nsh_core::prelude::computed(move || Some(ws_json.clone()));
    let host = HostBridge::new(host_snap, HostDependencies::new(Rc::new(|_| {})));
    host.services().register(cache.clone());

    let mut registry = PluginRegistry::new();
    registry.install(&plugin).unwrap();
    let provider = registry.provider(TERMINAL_KIND).unwrap();

    // Without cached daemon config, built-in terminal agents appear as fallback.
    let fallback: Vec<_> = provider
        .add_menu_entries(&host)
        .into_iter()
        .filter(|entry| entry.section == AddMenuSection::Agent)
        .collect();
    assert_eq!(fallback.len(), TerminalAgentKind::ALL.len());

    // Authoritative snapshot hides disabled agents and honors custom order.
    let configured = WireHostAgentsSnapshot {
        schema: WIRE_SCHEMA_VERSION,
        session_agents: Vec::new(),
        presets: Vec::new(),
        terminal_agents: vec![
            WireTerminalAgentConfig {
                id: "codex".into(),
                label: "Codex".into(),
                kind: WireAgentEntryKind::Builtin,
                enabled: true,
                executable: String::new(),
                args: Vec::new(),
                env: Vec::new(),
                default_bin: "codex".into(),
                env_var: None,
                exact_resume: true,
                order: 2,
                probe: WireAgentProbe::default(),
            },
            WireTerminalAgentConfig {
                id: "claude".into(),
                label: "Claude Code".into(),
                kind: WireAgentEntryKind::Builtin,
                enabled: false,
                executable: String::new(),
                args: Vec::new(),
                env: Vec::new(),
                default_bin: "claude".into(),
                env_var: None,
                exact_resume: true,
                order: 0,
                probe: WireAgentProbe::default(),
            },
            WireTerminalAgentConfig {
                id: "custom-cli".into(),
                label: "Custom CLI".into(),
                kind: WireAgentEntryKind::Custom,
                enabled: true,
                executable: "/usr/local/bin/custom-cli".into(),
                args: Vec::new(),
                env: Vec::new(),
                default_bin: String::new(),
                env_var: None,
                exact_resume: false,
                order: 1,
                probe: WireAgentProbe::default(),
            },
        ],
        naming: Default::default(),
    };
    cache.set(
        backend_id.as_str(),
        serde_json::to_value(configured).unwrap(),
    );
    let ordered: Vec<_> = provider
        .add_menu_entries(&host)
        .into_iter()
        .filter(|entry| entry.section == AddMenuSection::Agent)
        .map(|entry| entry.id.into_owned())
        .collect();
    assert_eq!(ordered, vec!["custom-cli".to_owned(), "codex".to_owned()]);

    // Authoritative snapshot with empty terminal_agents shows zero agents.
    let empty = WireHostAgentsSnapshot {
        schema: WIRE_SCHEMA_VERSION,
        session_agents: Vec::new(),
        presets: Vec::new(),
        terminal_agents: Vec::new(),
        naming: Default::default(),
    };
    cache.set(backend_id.as_str(), serde_json::to_value(empty).unwrap());
    let none: Vec<_> = provider
        .add_menu_entries(&host)
        .into_iter()
        .filter(|entry| entry.section == AddMenuSection::Agent)
        .collect();
    assert!(none.is_empty());
}
