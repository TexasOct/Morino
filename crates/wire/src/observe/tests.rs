use morino_api::{
    BackendId, FileKey, RequestId, ServiceId, SessionKey, WorkspaceKey,
    files::DirectoryEntry,
    git::{GitChange, GitPath, GitPathStatus, GitRepository, GitStatus},
    observe::{
        Status,
        resources::{Directory, DirectoryPatch, GitOverview},
        summary::{
            Attention, Coverage, Inventory, MemberSummary, TaskEvidence, Work, WorkspaceChange,
            WorkspaceMembers,
        },
    },
    snapshots::SessionSnapshot,
};
use morino_domain::{
    RuntimeState, SessionId, SessionSummary, TimelineItem,
    session::{
        history::{EntryMeta, SessionEntry, SessionEntryKind},
        message::{ContentBlock, MessageDelta, MessageRole, NormalizedMessage},
        projection::{ConversationState, StreamingMessage},
        provenance::StreamEpoch,
    },
    workspace::{WorkspaceFileId, WorkspaceId},
};
use serde_json::Value;

use super::*;

fn nz(value: u64) -> NonZeroU64 {
    NonZeroU64::new(value).unwrap()
}
fn workspace() -> WorkspaceKey {
    WorkspaceKey {
        backend: BackendId::parse("local").unwrap(),
        workspace: WorkspaceId::new(),
    }
}
fn open(interest: Interest) -> Open {
    let service = ServiceId {
        backend: interest.backend().clone(),
        epoch: u128::MAX,
    };
    Open {
        request: RequestId {
            service: service.clone(),
            sequence: 19,
        },
        stream: StreamId {
            service,
            connection: ConnectionGeneration(nz(4)),
            subscription: SubscriptionId(nz(5)),
            interest_generation: InterestGeneration(nz(6)),
        },
        interest,
        resume: None,
    }
}
fn event(open: &Open, delivery: WireDelivery) -> WireEvent {
    WireEvent {
        stream: (&open.stream).into(),
        interest: (&open.interest).try_into().unwrap(),
        delivery,
    }
}
fn roundtrip<T: Serialize + serde::de::DeserializeOwned>(value: &T) -> T {
    serde_json::from_value(serde_json::to_value(value).unwrap()).unwrap()
}
fn baseline(open: &Open, value: &Baseline) -> WireEvent {
    event(
        open,
        WireDelivery::Baseline {
            opened: (&open.request).into(),
            cursor: Cursor(0),
            value: Box::new(value.try_into().unwrap()),
        },
    )
}
fn change(open: &Open, value: WireChange) -> WireEvent {
    event(
        open,
        WireDelivery::Change {
            base: Cursor(0),
            cursor: Cursor(8),
            value: Box::new(value),
        },
    )
}

#[test]
fn open_close_and_event_reject_wrong_epoch_connection_request_and_interest() {
    let open = open(Interest::MemberSummaries {
        backend: workspace().backend,
    });
    let dto = WireControl::try_from(&Control::Open(open.clone())).unwrap();
    assert_eq!(
        Control::try_from(roundtrip(&dto)).unwrap(),
        Control::Open(open.clone())
    );
    let mut wrong = serde_json::to_value(&dto).unwrap();
    wrong["stream"]["service"]["epoch"] = "17".into();
    assert!(Control::try_from(serde_json::from_value::<WireControl>(wrong).unwrap()).is_err());
    let mut wrong = serde_json::to_value(&dto).unwrap();
    wrong["stream"]["subscription"] = 0.into();
    assert!(serde_json::from_value::<WireControl>(wrong).is_err());
    assert!(
        open.validate_connection(&open.stream.service, ConnectionGeneration(nz(7)))
            .is_err()
    );

    let mut rx = Receiver::new(open.clone()).unwrap();
    let value = Baseline::MemberSummaries(Inventory::default());
    let good = baseline(&open, &value);
    let mut wrong = good.clone();
    wrong.stream.connection = ConnectionGeneration(nz(7));
    assert!(rx.receive(wrong).is_err());
    let mut wrong = good.clone();
    wrong.interest = WireInterest::GitOverview {
        workspace: (&workspace()).into(),
        scope: GitScope::Repository,
    };
    assert!(rx.receive(wrong).is_err());
    let mut wrong = good.clone();
    let WireDelivery::Baseline { opened, .. } = &mut wrong.delivery else {
        unreachable!()
    };
    opened.sequence += 1;
    assert!(rx.receive(wrong).is_err());
    assert_eq!(rx.state().status(), Status::AwaitingBaseline);
    rx.receive(roundtrip(&good)).unwrap();
    assert_eq!(rx.value(), Some(&value));

    let close = Close {
        request: RequestId {
            sequence: 20,
            ..open.request.clone()
        },
        stream: open.stream.clone(),
        interest: open.interest.clone(),
    };
    let dto = WireControl::try_from(&Control::Close(close.clone())).unwrap();
    let Control::Close(decoded) = Control::try_from(roundtrip(&dto)).unwrap() else {
        panic!("not close")
    };
    decoded.validate_for(rx.state()).unwrap();
    assert!(
        Close {
            request: open.request.clone(),
            ..close
        }
        .validate_for(rx.state())
        .is_err()
    );
    rx.receive(roundtrip(&event(
        &open,
        WireDelivery::Resync {
            reason: ResyncReason::Overflow,
        },
    )))
    .unwrap();
    assert_eq!(rx.value(), None);
    assert!(rx.receive(good).is_err());
    rx.receive(roundtrip(&event(
        &open,
        WireDelivery::Closed {
            reason: CloseReason::Released,
        },
    )))
    .unwrap();
    assert_eq!(rx.state().status(), Status::Closed(CloseReason::Released));
}

