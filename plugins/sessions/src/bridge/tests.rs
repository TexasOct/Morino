//! Unit tests for the `morino-ui-sessions/native` bridge DTOs, delta engine, and fallback behavior.

use std::sync::Arc;

use morino_api::{BackendId, SessionKey, WorkspaceKey};
use morino_domain::{ActivityState, SessionId, workspace::WorkspaceId};
use morino_ui_text::native::ReadingKind;

use super::{
    MorinoSessions, compute_transcript_delta, projection,
    types::{SessionBridgeCommand, TranscriptRowDto},
};
use crate::message::{
    presentation::DisplayKey,
    rows::{
        ActivityVisual, RowId, RowPresentation, RowRecord, Section, SectionPresentation,
        TranscriptRow,
    },
};

fn sample_key() -> SessionKey {
    SessionKey {
        workspace: WorkspaceKey {
            backend: BackendId::parse("local").expect("backend id"),
            workspace: WorkspaceId::new(),
        },
        session: SessionId::new("test-session"),
    }
}

fn sample_row(id: &str, text: &str) -> TranscriptRowDto {
    TranscriptRowDto {
        id: id.to_owned(),
        presentation: "assistant".to_owned(),
        activity_visual: "other".to_owned(),
        activity_state: None,
        alert_tone: None,
        group: false,
        disclosure: false,
        expandable: false,
        error: false,
        repeat_count: 1,
        title: text.to_owned(),
        summary: String::new(),
        status: String::new(),
        activity_status: String::new(),
        accessibility_label: text.to_owned(),
        sent_at_text: None,
        work_started_at_ms: None,
        work_footer: false,
        execution_duration_text: None,
        turn_break_after: false,
        reply_copy_text: Some(text.to_owned()),
        reply_timestamp: None,
        sections: Vec::new(),
        children: Vec::new(),
        status_is_activity: false,
        status_only: false,
        compact_info: false,
        command_group: false,
        delivery_state: "confirmed".to_owned(),
        delivery_error: None,
        client_message_id: None,
        local_created_at_ms: None,
    }
}

#[test]
fn unavailable_snapshots_return_typed_dtos() {
    let ws = MorinoSessions::workspace_snapshot();
    assert!(!ws.connected);
    assert!(ws.create_disabled);
    assert!(ws.sessions.is_empty());

    let key = serde_json::to_string(&sample_key()).expect("session key json");
    let session = MorinoSessions::session_snapshot(key);
    assert_eq!(session.status, "loading");
    assert!(session.rows.is_empty());

    let draft = MorinoSessions::draft_snapshot(None);
    assert!(!draft.connected);
    assert!(!draft.busy);
    assert_eq!(draft.reset_seq, 0);
}

#[test]
fn dispatch_rejects_malformed_json_gracefully() {
    let res = MorinoSessions::dispatch("{not valid".to_owned());
    assert!(!res.ok);
    assert!(res.error.is_some());
}

#[test]
fn command_enum_uses_camelcase_tagged_schema() {
    let key = serde_json::to_string(&sample_key()).expect("key json");
    let raw = serde_json::json!({
        "type": "composerSend",
        "sessionKeyJson": key,
    })
    .to_string();
    let parsed: SessionBridgeCommand = serde_json::from_str(&raw).expect("parse command");
    assert!(matches!(parsed, SessionBridgeCommand::ComposerSend { .. }));
}

#[test]
fn transcript_delta_covers_initial_unchanged_patch_append_and_reset() {
    let r1 = sample_row("1", "one");
    let r2 = sample_row("2", "two");
    let r2_stream = sample_row("2", "two streaming");
    let r3 = sample_row("3", "three");
    let r0 = sample_row("0", "older");

    // Initial load: reset with all rows.
    let initial = compute_transcript_delta(None, &[r1.clone(), r2.clone()], 1);
    assert!(initial.reset);
    assert!(!initial.unchanged);
    assert_eq!(initial.total, 2);
    assert_eq!(initial.tail_rows.len(), 2);

    // Unchanged fast-path.
    let unchanged = compute_transcript_delta(
        Some(&[r1.clone(), r2.clone()]),
        &[r1.clone(), r2.clone()],
        1,
    );
    assert!(unchanged.unchanged);
    assert!(!unchanged.reset);
    assert!(unchanged.patches.is_empty());
    assert!(unchanged.tail_rows.is_empty());

    // Single-row streaming patch in place.
    let patched = compute_transcript_delta(
        Some(&[r1.clone(), r2.clone()]),
        &[r1.clone(), r2_stream.clone()],
        2,
    );
    assert!(!patched.unchanged);
    assert!(!patched.reset);
    assert_eq!(patched.patches.len(), 1);
    assert_eq!(patched.patches[0].index, 1);
    assert_eq!(patched.patches[0].row.title, "two streaming");
    assert!(patched.tail_rows.is_empty());

    // Tail append with prefix preserved (and in-place patch of row 2).
    let appended = compute_transcript_delta(
        Some(&[r1.clone(), r2.clone()]),
        &[r1.clone(), r2_stream.clone(), r3.clone()],
        3,
    );
    assert!(!appended.unchanged);
    assert!(!appended.reset);
    assert_eq!(appended.patch_start, 2);
    assert_eq!(appended.tail_rows.len(), 1);
    assert_eq!(appended.tail_rows[0].id, "3");
    assert_eq!(appended.patches.len(), 1);
    assert_eq!(appended.patches[0].index, 1);

    // History prepend keeps the existing suffix intact and emits prepend_rows.
    let mut r1_updated = r1.clone();
    r1_updated.turn_break_after = true;
    let prepended = compute_transcript_delta(
        Some(&[r1.clone(), r2.clone()]),
        &[r0.clone(), r1_updated, r2.clone()],
        4,
    );
    assert!(!prepended.unchanged);
    assert!(!prepended.reset);
    assert_eq!(prepended.patch_start, 2);
    assert_eq!(prepended.prepend_rows, vec![r0]);
    assert!(prepended.tail_rows.is_empty());
    assert_eq!(prepended.patches.len(), 1);
    assert_eq!(prepended.patches[0].index, 1);
    assert!(prepended.patches[0].row.turn_break_after);

    // Unrelated structural change still falls back to full reset.
    let replaced = compute_transcript_delta(Some(&[r1, r2]), &[r3], 5);
    assert!(replaced.reset);
    assert!(replaced.prepend_rows.is_empty());
    assert_eq!(replaced.tail_rows.len(), 1);
}

