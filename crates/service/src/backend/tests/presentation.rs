//! Canonical producer controls for immutable client presentation values.
use octarium_agent_protocol::{AgentObservation, ModelCapabilities, ModelIdentity, ThinkingLevel};
use octarium_api::{BackendError, CommandResult, SessionKey};
use octarium_pi::process::RuntimeEventKind;

use super::*;

fn preparation_view(h: &mut Harness, key: &SessionKey) -> bool {
    let queried = public_snapshot(h, key);
    let bootstrap = h.backend.snapshot_subscribe(vec![], None).unwrap();
    let published = bootstrap
        .snapshot
        .sessions
        .iter()
        .find(|s| s.key == *key)
        .unwrap();
    assert_eq!(queried.transition_prepared, published.transition_prepared);
    queried.transition_prepared
}

fn preparation_command(h: &mut Harness, command: Command) -> Result<CommandResult, BackendError> {
    let request = h.backend.command(command).unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(result) = request.try_poll().unwrap() else {
        panic!("canonical preparation command must complete");
    };
    result
}

#[test]
fn preparation_observation_tracks_real_close_cancel_and_refused_tokens() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "presentation-close");
    let before = public_snapshot(&mut h, &key);
    assert!(!preparation_view(&mut h, &key));
    let CommandResult::SessionClosePrepared { token, .. } = preparation_command(
        &mut h,
        Command::PrepareSessionClose {
            session: key.clone(),
        },
    )
    .unwrap() else {
        panic!("real close preparation");
    };
    assert!(preparation_view(&mut h, &key));
    assert!(!h.worker.state.sessions.sessions[&key.session].workspace_switch_prepared());
    let prepared = public_snapshot(&mut h, &key);
    assert_eq!(prepared.revision, before.revision);
    assert_eq!(prepared.generation, before.generation);
    let mut foreign = token.clone();
    foreign.service.epoch += 1;
    assert!(preparation_command(&mut h, Command::CancelSessionClose { token: foreign }).is_err());
    assert!(preparation_view(&mut h, &key));
    preparation_command(
        &mut h,
        Command::CancelSessionClose {
            token: token.clone(),
        },
    )
    .unwrap();
    assert!(!preparation_view(&mut h, &key));
    assert!(preparation_command(&mut h, Command::CancelSessionClose { token }).is_err());
    assert!(!preparation_view(&mut h, &key));
    assert_eq!(public_snapshot(&mut h, &key).generation, before.generation);
}

#[test]
fn preparation_observation_keeps_a_stale_close_until_actual_cancellation() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "presentation-stale-close");
    let before = public_snapshot(&mut h, &key);
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let mut wrong = lease.clone();
    wrong.generation += 1;
    let rejected = preparation_command(
        &mut h,
        Command::PrepareSessionCloseAt {
            session: key.clone(),
            incarnation: before.opening.as_ref().unwrap().incarnation,
            lease: Some(wrong),
        },
    )
    .unwrap_err();
    assert_eq!(rejected.code, ErrorCode::StaleGeneration);
    assert!(!preparation_view(&mut h, &key));
    let CommandResult::SessionClosePrepared { token, .. } = preparation_command(
        &mut h,
        Command::PrepareSessionClose {
            session: key.clone(),
        },
    )
    .unwrap() else {
        panic!("real close preparation");
    };
    h.trace.lock().unwrap().events.push(RuntimeEvent {
        observation: AgentObservation::synthetic(),
        session_id: key.session.clone(),
        generation: lease.generation,
        kind: RuntimeEventKind::Exited { code: None },
    });
    h.drain_runtime();
    assert!(preparation_view(&mut h, &key));
    assert!(
        preparation_command(
            &mut h,
            Command::CommitSessionClose {
                token: token.clone()
            }
        )
        .is_err()
    );
    assert!(preparation_view(&mut h, &key));
    preparation_command(&mut h, Command::CancelSessionClose { token }).unwrap();
    assert!(!preparation_view(&mut h, &key));
}

#[test]
fn preparation_observation_tracks_workspace_capture_and_cancel_for_all_sessions() {
    let mut h = harness();
    let first = open_and_attach(&mut h, "presentation-workspace-a");
    let second = open_and_attach(&mut h, "presentation-workspace-b");
    let workspace = h.workspace.clone();
    let CommandResult::Prepared(preparation) =
        preparation_command(&mut h, Command::PrepareWorkspaceRelease { workspace }).unwrap()
    else {
        panic!("real workspace preparation");
    };
    assert!(preparation_view(&mut h, &first));
    assert!(preparation_view(&mut h, &second));
    preparation_command(
        &mut h,
        Command::CancelWorkspaceRelease {
            token: preparation.token,
        },
    )
    .unwrap();
    assert!(!preparation_view(&mut h, &first));
    assert!(!preparation_view(&mut h, &second));
}

