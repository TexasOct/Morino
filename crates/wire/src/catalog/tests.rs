use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

use morino_api::{
    self as api, BackendId, FileKey, MessageKey, RequestId, ServiceId, SessionKey, WorkspaceKey,
    identity::{PreparationToken, RuntimeLease},
    queries::Query,
};
use morino_domain::{
    SessionId,
    workspace::{ProjectId, ProjectMetadata, WorkspaceFileId, WorkspaceId},
};

use super::*;
use crate::{
    WIRE_SCHEMA_VERSION,
    conversation::WirePromptImage,
    error::{WireBackendError, WireErrorCode},
    files::WireFileFingerprint,
    ids::{
        WireBackendId, WirePath, WirePreparationToken, WireRequestId, WireServiceId,
        WireSessionKey, WireWorkspaceFileId, WireWorkspaceKey,
    },
    lifecycle::{WireModelChoice, WireRuntimeLease, WireThinkingChoice},
    registry::WireCapturedRegistryAuthority,
    session::{
        WireInitialModel, WireQueuePayload, WireSessionInitialState, WireSessionOpenSource,
        WireSessionSettingsFence,
    },
    workspace::naming::WireWorkspaceNaming,
};

fn sample_project() -> WireProjectMetadata {
    WireProjectMetadata {
        id: WirePath::new("/tmp/project").expect("literal path"),
        display_name: "Project".to_owned(),
        description: None,
    }
}

#[test]
fn every_query_name_is_reported_once() {
    let mut names: Vec<_> = QUERY_CATALOG.to_vec();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), QUERY_CATALOG.len());
}

#[test]
fn command_envelope_retains_the_exact_permission_grant() {
    let mut request = WireCommandRequest::new(
        WireWorkspaceKey {
            backend: "backend".into(),
            workspace: "workspace".into(),
        },
        WireCommand::FlushPersistence,
    );
    let legacy = serde_json::to_value(&request).unwrap();
    assert!(legacy.get("permission_grant").is_none());
    assert_eq!(
        serde_json::from_value::<WireCommandRequest>(legacy)
            .unwrap()
            .permission_grant,
        None
    );
    request.permission_grant = Some(73);
    let encoded = serde_json::to_value(&request).unwrap();
    assert_eq!(encoded["permission_grant"], 73);
    assert_eq!(
        serde_json::from_value::<WireCommandRequest>(encoded)
            .unwrap()
            .permission_grant,
        Some(73)
    );
}

#[test]
fn every_command_name_is_reported_once() {
    let mut names: Vec<_> = COMMAND_CATALOG.to_vec();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), COMMAND_CATALOG.len());
}

#[test]
fn command_names_match_reported_catalog() {
    let commands = [
        WireCommand::OpenSession {
            session: WireSessionKey {
                workspace: WireWorkspaceKey {
                    backend: "backend".into(),
                    workspace: "workspace".into(),
                },
                session: "session".into(),
            },
        },
        WireCommand::FlushPersistence,
    ];
    for command in commands {
        assert!(COMMAND_CATALOG.contains(&command.name()));
    }
}

#[test]
fn project_round_trip_keeps_root_and_display_name() {
    let project = WireProjectMetadata::from(&ProjectMetadata {
        id: ProjectId::from_persisted_path(Path::new("/tmp/project")).unwrap(),
        display_name: "Project".into(),
        description: Some("description".into()),
    });
    assert_eq!(project, sample_project_with_description());
    assert_eq!(
        project.to_api().expect("both halves parse").display_name,
        "Project"
    );
}

fn sample_project_with_description() -> WireProjectMetadata {
    WireProjectMetadata {
        description: Some("description".into()),
        ..sample_project()
    }
}

#[test]
fn invalid_workspace_id_is_refused_before_the_backend() {
    let definition = WireWorkspaceDefinition {
        id: "has space".into(),
        project: WirePath::new("/tmp/project").expect("literal path"),
        checkout: None,
        name: "workspace".into(),
        sessions: Vec::new(),
    };
    let command = WireCommand::RegisterWorkspace { definition };
    let error = api::Command::try_from(command).unwrap_err();
    assert_eq!(error.code, WireErrorCode::InvalidInput);
}

#[test]
fn adversarial_values_and_cross_catalog_results_are_refused() {
    assert!(WirePath::new("").is_err());
    assert!(WirePath::new("bad\npath").is_err());
    assert!(serde_json::from_str::<WirePath>("\"\"").is_err());
    assert!(serde_json::from_str::<WirePath>("\"bad\\npath\"").is_err());
    assert!(serde_json::from_str::<WireWorkspaceFileId>("\"\"").is_err());
    assert!(serde_json::from_str::<WireWorkspaceFileId>("\"bad\\nfile\"").is_err());

    let unknown_query = serde_json::json!({"kind": "not_a_query"});
    assert!(serde_json::from_value::<WireQuery>(unknown_query).is_err());
    let unknown_command = serde_json::json!({"kind": "not_a_command"});
    assert!(serde_json::from_value::<WireCommand>(unknown_command).is_err());

    let mut mismatched_query_result =
        serde_json::to_value(WireQueryResult::Agents(Vec::new())).expect("a query result");
    mismatched_query_result["kind"] = serde_json::json!("registry");
    assert!(serde_json::from_value::<WireQueryResult>(mismatched_query_result).is_err());

    let command_result =
        serde_json::to_value(WireCommandResult::PersistenceFlushed { revision: 3 })
            .expect("a command result");
    assert!(serde_json::from_value::<WireQueryResult>(command_result).is_err());
}

fn sample_workspace() -> WorkspaceKey {
    WorkspaceKey {
        backend: BackendId::parse("backend").expect("a literal backend"),
        workspace: WorkspaceId::parse("workspace").expect("a literal workspace"),
    }
}

fn sample_session() -> SessionKey {
    SessionKey {
        workspace: sample_workspace(),
        session: SessionId::new("session"),
    }
}

fn sample_service() -> ServiceId {
    api::identity::allocate_service_id(BackendId::parse("backend").expect("a literal backend"))
        .expect("a fresh service id")
}