#[test]
fn summary_membership_patch_rejects_cross_workspace_and_duplicate_keys_atomically() {
    let workspace = self::workspace();
    let open = open(Interest::MemberSummaries {
        backend: workspace.backend.clone(),
    });
    let mut rx = Receiver::new(open.clone()).unwrap();
    let mut member = MemberSummary {
        session: SessionKey {
            workspace: workspace.clone(),
            session: SessionId::new(" exact session "),
        },
        membership_epoch: nz(9),
        work: Work::Task {
            runtime_generation: nz(2),
            task_generation: nz(5),
            evidence: TaskEvidence::Running,
        },
        attention: Attention {
            permission: true,
            input: false,
        },
        outcome_preview: None,
    };
    let members = WorkspaceMembers {
        workspace: workspace.clone(),
        coverage: Coverage::Complete,
        members: vec![member.clone()],
    };
    let value = Baseline::MemberSummaries(Inventory {
        workspaces: vec![members.clone()],
    });
    let mut duplicate = members.clone();
    duplicate.members.push(member.clone());
    assert!(
        rx.receive(baseline(
            &open,
            &Baseline::MemberSummaries(Inventory {
                workspaces: vec![duplicate]
            })
        ))
        .is_err()
    );
    rx.receive(roundtrip(&baseline(&open, &value))).unwrap();
    let mut foreign = member.clone();
    foreign.session.workspace = self::workspace();
    let update = |member| WorkspaceChange::Update {
        workspace: workspace.clone(),
        coverage: Coverage::Partial,
        upserts: vec![member],
        removals: vec![],
    };
    assert!(
        rx.receive(change(
            &open,
            WireChange::MemberSummaries(vec![(&update(foreign)).into()])
        ))
        .is_err()
    );
    assert_eq!(rx.value(), Some(&value));
    assert_eq!(rx.state().status(), Status::Observing(Cursor(0)));
    member.work = Work::Task {
        runtime_generation: nz(2),
        task_generation: nz(5),
        evidence: TaskEvidence::Succeeded,
    };
    let good = change(
        &open,
        WireChange::MemberSummaries(vec![(&update(member.clone())).into()]),
    );
    rx.receive(roundtrip(&good)).unwrap();
    assert!(rx.receive(good).is_err());
    assert_eq!(
        rx.value(),
        Some(&Baseline::MemberSummaries(Inventory {
            workspaces: vec![WorkspaceMembers {
                coverage: Coverage::Partial,
                members: vec![member],
                ..members
            }]
        }))
    );
}

#[test]
fn member_outcome_preview_respects_schema_30_omission_and_validation() {
    let workspace = self::workspace();
    let member = MemberSummary {
        session: SessionKey {
            workspace: workspace.clone(),
            session: SessionId::new("preview-session"),
        },
        membership_epoch: nz(3),
        work: Work::Task {
            runtime_generation: nz(1),
            task_generation: nz(2),
            evidence: TaskEvidence::Succeeded,
        },
        attention: Attention {
            permission: false,
            input: false,
        },
        outcome_preview: Some("Tests passed and docs updated.".into()),
    };

    // Schema 31 round-trips outcome_preview cleanly.
    let wire_31 = WireMemberSummary::from_api_for_schema(&member, 31);
    let json_31 = serde_json::to_value(&wire_31).unwrap();
    assert_eq!(
        json_31["outcome_preview"],
        serde_json::json!("Tests passed and docs updated.")
    );
    let decoded_31: WireMemberSummary = serde_json::from_value(json_31).unwrap();
    assert_eq!(decoded_31, wire_31);

    // Schema 30 omits outcome_preview so older deny_unknown_fields peers decode it cleanly.
    let wire_30 = WireMemberSummary::from_api_for_schema(&member, 30);
    let json_30 = serde_json::to_value(&wire_30).unwrap();
    assert!(json_30.get("outcome_preview").is_none());
    let decoded_30: WireMemberSummary = serde_json::from_value(json_30).unwrap();
    assert_eq!(decoded_30.outcome_preview, None);

    // Validation rejects overlong or control-character previews when decoding into API.
    let open = open(Interest::MemberSummaries {
        backend: workspace.backend.clone(),
    });
    for bad in [
        "line one\nline two".to_owned(),
        "x".repeat(morino_api::observe::summary::MAX_OUTCOME_PREVIEW_CHARS + 1),
    ] {
        let mut invalid = member.clone();
        invalid.outcome_preview = Some(bad);
        let mut rx = Receiver::new(open.clone()).unwrap();
        let bad_baseline = Baseline::MemberSummaries(Inventory {
            workspaces: vec![WorkspaceMembers {
                workspace: workspace.clone(),
                coverage: Coverage::Complete,
                members: vec![invalid],
            }],
        });
        assert!(
            rx.receive(roundtrip(&baseline(&open, &bad_baseline)))
                .is_err()
        );
    }
}

