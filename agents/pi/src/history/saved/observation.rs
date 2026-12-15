//! Bounded owner-index hydration. Artifact paths are not opened here.
use std::{collections::HashSet, fs::OpenOptions, io::Read as _, path::Path};

use octarium_domain::session::subagents::observation::{
    OBSERVATION_KIND, ObservationCoverage, ObservationFreshness, ObservationIdentity,
    ObservationNode, ObservationOmitted, ObservationSavedDetail, ObservationSnapshot,
    RetainedObservation,
};
use serde::Deserialize;

use crate::domain::SessionId;
const MAX_BYTES: u64 = 1024 * 1024;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Index {
    version: u32,
    owner_session_uuid: String,
    parent_session_file: String,
    epoch: String,
    revision: u64,
    roots: Vec<ObservationNode>,
    artifacts: Vec<Artifact>,
    omitted_history: u64,
    #[serde(default)]
    omitted_details: u64,
}
#[derive(Deserialize)]
struct Artifact {
    key: String,
    value: serde_json::Value,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct InlineDetail {
    task: Option<String>,
    final_output: Option<String>,
    #[serde(default)]
    task_truncated: bool,
    #[serde(default)]
    output_truncated: bool,
}

pub(in crate::history) fn read(parent: &Path, owner: &SessionId) -> RetainedObservation {
    match load(parent, owner) {
        Ok(Some(history)) => history,
        Ok(None) => RetainedObservation::default(),
        Err(_) => {
            let mut history = RetainedObservation::default();
            history.history_error = Some("Observer history could not be restored.".into());
            history
        }
    }
}

fn load(parent: &Path, owner: &SessionId) -> Result<Option<RetainedObservation>, String> {
    if owner.0.is_empty()
        || owner.0.len() > 128
        || !owner
            .0
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
    {
        return Err("invalid owner".into());
    }
    let root = parent
        .parent()
        .ok_or("missing parent")?
        .canonicalize()
        .map_err(|e| e.to_string())?;
    let file = root
        .join("subagent-artifacts")
        .join("observer")
        .join(&owner.0)
        .join("index-v1.json");
    let metadata = match std::fs::symlink_metadata(&file) {
        Ok(value) => value,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.to_string()),
    };
    if !metadata.is_file()
        || metadata.len() > MAX_BYTES
        || file.canonicalize().map_err(|e| e.to_string())? != file
    {
        return Err("untrusted index path or size".into());
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let handle = options.open(&file).map_err(|e| e.to_string())?;
    let metadata = handle.metadata().map_err(|e| e.to_string())?;
    if !metadata.is_file() || metadata.len() > MAX_BYTES {
        return Err("invalid file".into());
    }
    let mut bytes = Vec::new();
    handle
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err("oversized index".into());
    }
    let index: Index = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    if index.version != 1
        || index.owner_session_uuid != owner.0
        || index.parent_session_file != parent.to_str().ok_or("nonunicode parent")?
        || index.artifacts.len() > 1024
    {
        return Err("invalid index ownership".into());
    }
    let mut snapshot = ObservationSnapshot {
        inventory_mode: None,
        kind: OBSERVATION_KIND.into(),
        version: 1,
        owner_session_uuid: index.owner_session_uuid,
        epoch: index.epoch,
        revision: index.revision,
        roots: index.roots,
        active_executions: 0,
        history_error: None,
        coverage: ObservationCoverage {
            complete: false,
            modes: vec![],
            limitations: vec!["Saved bounded history; no live execution authority.".into()],
        },
        omitted: ObservationOmitted {
            roots: 0,
            nodes: index.omitted_details,
            history: index.omitted_history,
        },
    };
    crate::pi::protocol::subagents::observation::snapshot(&snapshot)?;
    let mut identities = HashSet::new();
    fn mark(nodes: &mut [ObservationNode], identities: &mut HashSet<ObservationIdentity>) {
        for node in nodes {
            identities.insert(node.identity.clone());
            node.freshness = Some(ObservationFreshness::LastKnown);
            mark(&mut node.children, identities);
        }
    }
    mark(&mut snapshot.roots, &mut identities);
    // A cache epoch is visibly distinct from a live producer epoch.
    snapshot.epoch = format!("history:{}", snapshot.epoch);
    let mut details = Vec::new();
    let mut seen = HashSet::new();
    for artifact in index.artifacts {
        let parts: [String; 4] = serde_json::from_str(&artifact.key).map_err(|e| e.to_string())?;
        let [owner_session_uuid, provider_id, run_id, node_id] = parts;
        let identity = ObservationIdentity {
            owner_session_uuid,
            provider_id,
            run_id,
            node_id,
        };
        if !identities.contains(&identity) || !seen.insert(identity.clone()) {
            return Err("foreign or duplicate detail".into());
        }
        let value: InlineDetail =
            serde_json::from_value(artifact.value.clone()).map_err(|e| e.to_string())?;
        if value
            .task
            .as_ref()
            .is_some_and(|text| text.chars().count() > 2000)
            || value
                .final_output
                .as_ref()
                .is_some_and(|text| text.len() > 8000)
        {
            return Err("oversized inline detail".into());
        }
        let source =
            serde_json::to_string(&serde_json::json!({"key":artifact.key,"value":artifact.value}))
                .map_err(|e| e.to_string())?;
        if source.len() > 60 * 1024 {
            return Err("oversized saved detail".into());
        }
        details.push(ObservationSavedDetail {
            identity,
            task: value.task,
            task_truncated: value.task_truncated,
            final_output: value.final_output,
            output_truncated: value.output_truncated,
            source,
        });
    }
    let mut history = RetainedObservation::default();
    history.snapshot = Some(snapshot);
    history.saved_details = details;
    Ok(Some(history))
}