fn sample_file() -> FileKey {
    FileKey {
        workspace: sample_workspace(),
        file: WorkspaceFileId::new("notes.txt").expect("a literal relative path"),
    }
}

fn sample_token() -> PreparationToken {
    PreparationToken {
        service: sample_service(),
        sequence: 7,
        revision: 3,
    }
}

/// Every actual `Query` variant converts through the wire catalog. The
/// production `TryFrom` has no fallback arm, so adding a variant without a
/// wire representation fails compilation; this test also proves each
/// supplied input is accepted and advertised under its own name.
#[test]
fn every_query_variant_converts_and_is_advertised() {
    let session = sample_session();
    let workspace = sample_workspace();
    let file = sample_file();
    let token = sample_token();
    let queries = [
        Query::SessionHistoryPage {
            session: session.clone(),
            before: Some("opaque-token".into()),
            anchor: None,
            strict_anchor: false,
        },
        Query::TerminalAgents {
            workspace: workspace.clone(),
        },
        Query::Registry,
        Query::Agents,
        Query::ProjectAgentSettings {
            project: ProjectId::from_persisted_path(Path::new("/tmp/project"))
                .expect("a literal project path"),
            agent: Some("fixture".into()),
        },
        Query::SessionCommandCatalog {
            session: session.clone(),
        },
        Query::SessionCommands {
            session: session.clone(),
        },
        Query::DiscoverSessions {
            workspace: workspace.clone(),
        },
        Query::Session {
            session: session.clone(),
        },
        Query::History {
            session: session.clone(),
            since: Some("entry-1".into()),
        },
        Query::SessionHistoryAround {
            target: MessageKey {
                session: session.clone(),
                source_epoch: 1,
                native_session: SessionId::new("native-1"),
                entry_id: "entry-1".into(),
            },
        },
        Query::PreviewSessionHistory {
            session: session.clone(),
            source: PathBuf::from("/tmp/history.jsonl"),
        },
        Query::Settings {
            session: session.clone(),
        },
        Query::ResolveFile {
            workspace: workspace.clone(),
            path: WorkspaceFileId::new("notes.txt").expect("a literal relative path"),
        },
        Query::ListDirectory {
            workspace: workspace.clone(),
            path: None,
        },
        Query::SearchWorkspaceFiles {
            workspace: workspace.clone(),
            query: "main.rs".into(),
            limit: 20,
        },
        Query::PreviewFile { file: file.clone() },
        Query::LoadFile {
            file: file.clone(),
            generation: 1,
        },
        Query::StatFile {
            file: file.clone(),
            generation: 1,
        },
        Query::ValidateWorkspaceRelease {
            token: token.clone(),
        },
        Query::WorkspaceReleaseProgress { token },
        Query::RequestOutcome {
            request: RequestId {
                service: sample_service(),
                sequence: 9,
            },
        },
    ];
    for query in queries {
        let wire = WireQuery::try_from(&query)
            .unwrap_or_else(|error| panic!("{query:?} did not convert: {error:?}"));
        let round_trip = Query::try_from(wire.clone())
            .unwrap_or_else(|error| panic!("{wire:?} did not round-trip: {error:?}"));
        assert_eq!(
            std::mem::discriminant(&round_trip),
            std::mem::discriminant(&query)
        );
    }
}

#[test]
fn invalid_query_and_command_inputs_are_refused_before_the_backend() {
    let session = sample_session();
    let runtime = RuntimeLease {
        service: sample_service(),
        session: session.clone(),
        generation: 1,
    };

    let outside_window = WireCommand::PrepareSessionCloseAtBy {
        session: WireSessionKey::from(&session),
        incarnation: 1,
        lease: Some(morino_wire_runtime_lease(&runtime)),
        deadline_after_ms: 60_001,
    };
    let error = api::Command::try_from(outside_window).unwrap_err();
    assert_eq!(error.code, WireErrorCode::InvalidInput);

    let zero_version = WireCommand::RespondToExtension {
        lease: morino_wire_runtime_lease(&runtime),
        request: "extension".into(),
        version: 0,
        answer: crate::session::WireExtensionAnswer::Cancel,
    };
    let error = api::Command::try_from(zero_version).unwrap_err();
    assert_eq!(error.code, WireErrorCode::InvalidInput);
}

fn wire_workspace() -> WireWorkspaceKey {
    WireWorkspaceKey::from(&sample_workspace())
}

fn wire_session() -> WireSessionKey {
    WireSessionKey::from(&sample_session())
}

fn wire_service() -> WireServiceId {
    WireServiceId::from(&sample_service())
}

fn wire_request(sequence: u64) -> WireRequestId {
    WireRequestId {
        service: wire_service(),
        sequence,
    }
}

fn wire_lease() -> WireRuntimeLease {
    WireRuntimeLease {
        service: wire_service(),
        session: wire_session(),
        generation: 1,
    }
}

fn wire_token() -> WirePreparationToken {
    WirePreparationToken {
        service: wire_service(),
        sequence: 7,
        revision: 3,
    }
}

fn wire_definition() -> WireWorkspaceDefinition {
    WireWorkspaceDefinition {
        id: "workspace".into(),
        project: WirePath::new("/tmp/project").expect("literal project path"),
        checkout: None,
        name: "Fixture workspace".into(),
        sessions: vec!["session".into()],
    }
}

fn wire_initial() -> WireSessionInitialState {
    WireSessionInitialState {
        agent: Some("fixture-agent".into()),
        name: Some("Fixture session".into()),
        model: Some(WireInitialModel {
            identity: WireModelChoice {
                provider: "openai".into(),
                id: "gpt-fixture".into(),
            },
            name: "GPT Fixture".into(),
            reasoning: true,
        }),
        thinking: Some(WireThinkingChoice("high".into())),
        options: Vec::new(),
    }
}

fn wire_image() -> WirePromptImage {
    WirePromptImage {
        mime_type: "image/png".into(),
        data: "aGVsbG8=".into(),
        display_name: Some("fixture.png".into()),
    }
}

