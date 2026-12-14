use crate::persistence::ClientPreferences;

mod client_finalization;
mod retirement;

// Local stand-in for the backend's desktop activation helper: publish a fresh
// generation for a test-owned metadata directory.
fn activate_test_store(
    metadata: &crate::persistence::UiMetadataStore,
    drafts: &crate::persistence::DraftStore,
) -> String {
    let paths = crate::persistence::paths_for_metadata_store(metadata);
    crate::persistence::migrate(crate::persistence::MigrationRequest {
        metadata_store: metadata,
        draft_store: drafts,
        paths: paths.clone(),
        generation: "gen-coordinator-test".into(),
        backend_id: octarium_api::BackendId::parse("local-coordinator-test").unwrap(),
    })
    .unwrap();
    crate::persistence::load_activation(&paths)
        .unwrap()
        .unwrap()
        .generation
}

// Records dropped by the non-blocking log sink, as opposed to records removed
// by a semantic filter.
fn log_sink_dropped(health: &serde_json::Value) -> u64 {
    let files = &health["files_json"];
    health["control_dropped"].as_u64().unwrap_or(0)
        + files["contention_dropped"].as_u64().unwrap_or(0)
        + files["queue_dropped"]
            .as_array()
            .map(|levels| levels.iter().filter_map(serde_json::Value::as_u64).sum())
            .unwrap_or(0)
}

#[test]
fn logging_preferences_are_actual_receipts_with_writer_identity_patch_fields_and_no_poll_duplicates()
 {
    use super::*;
    let root = tempfile::tempdir().unwrap();
    let logs = tempfile::tempdir().unwrap();
    let metadata = UiMetadataStore::new(root.path().join("PRIVATE_PATH_SENTINEL.json"));
    let drafts = crate::persistence::DraftStore::for_metadata_path(metadata.path());
    let generation = activate_test_store(&metadata, &drafts);
    let store = crate::persistence::open_paired_client_store(
        crate::persistence::paths_for_metadata_store(&metadata),
        &generation,
    );
    let guard = octarium_logging::start(
        octarium_logging::LoggingOptions::new()
            .with_directory(logs.path())
            .unwrap()
            .with_filter("octarium=debug")
            .unwrap()
            .with_stderr(false),
    )
    .unwrap();
    let logger = guard.logger();
    let directory = logger.directory().unwrap().to_path_buf();
    let mut writer = ClientPreferenceCoordinator::new(store);
    writer.set_logger(Some(logger.clone()));
    let revision = writer
        .schedule(ClientPreferences::new(
            Default::default(),
            Default::default(),
            None,
        ))
        .unwrap();
    writer.flush(Duration::from_secs(2)).unwrap();
    for _ in 0..10 {
        let _ = writer.try_recv();
    }
    writer.flush(Duration::from_secs(2)).unwrap();
    writer.shutdown(Duration::from_secs(2)).unwrap();
    assert_eq!(logger.health().invalid_fields(), 0);
    assert!(guard.shutdown(Duration::from_millis(500)).is_completed());
    let mut records = Vec::new();
    for entry in std::fs::read_dir(directory).unwrap().flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|e| e == "log" || e == "jsonl") {
            let text = std::fs::read_to_string(&path).unwrap();
            assert!(!text.contains("PRIVATE_"));
            if path.extension().unwrap() == "jsonl" {
                records.extend(
                    text.lines()
                        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap()),
                );
            }
        }
    }
    let writes: Vec<_> = records
        .iter()
        .filter(|r| r["event"] == "persistence.preferences.flushed")
        .collect();
    assert_eq!(writes.len(), 1);
    assert!(writes[0]["context"]["operation_id"].is_string());
    assert_eq!(writes[0]["fields"]["revision"], revision);
    assert_eq!(writes[0]["fields"]["preferences_present"], true);
    assert_eq!(writes[0]["fields"]["snapshot_count"], 0);
}

#[test]
fn original_writer_receipts_keep_identity_through_finalization_at_same_revision() {
    use super::*;
    let logs = tempfile::tempdir().unwrap();
    let guard = octarium_logging::start(
        octarium_logging::LoggingOptions::new()
            .with_directory(logs.path())
            .unwrap()
            .with_filter("octarium=debug")
            .unwrap()
            .with_stderr(false),
    )
    .unwrap();
    let logger = guard.logger();
    let directory = logger.directory().unwrap().to_path_buf();
    let mut originals = Vec::new();
    let mut roots = Vec::new();
    for _ in 0..2 {
        let root = tempfile::tempdir().unwrap();
        let metadata = UiMetadataStore::new(root.path().join("metadata.json"));
        let drafts = crate::persistence::DraftStore::for_metadata_path(metadata.path());
        let generation = activate_test_store(&metadata, &drafts);
        let mut writer =
            ClientPreferenceCoordinator::new(crate::persistence::open_paired_client_store(
                crate::persistence::paths_for_metadata_store(&metadata),
                &generation,
            ));
        writer.set_logger(Some(logger.clone()));
        let revision = writer
            .schedule(ClientPreferences::new(
                Default::default(),
                Default::default(),
                None,
            ))
            .unwrap();
        assert_eq!(revision, 1);
        writer.flush(Duration::from_secs(2)).unwrap();
        let context = writer.logger.lock().unwrap().context(&logger);
        originals.push(serde_json::to_value(context).unwrap());
        let mut finalizer = writer.begin_finalization(Instant::now() + Duration::from_secs(2));
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if let Some(outcome) = finalizer.poll() {
                assert_eq!(
                    outcome,
                    ClientPreferenceFinalizeOutcome::Persisted { revision: 1 }
                );
                break;
            }
            assert!(Instant::now() < deadline);
            thread::yield_now();
        }
        assert!(finalizer.retirement_complete());
        roots.push(root);
    }
    assert_ne!(originals[0], originals[1]);
    assert!(guard.shutdown(Duration::from_millis(500)).is_completed());
    let mut records = Vec::new();
    for entry in std::fs::read_dir(directory).unwrap().flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|e| e == "jsonl") {
            records.extend(
                std::fs::read_to_string(path)
                    .unwrap()
                    .lines()
                    .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap()),
            );
        }
    }
    for context in originals {
        for name in [
            "persistence.preferences.flushed",
            "persistence.writer.finalized",
        ] {
            let matching: Vec<_> = records
                .iter()
                .filter(|r| r["event"] == name && r["context"] == context)
                .collect();
            assert_eq!(
                matching.len(),
                1,
                "{name} must retain original writer context"
            );
            assert_eq!(matching[0]["fields"]["revision"], 1);
        }
    }
}

