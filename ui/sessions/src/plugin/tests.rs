use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64},
    },
    time::Instant,
};

use octarium_api::{BackendHandle, BackendId, WorkspaceKey};
use octarium_domain::workspace::WorkspaceId;
use octarium_ui_plugin::{
    api::runtime::{PollContext, RuntimeEnv},
    host::runtime::{FeatureHandles, FeatureRegistry},
};
use octarium_ui_runtime::{scope::ScopeStamp, tasks::TaskRunner};
use tokio::sync::Notify;

use super::*;
use crate::{
    controller::details::DetailWorkspace, runtime::SessionsWorkspaceOwner,
    window::SessionsWindowState,
};

fn publication(name: &str) -> SessionsPublication {
    SessionsPublication {
        error: Some(name.into()),
        ..Default::default()
    }
}

fn scope(request: u64) -> ScopeStamp {
    ScopeStamp {
        request,
        service: None,
        workspace: None,
    }
}

#[test]
fn the_slot_hands_out_the_newest_publication_once() {
    let slot = SessionsSlot::new(Arc::new(Notify::new()));
    slot.publish(scope(1), publication("first"));
    slot.publish(scope(1), publication("second"));
    let taken = slot.try_take().expect("a pending publication");
    assert_eq!(taken.scope.request, 1);
    assert_eq!(taken.value.error.as_deref(), Some("second"));
    assert!(
        slot.try_take().is_none(),
        "a take consumes the publication it hands out"
    );
}

#[test]
fn an_accepted_worker_frame_takes_the_publication_without_reading_it() {
    let slot = SessionsSlot::new(Arc::new(Notify::new()));
    slot.publish(scope(1), publication("snapshot"));
    let taken = slot.take_for_snapshot();
    assert_eq!(taken.value.error.as_deref(), Some("snapshot"));
    assert!(slot.try_take().is_none(), "the accepted frame consumed it");

    slot.publish(scope(2), publication("frame"));
    assert_eq!(
        slot.snapshot().value.error.as_deref(),
        Some("frame"),
        "a snapshot read sees the newest publication"
    );
    assert_eq!(
        slot.snapshot().value.error.as_deref(),
        Some("frame"),
        "a snapshot read does not consume it"
    );
    assert_eq!(
        slot.try_take().map(|taken| taken.scope.request),
        Some(2),
        "the frame is still pending"
    );
}

#[test]
fn sessions_window_state_starts_without_port() {
    let runtime = nsh_core::element::reactive::Runtime::default();
    let _entered = runtime.enter();
    let (owner, ()) = nsh_core::element::reactive::create_root(|| {
        let state = SessionsWindowState::new(None);
        assert!(state.port().is_none());
    });
    owner.dispose();
}

struct UnusedOwner {
    key: WorkspaceKey,
}

impl SessionsWorkspaceOwner for UnusedOwner {
    fn key(&self) -> &WorkspaceKey {
        &self.key
    }

    fn backend(&self) -> BackendHandle {
        unreachable!("unused in lifecycle smoke test")
    }

    fn detail_workspace(&self) -> DetailWorkspace<'_> {
        unreachable!("unused in lifecycle smoke test")
    }

    fn is_invalidated(&self) -> bool {
        false
    }
}

#[test]
fn install_wires_handle_stop_gate_and_lifecycle() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    let temp = tempfile::tempdir().unwrap();
    let env = RuntimeEnv {
        request: Arc::new(AtomicU64::new(3)),
        stop: Arc::new(AtomicBool::new(false)),
        worker_notify: Arc::new(Notify::new()),
        ui_wake: Arc::new(Notify::new()),
        client_directory: PathBuf::from(temp.path()),
    };
    let mut handles = FeatureHandles::default();
    let mut registry = FeatureRegistry::default();
    install::<UnusedOwner>(&env, &mut handles, &mut registry, rt.handle().clone(), None);

    let handle = handles
        .get::<SessionsHandle>()
        .expect("SessionsHandle registered")
        .clone();
    let workspace = WorkspaceKey {
        backend: BackendId::parse("sessions-plugin").unwrap(),
        workspace: WorkspaceId::new(),
    };

    let mut tasks = TaskRunner::default();
    let mut ctx = PollContext {
        now: Instant::now(),
        stopping: false,
        active_request: 3,
        current_request: &env.request,
        scope_healthy: true,
        tasks: &mut tasks,
        ui_wake: &env.ui_wake,
    };

    let control = ();
    registry.notify_select_started(3, &workspace, &control, &mut ctx);
    let selected = handle.try_take().expect("select publishes scope");
    assert_eq!(selected.scope.request, 3);
    assert_eq!(selected.scope.workspace.as_ref(), Some(&workspace));

    handles.advance_request(&env.request, &env.stop, 4).unwrap();
    assert_eq!(env.request.load(Ordering::Acquire), 4);

    handles.stop_gates(&env.stop);
    assert!(handle.mailbox().try_create(workspace, None).is_err());

    registry.notify_shutdown(&mut ctx);
    assert!(registry.all_settled());
    registry.notify_finished();
}