fn wire_fingerprint() -> WireFileFingerprint {
    WireFileFingerprint {
        size: 12,
        modified_nanos: Some(42),
        identity: Some((7, 9)),
        content_digest: [7; 32],
    }
}

/// One nonempty fixture per wire command. The complete set must cover the
/// advertised catalog; a new command without a fixture fails this test.
fn deep_wire_commands() -> Vec<WireCommand> {
    let session = wire_session();
    let workspace = wire_workspace();
    let lease = wire_lease();
    let image = wire_image();
    let open_source = WireSessionOpenSource::SavedFile(
        WirePath::new("/tmp/history.jsonl").expect("literal history path"),
    );
    let fence = WireSessionSettingsFence {
        lease: lease.clone(),
        revision: 4,
    };
    vec![
        WireCommand::OpenSession {
            session: session.clone(),
        },
        WireCommand::CreateSession {
            workspace: workspace.clone(),
        },
        WireCommand::RenameSession {
            session: session.clone(),
            name: "Renamed session".into(),
            expected_service: wire_service(),
            expected_opening_incarnation: 7,
        },
        WireCommand::SetSessionTitle {
            session: session.clone(),
            name: Some("Titled session".into()),
        },
        WireCommand::MarkRead {
            service: wire_service(),
            through: crate::session::WireMessageKey {
                session: session.clone(),
                source_epoch: 3,
                native_session: "native-1".into(),
                entry_id: "entry-1".into(),
            },
        },
        WireCommand::ArchiveSession {
            session: session.clone(),
            archived_at: 1_700_000_000,
        },
        WireCommand::RestoreSession {
            session: session.clone(),
        },
        WireCommand::SaveFile {
            file: crate::ids::WireFileKey::from(&sample_file()),
            generation: 4,
            text: "fixture text".into(),
            line_ending: crate::files::WireLineEnding::Lf,
            target: crate::files::WireSaveTarget::Existing {
                expected: wire_fingerprint(),
            },
        },
        WireCommand::RegisterProject {
            root: WirePath::new("/tmp/project").expect("literal project path"),
            display_name: "Project".into(),
            description: Some("Fixture project".into()),
        },
        WireCommand::UpdateProject {
            project: WireProjectMetadata {
                id: WirePath::new("/tmp/project").expect("literal project path"),
                display_name: "Updated project".into(),
                description: Some("Fixture project".into()),
            },
        },
        WireCommand::RenameProject {
            backend: WireBackendId {
                value: workspace.backend.clone(),
            },
            project: WirePath::new("/tmp/project").expect("literal project path"),
            expected_generation: "fixture-generation".into(),
            expected_revision: 3,
            name: "Renamed project".into(),
        },
        WireCommand::SetProjectAgent {
            project: WirePath::new("/tmp/project").expect("literal project path"),
            agent: "fixture-agent".into(),
        },
        WireCommand::RemoveProject {
            project: WirePath::new("/tmp/project").expect("literal project path"),
        },
        WireCommand::RegisterWorkspace {
            definition: wire_definition(),
        },
        WireCommand::UpdateWorkspace {
            definition: wire_definition(),
        },
        WireCommand::RenameWorkspace {
            workspace: workspace.clone(),
            expected_revision: 3,
            name: "Renamed".into(),
        },
        WireCommand::RemoveWorkspace {
            workspace: workspace.clone(),
        },
        WireCommand::FlushPersistence,
        WireCommand::ClaimQueueRecovery {
            key: crate::session::WireQueueRecoveryKey {
                operation: wire_request(3),
                lease: lease.clone(),
            },
        },
        WireCommand::AcknowledgeQueueRecovery {
            key: crate::session::WireQueueRecoveryKey {
                operation: wire_request(3),
                lease: lease.clone(),
            },
            claim: wire_request(4),
        },
        WireCommand::OpenSessionAt {
            session: session.clone(),
            source: open_source.clone(),
            workspace_root: WirePath::new("/tmp/workspace").expect("literal root"),
        },
        WireCommand::OpenSessionInitialized {
            session: session.clone(),
            source: open_source,
            workspace_root: WirePath::new("/tmp/workspace").expect("literal root"),
            initial: wire_initial(),
        },
        WireCommand::CreateSessionInitialized {
            workspace: workspace.clone(),
            initial: wire_initial(),
        },
        WireCommand::CreateSessionWithProjectAgent {
            workspace: workspace.clone(),
            agent: "chosen-agent".into(),
        },
        WireCommand::EnsureSessionRuntime {
            session: session.clone(),
        },
        WireCommand::DiscoverSessionCommands {
            session: session.clone(),
        },
        WireCommand::Prompt {
            session: session.clone(),
            text: "Hello".into(),
            mode: crate::session::WirePromptMode::Prompt,
        },
        WireCommand::PromptWithImages {
            session: session.clone(),
            text: "Look".into(),
            images: vec![image.clone()],
            mode: crate::session::WirePromptMode::Steer,
            client_message_id: Some("local-test-1".into()),
        },
        WireCommand::Settings {
            session: session.clone(),
            intent: crate::session::WireSettingsIntent::Fenced {
                fence,
                change: crate::session::WireSettingsChange::Option(
                    crate::session::WireSessionOptionChange {
                        id: "theme".into(),
                        value: "dark".into(),
                    },
                ),
            },
        },
        WireCommand::CompactSession {
            lease: lease.clone(),
            custom_instructions: Some("Keep decisions".into()),
        },
        WireCommand::DecidePermission {
            lease: lease.clone(),
            request: "permission-1".into(),
            decision: crate::session::WirePermissionDecision::Select(
                crate::session::WireSelection("allow".into()),
            ),
        },
        WireCommand::ClearQueue {
            lease: lease.clone(),
        },
        WireCommand::ChangeQueueItem {
            lease: lease.clone(),
            item: crate::session::WireQueueItemId {
                lease: lease.clone(),
                sequence: 2,
            },
            action: crate::session::WireQueueItemAction::Resume,
        },
        WireCommand::StopWork {
            lease: lease.clone(),
        },
        WireCommand::InspectSubagentObservation {
            lease: lease.clone(),
            request: crate::conversation::subagents::WireObservationInspectRequest {
                request_id: "inspect-1".into(),
                target: crate::conversation::subagents::WireObservationTarget {
                    identity: crate::conversation::subagents::WireObservationIdentity {
                        owner_session_uuid: "owner-1".into(),
                        provider_id: "provider-1".into(),
                        run_id: "run-1".into(),
                        node_id: "node-1".into(),
                    },
                    epoch: "epoch-1".into(),
                },
                limit: 25,
            },
        },
        WireCommand::RefreshSubagentObservation {
            lease: lease.clone(),
        },
        WireCommand::SteerSubagentObservation {
            lease: lease.clone(),
            request: crate::conversation::subagents::WireObservationSteerRequest {
                request_id: "steer-1".into(),
                target: crate::conversation::subagents::WireObservationTarget {
                    identity: crate::conversation::subagents::WireObservationIdentity {
                        owner_session_uuid: "owner-1".into(),
                        provider_id: "provider-1".into(),
                        run_id: "run-1".into(),
                        node_id: "node-1".into(),
                    },
                    epoch: "epoch-1".into(),
                },
                message: "Focus on tests".into(),
                receipt_only: false,
            },
        },
        WireCommand::CancelSubagentInspection {
            lease: lease.clone(),
            request_id: "inspect-1".into(),
        },
        WireCommand::ReleaseSession {
            lease: lease.clone(),
        },
        WireCommand::PrepareSessionClose {
            session: session.clone(),
        },
        WireCommand::PrepareSessionCloseAt {
            session: session.clone(),
            incarnation: 2,
            lease: Some(lease.clone()),
        },
        WireCommand::PrepareSessionCloseAtBy {
            session: session.clone(),
            incarnation: 2,
            lease: Some(lease.clone()),
            deadline_after_ms: 1_000,
        },
        WireCommand::CancelSessionClose {
            token: wire_token(),
        },
        WireCommand::CommitSessionClose {
            token: wire_token(),
        },
        WireCommand::RespondToExtension {
            lease: lease.clone(),
            request: "extension-1".into(),
            version: 1,
            answer: crate::session::WireExtensionAnswer::Text("yes".into()),
        },
        WireCommand::PrepareWorkspaceRelease {
            workspace: workspace.clone(),
        },
        WireCommand::PrepareWorkspaceReleaseBy {
            workspace: workspace.clone(),
            deadline_after_ms: 1_000,
        },
        WireCommand::ApproveWorkspaceRelease {
            token: wire_token(),
            leases: vec![lease.clone()],
        },
        WireCommand::CancelWorkspaceRelease {
            token: wire_token(),
        },
        WireCommand::CommitWorkspaceRelease {
            token: wire_token(),
        },
    ]
}

