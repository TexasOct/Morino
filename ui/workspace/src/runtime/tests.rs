use octarium_domain::workspace::WorkspaceNaming;

use super::*;
use crate::registry::rename::Outcome;

#[derive(Clone)]
struct DummyObs;

impl OriginalObservation for DummyObs {
    async fn inspect(&self) -> Outcome {
        Outcome::Pending
    }
}

struct DummyPrepared;

impl PreparedRename for DummyPrepared {
    type Observation = DummyObs;

    fn observation(&self) -> Self::Observation {
        DummyObs
    }

    async fn execute(self) -> Outcome {
        Outcome::Pending
    }
}

fn test_env() -> RuntimeEnv {
    RuntimeEnv {
        request: Arc::new(AtomicU64::new(1)),
        stop: Arc::new(AtomicBool::new(false)),
        worker_notify: Arc::new(Notify::new()),
        ui_wake: Arc::new(Notify::new()),
        client_directory: std::path::PathBuf::new(),
    }
}

#[test]
fn enqueue_and_refuse_all_settles_pending_draft_and_rename() {
    let env = test_env();
    let (handle, mut runtime) =
        WorkspaceRuntime::<DummyObs>::install(&env, WorkspaceWorkers::default());
    let service = ServiceId {
        backend: BackendId::parse("ws-runtime-test").unwrap(),
        epoch: 1,
    };
    let project = ProjectId::from_persisted_path(std::path::Path::new("/tmp/ws-proj")).unwrap();
    let workspace = WorkspaceKey {
        backend: service.backend.clone(),
        workspace: octarium_domain::workspace::WorkspaceId::parse("one").unwrap(),
    };

    let create = handle
        .create_workspace(1, service.clone(), project.clone(), "Title".into(), None)
        .unwrap();
    let draft = handle
        .discover_draft_settings(
            service.backend.clone(),
            service.clone(),
            1,
            project.as_path().to_path_buf(),
            None,
        )
        .unwrap();
    let ticket = handle
        .rename_workspace(
            WorkspaceCapture {
                request: 1,
                service,
                workspace,
                naming: WorkspaceNaming::legacy_preserved(),
            },
            "Renamed".into(),
        )
        .unwrap();

    runtime.refuse_all();

    assert!(create.lock_or_recover().as_ref().unwrap().is_err());
    assert!(draft.lock_or_recover().as_ref().unwrap().result.is_err());
    assert!(matches!(ticket.phase(), RenamePhase::Failed(_)));

    let _ = std::mem::size_of::<DummyPrepared>();
}