#[test]
fn transcript_row_projection_preserves_structure_and_turn_breaks() {
    let user_row = TranscriptRow::from_test_record(RowRecord {
        id: RowId::new(7, DisplayKey(1)),
        presentation: RowPresentation::User,
        activity_visual: ActivityVisual::Other,
        alert: None,
        title: String::new(),
        status: String::new(),
        status_is_activity: false,
        compact_info: false,
        status_only: false,
        command_group: false,
        activity_state: None,
        activity_status: String::new(),
        execution_duration: None,
        summary: String::new(),
        expandable: false,
        disclosure: false,
        sources: Vec::new(),
        accessibility_label: String::new(),
        error: false,
        repeat_count: 1,
        sections: vec![Section {
            key: (RowId::new(7, DisplayKey(1)), None, 0, 0),
            presentation: SectionPresentation::Body,
            streaming: false,
            label: String::new(),
            text: Arc::from("Hello"),
            kind: ReadingKind::Plain,
            formatted: None,
            markdown_context: None,
            image: None,
            file: None,
        }],
        sent_at: None,
        work_started_at: None,
        work_footer: false,
        group: false,
        children: Vec::new(),
        delivery_state: None,
        delivery_error: None,
        client_message_id: None,
        local_created_at_ms: None,
    });
    let assistant_row = TranscriptRow::from_test_record(RowRecord {
        id: RowId::new(7, DisplayKey(2)),
        presentation: RowPresentation::Assistant,
        activity_visual: ActivityVisual::Tool,
        alert: None,
        title: "Read file".to_owned(),
        status: String::new(),
        status_is_activity: false,
        compact_info: false,
        status_only: false,
        command_group: false,
        activity_state: Some(ActivityState::Succeeded),
        activity_status: String::new(),
        execution_duration: None,
        summary: "Cargo.toml".to_owned(),
        expandable: true,
        disclosure: true,
        sources: Vec::new(),
        accessibility_label: "Read file".to_owned(),
        error: false,
        repeat_count: 1,
        sections: vec![Section {
            key: (RowId::new(7, DisplayKey(2)), None, 0, 0),
            presentation: SectionPresentation::Code,
            streaming: false,
            label: "Output".to_owned(),
            text: Arc::from("[package]"),
            kind: ReadingKind::Code(Some("toml".to_owned())),
            formatted: None,
            markdown_context: None,
            image: None,
            file: None,
        }],
        sent_at: None,
        work_started_at: None,
        work_footer: false,
        group: false,
        children: Vec::new(),
        delivery_state: None,
        delivery_error: None,
        client_message_id: None,
        local_created_at_ms: None,
    });

    let dtos = projection::project_transcript_rows(&[user_row, assistant_row]);
    assert_eq!(dtos.len(), 2);
    assert!(dtos[0].turn_break_after);
    assert_eq!(dtos[0].presentation, "user");
    assert!(!dtos[1].turn_break_after);
    assert_eq!(dtos[1].activity_visual, "tool");
    assert_eq!(dtos[1].activity_state.as_deref(), Some("succeeded"));
    assert_eq!(dtos[1].reply_copy_text.as_deref(), Some("[package]"));
    assert_eq!(dtos[1].sections[0].code_language.as_deref(), Some("toml"));
    assert!(!dtos[1].status_is_activity);
    assert!(!dtos[1].status_only);
    assert!(!dtos[1].compact_info);
    assert!(!dtos[1].command_group);
    assert_eq!(dtos[0].delivery_state, "confirmed");
    assert_eq!(dtos[1].delivery_state, "confirmed");
}

#[test]
fn sending_to_confirmed_delta_is_sparse_patch_not_reset() {
    let mut sending =
        projection::project_transcript_rows(&[TranscriptRow::from_test_record(RowRecord {
            id: RowId::new(9, DisplayKey(10)),
            presentation: RowPresentation::User,
            activity_visual: ActivityVisual::Other,
            alert: None,
            title: String::new(),
            status: String::new(),
            status_is_activity: false,
            compact_info: false,
            status_only: false,
            command_group: false,
            activity_state: None,
            activity_status: String::new(),
            execution_duration: None,
            summary: String::new(),
            expandable: false,
            disclosure: false,
            sources: Vec::new(),
            accessibility_label: String::new(),
            error: false,
            repeat_count: 1,
            sections: Vec::new(),
            sent_at: None,
            work_started_at: None,
            work_footer: false,
            group: false,
            children: Vec::new(),
            delivery_state: Some(crate::message::rows::RowDeliveryState::Sending),
            delivery_error: None,
            client_message_id: Some("local-9".to_owned()),
            local_created_at_ms: Some(1234),
        })]);
    assert_eq!(sending[0].delivery_state, "sending");
    let mut confirmed = sending.clone();
    confirmed[0].delivery_state = "confirmed".to_owned();
    confirmed[0].client_message_id = None;
    confirmed[0].local_created_at_ms = None;

    let delta = super::cache::compute_transcript_delta(Some(&sending), &confirmed, 2);
    assert!(
        !delta.reset,
        "confirmation must patch in place without resetting list"
    );
    assert_eq!(delta.patches.len(), 1);
    assert_eq!(delta.patches[0].index, 0);
    assert_eq!(delta.patches[0].row.delivery_state, "confirmed");
    assert_eq!(delta.patches[0].row.id, sending[0].id);
    sending.clear();
}

#[test]
fn composer_stays_present_across_dormant_to_running_incarnation_transition() {
    use morino_api::ServiceId;
    use morino_domain::RuntimeState;
    use morino_ui_core::runtime::scope::ScopeStamp;
    use morino_ui_surface::plugin::{DemandLedger, ServiceContainer};
    use nsh_core::element::reactive::{Runtime, create_root};

    use crate::{
        reading::row::{RowRecord, SessionRow},
        surface::SessionBinding,
    };

    let key = sample_key();
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (owner, ()) = create_root(|| {
        let binding = SessionBinding::new(None);
        binding.scope.set(ScopeStamp {
            request: 1,
            workspace: Some(key.workspace.clone()),
            service: Some(ServiceId {
                backend: key.workspace.backend.clone(),
                epoch: 1,
            }),
            ..Default::default()
        });

        let make_row = |incarnation: Option<u64>, state: RuntimeState| {
            SessionRow::from_record(RowRecord {
                key: key.clone(),
                title: "Dormant test".to_owned(),
                state,
                revision: 1,
                generation: incarnation,
                incarnation,
                transcript: Arc::new(Vec::new()),
                reading_namespace: 1,
                composer: Default::default(),
                completion: Default::default(),
                agent: Default::default(),
                session_settings: Default::default(),
                subagents: Default::default(),
                stop: Default::default(),
                queue: Default::default(),
                pending_local_queue: Vec::new(),
                recovery_status: String::new(),
                permissions: Vec::new(),
                extension: None,
                permission_timeout: None,
                history_error: None,
            })
        };

        binding.window.store.update(|store| {
            store.rows = vec![make_row(None, RuntimeState::Dormant)];
        });

        super::install_runtime(
            binding.clone(),
            DemandLedger::default(),
            ServiceContainer::default(),
        );
        super::TSX_READING_TOKENS.with(|tokens| {
            tokens
                .borrow_mut()
                .insert("reader-1".to_owned(), key.clone());
        });

        super::with_runtime(|rt| {
            super::refresh_cache(rt);
            let meta = projection::project_session_meta(rt, &key, 1, 0);
            assert!(
                meta.composer.is_some(),
                "dormant session must expose composer before agent starts"
            );
        });
        super::BRIDGE_CACHE.with(|cache| {
            assert!(
                cache
                    .borrow()
                    .sessions
                    .get(&key)
                    .is_some_and(|entry| entry.meta.composer.is_some()),
                "cached dormant snapshot must include composer"
            );
        });

        for next_incarnation in [Some(1), Some(2)] {
            binding.window.store.update(|store| {
                store.rows = vec![make_row(next_incarnation, RuntimeState::Starting)];
            });
            binding
                .window
                .store
                .with_untracked(|store| binding.window.collect_retired_composers(&store.rows));
            super::with_runtime(|rt| {
                super::refresh_cache(rt);
                let meta = projection::project_session_meta(rt, &key, 1, 0);
                assert!(
                    meta.composer.is_some(),
                    "composer must stay present across incarnation {next_incarnation:?}"
                );
            });
            super::BRIDGE_CACHE.with(|cache| {
                assert!(
                    cache
                        .borrow()
                        .sessions
                        .get(&key)
                        .is_some_and(|entry| entry.meta.composer.is_some()),
                    "cached snapshot must keep composer across incarnation {next_incarnation:?}"
                );
            });
        }

        super::clear_runtime();
    });
    owner.dispose();
}

