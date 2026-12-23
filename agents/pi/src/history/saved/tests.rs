use octarium_domain::{ConversationState, HistoryApplyMode, SessionId};
use serde_json::{Value, json};

use super::read_saved_history;

#[test]
fn saved_history_retains_all_entries_but_settings_follow_active_ancestry() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("session.jsonl");
    let records = [
        json!({"type":"session","version":3,"id":"s","cwd":"/workspace"}),
        json!({"type":"model_change","id":"a","parentId":null,"provider":"p","modelId":"old"}),
        json!({"type":"thinking_level_change","id":"b","parentId":"a","thinkingLevel":"high"}),
        json!({"type":"message","id":"c","parentId":"b","message":{"role":"user","content":"latest"}}),
        json!({"type":"model_change","id":"discarded","parentId":"c","provider":"p","modelId":"other"}),
        json!({"type":"custom","id":"hidden","parentId":"c","data":{"retained":true}}),
        json!({"type":"future","id":"tail","parentId":"hidden"}),
    ];
    std::fs::write(
        &file,
        records.iter().map(|v| format!("{v}\n")).collect::<String>(),
    )
    .unwrap();
    let saved = read_saved_history(&file, &SessionId::new("s")).unwrap();
    assert_eq!(saved.selection.model.unwrap().id, "old");
    assert_eq!(saved.selection.thinking.unwrap().as_str(), "high");
    let mut state = ConversationState::default();
    state.apply_history_batch(saved.batch, HistoryApplyMode::Full);
    assert_eq!(state.last_entry_id.as_deref(), Some("tail"));
    assert_eq!(state.leaf_id.as_deref(), Some("tail"));
    assert_eq!(state.history_entries.len(), 6);
    assert_eq!(state.hidden_history_entries.len(), 1);
    assert!(read_saved_history(&file, &SessionId::new("wrong")).is_err());
    assert!(read_saved_history(&dir.path().join("missing"), &SessionId::new("s")).is_err());
}

#[test]
fn saved_header_sequences_are_rejected_before_hydration() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("session.jsonl");
    std::fs::write(&file, "[\"session\",\"s\",\"/workspace\",3]\n").unwrap();
    let error = read_saved_history(&file, &SessionId::new("s"))
        .err()
        .expect("sequence header must fail");
    assert!(
        error
            .to_string()
            .contains("Pi session header does not match")
    );
}

#[test]
fn saved_candidates_keep_the_physical_answer_and_preceding_marker_until_catalog_resolution() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("session.jsonl");
    let mut records = vec![
        json!({"type":"session","version":3,"id":"s","cwd":"/workspace"}),
        json!({"type":"model_change","id":"marker","parentId":null,"provider":"router","modelId":"auto"}),
    ];
    let read = |records: &[Value]| {
        std::fs::write(
            &file,
            records.iter().map(|v| format!("{v}\n")).collect::<String>(),
        )
        .unwrap();
        read_saved_history(&file, &SessionId::new("s"))
            .unwrap()
            .selection
    };
    assert!(!read(&records).has_messages);
    records.push(json!({"type":"message","id":"answer","parentId":"marker","message":{"role":"assistant","api":"physical","provider":"p","model":"a","content":[]}}));
    let selection = read(&records);
    assert!(selection.has_messages);
    assert_eq!(selection.model.unwrap().id, "a");
    assert_eq!(selection.preceding_model_change.unwrap().id, "auto");
    records.push(json!({"type":"message","id":"virtual","parentId":"answer","message":{"role":"assistant","api":"pi-virtual","provider":"router","model":"ignored","content":[]}}));
    assert_eq!(read(&records).model.unwrap().id, "a");
    records.push(
        json!({"type":"model_change","id":"new","parentId":"virtual","provider":"p","modelId":"b"}),
    );
    let selection = read(&records);
    assert_eq!(selection.model.unwrap().id, "b");
    assert!(selection.preceding_model_change.is_none());
}