#[test]
fn directory_patch_requires_canonical_exact_children_and_seeded_removals() {
    let workspace = workspace();
    let path = |value| WorkspaceFileId::new(value).unwrap();
    let open = open(Interest::FilesDirectory {
        workspace: workspace.clone(),
        directory: Some(path("src")),
    });
    let mut rx = Receiver::new(open.clone()).unwrap();
    let entry = DirectoryEntry {
        name: "lib.rs".into(),
        file: FileKey {
            workspace: workspace.clone(),
            file: path("src/lib.rs"),
        },
        is_directory: false,
        is_symlink: false,
        size: Some(19),
        modified: None,
    };
    let value = Baseline::FilesDirectory(Directory {
        entries: vec![entry.clone()],
    });
    let start = baseline(&open, &value);
    let mut alias = start.clone();
    let WireInterest::FilesDirectory { directory, .. } = &mut alias.interest else {
        unreachable!()
    };
    *directory = Some(WireWorkspaceFileId::new("./src").unwrap());
    assert!(rx.receive(alias).is_err());
    let mut missing = serde_json::to_value(&start).unwrap();
    missing["interest"]
        .as_object_mut()
        .unwrap()
        .remove("directory");
    assert!(serde_json::from_value::<WireEvent>(missing).is_err());
    rx.receive(roundtrip(&start)).unwrap();
    let patch = |upserts, removals| {
        WireChange::FilesDirectory((&DirectoryPatch { upserts, removals }).try_into().unwrap())
    };
    let nested = DirectoryEntry {
        file: FileKey {
            workspace: workspace.clone(),
            file: path("src/nested/lib.rs"),
        },
        ..entry.clone()
    };
    assert!(
        rx.receive(change(&open, patch(vec![nested], vec![entry.file.clone()])))
            .is_err()
    );
    assert_eq!(rx.value(), Some(&value));
    assert!(
        rx.receive(change(
            &open,
            patch(
                vec![],
                vec![FileKey {
                    workspace,
                    file: path("src/missing")
                }]
            )
        ))
        .is_err()
    );
    rx.receive(roundtrip(&change(&open, patch(vec![], vec![entry.file]))))
        .unwrap();
    assert_eq!(
        rx.value(),
        Some(&Baseline::FilesDirectory(Directory::default()))
    );
}

#[test]
fn git_overview_rejects_linked_worktree_swap_and_mismatched_query_scope() {
    let open = open(Interest::GitOverview {
        workspace: workspace(),
        scope: GitScope::Workspace,
    });
    let mut rx = Receiver::new(open.clone()).unwrap();
    let repository = GitRepository {
        common_directory: "/repo/.git".into(),
        git_directory: "/repo/.git/worktrees/linked".into(),
        worktree_root: "/linked".into(),
        workspace_root: "/linked/subdir".into(),
    };
    let value = GitOverview::Repository {
        repository,
        status: GitStatus::default(),
    };
    rx.receive(roundtrip(&baseline(
        &open,
        &Baseline::GitOverview(value.clone()),
    )))
    .unwrap();
    let mut next = value.clone();
    let GitOverview::Repository { status, .. } = &mut next else {
        unreachable!()
    };
    status.head.branch = Some("main".into());
    let good = change(&open, WireChange::GitOverview((&next).try_into().unwrap()));
    let mut wrong = good.clone();
    let WireInterest::GitOverview { scope, .. } = &mut wrong.interest else {
        unreachable!()
    };
    *scope = GitScope::Repository;
    assert!(rx.receive(wrong).is_err());
    let mut wider = next.clone();
    let GitOverview::Repository { status, .. } = &mut wider else {
        unreachable!()
    };
    status.paths.push(GitPathStatus {
        path: GitPath::new(b"subdir-lookalike/file".to_vec()).unwrap(),
        original_path: None,
        index: GitChange::Modified,
        worktree: GitChange::Modified,
        conflicted: false,
        submodule: None,
        index_lines: None,
        worktree_lines: None,
    });
    assert!(
        rx.receive(change(
            &open,
            WireChange::GitOverview((&wider).try_into().unwrap())
        ))
        .is_err()
    );
    let mut swapped = next.clone();
    let GitOverview::Repository { repository, .. } = &mut swapped else {
        unreachable!()
    };
    repository.git_directory = "/repo/.git/worktrees/other".into();
    assert!(
        rx.receive(change(
            &open,
            WireChange::GitOverview((&swapped).try_into().unwrap())
        ))
        .is_err()
    );
    rx.receive(roundtrip(&good)).unwrap();
    assert_eq!(rx.value(), Some(&Baseline::GitOverview(next)));
}

