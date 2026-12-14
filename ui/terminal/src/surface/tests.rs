//! Contract tests for the surface-shaped Terminal plugin.

use std::{cell::RefCell, rc::Rc};

use nsh_core::{
    ApproxTextEngine, Core, Size,
    element::{Root, reactive::Runtime},
    prelude::{IntoElement, Points, ReadSignal, SignalEquals, component, computed, signal_with},
};
use octarium_api::WorkspaceKey;
use octarium_domain::{settings::locale::SupportedLocale, workspace::WorkspaceId};
use octarium_i18n::I18n;
use octarium_ui_surface::{
    frame::{
        FramePhase, Task, TaskCx, TaskPoll,
        close::{CloseJob, CloseKind, CloseProgress},
    },
    plugin::{
        FontTokens, GuardKind, HostBridge, HostDependencies, HostSnapshot, MountMode,
        PluginRegistry, ResourceKey, SurfaceSlot,
    },
};

use super::{TERMINAL_KIND, TerminalPlugin};
use crate::{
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
        connected: computed(|| true),
        visible: computed(|| true),
        focused: computed(|| true),
        maximized: computed(|| false),
        bounds: computed(|| Some([0.0, 0.0, 1200.0, 800.0])),
        header_visible: computed(|| true),
        clip_scope: computed(|| Some([0.0, 0.0, 1200.0, 800.0])),
        leaf_id: computed(|| Some(3)),
        connection_epoch: computed(|| 7),
        active_resource: computed(|| None),
        placements: computed(Vec::new),
        leaves: computed(Vec::new),
        workspace_id: computed(|| {
            Some(
                serde_json::to_string(&WorkspaceKey {
                    backend: octarium_api::BackendId::parse("backend").unwrap(),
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
    progress: Rc<RefCell<CloseProgress>>,
    running: bool,
}

impl super::worker::TerminalBackend for MockBackend {
    fn create(
        &self,
        _agent: Option<octarium_domain::workspace::TerminalAgentKind>,
    ) -> Result<crate::binding::BindingView, String> {
        Err("unused".into())
    }

    fn launch_if_idle(&self, _request: u64) -> Result<(), String> {
        Ok(())
    }

    fn binding(&self, _request: u64) -> Option<crate::binding::BindingView> {
        None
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

    fn admit_close(&self, _request: u64) -> Result<Option<Box<dyn CloseJob>>, String> {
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
    let progress = Rc::new(RefCell::new(CloseProgress::Pending));
    let binding = super::worker::TerminalBinding::new(Some(Rc::new(MockBackend {
        decisions: decisions.clone(),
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

    let presentation = instance.tab_presentation().expect("terminal tab");
    assert!(!presentation.title.get().is_empty());
    assert!(matches!(instance.close_kind(), CloseKind::Confirm(_)));

    let job = instance.begin_close().unwrap().expect("backend close job");
    assert_eq!(job.poll(), CloseProgress::Pending);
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
            backend: octarium_api::BackendId::parse("backend").unwrap(),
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
        agent_kind: Some(octarium_domain::workspace::TerminalAgentKind::Codex),
        agent: computed(|| None),
        program_status: None,
    });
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
    use octarium_ui_surface::plugin::HostCommand;
    use octarium_ui_text::markdown::{FileOpenHost, FileTarget};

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
    };

    assert!(!super::open_file_link(&host, &target));
    assert!(commands.borrow().is_empty());

    let opened: Rc<RefCell<Vec<std::path::PathBuf>>> = Rc::default();
    let recorded_paths = opened.clone();
    host.services().register(Rc::new(FileOpenHost {
        label: "files".into(),
        anchor: None,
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