#[test]
fn saved_snapshot_uses_captured_records_after_the_source_is_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("session.jsonl");
    let records = [
        json!({"type":"session","version":3,"id":"s","cwd":"/workspace"}),
        json!({"type":"model_change","id":"marker","parentId":null,"provider":"router","modelId":"auto"}),
        json!({"type":"thinking_level_change","id":"thinking","parentId":"marker","thinkingLevel":"high"}),
        json!({"type":"message","id":"question","parentId":"thinking","message":{"role":"user","content":"First exact message\nnext line 🦀"}}),
        json!({"type":"model_change","id":"discarded","parentId":"question","provider":"p","modelId":"discarded"}),
        json!({"type":"message","id":"answer","parentId":"question","message":{"role":"assistant","api":"physical","provider":"p","model":"a","content":[]}}),
        json!({"type":"future-kind","id":"tail","parentId":"answer","unknown":{"nested":[true,"原始"]}}),
    ];
    let bytes = records
        .iter()
        .map(|record| format!("{record}\n"))
        .collect::<String>()
        .into_bytes();
    std::fs::write(&file, &bytes).unwrap();
    let saved = read_saved_history(&file, &SessionId::new("s")).unwrap();
    let replacement = b"source replaced after capture\n";
    std::fs::write(&file, replacement).unwrap();
    let names_before = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect::<Vec<_>>();
    let snapshot = super::read_saved_history_snapshot(&file, &SessionId::new("s"), &bytes).unwrap();
    assert_eq!(snapshot.batch, saved.batch);
    assert_eq!(snapshot.selection, saved.selection);
    assert_eq!(snapshot.batch.leaf_id.as_deref(), Some("tail"));
    assert_eq!(
        snapshot
            .batch
            .entries
            .iter()
            .map(|entry| entry.meta.raw.clone())
            .collect::<Vec<_>>(),
        records[1..]
    );
    assert_eq!(snapshot.selection.model.unwrap().id, "a");
    assert_eq!(
        snapshot.selection.preceding_model_change.unwrap().id,
        "auto"
    );
    assert_eq!(snapshot.selection.thinking.unwrap().as_str(), "high");
    assert!(snapshot.selection.has_messages);
    assert!(snapshot.observation.snapshot.is_none());
    assert!(!snapshot.observation.connected);
    assert_eq!(std::fs::read(&file).unwrap(), replacement);
    assert_eq!(
        std::fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect::<Vec<_>>(),
        names_before
    );
}

#[test]
fn saved_snapshot_rejects_legacy_without_opening_the_history_source() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("missing-session.jsonl");
    for version in [None, Some(2)] {
        let mut header = json!({"type":"session","id":"s","cwd":"/workspace"});
        if let Some(version) = version {
            header["version"] = json!(version);
        }
        let bytes = format!("{header}\n");
        let error =
            super::read_saved_history_snapshot(&file, &SessionId::new("s"), bytes.as_bytes())
                .err()
                .expect("legacy snapshots require a read-only normalizer");
        assert_eq!(
            error.to_string(),
            "Read-only saved-history snapshots require version 3 or later"
        );
        assert!(!file.exists());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }
}

#[test]
fn pinned_hydration_uses_the_same_ancestry_for_history_and_recorded_selection() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("captured.jsonl");
    let records = vec![
        json!({"type":"model_change","id":"model-A","parentId":null,"provider":"p","modelId":"A"}),
        json!({"type":"thinking_level_change","id":"thinking-A","parentId":"model-A","thinkingLevel":"high"}),
        json!({"type":"message","id":"A","parentId":"thinking-A","message":{"role":"assistant","provider":"p","model":"physical-A","api":"physical","content":"attempt A"}}),
        json!({"type":"model_change","id":"model-B","parentId":"A","provider":"p","modelId":"B"}),
        json!({"type":"thinking_level_change","id":"B","parentId":"model-B","thinkingLevel":"low"}),
    ];
    let id = SessionId::new("child");
    let original = super::hydrate_records(&path, &id, records.clone(), Some("A")).unwrap();
    assert_eq!(original.batch.leaf_id.as_deref(), Some("A"));
    assert_eq!(original.selection.model.unwrap().id, "physical-A");
    assert_eq!(original.selection.preceding_model_change.unwrap().id, "A");
    assert_eq!(original.selection.thinking.unwrap().as_str(), "high");
    let resumed = super::hydrate_records(&path, &id, records.clone(), None).unwrap();
    assert_eq!(resumed.batch.leaf_id.as_deref(), Some("B"));
    assert_eq!(resumed.selection.model.unwrap().id, "B");
    assert_eq!(resumed.selection.thinking.unwrap().as_str(), "low");
    assert!(super::hydrate_records(&path, &id, records, Some("missing")).is_err());
    assert!(!path.exists(), "hydration uses captured records only");
}