#[test]
fn session_detail_patch_fences_exact_session_and_both_cursor_domains() {
    let session = SessionKey {
        workspace: workspace(),
        session: SessionId::new("detail"),
    };
    let open = open(Interest::SessionDetail {
        session: session.clone(),
        timeline_limit: nz(9),
    });
    let before = SessionSnapshot {
        summary: SessionSummary {
            id: session.session.clone(),
            session_file: None,
            workspace_root: "/tmp".into(),
            name: None,
            name_display: None,
            first_message: None,
            last_activity: 0,
            runtime_state: RuntimeState::Idle,
            unread_activity: false,
        },
        key: session,
        opening: None,
        generation: None,
        input_capabilities: None,
        permissions: vec![],
        permission_timeout: None,
        commands: None,
        transition_prepared: false,
        extension_request_version: None,
        editor_text: None,
        revision: 2,
        transcript: Default::default(),
        conversation: (&ConversationState::default()).into(),
        reading_window: None,
        read_state: Default::default(),
        settings: Default::default(),
        runtime: RuntimeState::Idle,
        queue: vec![],
        queue_state: None,
    };
    let mut rx = Receiver::new(open.clone()).unwrap();
    let mut wrong = before.clone();
    wrong.summary.id = SessionId::new("other");
    assert!(
        rx.receive(baseline(&open, &Baseline::SessionDetail(Box::new(wrong))))
            .is_err()
    );
    rx.receive(roundtrip(&baseline(
        &open,
        &Baseline::SessionDetail(Box::new(before.clone())),
    )))
    .unwrap();
    let mut after = before.clone();
    after.revision = 4;
    after.summary.name = Some("renamed".into());
    let good = WireSessionUpdate::between_with_stream_delta(&before, &after, 0, None).unwrap();
    let mut wrong = good.clone();
    wrong.key.session = "other".into();
    assert!(
        rx.receive(change(&open, WireChange::SessionDetail(Box::new(wrong))))
            .is_err()
    );
    let mut wrong = good.clone();
    wrong.base_revision = 1;
    assert!(
        rx.receive(change(&open, WireChange::SessionDetail(Box::new(wrong))))
            .is_err()
    );
    assert_eq!(rx.state().status(), Status::Observing(Cursor(0)));
    rx.receive(roundtrip(&change(
        &open,
        WireChange::SessionDetail(Box::new(good)),
    )))
    .unwrap();
    assert_eq!(
        rx.value(),
        Some(&Baseline::SessionDetail(Box::new(after.clone())))
    );

    rx.invalidate(ResyncReason::Overflow).unwrap();
    let late = change(
        &open,
        WireChange::SessionDetail(Box::new(
            WireSessionUpdate::between_with_stream_delta(&before, &after, 0, None).unwrap(),
        )),
    );
    assert!(rx.receive(late.clone()).is_err());
    assert!(rx.value().is_none());

    let mut reopened = open;
    reopened.request.sequence += 1;
    reopened.stream.subscription = SubscriptionId(nz(42));
    reopened.stream.interest_generation = InterestGeneration(nz(42));
    let mut rx = Receiver::new(reopened.clone()).unwrap();
    let current = Baseline::SessionDetail(Box::new(after));
    rx.receive(baseline(&reopened, &current)).unwrap();
    assert!(rx.receive(late).is_err());
    assert_eq!(rx.value(), Some(&current));
}

#[test]
fn session_detail_streaming_suffix_is_applied_through_the_receiver() {
    let session = SessionKey {
        workspace: workspace(),
        session: SessionId::new("streaming-detail"),
    };
    let open = open(Interest::SessionDetail {
        session: session.clone(),
        timeline_limit: nz(9),
    });
    let mut before = SessionSnapshot {
        summary: SessionSummary {
            id: session.session.clone(),
            session_file: None,
            workspace_root: "/tmp".into(),
            name: None,
            name_display: None,
            first_message: None,
            last_activity: 0,
            runtime_state: RuntimeState::Idle,
            unread_activity: false,
        },
        key: session,
        opening: None,
        generation: Some(1),
        input_capabilities: None,
        permissions: vec![],
        permission_timeout: None,
        commands: None,
        transition_prepared: false,
        extension_request_version: None,
        editor_text: None,
        revision: 2,
        transcript: Default::default(),
        conversation: (&ConversationState::default()).into(),
        reading_window: None,
        read_state: Default::default(),
        settings: Default::default(),
        runtime: RuntimeState::Idle,
        queue: vec![],
        queue_state: None,
    };
    let mut message = NormalizedMessage::new(MessageRole::Assistant, vec![], Value::Null);
    message.observation_sequence = Some(11);
    let mut draft = StreamingMessage {
        message: Some(message),
        ..Default::default()
    };
    draft.blocks.insert(2, ContentBlock::Text("雪".repeat(512)));
    before.conversation.streaming = Some(draft);
    before.transcript.sources = 2;
    before.transcript.stream = 3;
    before.transcript.active = Some(StreamEpoch {
        epoch: 3,
        generation: before.generation,
        producer_message_id: None,
        role: MessageRole::Assistant,
        tool_call_id: None,
        tool_name: None,
        is_error: false,
    });

    let mut after = before.clone();
    after.transcript.stream += 1;
    after
        .conversation
        .streaming
        .as_mut()
        .unwrap()
        .apply_delta(MessageDelta::Text {
            index: 2,
            delta: " 🦀".into(),
        });

    // The delivery cursor is the delta's own sequence, so the update is fenced
    // on both ends of the interval.
    let update = WireSessionUpdate::between_with_stream_delta(&before, &after, 0, Some(8)).unwrap();
    assert!(update.stream_delta.is_some());

    let mut rx = Receiver::new(open.clone()).unwrap();
    rx.receive(roundtrip(&baseline(
        &open,
        &Baseline::SessionDetail(Box::new(before.clone())),
    )))
    .unwrap();
    rx.receive(roundtrip(&change(
        &open,
        WireChange::SessionDetail(Box::new(update)),
    )))
    .unwrap();
    assert_eq!(rx.value(), Some(&Baseline::SessionDetail(Box::new(after))));
}

