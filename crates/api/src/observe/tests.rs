use morino_domain::{session::identity::SessionId, workspace::WorkspaceId};

use super::{
    demand::DemandManager,
    summary::{
        Activity, Attention, Coverage, MemberSummary, TaskEvidence, Work, WorkspaceMembers,
        reduce_activity,
    },
    *,
};

fn nz(value: u64) -> NonZeroU64 {
    NonZeroU64::new(value).unwrap()
}

fn open() -> Open {
    let backend = BackendId::parse("authority").unwrap();
    let service = ServiceId {
        backend: backend.clone(),
        epoch: 19,
    };
    Open {
        request: RequestId {
            service: service.clone(),
            sequence: 1,
        },
        stream: StreamId {
            service,
            connection: ConnectionGeneration(nz(2)),
            subscription: SubscriptionId(nz(3)),
            interest_generation: InterestGeneration(nz(4)),
        },
        interest: Interest::MemberSummaries { backend },
    }
}

#[test]
fn exact_stream_cursor_and_sticky_resync() {
    let open = open();
    let mut state = StreamState::new(open.clone()).unwrap();
    let Open {
        stream, interest, ..
    } = open;
    let change = Delivery::Change {
        base: Cursor(3),
        cursor: Cursor(8),
    };
    assert_eq!(
        state.advance(&stream, &interest, change),
        Err(ObservationError::InvalidTransition)
    );
    state
        .advance(&stream, &interest, Delivery::Baseline(Cursor(3)))
        .unwrap();
    let old = StreamId {
        interest_generation: InterestGeneration(nz(1)),
        ..stream.clone()
    };
    assert_eq!(
        state.advance(&old, &interest, change),
        Err(ObservationError::IdentityMismatch)
    );
    state.advance(&stream, &interest, change).unwrap();
    assert_eq!(
        state.advance(&stream, &interest, change),
        Err(ObservationError::CursorMismatch)
    );
    assert_eq!(
        state.advance(
            &stream,
            &interest,
            Delivery::Change {
                base: Cursor(8),
                cursor: Cursor(8)
            }
        ),
        Err(ObservationError::CursorMismatch)
    );
    assert_eq!(state.status(), Status::Observing(Cursor(8)));
    state
        .advance(&stream, &interest, Delivery::Resync(ResyncReason::Overflow))
        .unwrap();
    assert_eq!(
        state.advance(&stream, &interest, Delivery::Baseline(Cursor(9))),
        Err(ObservationError::InvalidTransition)
    );
    state
        .advance(&stream, &interest, Delivery::Closed(CloseReason::Released))
        .unwrap();
    assert_eq!(
        state.advance(&stream, &interest, change),
        Err(ObservationError::InvalidTransition)
    );
}

#[test]
fn demand_shares_equal_interests_only_and_last_drop_retires_generation() {
    let manager = DemandManager::default();
    let a = open().interest;
    let first = manager.observe(a.clone()).unwrap();
    let second = manager.observe(a.clone()).unwrap();
    let b = manager
        .observe(Interest::MemberSummaries {
            backend: BackendId::parse("other").unwrap(),
        })
        .unwrap();
    assert_eq!(first.demand(), second.demand());
    let retired = first.demand().clone();
    assert_eq!(manager.current().len(), 2);
    drop(first);
    assert!(manager.is_current(&retired));
    drop(second);
    assert!(!manager.is_current(&retired));
    assert_eq!(manager.current(), vec![b.demand().clone()]);
    let reopened = manager.observe(a).unwrap();
    assert_ne!(retired.generation, reopened.demand().generation);
    assert!(!manager.is_current(&retired));
}