#[cfg(test)]
mod tests {
    use octarium_domain::session::subagents::observation::{
        ObservationEvent, ObservationFreshness, RetainedObservation,
    };
    use serde_json::json;

    use super::{MAX_BYTES, read};
    use crate::domain::SessionId;

    fn fixture() -> (
        tempfile::TempDir,
        std::path::PathBuf,
        std::path::PathBuf,
        serde_json::Value,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().canonicalize().unwrap().join("parent.jsonl");
        std::fs::write(
            &parent,
            "{\"type\":\"session\",\"version\":3,\"id\":\"owner\",\"cwd\":\"/workspace\"}\n",
        )
        .unwrap();
        let identity = json!({"ownerSessionUuid":"owner","providerId":"pi-subagents","runId":"run","nodeId":"child:0"});
        let index = json!({"version":1,"ownerSessionUuid":"owner","parentSessionFile":parent,"epoch":"producer-epoch","revision":42,
            "roots":[{"identity":identity,"kind":"agent","label":"worker","state":"running","children":[]}],
            "artifacts":[{"key":"[\"owner\",\"pi-subagents\",\"run\",\"child:0\"]","value":{"task":"  authored task 😀\n","taskTruncated":true,"finalOutput":" tail output\n","outputTruncated":true,"outputFile":"/never/read/this","transcriptPath":"/also/not/read"}}],
            "omittedHistory":3,"omittedDetails":0});
        let file = parent
            .parent()
            .unwrap()
            .join("subagent-artifacts/observer/owner/index-v1.json");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, index.to_string()).unwrap();
        (dir, parent, file, index)
    }

    #[test]
    fn saved_observation_restores_exact_inline_content_without_opening_references_or_writing() {
        let (_dir, parent, file, _) = fixture();
        let before = std::fs::read(&file).unwrap();
        let saved =
            crate::pi::history::saved::read_saved_history(&parent, &SessionId::new("owner"))
                .unwrap();
        let history = saved.observation;
        assert!(!history.connected);
        assert!(history.history_error.is_none());
        let snapshot = history.snapshot.as_ref().unwrap();
        assert_eq!(snapshot.active_executions, 0);
        assert_eq!(snapshot.omitted.history, 3);
        assert_eq!(snapshot.epoch, "history:producer-epoch");
        assert_eq!(
            snapshot.roots[0].freshness,
            Some(ObservationFreshness::LastKnown)
        );
        assert_eq!(
            history.saved_details[0].task.as_deref(),
            Some("  authored task 😀\n")
        );
        assert_eq!(
            history.saved_details[0].final_output.as_deref(),
            Some(" tail output\n")
        );
        assert!(
            history.saved_details[0].task_truncated && history.saved_details[0].output_truncated
        );
        assert_eq!(std::fs::read(&file).unwrap(), before);
        assert_eq!(
            std::fs::read_dir(file.parent().unwrap()).unwrap().count(),
            1
        );
    }

    #[test]
    fn invalid_or_missing_observer_index_does_not_fail_valid_saved_conversation() {
        let (_dir, parent, file, mut index) = fixture();
        index["ownerSessionUuid"] = json!("foreign");
        std::fs::write(&file, index.to_string()).unwrap();
        let saved =
            crate::pi::history::saved::read_saved_history(&parent, &SessionId::new("owner"))
                .unwrap();
        assert!(saved.observation.snapshot.is_none() && saved.observation.history_error.is_some());
        std::fs::remove_file(file).unwrap();
        let missing = read(&parent, &SessionId::new("owner"));
        assert!(missing.snapshot.is_none() && missing.history_error.is_none());
    }

    #[test]
    fn malformed_detail_owner_parent_and_size_are_rejected_without_repair() {
        for case in 0..4 {
            let (_dir, parent, file, mut index) = fixture();
            match case {
                0 => index["parentSessionFile"] = json!("/foreign/session.jsonl"),
                1 => {
                    index["artifacts"][0]["key"] =
                        json!("[\"owner\",\"pi-subagents\",\"foreign-run\",\"root\"]")
                }
                2 => index["artifacts"][0]["value"]["task"] = json!("x".repeat(2001)),
                _ => index["future"] = json!("x".repeat(MAX_BYTES as usize)),
            }
            std::fs::write(&file, index.to_string()).unwrap();
            let before = std::fs::read(&file).unwrap();
            let result = read(&parent, &SessionId::new("owner"));
            assert!(
                result.snapshot.is_none() && result.history_error.is_some(),
                "case {case}"
            );
            assert_eq!(std::fs::read(&file).unwrap(), before);
        }
    }

    #[cfg(unix)]
    #[test]
    fn symlink_index_is_rejected() {
        let (_dir, parent, file, index) = fixture();
        let elsewhere = parent.with_extension("observer.json");
        std::fs::write(&elsewhere, index.to_string()).unwrap();
        std::fs::remove_file(&file).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &file).unwrap();
        let result = read(&parent, &SessionId::new("owner"));
        assert!(result.snapshot.is_none() && result.history_error.is_some());
    }

    #[test]
    fn late_history_cannot_replace_a_connected_feed() {
        let (_dir, parent, _, _) = fixture();
        let history = read(&parent, &SessionId::new("owner"));
        let mut snapshot = history.snapshot.clone().unwrap();
        snapshot.epoch = "live-epoch".into();
        let mut state = RetainedObservation::default();
        state.apply(ObservationEvent::Snapshot(Some(Box::new(snapshot))));
        state.restore(history);
        assert!(state.connected);
        assert_eq!(state.snapshot.as_ref().unwrap().epoch, "live-epoch");
        assert!(state.saved_details.is_empty());
    }
}