#[test]
fn every_command_has_a_deep_nonempty_fixture_and_roundtrips() {
    let commands = deep_wire_commands();
    assert_eq!(commands.len(), COMMAND_CATALOG.len());
    let mut names: Vec<_> = commands.iter().map(WireCommand::name).collect();
    names.sort_unstable();
    let mut advertised: Vec<_> = COMMAND_CATALOG.to_vec();
    advertised.sort_unstable();
    assert_eq!(names, advertised);
    for command in commands {
        let json = serde_json::to_value(&command).expect("serializing a command fixture");
        assert!(
            json.as_object().is_some_and(|object| !object.is_empty()),
            "command fixture is empty: {command:?}"
        );
        let decoded: WireCommand =
            serde_json::from_value(json).expect("decoding a command fixture");
        assert_eq!(decoded, command);
        api::Command::try_from(command).expect("deep command fixture must convert");
    }
}

#[test]
fn strict_history_anchor_is_opt_in_on_the_wire() {
    let encode = |strict_anchor| {
        let request = Query::SessionHistoryPage {
            session: sample_session(),
            before: None,
            anchor: Some("anchor".into()),
            strict_anchor,
        };
        serde_json::to_value(WireQuery::try_from(&request).unwrap()).unwrap()
    };
    for strict_anchor in [false, true] {
        let json = encode(strict_anchor);
        assert_eq!(
            json.get("strict_anchor").and_then(|value| value.as_bool()),
            strict_anchor.then_some(true)
        );
        let wire: WireQuery = serde_json::from_value(json).unwrap();
        assert!(
            matches!(Query::try_from(wire).unwrap(), Query::SessionHistoryPage { strict_anchor: decoded, .. } if decoded == strict_anchor)
        );
    }
}

#[test]
fn every_query_has_a_nonempty_fixture_and_roundtrips() {
    let session = sample_session();
    let workspace = sample_workspace();
    let file = sample_file();
    let token = sample_token();
    let queries = [
        Query::SessionHistoryPage {
            session: session.clone(),
            before: Some("opaque-token".into()),
            anchor: None,
            strict_anchor: false,
        },
        Query::TerminalAgents {
            workspace: workspace.clone(),
        },
        Query::Registry,
        Query::Agents,
        Query::ProjectAgentSettings {
            project: ProjectId::from_persisted_path(Path::new("/tmp/project"))
                .expect("a literal project path"),
            agent: Some("fixture".into()),
        },
        Query::SessionCommandCatalog {
            session: session.clone(),
        },
        Query::SessionCommands {
            session: session.clone(),
        },
        Query::DiscoverSessions {
            workspace: workspace.clone(),
        },
        Query::Session {
            session: session.clone(),
        },
        Query::History {
            session: session.clone(),
            since: Some("entry-1".into()),
        },
        Query::SessionHistoryAround {
            target: MessageKey {
                session: session.clone(),
                source_epoch: 1,
                native_session: SessionId::new("native-1"),
                entry_id: "entry-1".into(),
            },
        },
        Query::PreviewSessionHistory {
            session: session.clone(),
            source: PathBuf::from("/tmp/history.jsonl"),
        },
        Query::Settings {
            session: session.clone(),
        },
        Query::ResolveFile {
            workspace: workspace.clone(),
            path: WorkspaceFileId::new("notes.txt").expect("a literal relative path"),
        },
        Query::ListDirectory {
            workspace: workspace.clone(),
            path: None,
        },
        Query::SearchWorkspaceFiles {
            workspace: workspace.clone(),
            query: "main.rs".into(),
            limit: 20,
        },
        Query::PreviewFile { file: file.clone() },
        Query::LoadFile {
            file: file.clone(),
            generation: 1,
        },
        Query::StatFile {
            file: file.clone(),
            generation: 1,
        },
        Query::ValidateWorkspaceRelease {
            token: token.clone(),
        },
        Query::WorkspaceReleaseProgress { token },
        Query::RequestOutcome {
            request: RequestId {
                service: sample_service(),
                sequence: 9,
            },
        },
    ];
    assert_eq!(queries.len(), QUERY_CATALOG.len());
    for query in queries {
        let wire = WireQuery::try_from(&query)
            .unwrap_or_else(|error| panic!("{query:?} did not convert: {error:?}"));
        let json = serde_json::to_value(&wire).expect("serializing a query fixture");
        assert!(
            json.as_object().is_some_and(|object| !object.is_empty()),
            "query fixture is empty: {wire:?}"
        );
        let decoded: WireQuery = serde_json::from_value(json).expect("decoding a query fixture");
        assert_eq!(decoded, wire);
        let round_trip = Query::try_from(decoded)
            .unwrap_or_else(|error| panic!("{wire:?} did not round-trip: {error:?}"));
        assert_eq!(
            std::mem::discriminant(&round_trip),
            std::mem::discriminant(&query)
        );
    }
}