#[test]
fn session_row_without_transcript_clears_rows_and_preserves_publication() {
    use morino_domain::RuntimeState;

    use crate::reading::row::{RowRecord as SessionRowRecord, SessionRow};

    let key = sample_key();
    let row = TranscriptRow::from_test_record(RowRecord {
        id: RowId::new(1, DisplayKey(1)),
        presentation: RowPresentation::Assistant,
        activity_visual: ActivityVisual::Other,
        alert: None,
        title: "Hello".to_owned(),
        status: String::new(),
        status_is_activity: false,
        compact_info: false,
        status_only: false,
        command_group: false,
        activity_state: None,
        activity_status: String::new(),
        execution_duration: None,
        summary: String::new(),
        expandable: false,
        disclosure: false,
        sources: Vec::new(),
        accessibility_label: String::new(),
        error: false,
        repeat_count: 1,
        sections: Vec::new(),
        sent_at: None,
        work_started_at: None,
        work_footer: false,
        group: false,
        children: Vec::new(),
        delivery_state: None,
        delivery_error: None,
        client_message_id: None,
        local_created_at_ms: None,
    });
    let full = SessionRow::from_record(SessionRowRecord {
        key,
        title: "With transcript".to_owned(),
        state: RuntimeState::Idle,
        revision: 3,
        generation: Some(1),
        incarnation: Some(2),
        transcript: Arc::new(vec![row]),
        reading_namespace: 5,
        composer: Default::default(),
        completion: Default::default(),
        agent: Default::default(),
        session_settings: Default::default(),
        subagents: Default::default(),
        stop: Default::default(),
        queue: Default::default(),
        pending_local_queue: Vec::new(),
        recovery_status: String::new(),
        permissions: Vec::new(),
        extension: None,
        permission_timeout: None,
        history_error: None,
    });
    let stripped = full.without_transcript();
    assert_eq!(full.transcript.len(), 1);
    assert!(stripped.transcript.is_empty());
    assert_eq!(stripped.publication(), full.publication());
    assert_eq!(stripped.title, full.title);
    assert_eq!(stripped.incarnation, full.incarnation);
}

#[test]
fn cached_session_entry_preserves_meta_rev_and_reader_skips_redundant_polls() {
    use morino_api::ServiceId;
    use morino_domain::RuntimeState;
    use morino_ui_core::runtime::scope::ScopeStamp;
    use morino_ui_surface::plugin::{DemandLedger, ServiceContainer};
    use nsh_core::element::reactive::{Runtime, create_root};

    use crate::{
        reading::row::{RowRecord, SessionRow},
        surface::SessionBinding,
    };

    let key = sample_key();
    let key_json = serde_json::to_string(&key).expect("key json");
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (owner, ()) = create_root(|| {
        let binding = SessionBinding::new(None);
        binding.scope.set(ScopeStamp {
            request: 1,
            workspace: Some(key.workspace.clone()),
            service: Some(ServiceId {
                backend: key.workspace.backend.clone(),
                epoch: 1,
            }),
            ..Default::default()
        });
        let make_row = |title: &str| {
            SessionRow::from_record(RowRecord {
                key: key.clone(),
                title: title.to_owned(),
                state: RuntimeState::Idle,
                revision: 1,
                generation: Some(1),
                incarnation: Some(1),
                transcript: Arc::new(Vec::new()),
                reading_namespace: 1,
                composer: Default::default(),
                completion: Default::default(),
                agent: Default::default(),
                session_settings: Default::default(),
                subagents: Default::default(),
                stop: Default::default(),
                queue: Default::default(),
                pending_local_queue: Vec::new(),
                recovery_status: String::new(),
                permissions: Vec::new(),
                extension: None,
                permission_timeout: None,
                history_error: None,
            })
        };
        binding.window.store.update(|store| {
            store.rows = vec![make_row("Alpha")];
        });

        super::install_runtime(
            binding.clone(),
            DemandLedger::default(),
            ServiceContainer::default(),
        );
        let mut reader = super::SessionReader::open(key_json);
        super::with_runtime(super::refresh_cache);
        let first_meta = reader.meta_if_changed();
        assert!(first_meta.is_some());
        assert_eq!(first_meta.as_ref().unwrap().title, "Alpha");
        let first_rev = super::BRIDGE_CACHE.with(|c| c.borrow().sessions[&key].meta_rev);

        // Redundant refresh without any changes keeps meta_rev stable and returns None.
        super::with_runtime(super::refresh_cache);
        let second_rev = super::BRIDGE_CACHE.with(|c| c.borrow().sessions[&key].meta_rev);
        assert_eq!(second_rev, first_rev);
        assert!(reader.meta_if_changed().is_none());

        // Real metadata update advances meta_rev and delivers updated snapshot.
        binding.window.store.update(|store| {
            store.rows = vec![make_row("Beta")];
        });
        super::with_runtime(super::refresh_cache);
        let third_rev = super::BRIDGE_CACHE.with(|c| c.borrow().sessions[&key].meta_rev);
        assert_ne!(third_rev, first_rev);
        let updated = reader.meta_if_changed();
        assert_eq!(updated.as_ref().map(|m| m.title.as_str()), Some("Beta"));
        assert!(reader.meta_if_changed().is_none());

        drop(reader);
        super::clear_runtime();
    });
    owner.dispose();
}

#[test]
fn sync_reading_demands_disposes_token_owners_on_release() {
    use morino_ui_surface::plugin::{DemandKey, DemandLedger, ServiceContainer};
    use nsh_core::element::reactive::{Runtime, create_root};

    use crate::surface::SessionBinding;

    let key = sample_key();
    let resource_key = crate::window::identity::key_text(&key);
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (owner, ()) = create_root(|| {
        let binding = SessionBinding::new(None);
        let demands = DemandLedger::default();
        super::install_runtime(binding, demands.clone(), ServiceContainer::default());

        super::TSX_READING_TOKENS.with(|tokens| {
            tokens.borrow_mut().insert("tok-1".to_owned(), key.clone());
        });
        super::with_runtime(super::sync_reading_demands);
        let demand_key = DemandKey::new("session_reading", resource_key);
        assert_eq!(demands.references(&demand_key), 1);

        let token_owner =
            super::with_runtime(|rt| rt.reading_handles.borrow()["tok-1"].0).expect("token owner");
        assert!(token_owner.is_live());

        super::TSX_READING_TOKENS.with(|tokens| {
            tokens.borrow_mut().remove("tok-1");
        });
        super::with_runtime(super::sync_reading_demands);
        assert_eq!(demands.references(&demand_key), 0);
        assert!(
            !token_owner.is_live(),
            "released demand owner must be disposed"
        );

        super::clear_runtime();
    });
    owner.dispose();
}

