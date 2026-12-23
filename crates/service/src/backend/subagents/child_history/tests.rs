use std::{collections::VecDeque, fs::File, io::Write, sync::Mutex};

use octarium_agent_protocol::{
    AgentCatalog, AgentCatalogError, CapturedHistory, ModelCatalog, NativeSessionRef, SavedOpening,
    SavedSession,
};
use octarium_domain::workspace::WorkspaceId;
use octarium_pi as pi;
use serde_json::{Value, json};

use super::*;

// Most fixtures exercise legacy follow-current semantics; explicit attempt tests
// call the production reader with a pinned execution leaf below.
fn read_child(
    catalog: &dyn AgentCatalog,
    root: &Path,
    workspace: &WorkspaceId,
    path: &Path,
    session: &SessionId,
) -> Result<HistoryBatch, String> {
    super::read_child(catalog, root, workspace, path, session, None)
}

#[test]
fn failed_attempt_history_stays_pinned_after_resume_and_waits_for_final_commit() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("shared.jsonl");
    let workspace = WorkspaceId::new();
    let session = SessionId("child".into());
    let mut file = File::create(&path).unwrap();
    writeln!(
        file,
        "{}",
        json!({"type":"session","version":3,"id":"child","cwd":dir.path()})
    )
    .unwrap();
    writeln!(file, "{}", record(0)).unwrap();
    assert!(
        super::read_child(
            &pi::agent::catalog::PiCatalog::default(),
            dir.path(),
            &workspace,
            &path,
            &session,
            Some("m1")
        )
        .is_err(),
        "final receipt may precede the disk commit"
    );
    writeln!(file, "{}", record(1)).unwrap();
    let original = super::read_child(
        &pi::agent::catalog::PiCatalog::default(),
        dir.path(),
        &workspace,
        &path,
        &session,
        Some("m1"),
    )
    .unwrap();
    writeln!(file, "{}", record(2)).unwrap();
    let after_resume = super::read_child(
        &pi::agent::catalog::PiCatalog::default(),
        dir.path(),
        &workspace,
        &path,
        &session,
        Some("m1"),
    )
    .unwrap();
    assert_eq!(after_resume, original);
    assert_eq!(after_resume.leaf_id.as_deref(), Some("m1"));
    let resumed = super::read_child(
        &pi::agent::catalog::PiCatalog::default(),
        dir.path(),
        &workspace,
        &path,
        &session,
        Some("m2"),
    )
    .unwrap();
    assert_eq!(resumed.entries.len(), 3);
    assert_eq!(resumed.leaf_id.as_deref(), Some("m2"));
}

fn record(index: usize) -> Value {
    json!({"type":"message","id":format!("m{index}"),"parentId": index.checked_sub(1).map(|n|format!("m{n}")),"message":{"role":"user","content":[{"type":"text","text":"x".repeat(2048)}]}})
}
#[test]
fn complete_child_history_exceeds_wire_tail_and_tracks_append_with_original_ids() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("exact.jsonl");
    let mut file = File::create(&path).unwrap();
    writeln!(
        file,
        "{}",
        json!({"type":"session","version":3,"id":"child","cwd":dir.path()})
    )
    .unwrap();
    for n in 0..300 {
        writeln!(file, "{}", record(n)).unwrap();
    }
    assert!(file.metadata().unwrap().len() > 256 * 1024);
    let workspace = WorkspaceId::new();
    let first = read_child(
        &pi::agent::catalog::PiCatalog::default(),
        dir.path(),
        &workspace,
        &path,
        &SessionId("child".into()),
    )
    .unwrap();
    assert_eq!(first.entries.len(), 300);
    assert_eq!(first.entries[0].meta.id.as_deref(), Some("m0"));
    writeln!(file, "{}", record(300)).unwrap();
    let next = read_child(
        &pi::agent::catalog::PiCatalog::default(),
        dir.path(),
        &workspace,
        &path,
        &SessionId("child".into()),
    )
    .unwrap();
    assert_eq!(next.entries.len(), 301);
    assert_eq!(next.leaf_id.as_deref(), Some("m300"));
    assert_eq!(&next.entries[..300], first.entries.as_slice());
    assert!(
        read_child(
            &pi::agent::catalog::PiCatalog::default(),
            dir.path(),
            &workspace,
            &path,
            &SessionId("foreign".into())
        )
        .is_err()
    );
    // Partial append fails closed; callers keep the last successful batch.
    write!(file, "{{").unwrap();
    assert!(
        read_child(
            &pi::agent::catalog::PiCatalog::default(),
            dir.path(),
            &workspace,
            &path,
            &SessionId("child".into())
        )
        .is_err()
    );
    assert_eq!(next.entries.len(), 301);
}
#[test]
fn child_history_refuses_outside_and_symlink_sources() {
    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let path = outside.path().join("child.jsonl");
    std::fs::write(&path, "{}").unwrap();
    let workspace = WorkspaceId::new();
    assert!(
        read_child(
            &pi::agent::catalog::PiCatalog::default(),
            root.path(),
            &workspace,
            &path,
            &SessionId("child".into())
        )
        .is_err()
    );
    #[cfg(unix)]
    {
        let link = root.path().join("link.jsonl");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert!(
            read_child(
                &pi::agent::catalog::PiCatalog::default(),
                root.path(),
                &workspace,
                &link,
                &SessionId("child".into())
            )
            .is_err()
        );
    }
}