fn deep_wire_results() -> Vec<WireCommandResult> {
    let session = wire_session();
    let lease = wire_lease();
    let request = wire_request(5);
    let key = crate::session::WireQueueRecoveryKey {
        operation: wire_request(6),
        lease: lease.clone(),
    };
    let payload = WireQueuePayload {
        text: "Queued prompt".into(),
        images: vec![wire_image()],
        mode: crate::session::WirePromptMode::FollowUp,
    };
    let registry = WireCapturedRegistryAuthority {
        backend_id: WireBackendId {
            value: "backend".into(),
        },
        generation: "generation-1".into(),
        revision: 9,
        session_epochs: HashMap::from([("session".into(), 2)]),
        projects: HashMap::from([(
            "/tmp/project".into(),
            WireProjectMetadata {
                id: WirePath::new("/tmp/project").expect("literal project path"),
                display_name: "Project".into(),
                description: Some("Fixture project".into()),
            },
        )]),
        workspaces: HashMap::from([("workspace".into(), wire_definition())]),
    };
    vec![
        WireCommandResult::Applied { revision: 9 },
        WireCommandResult::WorkspaceRenamed {
            workspace: wire_workspace(),
            name: "Renamed".into(),
            revision: 9,
            naming: WireWorkspaceNaming {
                provenance: crate::workspace::naming::WireWorkspaceNameProvenance::User,
                revision: 4,
                auto_name_settled: true,
            },
        },
        WireCommandResult::SessionOpened {
            session: session.clone(),
        },
        WireCommandResult::SessionCreated {
            session: session.clone(),
        },
        WireCommandResult::FileSaved {
            file: crate::ids::WireFileKey::from(&sample_file()),
            generation: 4,
            fingerprint: wire_fingerprint(),
        },
        WireCommandResult::ProjectRegistered {
            project: WireProjectMetadata {
                id: WirePath::new("/tmp/project").expect("literal project path"),
                display_name: "Project".into(),
                description: Some("Fixture project".into()),
            },
        },
        WireCommandResult::WorkspaceRegistered {
            workspace: wire_workspace(),
        },
        WireCommandResult::PersistenceFlushed { revision: 9 },
        WireCommandResult::StopAfterQueueReconciliation {
            request: request.clone(),
            operation: wire_request(7),
            lease: lease.clone(),
            observed: key.clone(),
            abort: Some(Ok(())),
            error: Some(WireBackendError::invalid("fixture refusal")),
        },
        WireCommandResult::QueueRecoveryClaimed {
            request: request.clone(),
            key: key.clone(),
            claim: wire_request(10),
            payloads: vec![payload.clone()],
        },
        WireCommandResult::QueueRecoveryAcknowledged {
            request: request.clone(),
            key,
            claim: wire_request(10),
        },
        WireCommandResult::RuntimeAttached {
            lease: lease.clone(),
        },
        WireCommandResult::SessionCommandsDiscovered {
            lease: lease.clone(),
            commands: vec![WireSessionCommand {
                name: "skill:fixture".into(),
                description: Some("Fixture command".into()),
                input_hint: Some("argument".into()),
                source: "prompt".into(),
            }],
        },
        WireCommandResult::Delivered(crate::session::WireDeliveryReceipt {
            lease: lease.clone(),
            request: request.clone(),
            prompt_version: Some(2),
        }),
        WireCommandResult::QueueControlled {
            receipt: crate::session::WireQueueControlReceipt {
                kind: crate::session::WireQueueControlKind::StopWork,
                recovery: crate::session::WireQueueControlRecovery::ControlClear,
                lease: lease.clone(),
                request: request.clone(),
                operation: wire_request(8),
                clear: Ok(crate::session::WireQueuedText {
                    steering: vec!["Steer".into()],
                    follow_up: vec!["Follow up".into()],
                    steering_images: vec![wire_image()],
                    follow_up_images: vec![wire_image()],
                }),
                abort: Some(Err(WireBackendError::invalid("abort refused"))),
            },
        },
        WireCommandResult::QueueItemChanged(crate::session::WireQueueItemReceipt {
            request: request.clone(),
            operation: wire_request(9),
            lease: lease.clone(),
            item: crate::session::WireQueueItemId {
                lease: lease.clone(),
                sequence: 3,
            },
            action: crate::session::WireQueueItemAction::Priority,
            disposition: crate::session::WireQueueItemDisposition::Recovered,
            recovery: vec![payload],
            error: Some(WireBackendError::invalid("item refused")),
        }),
        WireCommandResult::ObservationInspectionDispatched {
            lease: lease.clone(),
            request: crate::conversation::subagents::WireObservationInspectRequest {
                request_id: "inspect-1".into(),
                target: crate::conversation::subagents::WireObservationTarget {
                    identity: crate::conversation::subagents::WireObservationIdentity {
                        owner_session_uuid: "owner-1".into(),
                        provider_id: "provider-1".into(),
                        run_id: "run-1".into(),
                        node_id: "node-1".into(),
                    },
                    epoch: "epoch-1".into(),
                },
                limit: 25,
            },
        },
        WireCommandResult::ChildSteeringDispatched {
            lease: lease.clone(),
            request: crate::conversation::subagents::WireObservationSteerRequest {
                request_id: "steer-1".into(),
                target: crate::conversation::subagents::WireObservationTarget {
                    identity: crate::conversation::subagents::WireObservationIdentity {
                        owner_session_uuid: "owner-1".into(),
                        provider_id: "provider-1".into(),
                        run_id: "run-1".into(),
                        node_id: "node-1".into(),
                    },
                    epoch: "epoch-1".into(),
                },
                message: "Focus on tests".into(),
                receipt_only: true,
            },
        },
        WireCommandResult::Released {
            lease: lease.clone(),
        },
        WireCommandResult::Prepared(crate::session::WireReleasePreparation {
            token: wire_token(),
            leases: vec![lease.clone()],
            openings: vec![crate::session::WirePreparedOpening {
                session: session.clone(),
                lease: Some(lease.clone()),
                before: Some(1),
                after: Some(2),
            }],
            registry,
        }),
        WireCommandResult::SessionClosePrepared {
            token: wire_token(),
            session: session.clone(),
            lease: Some(lease),
        },
    ]
}