#[test]
fn session_detail_accepts_an_oversized_window_only_for_a_provisional_tail() {
    use morino_api::snapshots::ReadingWindow;

    let session = SessionKey {
        workspace: workspace(),
        session: SessionId::new("provisional-window"),
    };
    let stream = StreamId {
        service: ServiceId {
            backend: session.workspace.backend.clone(),
            epoch: 1,
        },
        connection: ConnectionGeneration(nz(1)),
        subscription: SubscriptionId(nz(1)),
        interest_generation: InterestGeneration(nz(1)),
    };
    let base = SessionSnapshot {
        summary: SessionSummary {
            id: session.session.clone(),
            session_file: None,
            workspace_root: "/tmp".into(),
            name: None,
            name_display: None,
            first_message: None,
            last_activity: 0,
            runtime_state: RuntimeState::Idle,
            unread_activity: false,
        },
        key: session.clone(),
        opening: None,
        generation: None,
        input_capabilities: None,
        permissions: vec![],
        permission_timeout: None,
        commands: None,
        transition_prepared: false,
        extension_request_version: None,
        editor_text: None,
        revision: 1,
        transcript: Default::default(),
        conversation: (&ConversationState::default()).into(),
        reading_window: None,
        read_state: Default::default(),
        settings: Default::default(),
        runtime: RuntimeState::Idle,
        queue: vec![],
        queue_state: None,
    };
    let live = TimelineItem::Message(NormalizedMessage::new(
        MessageRole::Assistant,
        vec![ContentBlock::Text("live".into())],
        Value::Null,
    ));
    let mut windowed = base.clone();
    windowed.conversation.timeline = vec![live.clone(), live.clone(), live.clone()];
    windowed.reading_window = Some(ReadingWindow {
        timeline_start: 9,
        omitted_entries: 9,
    });
    assert!(validate_session(&windowed, &stream, &session, nz(2)).is_ok());

    let mut unboxed = windowed.clone();
    unboxed.reading_window = None;
    assert!(validate_session(&unboxed, &stream, &session, nz(2)).is_err());

    let mut confirmed = windowed;
    confirmed.conversation.timeline = vec![
        TimelineItem::WorkDuration(std::time::Duration::ZERO),
        TimelineItem::WorkDuration(std::time::Duration::ZERO),
        TimelineItem::WorkDuration(std::time::Duration::ZERO),
    ];
    assert!(validate_session(&confirmed, &stream, &session, nz(2)).is_err());
}

fn history_message_entry(
    id: &str,
    text: &str,
    canonical_kind: CanonicalEntryKind,
) -> (SessionEntry, TimelineItem) {
    let mut message = NormalizedMessage::new(
        MessageRole::Assistant,
        vec![ContentBlock::Text(text.into())],
        Value::Null,
    );
    message.source_entry_id = Some(id.into());
    let mut meta = EntryMeta::without_raw(Some(id.into()), None, None);
    meta.canonical_kind = canonical_kind;
    (
        SessionEntry {
            meta,
            kind: SessionEntryKind::Message(message.clone()),
        },
        TimelineItem::HistoryMessage(message),
    )
}

fn base_detail_snapshot(session: &SessionKey) -> SessionSnapshot {
    SessionSnapshot {
        summary: SessionSummary {
            id: session.session.clone(),
            session_file: None,
            workspace_root: "/tmp".into(),
            name: None,
            name_display: None,
            first_message: None,
            last_activity: 0,
            runtime_state: RuntimeState::Idle,
            unread_activity: false,
        },
        key: session.clone(),
        opening: None,
        generation: None,
        input_capabilities: None,
        permissions: vec![],
        permission_timeout: None,
        commands: None,
        transition_prepared: false,
        extension_request_version: None,
        editor_text: None,
        revision: 1,
        transcript: Default::default(),
        conversation: (&ConversationState::default()).into(),
        reading_window: None,
        read_state: Default::default(),
        settings: Default::default(),
        runtime: RuntimeState::Idle,
        queue: vec![],
        queue_state: None,
    }
}

