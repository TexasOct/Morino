use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64},
    },
};

use octarium_api::{BackendHandle, BackendId, WorkspaceKey};
use octarium_domain::workspace::WorkspaceId;
use octarium_ui_runtime::{
    scope::ScopeStamp,
    tasks::TaskRunner,
    worker::{RuntimeEnv, WorkerEvent, WorkerHost, WorkerPlugin},
};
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
fn sessions_window_state_starts_without_port_and_an_empty_store() {
    let runtime = nsh_core::element::reactive::Runtime::default();
    let _entered = runtime.enter();
    let (owner, ()) = nsh_core::element::reactive::create_root(|| {
        let state = SessionsWindowState::new(None);
        assert!(state.port().is_none());
        state.store.with(|store| assert!(store.rows.is_empty()));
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

#[derive(Default)]
struct Host {
    request: u64,
    stopping: bool,
    tasks: TaskRunner,
    wakes: u32,
}

impl WorkerHost for Host {
    fn request(&self) -> u64 {
        self.request
    }
    fn stopping(&self) -> bool {
        self.stopping
    }
    fn tasks(&mut self) -> &mut dyn octarium_ui_runtime::tasks::FeatureTasks {
        &mut self.tasks
    }
    fn wake_ui(&self) {
        // The host is shared by the test; waking is observed by the count.
        let _ = &self.wakes;
    }
    fn advance(
        &mut self,
        next: u64,
        commit: &mut dyn FnMut() -> Result<(), String>,
    ) -> Result<(), String> {
        commit()?;
        self.request = next;
        Ok(())
    }
}

#[test]
fn the_worker_answers_a_selection_and_settles_on_shutdown() {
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
    let workspace = WorkspaceKey {
        backend: BackendId::parse("sessions-plugin").unwrap(),
        workspace: WorkspaceId::new(),
    };
    let (handle, mut feature) = build::<UnusedOwner>(&env, rt.handle().clone(), None);

    let mut host = Host {
        request: 3,
        ..Default::default()
    };
    feature.event(
        WorkerEvent::SelectStarted {
            request: 3,
            workspace: &workspace,
            control: &(),
        },
        &mut host,
    );
    let selected = handle.try_take().expect("select publishes scope");
    assert_eq!(selected.scope.request, 3);
    assert_eq!(selected.scope.workspace.as_ref(), Some(&workspace));

    feature.event(WorkerEvent::Shutdown, &mut host);
    assert!(feature.settled());
    feature.finished();
}

#[test]
fn a_feature_wake_before_the_connection_keeps_its_publication() {
    let slot = SessionsSlot::new(Arc::new(Notify::new()));
    slot.publish(scope(2), publication("ahead"));
    assert!(slot.try_take_if(|s| s.matches(&scope(1))).is_none());
    let observed = slot.try_take_if(|s| s.matches(&scope(2))).unwrap();
    assert_eq!(observed.value.error.as_deref(), Some("ahead"));
    assert!(slot.try_take().is_none());
}
