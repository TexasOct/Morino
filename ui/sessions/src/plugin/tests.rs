use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64},
    },
    time::Instant,
};

use octarium_api::{BackendHandle, BackendId, ServiceId, SessionKey, WorkspaceKey};
use octarium_domain::{SessionId, workspace::WorkspaceId};
use octarium_ui_plugin::{
    api::{
        runtime::{PollContext, RuntimeEnv},
        window::WindowFeature,
    },
    host::runtime::{FeatureHandles, FeatureRegistry},
};
use octarium_ui_runtime::{scope::ScopeStamp, tasks::TaskRunner};
use tokio::sync::Notify;

use super::*;
use crate::{
    controller::details::DetailWorkspace, runtime::SessionsWorkspaceOwner,
    window::SessionsWindowState,
};

fn key(name: &str) -> SessionKey {
    SessionKey {
        workspace: WorkspaceKey {
            backend: BackendId::parse("latest").unwrap(),
            workspace: WorkspaceId::parse("workspace").unwrap(),
        },
        session: SessionId::new(name),
    }
}

fn pub_with(dirty: impl IntoIterator<Item = SessionKey>, reset: bool) -> SessionsPublication {
    SessionsPublication {
        sessions_dirty: dirty.into_iter().collect(),
        sessions_reset: reset,
        ..Default::default()
    }
}

fn scope(request: u64, backend: &str, epoch: u128) -> ScopeStamp {
    let backend = BackendId::parse(backend).unwrap();
    ScopeStamp {
        request,
        service: Some(ServiceId {
            backend: backend.clone(),
            epoch,
        }),
        workspace: Some(WorkspaceKey {
            backend,
            workspace: WorkspaceId::parse(backend_name(epoch)).unwrap(),
        }),
    }
}

fn backend_name(epoch: u128) -> &'static str {
    if epoch == 1 { "first" } else { "second" }
}

#[test]
fn coalesced_publications_union_dirty_keys_until_taken() {
    let slot = SessionsSlot::new(Arc::new(Notify::new()));
    let s = ScopeStamp {
        request: 1,
        service: None,
        workspace: None,
    };
    slot.publish(s.clone(), pub_with([key("a")], false));
    slot.publish(s, pub_with([key("b")], false));
    let taken = slot.try_take().expect("published model");
    let mut dirty = taken.value.sessions_dirty;
    dirty.sort_by_key(|key| key.session.to_string());
    assert_eq!(dirty, vec![key("a"), key("b")]);
    assert!(!taken.value.sessions_reset);
    assert!(slot.try_take().is_none());
}

#[test]
fn a_new_request_clears_dirty_keys_even_without_a_callers_reset() {
    let slot = SessionsSlot::new(Arc::new(Notify::new()));
    slot.publish(
        ScopeStamp {
            request: 1,
            service: None,
            workspace: None,
        },
        pub_with([key("old")], false),
    );
    slot.publish(
        ScopeStamp {
            request: 2,
            service: None,
            workspace: None,
        },
        pub_with([key("new")], false),
    );
    let taken = slot.try_take().expect("published model");
    assert_eq!(taken.value.sessions_dirty, vec![key("new")]);
    assert!(taken.value.sessions_reset);
}

#[test]
fn service_or_workspace_replacement_clears_dirty_keys() {
    let slot = SessionsSlot::new(Arc::new(Notify::new()));
    slot.publish(scope(1, "first", 1), pub_with([key("old")], false));
    slot.publish(scope(1, "second", 2), pub_with([key("new")], false));
    let taken = slot.try_take().expect("published model");
    assert_eq!(taken.value.sessions_dirty, vec![key("new")]);
    assert!(taken.value.sessions_reset);
}

#[test]
fn replacement_scope_discards_keys_from_the_previous_scope() {
    let slot = SessionsSlot::new(Arc::new(Notify::new()));
    slot.publish(
        ScopeStamp {
            request: 1,
            service: None,
            workspace: None,
        },
        pub_with([key("old")], false),
    );
    slot.publish(
        ScopeStamp {
            request: 2,
            service: None,
            workspace: None,
        },
        pub_with([key("new")], true),
    );
    let taken = slot.try_take().expect("published model");
    assert_eq!(taken.value.sessions_dirty, vec![key("new")]);
    assert!(taken.value.sessions_reset);
}

#[test]
fn sessions_window_state_registers_plugin_id_and_unblocked_default() {
    let runtime = nsh_core::element::reactive::Runtime::default();
    let _entered = runtime.enter();
    let (owner, ()) = nsh_core::element::reactive::create_root(|| {
        let state = SessionsWindowState::new(None);
        assert_eq!(state.id(), "sessions");
        assert!(!state.blocks_navigation());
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