#[test]
fn composer_select_setting_propagates_refusal_and_dispatches_new_agent_session() {
    use morino_api::{
        BackendId, ServiceId,
        commands::{ModelChoice, SettingsIntent},
        snapshots::{SettingAction, SettingChoice, SettingControl},
    };
    use morino_domain::{RuntimeState, workspace::ProjectId};
    use morino_ui_core::runtime::scope::ScopeStamp;
    use morino_ui_surface::plugin::{DemandLedger, ServiceContainer};
    use nsh_core::element::reactive::{Runtime, create_root};

    use crate::{
        composer::port::SessionPort,
        controller::{
            AgentIntent, AgentTarget, AgentView, DecisionIntent, DiscoveryIntent, RemoveAttachment,
            SendIntent, StopIntent,
        },
        reading::row::{RowRecord, SessionRow},
        surface::SessionBinding,
    };

    #[derive(Default)]
    struct StubPort {
        new_agents: std::cell::RefCell<Vec<AgentIntent>>,
    }
    impl SessionPort for StubPort {
        fn edit(
            &self,
            _: SessionKey,
            _: morino_domain::session::DraftMode,
            _: u64,
            _: u64,
            _: String,
        ) -> Result<u64, String> {
            Ok(1)
        }
        fn take_applied_edits(&self) -> Vec<crate::composer::edits::EditAck> {
            Vec::new()
        }
        fn acknowledge_binding(&self, _: u64, _: SessionKey, _: u64, _: u64) -> Result<(), String> {
            Ok(())
        }
        fn send(&self, _: u64, _: SendIntent) -> Result<(), String> {
            Ok(())
        }
        fn stop_work(&self, _: u64, _: StopIntent) -> Result<(), String> {
            Ok(())
        }
        fn remove_attachment(&self, _: RemoveAttachment) -> Result<(), String> {
            Ok(())
        }
        fn discover_commands(&self, _: u64, _: DiscoveryIntent) -> Result<(), String> {
            Ok(())
        }
        fn decide(&self, _: u64, _: DecisionIntent) -> Result<(), String> {
            Ok(())
        }
        fn new_agent_session(&self, _: u64, intent: AgentIntent) -> Result<(), String> {
            self.new_agents.borrow_mut().push(intent);
            Ok(())
        }
        fn session_settings(&self, _: crate::controller::SettingsSubmission) -> Result<(), String> {
            Ok(())
        }
    }

    let key = sample_key();
    let key_json = serde_json::to_string(&key).expect("key json");
    let project =
        ProjectId::from_persisted_path(std::path::Path::new("/tmp/morino-test")).expect("project");
    let service = ServiceId {
        backend: BackendId::parse("local").expect("backend"),
        epoch: 1,
    };
    let target = AgentTarget {
        service: service.clone(),
        session: key.clone(),
        incarnation: 1,
        generation: Some(1),
        revision: 1,
        connection: 1,
        project: project.clone(),
    };
    let new_agent_choice = SettingChoice::new(
        "session-agent-option-codex",
        "Codex",
        SettingAction::NewAgentSession {
            project,
            agent: "codex".to_owned(),
        },
    );
    let disabled_model_choice = {
        let mut c = SettingChoice::new(
            "m-disabled",
            "Disabled",
            SettingAction::Settings(SettingsIntent::Model(ModelChoice {
                provider: "p".to_owned(),
                id: "m".to_owned(),
            })),
        );
        c.enabled = false;
        c
    };
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (owner, ()) = create_root(|| {
        let port = std::rc::Rc::new(StubPort::default());
        let binding = SessionBinding::new(None);
        *binding.window.port.borrow_mut() = Some(port.clone());
        binding.scope.set(ScopeStamp {
            request: 1,
            workspace: Some(key.workspace.clone()),
            service: Some(service),
            ..Default::default()
        });
        let mut row = RowRecord {
            key: key.clone(),
            title: "Settings".to_owned(),
            state: RuntimeState::Idle,
            revision: 1,
            generation: Some(1),
            incarnation: Some(1),
            transcript: Arc::new(Vec::new()),
            reading_namespace: 1,
            composer: Default::default(),
            completion: Default::default(),
            agent: AgentView {
                target: Some(target.clone()),
                control: Some(SettingControl::new(
                    "Claude",
                    true,
                    vec![new_agent_choice.clone()],
                )),
                enabled: true,
                status: String::new(),
            },
            session_settings: Arc::new(crate::controller::SettingsView {
                target: Some(target),
                model: Some(SettingControl::new(
                    "Current",
                    true,
                    vec![disabled_model_choice],
                )),
                enabled: true,
                ..Default::default()
            }),
            subagents: Default::default(),
            stop: Default::default(),
            queue: Default::default(),
            pending_local_queue: Vec::new(),
            recovery_status: String::new(),
            permissions: Vec::new(),
            extension: None,
            permission_timeout: None,
            history_error: None,
        };
        row.session_settings = Arc::new({
            let mut s = (*row.session_settings).clone();
            s.agent = Some(SettingControl::new("Claude", true, vec![new_agent_choice]));
            s
        });
        binding.window.store.update(|store| {
            store.rows = vec![SessionRow::from_record(row)];
        });

        super::install_runtime(
            binding,
            DemandLedger::default(),
            ServiceContainer::default(),
        );
        super::with_runtime(|rt| {
            // Disabled model choice must report an error instead of returning Ok.
            let refused_cmd = serde_json::json!({
                "type": "composerSelectSetting",
                "sessionKeyJson": key_json,
                "slot": "model",
                "choiceId": "m-disabled",
            })
            .to_string();
            let refused = super::commands::dispatch(rt, &refused_cmd);
            assert!(!refused.ok, "refused setting change must return ok=false");

            // NewAgentSession choice dispatches through SessionPort::new_agent_session.
            let agent_cmd = serde_json::json!({
                "type": "composerSelectSetting",
                "sessionKeyJson": key_json,
                "slot": "agent",
                "choiceId": "session-agent-option-codex",
            })
            .to_string();
            let accepted = super::commands::dispatch(rt, &agent_cmd);
            assert!(
                accepted.ok,
                "expected new agent session ok, got {:?}",
                accepted.error
            );
        });
        assert_eq!(port.new_agents.borrow().len(), 1);
        assert_eq!(
            port.new_agents.borrow()[0].choice.id,
            "session-agent-option-codex"
        );
        super::clear_runtime();
    });
    owner.dispose();
}