#[test]
fn every_command_result_has_a_deep_nonempty_fixture_and_roundtrips() {
    let results = deep_wire_results();
    assert_eq!(results.len(), 21);
    for result in results {
        let json = serde_json::to_value(&result).expect("serializing a result fixture");
        assert!(
            json.as_object().is_some_and(|object| !object.is_empty()),
            "result fixture is empty: {result:?}"
        );
        let decoded: WireCommandResult =
            serde_json::from_value(json).expect("decoding a result fixture");
        assert_eq!(decoded, result);
        result.to_api().expect("deep result fixture must convert");
    }
}

#[test]
fn registry_naming_fences_are_required_exact_and_not_inferred_from_titles() {
    let naming = WireWorkspaceNaming {
        provenance: crate::workspace::naming::WireWorkspaceNameProvenance::User,
        revision: 0,
        auto_name_settled: true,
    };
    let snapshot = WireRegistrySnapshot {
        version: None,
        archived_projects: vec![],
        host_name: None,
        projects: vec![],
        workspaces: vec![wire_definition()],
        workspace_naming: HashMap::from([("workspace".into(), naming)]),
    };
    let morino_api = snapshot.to_api().unwrap();
    assert_eq!(WireRegistrySnapshot::from(&morino_api), snapshot);
    let mut missing_field = serde_json::to_value(&snapshot).unwrap();
    missing_field
        .as_object_mut()
        .unwrap()
        .remove("workspace_naming");
    assert!(serde_json::from_value::<WireRegistrySnapshot>(missing_field).is_err());

    let mut missing = snapshot.clone();
    missing.workspace_naming.clear();
    assert_eq!(
        missing.to_api().unwrap_err().detail,
        "missing workspace naming fence"
    );
    let mut foreign = snapshot.clone();
    foreign.workspace_naming.insert(
        "foreign".into(),
        snapshot.workspace_naming["workspace"].clone(),
    );
    assert_eq!(
        foreign.to_api().unwrap_err().detail,
        "foreign workspace naming fence"
    );
    let mut duplicate = snapshot.clone();
    duplicate.workspaces.push(wire_definition());
    assert_eq!(
        duplicate.to_api().unwrap_err().detail,
        "duplicate workspace identity"
    );
    let mut inconsistent = snapshot;
    inconsistent
        .workspace_naming
        .get_mut("workspace")
        .unwrap()
        .auto_name_settled = false;
    assert_eq!(
        inconsistent.to_api().unwrap_err().detail,
        "inconsistent workspace naming settlement"
    );
}

#[test]
fn first_session_name_provenance_roundtrips_and_enforces_settlement() {
    let settled = WireWorkspaceNaming {
        provenance: crate::workspace::naming::WireWorkspaceNameProvenance::FirstSessionName,
        revision: 2,
        auto_name_settled: true,
    };
    let encoded = serde_json::to_value(&settled).unwrap();
    assert_eq!(encoded["provenance"], "first_session_name");
    let decoded: WireWorkspaceNaming = serde_json::from_value(encoded).unwrap();
    assert_eq!(decoded, settled);
    let api_naming = decoded.to_api().unwrap();
    assert_eq!(
        api_naming.provenance,
        morino_domain::workspace::WorkspaceNameProvenance::FirstSessionName
    );
    assert!(api_naming.auto_name_settled);
    assert_eq!(WireWorkspaceNaming::from(&api_naming), settled);

    let unsettled = WireWorkspaceNaming {
        auto_name_settled: false,
        ..settled
    };
    assert_eq!(
        unsettled.to_api().unwrap_err().detail,
        "inconsistent workspace naming settlement"
    );
}

#[test]
fn workspace_rename_roundtrips_its_exact_target_and_independent_revisions() {
    let command = WireCommand::RenameWorkspace {
        workspace: wire_workspace(),
        expected_revision: 4,
        name: "Renamed".into(),
    };
    let morino_api = api::Command::try_from(command.clone()).unwrap();
    assert_eq!(WireCommand::try_from(&morino_api).unwrap(), command);
    let result = WireCommandResult::WorkspaceRenamed {
        workspace: wire_workspace(),
        name: "Renamed".into(),
        revision: 20,
        naming: WireWorkspaceNaming {
            provenance: crate::workspace::naming::WireWorkspaceNameProvenance::User,
            revision: 5,
            auto_name_settled: true,
        },
    };
    let morino_api = result.to_api().unwrap();
    assert_eq!(WireCommandResult::try_from(&morino_api).unwrap(), result);
    let json = serde_json::to_value(&result).unwrap();
    assert_eq!(
        serde_json::from_value::<WireCommandResult>(json).unwrap(),
        result
    );
}