fn pending(path: PathBuf) -> Pending {
    use octarium_api::identity::{BackendId, ServiceId, SessionKey, WorkspaceKey};
    let backend = BackendId::parse("child-history-test").unwrap();
    let owner = SessionId("owner".into());
    Pending {
        owner: owner.clone(),
        serial: 1,
        source: json!({"history":{"sessionFile":path,"error":"producer evidence"}}).to_string(),
        lease: RuntimeLease {
            service: ServiceId {
                backend: backend.clone(),
                epoch: 1,
            },
            session: SessionKey {
                workspace: WorkspaceKey {
                    backend,
                    workspace: WorkspaceId::new(),
                },
                session: owner,
            },
            generation: 1,
        },
        request: SubagentInspectionRequest::Observation(
            pi::protocol::subagents::observation::new_inspection_request(
                serde_json::from_value(json!({"ownerSessionUuid":"owner","providerId":"pi-subagents","runId":"run","nodeId":"child","epoch":"epoch"})).unwrap(),
                100,
            ).unwrap(),
        ),
        session: SessionId("child".into()),
        execution_leaf: None,
        watch: HistoryWatch::new(&path),
        path,
        batch: None,
        read_error: None,
        producer_error: Some("producer evidence".into()),
    }
}

#[test]
fn corrupt_native_records_partial_tail_foreign_replacement_and_repair_keep_last_good() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("exact.jsonl");
    let header = format!(
        "{}\n",
        json!({"type":"session","version":3,"id":"child","cwd":dir.path()})
    );
    let content = format!("{header}{}\n", record(0));
    std::fs::write(&path, &content).unwrap();
    let mut p = pending(path.clone());
    let original_source = p.source.clone();
    let mut history = None;
    let mut evidence = Some(serde_json::from_value::<ChildSessionHistory>(json!({
        "version":1,"sessionId":"child","leafId":null,"entries":[],
        "truncated":{"earlier":true,"oversizedRecords":0,"malformedRecords":0,"partialRecords":0}
    })).unwrap());
    p.complete(read_child(
        &pi::agent::catalog::PiCatalog::default(),
        dir.path(),
        &p.lease.session.workspace.workspace,
        &path,
        &p.session,
    ));
    assert!(p.project(&mut history, &mut evidence));
    let good = history.clone();
    assert_eq!(good.as_ref().unwrap().entries.len(), 1);
    assert_eq!(
        evidence.as_ref().unwrap().error.as_deref(),
        Some("producer evidence")
    );
    for bad in [
        format!("{content}{{"),
        "{\"type\":\"session\",\"version\":3,\"id\":\"foreign\",\"cwd\":\"/\"}\n".to_owned(),
        format!(
            "{header}{}\n",
            json!({"type":"message","id":"bad","parentId":123,"message":{"role":"user","content":"must not replace last good"}})
        ),
        format!(
            "{header}{}\n",
            json!({"type":"message","id":"bad","message":{"role":"user","content":"missing parent"}})
        ),
        format!(
            "{header}{}\n",
            json!({"type":"message","id":"x".repeat(257),"parentId":null,"message":{"role":"user","content":"oversized ID"}})
        ),
        format!(
            "{header}{}\n",
            json!({"type":"message","id":"bad","parentId":"x".repeat(257),"message":{"role":"user","content":"oversized parent"}})
        ),
        format!(
            "{header}{}\n",
            json!({"type":"","id":"bad","parentId":null,"message":{"role":"user","content":"empty type"}})
        ),
    ] {
        std::fs::write(&path, bad).unwrap();
        p.complete(read_child(
            &pi::agent::catalog::PiCatalog::default(),
            dir.path(),
            &p.lease.session.workspace.workspace,
            &path,
            &p.session,
        ));
        p.project(&mut history, &mut evidence);
        assert_eq!(history, good);
        let error = evidence.as_ref().unwrap().error.as_ref().unwrap();
        assert!(error.contains("producer evidence"));
        assert!(error.contains("Child history read failed"));
    }
    std::fs::remove_file(&path).unwrap();
    p.complete(read_child(
        &pi::agent::catalog::PiCatalog::default(),
        dir.path(),
        &p.lease.session.workspace.workspace,
        &path,
        &p.session,
    ));
    p.project(&mut history, &mut evidence);
    assert_eq!(history, good);
    std::fs::write(&path, format!("{content}{}\n", record(1))).unwrap();
    p.complete(read_child(
        &pi::agent::catalog::PiCatalog::default(),
        dir.path(),
        &p.lease.session.workspace.workspace,
        &path,
        &p.session,
    ));
    assert!(p.project(&mut history, &mut evidence));
    assert_eq!(history.as_ref().unwrap().entries.len(), 2);
    assert_eq!(
        evidence.as_ref().unwrap().error.as_deref(),
        Some("producer evidence")
    );
    assert_eq!(p.source, original_source);
    assert!(
        !p.project(&mut history, &mut evidence),
        "unchanged batches/errors must not republish"
    );
}