#[test]
fn pending_local_queue_projects_into_queue_cards_as_mutating_follow_up() {
    use morino_api::ServiceId;
    use morino_domain::RuntimeState;
    use morino_ui_core::runtime::scope::ScopeStamp;
    use morino_ui_surface::plugin::{DemandLedger, ServiceContainer};
    use nsh_core::element::reactive::{Runtime, create_root};

    use crate::{
        controller::PendingLocalQueueItem,
        reading::row::{RowRecord, SessionRow},
        surface::SessionBinding,
    };

    let key = sample_key();
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (owner, ()) = create_root(|| {
        let binding = SessionBinding::new(None);
        binding.scope.set(ScopeStamp {
            request: 1,
            workspace: Some(key.workspace.clone()),
            service: Some(ServiceId {
                backend: key.workspace.backend.clone(),
                epoch: 1,
            }),
            ..Default::default()
        });
        binding.window.store.update(|store| {
            store.rows = vec![SessionRow::from_record(RowRecord {
                key: key.clone(),
                title: "Queue test".to_owned(),
                state: RuntimeState::Idle,
                revision: 1,
                generation: Some(1),
                incarnation: Some(1),
                transcript: Arc::new(Vec::new()),
                reading_namespace: 1,
                composer: Default::default(),
                completion: Default::default(),
                agent: Default::default(),
                session_settings: Default::default(),
                subagents: Default::default(),
                stop: Default::default(),
                queue: Default::default(),
                pending_local_queue: vec![PendingLocalQueueItem {
                    id: "local-queue-local-2".to_owned(),
                    text: "queued second".to_owned(),
                    image_count: 1,
                }],
                recovery_status: String::new(),
                permissions: Vec::new(),
                extension: None,
                permission_timeout: None,
                history_error: None,
            })];
        });

        super::install_runtime(
            binding,
            DemandLedger::default(),
            ServiceContainer::default(),
        );
        super::TSX_READING_TOKENS.with(|tokens| {
            tokens
                .borrow_mut()
                .insert("reader-queue".to_owned(), key.clone());
        });
        super::with_runtime(|rt| {
            super::refresh_cache(rt);
            let meta = projection::project_session_meta(rt, &key, 1, 0);
            let queue = &meta.composer.as_ref().expect("composer snapshot").queue;
            assert_eq!(queue.cards.len(), 1);
            let card = &queue.cards[0];
            assert_eq!(card.id, "local-queue-local-2");
            assert_eq!(card.mode, "followUp");
            assert_eq!(card.text, "queued second");
            assert_eq!(card.image_count, 1);
            assert!(!card.mutable);
            assert!(!card.resume);
            assert!(!card.priority);
            assert!(!card.send_now);
            assert!(!card.can_move_up);
            assert!(!card.can_move_down);
            assert!(card.mutating);
        });
        super::clear_runtime();
    });
    owner.dispose();
}

#[test]
fn project_selectors_filters_disabled_session_agents_but_keeps_selected() {
    use morino_api::{
        ServiceId,
        snapshots::{SettingAction, SettingChoice, SettingControl},
    };
    use morino_ui_core::runtime::scope::ScopeStamp;
    use morino_ui_surface::plugin::{DemandLedger, HostAgentsCache, ServiceContainer};
    use nsh_core::element::reactive::{Runtime, create_root};

    use crate::{controller::SettingsView, surface::SessionBinding};

    let key = sample_key();
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (owner, ()) = create_root(|| {
        let binding = SessionBinding::new(None);
        binding.scope.set(ScopeStamp {
            request: 1,
            workspace: Some(key.workspace.clone()),
            service: Some(ServiceId {
                backend: key.workspace.backend.clone(),
                epoch: 1,
            }),
        });
        let services = ServiceContainer::default();
        let cache = std::rc::Rc::new(HostAgentsCache::new());
        cache.set(
            key.workspace.backend.as_str(),
            serde_json::json!({
                "schema": morino_wire::WIRE_SCHEMA_VERSION,
                "session_agents": [
                    { "id": "pi", "label": "Pi", "kind": "builtin", "protocol": "custom", "enabled": false, "executable": "", "args": [], "env": [], "supports_system_prompt": true, "default_bin": "pi" },
                    { "id": "claude", "label": "Claude Code", "kind": "builtin", "protocol": "custom", "enabled": false, "executable": "", "args": [], "env": [], "supports_system_prompt": true, "default_bin": "claude" },
                    { "id": "codex", "label": "Codex", "kind": "builtin", "protocol": "custom", "enabled": true, "executable": "", "args": [], "env": [], "supports_system_prompt": true, "default_bin": "codex" }
                ],
                "presets": [],
                "terminal_agents": []
            }),
        );
        services.register(cache);
        super::install_runtime(binding, DemandLedger::default(), services);
        let mut pi_choice = SettingChoice::new(
            "session-agent-option-pi",
            "Pi",
            SettingAction::EnsureRuntime {
                session: key.clone(),
            },
        );
        pi_choice.selected = true;
        pi_choice.enabled = false;
        let mut claude_choice = SettingChoice::new(
            "session-agent-option-claude",
            "Claude Code",
            SettingAction::EnsureRuntime {
                session: key.clone(),
            },
        );
        claude_choice.enabled = true;
        let mut codex_choice = SettingChoice::new(
            "session-agent-option-codex",
            "Codex",
            SettingAction::EnsureRuntime {
                session: key.clone(),
            },
        );
        codex_choice.enabled = true;
        let settings = SettingsView {
            agent: Some(SettingControl::new(
                "pi",
                true,
                vec![pi_choice, claude_choice, codex_choice],
            )),
            ..SettingsView::default()
        };
        super::with_runtime(|rt| {
            let dto = projection::project_selectors(rt, &settings);
            let ids = dto
                .agent
                .expect("agent selector")
                .choices
                .into_iter()
                .map(|c| c.id)
                .collect::<Vec<_>>();
            assert_eq!(
                ids,
                vec!["session-agent-option-pi", "session-agent-option-codex"]
            );
        });
        super::clear_runtime();
    });
    owner.dispose();
}