#[test]
fn workspace_rename_receipts_reject_uncommitted_or_inconsistent_names() {
    let valid = WireWorkspaceNaming {
        provenance: crate::workspace::naming::WireWorkspaceNameProvenance::User,
        revision: 5,
        auto_name_settled: true,
    };
    let receipt = |name: String, naming: WireWorkspaceNaming| WireCommandResult::WorkspaceRenamed {
        workspace: wire_workspace(),
        name,
        naming,
        revision: 20,
    };
    for name in [
        String::new(),
        " untrimmed".into(),
        "line\nbreak".into(),
        "界".repeat(86),
    ] {
        assert!(receipt(name, valid.clone()).to_api().is_err());
    }
    for naming in [
        WireWorkspaceNaming {
            revision: 0,
            ..valid.clone()
        },
        WireWorkspaceNaming {
            revision: 21,
            ..valid.clone()
        },
        WireWorkspaceNaming {
            auto_name_settled: false,
            ..valid.clone()
        },
        WireWorkspaceNaming {
            provenance: crate::workspace::naming::WireWorkspaceNameProvenance::Placeholder,
            auto_name_settled: false,
            ..valid.clone()
        },
        WireWorkspaceNaming {
            provenance: crate::workspace::naming::WireWorkspaceNameProvenance::FirstUserText,
            ..valid
        },
    ] {
        assert!(receipt("Renamed".into(), naming).to_api().is_err());
    }
}

#[test]
fn session_rename_requires_and_preserves_both_capture_fields() {
    let command = WireCommand::RenameSession {
        session: wire_session(),
        name: "captured rename".into(),
        expected_service: wire_service(),
        expected_opening_incarnation: 91,
    };
    let value = serde_json::to_value(&command).unwrap();
    for field in ["expected_service", "expected_opening_incarnation"] {
        let mut missing = value.clone();
        missing.as_object_mut().unwrap().remove(field);
        assert!(
            serde_json::from_value::<WireCommand>(missing).is_err(),
            "accepted missing {field}"
        );
    }
    let morino_api = api::Command::try_from(command).unwrap();
    let round_trip = WireCommand::try_from(&morino_api).unwrap();
    assert_eq!(serde_json::to_value(round_trip).unwrap(), value);
    let mut malformed = value;
    malformed["expected_service"]["backend"]["value"] = serde_json::json!("");
    let malformed: WireCommand = serde_json::from_value(malformed).unwrap();
    assert!(api::Command::try_from(malformed).is_err());
}

#[test]
fn schema_mismatch_is_refused_at_the_request_and_bootstrap() {
    let request = WireQueryRequest {
        schema: WIRE_SCHEMA_VERSION + 1,
        workspace: wire_workspace(),
        query: WireQuery::Registry,
    };
    let error = request
        .check_schema()
        .expect_err("a future schema is refused");
    assert_eq!(error.code, WireErrorCode::Unsupported);

    let bootstrap = WireBootstrap {
        schema: WIRE_SCHEMA_VERSION + 1,
        service: wire_service(),
        capabilities: WireCapabilities::catalog(),
        can_manage_host: true,
        can_manage_pairing: true,
        route_revision: 0,
        host_info: crate::host_update::WireHostAppInfo::default(),
    };
    let error = bootstrap
        .check_schema()
        .expect_err("a future daemon schema is refused");
    assert_eq!(error.code, WireErrorCode::Unsupported);
}

fn morino_wire_runtime_lease(lease: &RuntimeLease) -> WireRuntimeLease {
    WireRuntimeLease::from(lease)
}