#[test]
fn watcher_registration_failure_is_projected_and_manual_refresh_retries() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("not-created/child.jsonl");
    let p = pending(path.clone());
    let mut history = None;
    let mut evidence = Some(serde_json::from_value::<ChildSessionHistory>(json!({
        "version":1,"sessionId":"child","leafId":null,"entries":[],
        "truncated":{"earlier":false,"oversizedRecords":0,"malformedRecords":0,"partialRecords":0}
    })).unwrap());
    assert!(p.project(&mut history, &mut evidence));
    assert!(
        evidence
            .as_ref()
            .unwrap()
            .error
            .as_ref()
            .unwrap()
            .contains("monitoring unavailable")
    );
    std::fs::create_dir(path.parent().unwrap()).unwrap();
    let mut refreshed = pending(path);
    assert!(refreshed.watch.failure().is_none());
    assert!(
        refreshed.watch.begin_read(),
        "explicit refresh always reconciles after new registration"
    );
    assert!(refreshed.project(&mut history, &mut evidence));
    assert_eq!(
        evidence.as_ref().unwrap().error.as_deref(),
        Some("producer evidence")
    );
}

fn retained_batch(id: &str, text_len: usize) -> RetainedBatch {
    let fixture = pending(PathBuf::from(format!("/synthetic/{id}.jsonl")));
    let batch = pi::history::entry::decode_history_batch(json!({
        "leafId": id,
        "entries": [{
            "type": "message",
            "id": id,
            "parentId": null,
            "message": {"role": "assistant", "content": "x".repeat(text_len)}
        }]
    }));
    let bytes = retained_bytes(&batch);
    RetainedBatch {
        lease: fixture.lease,
        target: fixture.request.target(),
        path: fixture.path,
        session: fixture.session,
        execution_leaf: None,
        batch,
        bytes,
    }
}