#[test]
fn project_subagents_summary_covers_empty_running_failed_omitted_and_legacy() {
    use morino_domain::session::subagents::{
        SubagentActivity, SubagentNode, SubagentNodeKind, SubagentSnapshot, SubagentState,
        observation::{
            ObservationCoverage, ObservationFreshness, ObservationIdentity, ObservationNode,
            ObservationNodeKind, ObservationOmitted, ObservationSnapshot,
        },
    };

    use morino_ui_surface::plugin::{DemandLedger, ServiceContainer};
    use nsh_core::element::reactive::{Runtime, create_root};

    use crate::{subagents::view_model::SubagentsView, surface::SessionBinding};

    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (owner, ()) = create_root(|| {
        super::install_runtime(
            SessionBinding::new(None),
            DemandLedger::default(),
            ServiceContainer::default(),
        );
        super::with_runtime(|rt| {
            let parent_key = sample_key();
            // Empty view stays hidden (None).
            assert_eq!(
                projection::project_subagents_summary(rt, &parent_key, &SubagentsView::default()),
                None
            );

            // Observed snapshot with nested running + complete items and omitted count.
            let observed = ObservationSnapshot {
                kind: "subagent-observation".into(),
                inventory_mode: Some("acp-v2-subagents".into()),
                version: 1,
                owner_session_uuid: "parent".into(),
                epoch: "ep-1".into(),
                revision: 2,
                coverage: ObservationCoverage {
                    complete: false,
                    modes: vec!["acp-v2".into()],
                    limitations: Vec::new(),
                },
                roots: vec![ObservationNode {
                    identity: ObservationIdentity {
                        owner_session_uuid: "parent".into(),
                        provider_id: "agy".into(),
                        run_id: "child-1".into(),
                        node_id: "child-1".into(),
                    },
                    parent: None,
                    kind: ObservationNodeKind::Agent,
                    label: "Researcher".into(),
                    state: SubagentState::Running,
                    mode: None,
                    execution: None,
                    detached: false,
                    workflow_key: None,
                    predecessor: None,
                    context: None,
                    runner: None,
                    freshness: Some(ObservationFreshness::Live),
                    controls: None,
                    started_at: Some(1_000.0),
                    updated_at: Some(2_000.0),
                    ended_at: None,
                    activity: Some(SubagentActivity {
                        state: Some("running".into()),
                        current_tool: Some("read".into()),
                        last_activity_at: Some(2_000.0),
                        current_tool_started_at: None,
                        turn_count: Some(2),
                        tool_count: Some(3),
                    }),
                    host_step: None,
                    children: vec![ObservationNode {
                        identity: ObservationIdentity {
                            owner_session_uuid: "parent".into(),
                            provider_id: "agy".into(),
                            run_id: "child-2".into(),
                            node_id: "child-2".into(),
                        },
                        parent: None,
                        kind: ObservationNodeKind::Agent,
                        label: "Helper".into(),
                        state: SubagentState::Complete,
                        mode: None,
                        execution: None,
                        detached: false,
                        workflow_key: None,
                        predecessor: None,
                        context: None,
                        runner: None,
                        freshness: Some(ObservationFreshness::Live),
                        controls: None,
                        started_at: Some(1_000.0),
                        updated_at: Some(5_000.0),
                        ended_at: Some(5_000.0),
                        activity: None,
                        host_step: None,
                        children: Vec::new(),
                    }],
                }],
                active_executions: 1,
                omitted: ObservationOmitted {
                    roots: 1,
                    nodes: 2,
                    history: 0,
                },
                history_error: None,
            };
            let view = SubagentsView {
                observed: Some(Arc::new(observed)),
                connected: true,
                ..SubagentsView::default()
            };
            let summary =
                projection::project_subagents_summary(rt, &parent_key, &view).expect("summary");
            assert_eq!(summary.total_count, 2);
            assert_eq!(summary.running_count, 1);
            assert_eq!(summary.status, "running");
            assert_eq!(summary.omitted_count, 3);
            assert_eq!(summary.items[0].current_tool.as_deref(), Some("read"));
            assert_eq!(summary.items[1].depth, 1);
            assert!(
                summary.items[0].panel_resource_key.starts_with("subagent:"),
                "panelResourceKey must be prefixed for SurfaceCore"
            );
            assert!(!summary.items[0].can_steer);

            // Legacy snapshot fallback without observation reports error status.
            let legacy = SubagentSnapshot {
                kind: "subagent-snapshot".into(),
                observation_companion: None,
                version: 1,
                generated_at: 1_000.0,
                caps: morino_domain::session::subagents::SubagentCaps {
                    max_runs: 64,
                    max_children_per_node: 32,
                    max_depth: 8,
                    max_string_length: 512,
                    max_serialized_bytes: 65_536,
                },
                omitted: morino_domain::session::subagents::SubagentOmitted {
                    runs: 0,
                    children: 0,
                    byte_limit_exceeded: false,
                },
                runs: vec![SubagentNode {
                    id: "legacy-1".into(),
                    label: "Failed Worker".into(),
                    kind: SubagentNodeKind::Subagent,
                    state: SubagentState::Failed,
                    activity: None,
                    host_step: None,
                    observation_target: None,
                    started_at: None,
                    updated_at: None,
                    ended_at: None,
                    children: Vec::new(),
                }],
            };
            let legacy_view = SubagentsView {
                inventory: Some(Arc::new(legacy)),
                connected: false,
                ..SubagentsView::default()
            };
            let legacy_summary =
                projection::project_subagents_summary(rt, &parent_key, &legacy_view)
                    .expect("legacy summary");
            assert_eq!(legacy_summary.total_count, 1);
            assert_eq!(legacy_summary.failed_count, 1);
            assert_eq!(legacy_summary.status, "error");
            assert!(!legacy_summary.connected);

            // Error-only view stays visible so users see retrieval failures.
            let err_view = SubagentsView {
                protocol_error: Some("subagent channel unavailable".into()),
                ..SubagentsView::default()
            };
            let err_summary = projection::project_subagents_summary(rt, &parent_key, &err_view)
                .expect("error summary");
            assert_eq!(err_summary.total_count, 0);
            assert_eq!(err_summary.status, "error");
            assert_eq!(
                err_summary.error.as_deref(),
                Some("subagent channel unavailable")
            );

            // Humanized machine labels, Partial counted as attention, error outranks attention,
            // and terminal rows suppress stale current_tool values.
            let aligned_obs = ObservationSnapshot {
                kind: "morino.subagents.snapshot".into(),
                inventory_mode: Some("independent-companion".into()),
                version: 1,
                owner_session_uuid: "parent".into(),
                epoch: "ep-2".into(),
                revision: 1,
                coverage: ObservationCoverage {
                    complete: false,
                    modes: vec!["native-session".into()],
                    limitations: Vec::new(),
                },
                roots: vec![
                    ObservationNode {
                        identity: ObservationIdentity {
                            owner_session_uuid: "parent".into(),
                            provider_id: "pi-session-observer".into(),
                            run_id: "20a0be80-0fdf-4a8b-9f12-34567890abcd".into(),
                            node_id: "cap-1".into(),
                        },
                        parent: None,
                        kind: ObservationNodeKind::Agent,
                        label: "subagent-scout-20a0be80-0fdf-4a8b-9f12-34567890abcd".into(),
                        state: SubagentState::Partial,
                        mode: Some("native-session".into()),
                        execution: None,
                        detached: false,
                        workflow_key: None,
                        predecessor: None,
                        context: Some("Inspect firmware map".into()),
                        runner: None,
                        freshness: Some(ObservationFreshness::Live),
                        controls: None,
                        started_at: Some(1_000.0),
                        updated_at: Some(2_000.0),
                        ended_at: None,
                        activity: Some(SubagentActivity {
                            state: Some("partial".into()),
                            current_tool: Some("read".into()),
                            last_activity_at: Some(2_000.0),
                            current_tool_started_at: None,
                            turn_count: Some(1),
                            tool_count: Some(2),
                        }),
                        host_step: None,
                        children: Vec::new(),
                    },
                    ObservationNode {
                        identity: ObservationIdentity {
                            owner_session_uuid: "parent".into(),
                            provider_id: "pi-session-observer".into(),
                            run_id: "4dc75d10-bfcd-4531-9f12-34567890abcd".into(),
                            node_id: "cap-2".into(),
                        },
                        parent: None,
                        kind: ObservationNodeKind::Agent,
                        label: "subagent-worker-4dc75d10-bfcd-4531-9f12-34567890abcd".into(),
                        state: SubagentState::Failed,
                        mode: Some("native-session".into()),
                        execution: None,
                        detached: false,
                        workflow_key: None,
                        predecessor: None,
                        context: None,
                        runner: None,
                        freshness: Some(ObservationFreshness::Disconnected),
                        controls: None,
                        started_at: Some(1_000.0),
                        updated_at: Some(3_000.0),
                        ended_at: Some(3_000.0),
                        activity: Some(SubagentActivity {
                            state: Some("failed".into()),
                            current_tool: Some("bash".into()),
                            last_activity_at: Some(3_000.0),
                            current_tool_started_at: None,
                            turn_count: Some(2),
                            tool_count: Some(4),
                        }),
                        host_step: None,
                        children: Vec::new(),
                    },
                ],
                active_executions: 0,
                omitted: ObservationOmitted {
                    roots: 0,
                    nodes: 0,
                    history: 0,
                },
                history_error: None,
            };
            let aligned_view = SubagentsView {
                observed: Some(Arc::new(aligned_obs)),
                connected: true,
                ..SubagentsView::default()
            };
            let aligned = projection::project_subagents_summary(rt, &parent_key, &aligned_view)
                .expect("aligned");
            assert_eq!(aligned.attention_count, 1);
            assert_eq!(aligned.failed_count, 1);
            assert_eq!(aligned.status, "error");
            assert_eq!(aligned.items[0].label, "Scout: Inspect firmware map");
            assert_eq!(aligned.items[0].current_tool.as_deref(), Some("read"));
            assert_eq!(aligned.items[1].label, "Worker");
            assert_eq!(aligned.items[1].current_tool, None);
        });
        super::clear_runtime();
    });
    owner.dispose();
}