#[test]
fn captured_removal_snapshot_tracks_success_receipt_only() {
    for fail in [false, true] {
        (0..4)
            .find_map(|_| captured_removal_snapshot_attempt(fail))
            .expect("all fresh removal scenarios lost diagnostic evidence");
    }
}

fn captured_removal_snapshot_attempt(fail: bool) -> Option<()> {
    use super::*;
    use crate::{
        persistence::{CapturedClientWorkspaceRemoval, ClientWorkspaceRemoval},
        workspaces::api::WorkspaceRegistryAdapter,
    };
    {
        let root = tempfile::tempdir().unwrap();
        let logs = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        std::fs::create_dir(&project).unwrap();
        let metadata = UiMetadataStore::new(root.path().join("metadata.json"));
        let drafts = crate::persistence::DraftStore::for_metadata_path(metadata.path());
        let backend = octarium_api::identity::BackendId::parse("PRIVATE_BACKEND_SENTINEL").unwrap();
        let registry = WorkspaceRegistryAdapter::migrate_and_open(
            &metadata,
            &drafts,
            "removal",
            backend.clone(),
        )
        .unwrap();
        registry
            .register_project(project, "PRIVATE_PROJECT_SENTINEL".into(), None)
            .unwrap();
        // Registration leaves the project without a workspace; the guided
        // page's second command seeds the row this removal targets.
        let workspace = octarium_domain::workspace::WorkspaceId::new();
        registry
            .register_workspace(octarium_domain::workspace::WorkspaceDefinition {
                id: workspace.clone(),
                project_id: registry.snapshot().projects[0].id.clone(),
                checkout: None,
                name: "Default".into(),
                session_ids: vec![],
            })
            .unwrap();
        let authority = registry.capture_release_authority().unwrap();
        let mut writer =
            ClientPreferenceCoordinator::new(crate::persistence::open_paired_client_store(
                crate::persistence::paths_for_metadata_store(&metadata),
                "removal",
            ));
        let guard = octarium_logging::start(
            octarium_logging::LoggingOptions::new()
                .with_directory(logs.path())
                .unwrap()
                .with_filter("octarium=debug")
                .unwrap()
                .with_stderr(false),
        )
        .unwrap();
        let logger = guard.logger();
        let directory = logger.directory().unwrap().to_path_buf();
        writer.set_logger(Some(logger.clone()));
        let mut receipt = writer
            .schedule_captured_workspace_removal(CapturedClientWorkspaceRemoval::new(
                ClientWorkspaceRemoval {
                    backend_id: backend,
                    workspaces: vec![workspace],
                    projects: vec![],
                },
                authority,
                if fail {
                    Instant::now()
                } else {
                    Instant::now() + Duration::from_secs(2)
                },
            ))
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        let result = loop {
            if let Some(result) = receipt.try_poll() {
                break result;
            }
            assert!(Instant::now() < deadline);
            thread::yield_now();
        };
        assert_eq!(result.is_err(), fail);
        // Join the original writer before sampling its diagnostic state, so
        // the sample cannot race the removal worker's final log emission.
        writer.shutdown(Duration::from_secs(2)).unwrap();
        writer.log_diagnostic_snapshot(&logger, &Default::default());
        assert_eq!(
            writer.logger.lock().unwrap().persisted_revision,
            if fail { 0 } else { 1 }
        );
        let report = guard.shutdown(Duration::from_millis(500));
        let health = serde_json::to_value(report.health()).unwrap();
        let mut records = Vec::new();
        for entry in std::fs::read_dir(directory).unwrap().flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|e| e == "jsonl") {
                records.extend(
                    std::fs::read_to_string(path)
                        .unwrap()
                        .lines()
                        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap()),
                );
            }
        }
        let snapshots: Vec<_> = records
            .iter()
            .filter(|r| r["event"] == "diagnostic.writer.snapshot")
            .collect();
        if !report.is_completed() || (snapshots.is_empty() && log_sink_dropped(&health) > 0) {
            return None;
        }
        assert_eq!(
            snapshots.len(),
            1,
            "snapshot absence without proven sink loss is a failure"
        );
        let snapshot = snapshots[0];
        assert_eq!(snapshot["fields"]["admitted_revision"], 1);
        assert_eq!(
            snapshot["fields"]["persisted_revision"],
            if fail { 0 } else { 1 }
        );
        assert_eq!(snapshot["fields"]["pending"], fail);
        Some(())
    }
}