#[test]
fn retained_bytes_track_payload_size_without_allocating_through_debug() {
    let small = retained_batch("small", 16);
    let large = retained_batch("large", 8_192);
    assert!(large.bytes > small.bytes + 8_000);
    let empty = pi::history::entry::decode_history_batch(json!({"entries": []}));
    assert!(retained_bytes(&empty) < small.bytes);
}

#[test]
fn retained_batches_evict_oldest_to_stay_within_the_byte_budget() {
    let mut retained = VecDeque::new();
    for index in 0..6 {
        retain_child_batch(
            &mut retained,
            retained_batch(&format!("b{index}"), 2_000),
            // Roughly two captures fit; the exact estimate is content dependent.
            12_000,
        );
    }
    let total: usize = retained.iter().map(|r| r.bytes).sum();
    assert!(total <= 12_000, "retained bytes {total} exceed the budget");
    assert!(retained.len() < 6, "older captures are evicted by bytes");
    assert_ne!(
        retained.front().unwrap().batch.leaf_id.as_deref(),
        Some("b0"),
        "eviction is oldest-first"
    );
    assert_eq!(
        retained.back().unwrap().batch.leaf_id.as_deref(),
        Some("b5"),
        "the capture just retained survives eviction"
    );
}

#[test]
fn a_single_capture_over_the_byte_budget_is_still_retained() {
    let mut retained = VecDeque::new();
    let batch = retained_batch("only", 8_192);
    let bytes = batch.bytes;
    retain_child_batch(&mut retained, batch, 1_024);
    assert_eq!(retained.len(), 1, "the newest capture is never dropped");
    assert!(bytes > 1_024);
    assert_eq!(
        retained.front().unwrap().batch.leaf_id.as_deref(),
        Some("only")
    );
}

#[test]
fn retained_batches_still_apply_the_per_session_count_limit() {
    let mut retained = VecDeque::new();
    for index in 0..12 {
        // Same lease/session, distinct retrieval path: identity keys differ, so
        // only the per-session count limit can evict here.
        retain_child_batch(
            &mut retained,
            retained_batch(&format!("n{index}"), 64),
            usize::MAX,
        );
    }
    assert_eq!(retained.len(), 8);
}

/// A neutral adapter records the exact verified capture and explicitly refuses
/// boundaries it cannot implement. It never invokes the Pi decoder.
type BoundaryCapture = (SessionId, NativeSessionRef, Vec<u8>, Option<String>);
#[derive(Default)]
struct BoundaryRefusingCatalog {
    captured: Mutex<Option<BoundaryCapture>>,
}
impl AgentCatalog for BoundaryRefusingCatalog {
    fn storage_root(&self, _: &Path) -> Result<PathBuf, AgentCatalogError> {
        Err(AgentCatalogError::Unsupported)
    }
    fn saved_sessions(&self, _: &Path, _: &Path) -> Result<Vec<SavedSession>, AgentCatalogError> {
        Err(AgentCatalogError::Unsupported)
    }
    fn open_saved(
        &self,
        _: &Path,
        _: &SessionId,
        _: &NativeSessionRef,
    ) -> Result<SavedOpening, AgentCatalogError> {
        Err(AgentCatalogError::Unsupported)
    }
    fn model_catalog(&self, _: &Path) -> Result<ModelCatalog, AgentCatalogError> {
        Err(AgentCatalogError::Unsupported)
    }
    fn read_captured(
        &self,
        _: &Path,
        _: &SessionId,
        _: &NativeSessionRef,
        _: &[u8],
    ) -> Result<CapturedHistory, AgentCatalogError> {
        Err(AgentCatalogError::Unsupported)
    }
    fn native_ref(&self, _: &Path, path: &Path) -> Option<NativeSessionRef> {
        Some(NativeSessionRef::file(path))
    }
    fn read_child_history(
        &self,
        expected: &SessionId,
        native: &NativeSessionRef,
        bytes: &[u8],
        leaf: Option<&str>,
    ) -> Result<HistoryBatch, AgentCatalogError> {
        *self.captured.lock().unwrap() = Some((
            expected.clone(),
            native.clone(),
            bytes.to_vec(),
            leaf.map(str::to_owned),
        ));
        if leaf.is_some() {
            return Err(AgentCatalogError::Unsupported);
        }
        Ok(HistoryBatch {
            entries: vec![],
            leaf_id: None,
            usage: None,
            hooks: vec![],
            hook_retention: None,
        })
    }
}