#[test]
fn project_subagent_snapshot_gates_steer_composer_across_capabilities_disconnect_and_terminal() {
    use morino_api::ServiceId;
    use morino_domain::session::subagents::{
        SubagentState,
        observation::{
            ObservationControls, ObservationCoverage, ObservationFreshness, ObservationIdentity,
            ObservationNode, ObservationNodeKind, ObservationOmitted, ObservationSnapshot,
        },
    };
    use morino_ui_core::runtime::scope::ScopeStamp;
    use morino_ui_surface::plugin::{DemandLedger, ServiceContainer};
    use nsh_core::element::reactive::{Runtime, create_root};

    use crate::{
        subagents::view_model::{ChildSteerPhase, ChildSteerView},
        surface::SessionBinding,
        window::identity::{SubagentPanelKey, SubagentSelector},
    };

    let parent_key = sample_key();
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (owner, ()) = create_root(|| {
        let binding = SessionBinding::new(None);
        binding.scope.set(ScopeStamp {
            request: 1,
            service: Some(ServiceId {
                backend: parent_key.workspace.backend.clone(),
                epoch: 1,
            }),
            workspace: Some(parent_key.workspace.clone()),
        });
        let build_row = |run_id: &str,
                         state: SubagentState,
                         freshness: ObservationFreshness,
                         connected: bool,
                         controls: Option<ObservationControls>,
                         steer_view: Option<ChildSteerView>| {
            let mut row = crate::reading::row::SessionRow::from_snapshot(
                &crate::controller::test_snapshot(&parent_key),
                Default::default(),
                0,
            );
            row.subagents.connected = connected;
            row.subagents.observed = Some(Arc::new(ObservationSnapshot {
                kind: "morino.subagents.snapshot".into(),
                inventory_mode: None,
                version: 1,
                owner_session_uuid: "owner".into(),
                epoch: "ep-1".into(),
                revision: 3,
                coverage: ObservationCoverage {
                    complete: true,
                    modes: Vec::new(),
                    limitations: Vec::new(),
                },
                roots: vec![ObservationNode {
                    identity: ObservationIdentity {
                        owner_session_uuid: "owner".into(),
                        provider_id: "claude".into(),
                        run_id: run_id.into(),
                        node_id: run_id.into(),
                    },
                    parent: None,
                    kind: ObservationNodeKind::Agent,
                    label: "Auth Worker".into(),
                    state,
                    mode: None,
                    execution: None,
                    detached: false,
                    workflow_key: None,
                    predecessor: None,
                    context: None,
                    runner: None,
                    freshness: Some(freshness),
                    controls,
                    started_at: None,
                    updated_at: None,
                    ended_at: None,
                    activity: None,
                    host_step: None,
                    children: Vec::new(),
                }],
                active_executions: 1,
                omitted: ObservationOmitted {
                    roots: 0,
                    nodes: 0,
                    history: 0,
                },
                history_error: None,
            }));
            if let Some(sv) = steer_view {
                row.subagents.steerings.push(sv);
            }
            row
        };
        let panel_key = SubagentPanelKey {
            session: parent_key.clone(),
            selector: SubagentSelector::Child {
                owner_session_uuid: "owner".into(),
                provider_id: "claude".into(),
                run_id: "r1".into(),
            },
        };
        super::install_runtime(
            binding.clone(),
            DemandLedger::default(),
            ServiceContainer::default(),
        );
        super::with_runtime(|rt| {
            // Non-steerable (Codex/ACP): composer completely hidden.
            binding.window.store.update(|store| {
                store.rows = vec![build_row(
                    "r1",
                    SubagentState::Running,
                    ObservationFreshness::Live,
                    true,
                    Some(ObservationControls { steer: false }),
                    None,
                )];
            });
            let (non_steer, _, mem) =
                projection::project_subagent_snapshot(rt, &panel_key, false, 1);
            assert!(!non_steer.steer.supported);
            assert!(!non_steer.steer.visible);
            assert!(!non_steer.steer.can_send);
            assert!(!mem);

            // Steerable + live + running: visible and sendable.
            binding.window.store.update(|store| {
                store.rows = vec![build_row(
                    "r1",
                    SubagentState::Running,
                    ObservationFreshness::Live,
                    true,
                    Some(ObservationControls { steer: true }),
                    None,
                )];
            });
            let (steerable, _, mem) =
                projection::project_subagent_snapshot(rt, &panel_key, false, 2);
            assert!(steerable.steer.supported);
            assert!(steerable.steer.visible);
            assert!(steerable.steer.can_send);
            assert!(mem);

            // Transient disconnect clears node.controls, but memory keeps composer visible & disabled.
            binding.window.store.update(|store| {
                store.rows = vec![build_row(
                    "r1",
                    SubagentState::Running,
                    ObservationFreshness::Disconnected,
                    false,
                    None,
                    None,
                )];
            });
            let (disconnected, _, mem_after) =
                projection::project_subagent_snapshot(rt, &panel_key, mem, 3);
            assert!(disconnected.steer.supported);
            assert!(disconnected.steer.visible);
            assert!(!disconnected.steer.can_send);
            assert!(disconnected.steer.disabled_reason.is_some());
            assert!(mem_after);

            // Terminal state without unsettled receipt hides composer and clears memory.
            binding.window.store.update(|store| {
                store.rows = vec![build_row(
                    "r1",
                    SubagentState::Complete,
                    ObservationFreshness::Live,
                    true,
                    Some(ObservationControls { steer: true }),
                    None,
                )];
            });
            let (done, _, mem_done) =
                projection::project_subagent_snapshot(rt, &panel_key, mem_after, 4);
            assert!(!done.steer.visible);
            assert!(!done.steer.can_send);
            assert!(!mem_done);

            // Terminal state with unknown receipt keeps receipt + probe visible.
            let target = morino_domain::session::subagents::observation::ObservationTarget {
                identity: ObservationIdentity {
                    owner_session_uuid: "owner".into(),
                    provider_id: "claude".into(),
                    run_id: "r1".into(),
                    node_id: "r1".into(),
                },
                epoch: "ep-1".into(),
            };
            binding.window.store.update(|store| {
                store.rows = vec![build_row(
                    "r1",
                    SubagentState::Complete,
                    ObservationFreshness::Live,
                    true,
                    Some(ObservationControls { steer: true }),
                    Some(ChildSteerView {
                        target: Some(target),
                        request_id: Some("req-99".into()),
                        phase: ChildSteerPhase::Unknown,
                        reason: Some("timed out".into()),
                        can_probe_receipt: true,
                        message_preview: Some("check tests".into()),
                    }),
                )];
            });
            let (with_unknown, _, _) =
                projection::project_subagent_snapshot(rt, &panel_key, false, 5);
            assert!(with_unknown.steer.visible);
            assert!(!with_unknown.steer.can_send);
            assert!(
                with_unknown
                    .steer
                    .receipt
                    .as_ref()
                    .is_some_and(|r| r.can_probe_receipt && r.phase == "unknown")
            );
        });
        super::clear_runtime();
    });
    owner.dispose();
}