#[test]
fn sidebar_uses_current_coverage_and_retains_running_count_under_attention_or_error() {
    let workspace = WorkspaceKey {
        backend: open().request.service.backend,
        workspace: WorkspaceId::new(),
    };
    let member = |name, work, permission| MemberSummary {
        session: SessionKey {
            workspace: workspace.clone(),
            session: SessionId::new(name),
        },
        membership_epoch: nz(1),
        work,
        attention: Attention {
            permission,
            input: false,
        },
        outcome_preview: None,
    };
    let task = |evidence| Work::Task {
        runtime_generation: nz(2),
        task_generation: nz(1),
        evidence,
    };
    let mut inventory = WorkspaceMembers {
        workspace: workspace.clone(),
        coverage: Coverage::Complete,
        members: vec![],
    };
    assert_eq!(reduce_activity(None).activity, Activity::Unknown);
    assert_eq!(reduce_activity(Some(&inventory)).activity, Activity::Idle);
    inventory.members.push(member("idle", Work::Idle, false));
    inventory
        .members
        .push(member("task", task(TaskEvidence::Succeeded), false));
    assert_eq!(
        reduce_activity(Some(&inventory)).activity,
        Activity::Completed
    );
    inventory.coverage = Coverage::Partial;
    assert_eq!(
        reduce_activity(Some(&inventory)).activity,
        Activity::Unknown
    );
    inventory.members[1].work = task(TaskEvidence::Running);
    assert_eq!(
        reduce_activity(Some(&inventory)),
        summary::WorkspaceActivity {
            activity: Activity::Active,
            running: 1
        }
    );
    inventory.members[0].attention.input = true;
    assert_eq!(
        reduce_activity(Some(&inventory)),
        summary::WorkspaceActivity {
            activity: Activity::NeedsAttention,
            running: 1
        }
    );
    inventory
        .members
        .push(member("failed", task(TaskEvidence::Failed), false));
    assert_eq!(
        reduce_activity(Some(&inventory)),
        summary::WorkspaceActivity {
            activity: Activity::Error,
            running: 1
        }
    );
    inventory.members.pop();
    inventory.coverage = Coverage::Complete;
    inventory.members[0].attention.input = false;
    inventory.members[1].work = task(TaskEvidence::Interrupted);
    assert_eq!(
        reduce_activity(Some(&inventory)).activity,
        Activity::Unknown
    );
    assert_eq!(reduce_activity(None).running, 0);
}

#[test]
fn outcome_preview_validation_enforces_bounds_and_single_line_text() {
    assert_eq!(summary::validate_outcome_preview(None), Ok(()));
    assert_eq!(
        summary::validate_outcome_preview(Some("All tests passed — ready to ship.")),
        Ok(())
    );
    let exact_cjk = "完成".repeat(summary::MAX_OUTCOME_PREVIEW_CHARS / 2);
    assert_eq!(
        exact_cjk.chars().count(),
        summary::MAX_OUTCOME_PREVIEW_CHARS
    );
    assert_eq!(
        summary::validate_outcome_preview(Some(&exact_cjk)),
        Ok(())
    );
    let with_ellipsis = format!(
        "{}…",
        "a".repeat(summary::MAX_OUTCOME_PREVIEW_CHARS - 1)
    );
    assert_eq!(
        summary::validate_outcome_preview(Some(&with_ellipsis)),
        Ok(())
    );

    assert_eq!(
        summary::validate_outcome_preview(Some("")),
        Err(ObservationError::InvalidPayload)
    );
    assert_eq!(
        summary::validate_outcome_preview(Some("   ")),
        Err(ObservationError::InvalidPayload)
    );
    assert_eq!(
        summary::validate_outcome_preview(Some("line one\nline two")),
        Err(ObservationError::InvalidPayload)
    );
    assert_eq!(
        summary::validate_outcome_preview(Some("bad\tcontrol")),
        Err(ObservationError::InvalidPayload)
    );
    let too_long = "a".repeat(summary::MAX_OUTCOME_PREVIEW_CHARS + 1);
    assert_eq!(
        summary::validate_outcome_preview(Some(&too_long)),
        Err(ObservationError::InvalidPayload)
    );
}