#[test]
fn captured_catalog_receives_exact_boundary_and_unsupported_is_not_silently_follow_current() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("neutral.capture");
    let bytes = b"opaque adapter source\n";
    std::fs::write(&path, bytes).unwrap();
    let catalog = BoundaryRefusingCatalog::default();
    let workspace = WorkspaceId::new();
    let session = SessionId::new("neutral child");
    for leaf in [None, Some("exact attempt A"), Some("exact attempt B")] {
        let result = super::read_child(&catalog, dir.path(), &workspace, &path, &session, leaf);
        assert_eq!(result.is_ok(), leaf.is_none());
        let captured = catalog.captured.lock().unwrap().take().unwrap();
        assert_eq!(captured.0, session);
        assert_eq!(
            captured.1.as_file(),
            Some(std::fs::canonicalize(&path).unwrap().as_path())
        );
        assert_eq!(captured.2, bytes);
        assert_eq!(captured.3.as_deref(), leaf);
    }
}

#[test]
fn pinned_capture_malformed_ancestry_keeps_last_good_and_independent_producer_error() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("pinned.jsonl");
    let header = format!(
        "{}\n",
        json!({"type":"session","version":3,"id":"child","cwd":dir.path()})
    );
    let good_records = format!("{}\n{}\n", record(0), record(1));
    std::fs::write(&path, format!("{header}{good_records}")).unwrap();
    let mut p = pending(path.clone());
    p.execution_leaf = Some("m1".into());
    let catalog = pi::agent::catalog::PiCatalog::default();
    let read = || {
        super::read_child(
            &catalog,
            dir.path(),
            &p.lease.session.workspace.workspace,
            &path,
            &p.session,
            p.execution_leaf.as_deref(),
        )
    };
    let good = read().unwrap();
    // Pin the retained reader too; failed native reads must never clear producer diagnostics.
    let mut evidence = Some(serde_json::from_value::<ChildSessionHistory>(json!({"version":1,"entries":[],"truncated":{"earlier":true,"oversizedRecords":0,"malformedRecords":0,"partialRecords":0}})).unwrap());
    let mut projected = None;
    p.complete(Ok(good.clone()));
    p.project(&mut projected, &mut evidence);
    for records in [
        format!("{}\n", record(0)),
        format!(
            "{}\n{}\n",
            record(0),
            json!({"type":"message","id":"m1","parentId":123})
        ),
        format!("{good_records}{}\n", record(1)),
        format!(
            "{}\n",
            json!({"type":"message","id":"m1","parentId":"missing"})
        ),
        format!("{}\n", json!({"type":"message","id":"m1","parentId":"m1"})),
        format!(
            "{good_records}{}\n",
            json!({"type":"message","id":"abandoned","parentId":123})
        ),
    ] {
        std::fs::write(&path, format!("{header}{records}")).unwrap();
        p.complete(super::read_child(
            &catalog,
            dir.path(),
            &p.lease.session.workspace.workspace,
            &path,
            &p.session,
            p.execution_leaf.as_deref(),
        ));
        p.project(&mut projected, &mut evidence);
        assert_eq!(projected.as_ref(), Some(&good));
        let error = evidence.as_ref().unwrap().error.as_ref().unwrap();
        assert!(error.contains("producer evidence"));
        assert!(error.contains("Child history read failed"));
    }
    std::fs::write(&path, format!("{header}{good_records}{}\n", record(2))).unwrap();
    p.complete(super::read_child(
        &catalog,
        dir.path(),
        &p.lease.session.workspace.workspace,
        &path,
        &p.session,
        p.execution_leaf.as_deref(),
    ));
    p.project(&mut projected, &mut evidence);
    assert_eq!(
        projected.as_ref(),
        Some(&good),
        "successor cannot extend attempt"
    );
    assert_eq!(
        evidence.unwrap().error.as_deref(),
        Some("producer evidence")
    );
}