#[test]
fn project_subagent_snapshot_localizes_unavailable_gap_and_evidence_producer() {
    use std::cell::RefCell;
    use std::rc::Rc;

    use morino_api::ServiceId;
    use morino_domain::{
        session::subagents::{
            SubagentState,
            observation::{
                InspectProducer, ObservationCoverage, ObservationFreshness, ObservationIdentity,
                ObservationNode, ObservationNodeKind, ObservationOmitted, ObservationSnapshot,
                ObservationTarget,
            },
        },
        settings::locale::SupportedLocale,
    };
    use morino_plugin_sdk::i18n::I18n;
    use morino_ui_core::runtime::scope::ScopeStamp;
    use morino_ui_surface::plugin::{DemandLedger, ServiceContainer};
    use nsh_core::element::reactive::{Runtime, SignalEquals, create_root, signal_with};

    use crate::{
        subagents::{
            evidence::ChildEvidence,
            reading::{ChildReading, ReadingStatus},
            stream::ChildReadingGap,
            view_model::InspectionView,
        },
        surface::SessionBinding,
        window::identity::{SubagentPanelKey, SubagentSelector},
    };

    crate::i18n::register();
    let parent_key = sample_key();
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (owner, ()) = create_root(|| {
        let binding = SessionBinding::new(None);
        let locale = signal_with(
            Rc::new(RefCell::new(I18n::new(SupportedLocale::ZhCn))),
            SignalEquals::Never,
        );
        *binding.locale.borrow_mut() = Some(locale.read_only());
        binding.scope.set(ScopeStamp {
            request: 1,
            service: Some(ServiceId {
                backend: parent_key.workspace.backend.clone(),
                epoch: 1,
            }),
            workspace: Some(parent_key.workspace.clone()),
        });
        let target = ObservationTarget {
            identity: ObservationIdentity {
                owner_session_uuid: "owner".into(),
                provider_id: "claude".into(),
                run_id: "r-i18n".into(),
                node_id: "r-i18n".into(),
            },
            epoch: "ep-1".into(),
        };
        let mut row = crate::reading::row::SessionRow::from_snapshot(
            &crate::controller::test_snapshot(&parent_key),
            Default::default(),
            0,
        );
        row.subagents.connected = true;
        row.subagents.observed = Some(Arc::new(ObservationSnapshot {
            kind: "morino.subagents.snapshot".into(),
            inventory_mode: None,
            version: 1,
            owner_session_uuid: "owner".into(),
            epoch: "ep-1".into(),
            revision: 1,
            coverage: ObservationCoverage {
                complete: true,
                modes: Vec::new(),
                limitations: Vec::new(),
            },
            roots: vec![ObservationNode {
                identity: target.identity.clone(),
                parent: None,
                kind: ObservationNodeKind::Agent,
                label: "Scout".into(),
                state: SubagentState::Running,
                mode: None,
                execution: None,
                detached: false,
                workflow_key: None,
                predecessor: None,
                context: None,
                runner: None,
                freshness: Some(ObservationFreshness::Live),
                controls: None,
                started_at: None,
                updated_at: None,
                ended_at: None,
                activity: None,
                host_step: None,
                children: Vec::new(),
            }],
            active_executions: 1,
            omitted: ObservationOmitted {
                roots: 0,
                nodes: 0,
                history: 0,
            },
            history_error: None,
        }));
        row.subagents.inspections.push(InspectionView {
            scope: None,
            target: Some(target),
            enabled: true,
            in_flight: false,
            subscribed: false,
            generation: 1,
            status: String::new(),
            reading: Some(Arc::new(ChildReading {
                rows: Arc::new(Vec::new()),
                status: ReadingStatus::Unavailable("raw english fallback".into()),
                unavailable_gap: Some(ChildReadingGap::HistoryAbsent),
                last_good: false,
            })),
            evidence: Some(Arc::new(ChildEvidence {
                producer: InspectProducer::Capture,
                model: None,
                provider: None,
                thinking: None,
                facts: String::new(),
                task: "task text".into(),
                transcript_body: "assistant · message\nhello".into(),
                transcript: "Bounded capture evidence (not the full conversation)\nassistant · message\nhello".into(),
                output: "Unavailable".into(),
                source: "{}".into(),
            })),
            error: None,
        });
        binding.window.store.update(|store| {
            store.rows = vec![row];
        });
        let panel_key = SubagentPanelKey {
            session: parent_key.clone(),
            selector: SubagentSelector::Child {
                owner_session_uuid: "owner".into(),
                provider_id: "claude".into(),
                run_id: "r-i18n".into(),
            },
        };
        super::install_runtime(
            binding.clone(),
            DemandLedger::default(),
            ServiceContainer::default(),
        );
        super::with_runtime(|rt| {
            let (snap, _, _) = projection::project_subagent_snapshot(rt, &panel_key, false, 1);
            assert_eq!(snap.reading_status, "unavailable");
            assert!(
                snap.reading_notice
                    .as_deref()
                    .is_some_and(|n| n.contains("未返回历史记录或实时消息流")),
                "expected localized zh-CN gap notice, got {:?}",
                snap.reading_notice
            );
            let ev = snap.evidence.expect("evidence");
            assert!(
                ev.transcript.starts_with("受限捕获证据（非完整对话）\n"),
                "expected localized zh-CN evidence header, got {:?}",
                ev.transcript
            );

            // Empty transcript body keeps the "Unavailable" sentinel so UI hides the card.
            binding.window.store.update(|store| {
                let insp = &mut store.rows[0].subagents.inspections[0];
                let mut next = (**insp.evidence.as_ref().unwrap()).clone();
                next.transcript_body = "Unavailable".into();
                insp.evidence = Some(Arc::new(next));
            });
            let (snap_empty, _, _) =
                projection::project_subagent_snapshot(rt, &panel_key, false, 2);
            assert_eq!(
                snap_empty.evidence.expect("evidence").transcript,
                "Unavailable"
            );
        });
        super::clear_runtime();
    });
    owner.dispose();
}