#[test]
fn session_detail_accepts_windowed_oversized_pending_appended_tail() {
    let session = SessionKey {
        workspace: workspace(),
        session: SessionId::new("pending-appended-window"),
    };
    let open = open(Interest::SessionDetail {
        session: session.clone(),
        timeline_limit: nz(3),
    });
    let mut source = base_detail_snapshot(&session);
    for index in 0..5 {
        let (entry, item) = history_message_entry(
            &format!("confirmed-{index}"),
            "confirmed",
            CanonicalEntryKind::Message,
        );
        source.conversation.history_entries.push(entry.meta);
        source.conversation.timeline.push(item);
        source.conversation.timeline_sequences.push(Some(index));
    }
    for index in 0..6 {
        let (entry, item) = history_message_entry(
            &format!("pending-{index}"),
            "pending",
            CanonicalEntryKind::Unknown,
        );
        source.conversation.history_entries.push(entry.meta.clone());
        source.conversation.pending_appended_entries.push(entry);
        source.conversation.timeline.push(item);
        source.conversation.timeline_sequences.push(Some(5 + index));
    }

    let windowed: SessionSnapshot = WireSessionSnapshot::windowed(&source, 3)
        .unwrap()
        .try_into()
        .unwrap();
    assert_eq!(windowed.conversation.timeline.len(), 6);
    assert!(windowed.conversation.pending_appended_entries.is_empty());
    assert_eq!(
        windowed.conversation.history_entries[0].canonical_kind,
        CanonicalEntryKind::Unknown
    );
    assert!(validate_session(&windowed, &open.stream, &session, nz(3)).is_ok());

    let mut rx = Receiver::new(open.clone()).unwrap();
    rx.receive(roundtrip(&baseline(
        &open,
        &Baseline::SessionDetail(Box::new(windowed.clone())),
    )))
    .unwrap();

    let mut next_source = source;
    next_source.revision = 2;
    let (extra_entry, extra_item) =
        history_message_entry("pending-6", "pending", CanonicalEntryKind::Unknown);
    next_source
        .conversation
        .history_entries
        .push(extra_entry.meta.clone());
    next_source
        .conversation
        .pending_appended_entries
        .push(extra_entry);
    next_source.conversation.timeline.push(extra_item);
    next_source.conversation.timeline_sequences.push(Some(11));

    let next_windowed: SessionSnapshot = WireSessionSnapshot::windowed(&next_source, 3)
        .unwrap()
        .try_into()
        .unwrap();
    assert_eq!(next_windowed.conversation.timeline.len(), 7);
    let patch = WireSessionUpdate::between_with_stream_delta(&windowed, &next_windowed, 0, Some(8))
        .unwrap();
    rx.receive(roundtrip(&change(
        &open,
        WireChange::SessionDetail(Box::new(patch)),
    )))
    .unwrap();
    assert_eq!(rx.state().status(), Status::Observing(Cursor(8)));

    // Negative: confirmed HistoryMessage exceeding limit is rejected.
    let mut confirmed = windowed.clone();
    confirmed.conversation.history_entries[0].canonical_kind = CanonicalEntryKind::Message;
    assert!(validate_session(&confirmed, &open.stream, &session, nz(3)).is_err());

    // Negative: HistoryMessage with no matching history_entries metadata is rejected.
    let mut missing_meta = windowed;
    missing_meta.conversation.history_entries.remove(0);
    assert!(validate_session(&missing_meta, &open.stream, &session, nz(3)).is_err());
}

#[test]
fn session_detail_accepts_windowed_oversized_pending_history_update_tail() {
    let session = SessionKey {
        workspace: workspace(),
        session: SessionId::new("pending-update-window"),
    };
    let open = open(Interest::SessionDetail {
        session: session.clone(),
        timeline_limit: nz(3),
    });
    let mut source = base_detail_snapshot(&session);
    for index in 0..8 {
        let (entry, item) = history_message_entry(
            &format!("entry-{index}"),
            "saved",
            CanonicalEntryKind::Message,
        );
        if index == 2 {
            source
                .conversation
                .pending_history_updates
                .push(entry.clone());
        }
        source.conversation.history_entries.push(entry.meta);
        source.conversation.timeline.push(item);
        source.conversation.timeline_sequences.push(Some(index));
    }

    let windowed: SessionSnapshot = WireSessionSnapshot::windowed(&source, 3)
        .unwrap()
        .try_into()
        .unwrap();
    assert_eq!(windowed.conversation.timeline.len(), 6);
    assert!(windowed.conversation.pending_history_updates.is_empty());
    assert_eq!(
        windowed.conversation.history_entries[0].canonical_kind,
        CanonicalEntryKind::Unknown
    );
    assert!(validate_session(&windowed, &open.stream, &session, nz(3)).is_ok());
}