#[test]
fn borrowed_history_serializers_match_owned_wire_bytes_across_every_entry_variant() {
    use morino_domain::session::{
        history::{
            CanonicalEntryKind, EntryMeta, HistoryBatch, HistoryRaw, SessionEntry, SessionEntryKind,
        },
        hook::{HookEntry, HookEntryKind, HookObservation, HookRetention, HookState},
        message::{MessageBlock, MessageRole, NormalizedMessage},
        usage::UsageSnapshot,
    };

    let sample_message = |label: &str| {
        NormalizedMessage::new(
            MessageRole::Assistant,
            vec![
                MessageBlock::Text(label.into()),
                MessageBlock::ToolCall {
                    id: "call-1".into(),
                    name: "bash".into(),
                    arguments: serde_json::json!({"cmd": "ls", "nested": [1, true, "雪🦀"]}).into(),
                    argument_buffer: String::new(),
                },
            ],
            serde_json::json!({"role": "assistant", "label": label}),
        )
    };

    let entries = vec![
        SessionEntry {
            meta: {
                let mut meta = EntryMeta::new(
                    Some("e-0".into()),
                    None,
                    Some("2026-11-24T18:00:00Z".into()),
                    HistoryRaw::compact(serde_json::json!({
                        "type": "message",
                        "blob": "雪🦀".repeat(1_500),
                        "num": 42,
                    })),
                );
                meta.canonical_kind = CanonicalEntryKind::Message;
                meta
            },
            kind: SessionEntryKind::Message(sample_message("msg")),
        },
        SessionEntry {
            meta: EntryMeta::new(None, Some("e-0".into()), None, serde_json::json!({"k": 1})),
            kind: SessionEntryKind::ModelChange {
                provider: Some("anthropic".into()),
                model_id: None,
            },
        },
        SessionEntry {
            meta: EntryMeta::without_raw(Some("e-2".into()), Some("e-0".into()), None),
            kind: SessionEntryKind::ThinkingLevelChange {
                level: Some("high".into()),
            },
        },
        SessionEntry {
            meta: EntryMeta::without_raw(Some("e-3".into()), None, None),
            kind: SessionEntryKind::Usage,
        },
        SessionEntry {
            meta: EntryMeta::without_raw(Some("e-4".into()), None, None),
            kind: SessionEntryKind::ContextMetadata,
        },
        SessionEntry {
            meta: EntryMeta::without_raw(Some("e-5".into()), None, None),
            kind: SessionEntryKind::CustomState {
                custom_type: Some("codemode-store".into()),
            },
        },
        SessionEntry {
            meta: {
                let mut meta = EntryMeta::without_raw(Some("e-6".into()), None, None);
                meta.canonical_kind = CanonicalEntryKind::Message;
                meta
            },
            kind: SessionEntryKind::CustomMessage(sample_message("custom")),
        },
        SessionEntry {
            meta: EntryMeta::without_raw(Some("e-7".into()), None, None),
            kind: SessionEntryKind::Label,
        },
        SessionEntry {
            meta: {
                let mut meta = EntryMeta::without_raw(Some("e-8".into()), None, None);
                meta.canonical_kind = CanonicalEntryKind::Other;
                meta
            },
            kind: SessionEntryKind::SessionInfo {
                name: Some("renamed".into()),
            },
        },
        SessionEntry {
            meta: EntryMeta::without_raw(Some("e-9".into()), None, None),
            kind: SessionEntryKind::BranchSummary(sample_message("branch")),
        },
        SessionEntry {
            meta: EntryMeta::without_raw(Some("e-10".into()), None, None),
            kind: SessionEntryKind::Compaction(sample_message("compaction")),
        },
        SessionEntry {
            meta: EntryMeta::without_raw(Some("e-11".into()), None, None),
            kind: SessionEntryKind::CompactionMarker,
        },
        SessionEntry {
            meta: EntryMeta::without_raw(None, None, Some("2026-11-24T00:00:00Z".into())),
            kind: SessionEntryKind::SessionHeader,
        },
        SessionEntry {
            meta: EntryMeta::without_raw(Some("e-13".into()), None, None),
            kind: SessionEntryKind::Unknown {
                entry_type: Some("future_record".into()),
            },
        },
    ];

    let session = SessionKey {
        workspace: WorkspaceKey {
            backend: BackendId::parse("local").unwrap(),
            workspace: WorkspaceId::parse("ws-1").unwrap(),
        },
        session: SessionId::new("sess-1"),
    };
    let service = ServiceId {
        backend: BackendId::parse("local").unwrap(),
        epoch: u128::MAX - 7,
    };
    let page = api::SessionHistoryPage {
        session,
        service,
        incarnation: 42,
        view: "hp-view".into(),
        entries: entries.clone(),
        next_older: Some("hp-older".into()),
        continuity: None,
        source_bytes: 123_456,
        scanned_bytes: 234_567,
    };
    let owned_page = WireQueryResult::SessionHistoryPage((&page).into());
    let borrowed_page = BorrowedQueryResult::session_history_page(&page);
    assert_eq!(
        serde_json::to_vec(&borrowed_page).unwrap(),
        serde_json::to_vec(&owned_page).unwrap()
    );

    let mut usage = UsageSnapshot::default();
    usage.provider = Some("anthropic".into());
    usage.model = Some("claude".into());
    usage.context_tokens = Some(50);
    usage.total.input = 10;
    usage.total.output = 20;
    usage.total.total = 30;
    let batch = HistoryBatch {
        entries,
        leaf_id: Some("e-13".into()),
        usage: Some(usage),
        hooks: vec![HookObservation {
            id: "1".into(),
            event_name: "pre-tool".into(),
            state: HookState::Running,
            entries: vec![HookEntry {
                kind: HookEntryKind::Context,
                text: "done".into(),
            }],
            status_message: Some("running".into()),
            duration: Some(std::time::Duration::from_millis(42)),
            live: true,
            raw: serde_json::json!({"hook": true}),
        }],
        hook_retention: Some(HookRetention {
            source_id: "src-1".into(),
            revision: 3,
            retained_ids: vec!["1".into()],
            omitted_observations: 2,
            live: false,
        }),
    };
    let owned_batch = WireQueryResult::History((&batch).into());
    let borrowed_batch = BorrowedQueryResult::history(&batch);
    assert_eq!(
        serde_json::to_vec(&borrowed_batch).unwrap(),
        serde_json::to_vec(&owned_batch).unwrap()
    );
}

#[test]
fn prompt_with_images_deserializes_with_and_without_client_message_id() {
    let session = WireSessionKey {
        workspace: WireWorkspaceKey {
            backend: "local".into(),
            workspace: "ws".into(),
        },
        session: "s-1".into(),
    };
    let with_id = WireCommand::PromptWithImages {
        session,
        text: "hi".into(),
        images: vec![],
        mode: crate::session::WirePromptMode::Prompt,
        client_message_id: Some("local-abc-1".into()),
    };
    let json = serde_json::to_value(&with_id).unwrap();
    assert_eq!(json["client_message_id"], "local-abc-1");
    let roundtrip: WireCommand = serde_json::from_value(json.clone()).unwrap();
    assert_eq!(roundtrip, with_id);

    let mut legacy = json;
    legacy.as_object_mut().unwrap().remove("client_message_id");
    let parsed: WireCommand = serde_json::from_value(legacy).unwrap();
    match parsed {
        WireCommand::PromptWithImages {
            client_message_id, ..
        } => assert_eq!(client_message_id, None),
        other => panic!("unexpected command: {other:?}"),
    }
}

#[test]
fn register_workspace_request_roundtrips_placeholder_name_and_defaults_false() {
    let mut request = WireRegisterWorkspaceRequest::new(wire_definition());
    assert!(!request.placeholder_name);
    let default_json = serde_json::to_value(&request).unwrap();
    assert!(default_json.get("placeholder_name").is_none());
    let decoded_default: WireRegisterWorkspaceRequest =
        serde_json::from_value(default_json).unwrap();
    assert!(!decoded_default.placeholder_name);

    request.placeholder_name = true;
    let json = serde_json::to_value(&request).unwrap();
    assert_eq!(json["placeholder_name"], true);
    let decoded: WireRegisterWorkspaceRequest = serde_json::from_value(json).unwrap();
    assert!(decoded.placeholder_name);
}