#[test]
fn preparation_observation_commit_transfers_to_the_original_release_completion() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "presentation-committed-close");
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let CommandResult::SessionClosePrepared { token, .. } = preparation_command(
        &mut h,
        Command::PrepareSessionClose {
            session: key.clone(),
        },
    )
    .unwrap() else {
        panic!("real close preparation");
    };
    let commit = h
        .backend
        .command(Command::CommitSessionClose { token })
        .unwrap();
    h.worker.run_once();
    assert!(matches!(commit.try_poll().unwrap(), RequestPoll::Pending));
    assert!(!preparation_view(&mut h, &key));
    h.run_jobs();
    h.worker.inner.pump();
    let RequestPoll::Ready(Ok(CommandResult::Released { lease: released })) =
        commit.try_poll().unwrap()
    else {
        panic!("original release completion");
    };
    assert_eq!(released, lease);
    assert!(
        !h.backend
            .snapshot_subscribe(vec![], None)
            .unwrap()
            .snapshot
            .sessions
            .iter()
            .any(|s| s.key == key)
    );
}

#[test]
fn preparation_observation_channel_failure_does_not_reverse_applied_cancellation() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "presentation-closed-observer");
    let CommandResult::SessionClosePrepared { token, .. } = preparation_command(
        &mut h,
        Command::PrepareSessionClose {
            session: key.clone(),
        },
    )
    .unwrap() else {
        panic!("real close preparation");
    };
    assert!(preparation_view(&mut h, &key));
    h.worker.inner.inner.hub.close().unwrap();
    assert!(matches!(
        preparation_command(&mut h, Command::CancelSessionClose { token }).unwrap(),
        CommandResult::Applied { .. }
    ));
    assert!(!public_snapshot(&mut h, &key).transition_prepared);
}

#[test]
fn preparation_observation_failure_does_not_strand_an_unreturned_capture() {
    for workspace_release in [false, true] {
        let mut h = harness();
        let key = open_and_attach(&mut h, "presentation-failed-prepare");
        h.worker.inner.inner.hub.close().unwrap();
        let command = if workspace_release {
            Command::PrepareWorkspaceRelease {
                workspace: h.workspace.clone(),
            }
        } else {
            Command::PrepareSessionClose {
                session: key.clone(),
            }
        };
        let error = preparation_command(&mut h, command).unwrap_err();
        assert_eq!(error.code, ErrorCode::Closed);
        assert!(!public_snapshot(&mut h, &key).transition_prepared);
        assert!(h.worker.state.lifecycle.session_closes.is_empty());
        assert!(h.worker.state.lifecycle.workspace_releases.is_empty());
    }
}

#[test]
fn settings_observation_preserves_recorded_identity_and_resolved_virtual_display() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "presentation-recorded-model");
    let physical = ModelIdentity {
        provider: "physical".into(),
        id: "resolved".into(),
    };
    let virtual_model = ModelIdentity {
        provider: "virtual".into(),
        id: "router".into(),
    };
    let settings = &mut h
        .worker
        .state
        .sessions
        .sessions
        .get_mut(&key.session)
        .unwrap()
        .settings;
    settings.recorded = Some(RecordedSelection {
        model: Some(physical.clone()),
        preceding_model_change: Some(virtual_model.clone()),
        ..Default::default()
    });
    settings.local_capabilities = vec![ModelCapabilities {
        model: virtual_model.clone(),
        levels: vec![ThinkingLevel::Off],
        default_thinking: ThinkingLevel::Off,
        continuation_thinking: ThinkingLevel::Off,
        virtual_model: true,
    }];
    let query_settings = |h: &mut Harness| {
        let request = h
            .backend
            .query(Query::Settings {
                session: key.clone(),
            })
            .unwrap();
        h.worker.run_once();
        let RequestPoll::Ready(Ok(QueryResult::Settings(settings))) = request.try_poll().unwrap()
        else {
            panic!("actual settings query must complete");
        };
        settings
    };
    let observed = query_settings(&mut h);
    assert_eq!(
        observed
            .recorded
            .as_ref()
            .unwrap()
            .model
            .as_ref()
            .unwrap()
            .provider,
        physical.provider
    );
    assert_eq!(
        observed.recorded_model.as_ref().unwrap().provider,
        virtual_model.provider
    );
    assert_eq!(
        observed.recorded_model.as_ref().unwrap().id,
        virtual_model.id
    );
    h.worker
        .state
        .sessions
        .sessions
        .get_mut(&key.session)
        .unwrap()
        .settings
        .local_capabilities[0]
        .virtual_model = false;
    let observed = query_settings(&mut h);
    assert_eq!(
        observed.recorded_model.as_ref().unwrap().provider,
        physical.provider
    );
    assert_eq!(observed.recorded_model.as_ref().unwrap().id, physical.id);
    assert_eq!(h.command_count("set_model"), 0);
}