fn live_baseline_snapshot(
    session: &SessionKey,
    epoch: u64,
    through_seq: u64,
    entries: &[(&str, &str)],
    incarnation: u64,
) -> SessionSnapshot {
    let mut snapshot = base_detail_snapshot(session);
    snapshot.opening = Some(morino_api::snapshots::OpeningSnapshot {
        incarnation,
        history_loading: false,
        history_error: None,
        source_revision: through_seq,
    });
    snapshot.generation = Some(1);
    snapshot.conversation.durable_view = morino_domain::HistoryView {
        epoch,
        source_epoch: 1,
        native_session: Some("native-1".into()),
        leaf_id: entries.last().map(|(id, _)| (*id).to_owned()),
        first_seq: 1,
        through_seq,
        truncated: false,
    };
    for (idx, (id, text)) in entries.iter().enumerate() {
        let (entry, item) = history_message_entry(id, text, CanonicalEntryKind::Message);
        snapshot.conversation.history_entries.push(entry.meta);
        snapshot.conversation.timeline.push(item);
        snapshot.conversation.timeline_sequences.push(Some(idx as u64 + 1));
    }
    snapshot
}

#[test]
fn wire_control_open_omits_resume_when_none_for_schema_compat() {
    let session = SessionKey {
        workspace: workspace(),
        session: SessionId::new("legacy-open"),
    };
    let open = open(Interest::SessionDetail {
        session,
        timeline_limit: nz(10),
    });
    let dto = WireControl::try_from(&Control::Open(open)).unwrap();
    let json = serde_json::to_value(&dto).unwrap();
    assert!(
        json.get("resume").is_none(),
        "resume field must be omitted when None so schema 30/31 peers accept Open: {json}"
    );
}

#[test]
fn live_baseline_catches_up_slides_settles_activity_and_accepts_subsequent_patch() {
    use morino_domain::session::activity::{ActivityItem, ActivityKind, ActivityState};

    let session = SessionKey {
        workspace: workspace(),
        session: SessionId::new("live-baseline"),
    };
    let mut base_raw = live_baseline_snapshot(
        &session,
        3,
        3,
        &[("e1", "one"), ("e2", "two"), ("e3", "three")],
        7,
    );
    if let TimelineItem::HistoryMessage(message) = &mut base_raw.conversation.timeline[2] {
        message.blocks.push(ContentBlock::ToolCall {
            id: "tool-1".into(),
            name: "read".into(),
            arguments: serde_json::json!({}).into(),
            argument_buffer: String::new(),
        });
    }
    base_raw.conversation.activities.insert(
        "tool-1".into(),
        ActivityItem::new(
            "tool-1".into(),
            "read".into(),
            ActivityKind::Tool,
            ActivityState::Running,
            None,
        ),
    );
    let base_view: SessionSnapshot = WireSessionSnapshot::windowed(&base_raw, 3)
        .unwrap()
        .try_into()
        .unwrap();
    let resume = build_resume_cursor(&base_view).expect("resume cursor from confirmed base");
    assert_eq!(resume.last_confirmed_entry_id, "e3");
    assert_eq!(resume.confirmed_prefix_len, 3);
    assert_eq!(resume.active_activity_ids, vec!["tool-1".to_owned()]);

    // 1) Zero new confirmed entries + active streaming draft.
    let mut streaming_raw = base_raw.clone();
    let mut stream = StreamingMessage::default();
    stream
        .blocks
        .insert(0, ContentBlock::Text("partial".into()));
    streaming_raw.conversation.streaming = Some(stream);
    let streaming_view = WireSessionSnapshot::normalize_observer_window(&streaming_raw, 3);
    let delta = WireLiveBaseline::between(&streaming_view, &resume, 3).unwrap();
    assert!(delta.snapshot.conversation.timeline.is_empty());
    let applied = roundtrip(&delta).apply(&base_view).unwrap();
    assert_eq!(applied.conversation.timeline, streaming_view.conversation.timeline);
    assert_eq!(applied.conversation.streaming, streaming_view.conversation.streaming);

    // 2) Window slide with 2 new confirmed messages + tool completion.
    let mut next_raw = live_baseline_snapshot(
        &session,
        3,
        5,
        &[
            ("e1", "one"),
            ("e2", "two"),
            ("e3", "three"),
            ("e4", "four"),
            ("e5", "five"),
        ],
        7,
    );
    if let TimelineItem::HistoryMessage(message) = &mut next_raw.conversation.timeline[2] {
        message.blocks.push(ContentBlock::ToolCall {
            id: "tool-1".into(),
            name: "read".into(),
            arguments: serde_json::json!({}).into(),
            argument_buffer: String::new(),
        });
    }
    next_raw.revision = 2;
    let mut finished_tool = ActivityItem::new(
        "tool-1".into(),
        "read".into(),
        ActivityKind::Tool,
        ActivityState::Succeeded,
        None,
    );
    finished_tool.output = Some(vec![ContentBlock::Text("done".into())]);
    next_raw
        .conversation
        .activities
        .insert("tool-1".into(), finished_tool);
    let next_view = WireSessionSnapshot::normalize_observer_window(&next_raw, 3);
    let delta = WireLiveBaseline::between(&next_view, &resume, 3).unwrap();
    assert_eq!(delta.retained_prefix_len, 1);
    assert_eq!(delta.snapshot.conversation.timeline.len(), 2);
    assert!(delta.snapshot.conversation.activities.contains_key("tool-1"));

    // Verify full round-trip through Receiver::new_with_resume + subsequent Change patch.
    let mut open_with_resume = open(Interest::SessionDetail {
        session: session.clone(),
        timeline_limit: nz(3),
    });
    open_with_resume.resume = Some(resume);
    let mut rx =
        Receiver::new_with_resume(open_with_resume.clone(), Some(Arc::new(base_view))).unwrap();
    let ev = roundtrip(&event(
        &open_with_resume,
        WireDelivery::LiveBaseline {
            opened: (&open_with_resume.request).into(),
            cursor: Cursor(2),
            value: Box::new(delta),
        },
    ));
    rx.receive(ev).unwrap();
    assert!(rx.used_live_baseline());
    let Some(Baseline::SessionDetail(adopted)) = rx.value() else {
        panic!("expected SessionDetail baseline");
    };
    assert_eq!(adopted.conversation.timeline, next_view.conversation.timeline);
    assert_eq!(
        adopted.conversation.timeline_sequences,
        next_view.conversation.timeline_sequences
    );
    assert_eq!(
        adopted.conversation.activities["tool-1"].state,
        ActivityState::Succeeded
    );

    // Follow-up incremental Change patch applies cleanly against reconstructed view.
    let mut after_raw = next_raw;
    after_raw.revision = 3;
    let (e6, item6) = history_message_entry("e6", "six", CanonicalEntryKind::Message);
    after_raw.conversation.history_entries.push(e6.meta);
    after_raw.conversation.timeline.push(item6);
    after_raw.conversation.timeline_sequences.push(Some(6));
    after_raw.conversation.durable_view.through_seq = 6;
    let after_view = WireSessionSnapshot::normalize_observer_window(&after_raw, 3);
    let patch = WireSessionUpdate::between_with_stream_delta(&next_view, &after_view, 2, Some(3))
        .unwrap();
    rx.receive(roundtrip(&event(
        &open_with_resume,
        WireDelivery::Change {
            base: Cursor(2),
            cursor: Cursor(3),
            value: Box::new(WireChange::SessionDetail(Box::new(patch))),
        },
    )))
    .unwrap();
    assert_eq!(rx.state().status(), Status::Observing(Cursor(3)));
}

#[test]
fn live_baseline_returns_typed_fallback_reasons_and_rejects_duplicates() {
    let session = SessionKey {
        workspace: workspace(),
        session: SessionId::new("live-fallback"),
    };
    let base_view = WireSessionSnapshot::normalize_observer_window(
        &live_baseline_snapshot(&session, 3, 2, &[("e1", "one"), ("e2", "two")], 10),
        4,
    );
    let resume = build_resume_cursor(&base_view).unwrap();

    let incarnation_changed = WireSessionSnapshot::normalize_observer_window(
        &live_baseline_snapshot(&session, 3, 2, &[("e1", "one"), ("e2", "two")], 11),
        4,
    );
    assert_eq!(
        WireLiveBaseline::between(&incarnation_changed, &resume, 4),
        Err(LiveBaselineFallbackReason::IncarnationChanged)
    );

    let epoch_mismatch = WireSessionSnapshot::normalize_observer_window(
        &live_baseline_snapshot(&session, 4, 2, &[("e1", "one"), ("e2", "two")], 10),
        4,
    );
    assert_eq!(
        WireLiveBaseline::between(&epoch_mismatch, &resume, 4),
        Err(LiveBaselineFallbackReason::EpochMismatch)
    );

    let rewound = WireSessionSnapshot::normalize_observer_window(
        &live_baseline_snapshot(&session, 3, 1, &[("e1", "one")], 10),
        4,
    );
    assert_eq!(
        WireLiveBaseline::between(&rewound, &resume, 4),
        Err(LiveBaselineFallbackReason::Rewind)
    );

    let window_exceeded = WireSessionSnapshot::normalize_observer_window(
        &live_baseline_snapshot(
            &session,
            3,
            8,
            &[("e5", "5"), ("e6", "6"), ("e7", "7"), ("e8", "8")],
            10,
        ),
        4,
    );
    assert_eq!(
        WireLiveBaseline::between(&window_exceeded, &resume, 4),
        Err(LiveBaselineFallbackReason::WindowExceeded)
    );

    let anchor_missing = WireSessionSnapshot::normalize_observer_window(
        &live_baseline_snapshot(&session, 3, 3, &[("x1", "1"), ("x2", "2")], 10),
        4,
    );
    assert_eq!(
        WireLiveBaseline::between(&anchor_missing, &resume, 4),
        Err(LiveBaselineFallbackReason::AnchorMissing)
    );

    // Negative: duplicate confirmed entry across splice boundary fails closed.
    let mut bad = WireLiveBaseline::between(&base_view, &resume, 4).unwrap();
    let (dup_entry, dup_item) = history_message_entry("e2", "dup", CanonicalEntryKind::Message);
    bad.snapshot.conversation.history_entries.push((&dup_entry.meta).into());
    bad.snapshot.conversation.timeline.push(dup_item);
    bad.snapshot.conversation.timeline_sequences.push(Some(2));
    assert!(bad.apply(&base_view).is_err());
}
