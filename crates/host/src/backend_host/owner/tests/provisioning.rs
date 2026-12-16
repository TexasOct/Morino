//! Real reservation/acquisition/attachment; forwarding itself creates nothing.

use octarium_api::{
    commands::{InitialModel, ModelChoice, SessionInitialState, SessionOpenSource, ThinkingChoice},
    identity::{RuntimeLease, SessionKey},
    snapshots::SessionSnapshot,
    workspace::{drafts::*, provisioning::*},
};
use octarium_store::workspaces::{WorkspaceDispatchAdmission, WorkspaceDispatchWinner};

use super::*;
use crate::test_support::{Runtime, Stores, Trace, reader, stores};

mod source;
use source::{RuntimeSource, Source};

struct Policy;
impl WorkspaceReservationPreflight for Policy {
    fn validate_session(
        &self,
        _: &str,
        _: &WorkspaceDraftSettings,
        _: &WorkspaceDraftPayload,
    ) -> Result<(), BackendError> {
        Ok(())
    }
}

struct Fixture {
    owner: LocalBackendOwner,
    token: WorkspaceAcquireToken,
    handle: BackendHandle,
    record: WorkspaceReservationRecord,
    trace: Arc<Mutex<Trace>>,
    source: Source,
    stores: Stores,
}

impl Fixture {
    fn new() -> Self {
        let stores = stores();
        let trace = Arc::new(Mutex::new(Trace::default()));
        let runtime_trace = Arc::clone(&trace);
        let source = Source::default();
        let runtime_source = source.clone();
        let mut owner = LocalBackendOwner::open(
            &stores.store,
            &stores.drafts,
            Some(stores.directory.path().join("sessions")),
            RuntimeDependencies::new(
                move || {
                    Box::new(RuntimeSource {
                        runtime: Runtime {
                            trace: Arc::clone(&runtime_trace),
                            stop_entered: None,
                            stop_gate: None,
                        },
                        source: runtime_source.clone(),
                    })
                },
                reader(),
            ),
            NonZeroUsize::new(1).unwrap(),
        )
        .unwrap();
        let record = owner
            .registry()
            .reserve_workspace_original(
                WorkspaceReservationRequest {
                    client: WorkspaceProvisioningClient::parse("host-forward-test").unwrap(),
                    workspace: WorkspaceId::new(),
                    session: SessionId::new("host-reserved-session"),
                    intent: WorkspaceDraftIntent {
                        operation: WorkspaceProvisioningId::parse("d".repeat(48)).unwrap(),
                        draft: WorkspaceDraftId::generate().unwrap(),
                        source_revision: 1,
                        target: WorkspaceDraftTarget {
                            worktree_base: None,
                            backend: owner.backend_id().clone(),
                            project: ProjectId::from_persisted_path(&stores.root).unwrap(),
                            agent: WorkspaceDraftAgent::Session { agent: "pi".into() },
                            settings: WorkspaceDraftSettings {
                                model: Some(WorkspaceDraftModel {
                                    provider: "isolated".into(),
                                    id: "model".into(),
                                }),
                                thinking: Some("off".into()),
                                options: Vec::new(),
                            },
                        },
                        payload: WorkspaceDraftPayload {
                            text: "original host reserved text".into(),
                            attachments: vec![],
                        },
                    },
                },
                &Policy,
            )
            .unwrap();
        let token = owner
            .acquire_workspace(record.destination.workspace.clone())
            .unwrap();
        let (_, handle) = ready(&mut owner, &token);
        Self {
            owner,
            token,
            handle,
            record,
            trace,
            source,
            stores,
        }
    }

    fn key(&self) -> SessionKey {
        self.record.destination.clone()
    }

    fn winner(&self) -> WorkspaceDispatchWinner {
        let WorkspaceDispatchAdmission::Won(winner) = self
            .owner
            .registry()
            .arm_workspace_dispatch(&self.record)
            .unwrap()
        else {
            panic!("fixture must have exactly one newly won dispatch");
        };
        winner
    }

    fn wait_command(&self, command: Command) -> CommandResult {
        let request = self.handle.command(command).unwrap();
        wait(|| match request.try_poll().unwrap() {
            RequestPoll::Pending => None,
            RequestPoll::Ready(result) => Some(result.unwrap()),
        })
    }

    fn snapshot(&self) -> SessionSnapshot {
        let request = self
            .handle
            .query(Query::Session {
                session: self.key(),
            })
            .unwrap();
        wait(|| match request.try_poll().unwrap() {
            RequestPoll::Pending => None,
            RequestPoll::Ready(Ok(QueryResult::Session(snapshot))) => Some(*snapshot),
            other => panic!("unexpected session observation: {other:?}"),
        })
    }

    fn attach(&self) -> (RuntimeLease, u64) {
        self.wait_command(Command::OpenSessionInitialized {
            session: self.key(),
            source: SessionOpenSource::Pathless,
            workspace_root: self.stores.root.clone(),
            initial: SessionInitialState {
                agent: Some("pi".into()),
                name: None,
                model: Some(InitialModel {
                    identity: ModelChoice {
                        provider: "isolated".into(),
                        id: "model".into(),
                    },
                    name: "Injected".into(),
                    reasoning: false,
                }),
                thinking: Some(ThinkingChoice("off".into())),
                options: Vec::new(),
            },
        });
        let CommandResult::RuntimeAttached { lease } =
            self.wait_command(Command::EnsureSessionRuntime {
                session: self.key(),
            })
        else {
            panic!("explicit Ensure must return the original attached lease");
        };
        let snapshot = wait(|| {
            let snapshot = self.snapshot();
            (!snapshot.settings.pending
                && snapshot.settings.catalog_loaded
                && snapshot.settings.confirmed_lease.as_ref() == Some(&lease)
                && snapshot
                    .opening
                    .as_ref()
                    .is_some_and(|opening| !opening.history_loading))
            .then_some(snapshot)
        });
        assert!(snapshot.settings.failure.is_none());
        let confirmed = snapshot.settings.confirmed.unwrap();
        assert_eq!(confirmed.model.unwrap().provider, "isolated");
        assert_eq!(confirmed.thinking.unwrap().0, "off");
        assert_eq!(self.trace.lock().unwrap().starts.len(), 1);
        assert_eq!(self.prompt_count(), 0, "Ensure is not a first prompt");
        (lease, snapshot.opening.unwrap().incarnation)
    }

    fn prompt_count(&self) -> usize {
        self.trace
            .lock()
            .unwrap()
            .commands
            .iter()
            .filter(|(_, _, command)| command["type"] == "prompt")
            .count()
    }

    fn assert_armed_without_replay(&self) {
        assert!(matches!(
            self.owner
                .registry()
                .arm_workspace_dispatch(&self.record)
                .unwrap(),
            WorkspaceDispatchAdmission::AlreadyArmed(_)
        ));
    }

    fn acknowledge(&self, lease: &RuntimeLease, request: &str, success: bool) {
        self.source.publish(
            &self.trace,
            crate::pi::process::RuntimeEvent {
                observation: octarium_agent_protocol::AgentObservation::synthetic(),
                session_id: lease.session.session.clone(),
                generation: lease.generation,
                kind: crate::pi::process::RuntimeEventKind::Record(
                    crate::pi::protocol::decode_record(serde_json::json!({
                        "type":"response", "id":request, "command":"prompt", "success":success,
                        "data":{}, "error":if success { None } else { Some("native original denial") },
                    })),
                ),
            },
        );
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        cleanup(&mut self.owner);
    }
}

fn wait<T>(mut poll: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(value) = poll() {
            return value;
        }
        assert!(Instant::now() < deadline, "original host operation stalled");
        thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn reserved_owner_forwarding_keeps_the_original_until_native_ack() {
    for success in [true, false] {
        let f = Fixture::new();
        let (lease, incarnation) = f.attach();
        f.trace.lock().unwrap().hold_commands = true;
        let observer = f
            .owner
            .dispatch_reserved_prompt(&f.token, lease.clone(), incarnation, f.winner())
            .unwrap();
        let request = wait(|| {
            f.trace
                .lock()
                .unwrap()
                .commands
                .iter()
                .find(|(_, _, command)| command["type"] == "prompt")
                .map(|(_, request, _)| request.clone())
        });
        assert!(
            observer.try_poll().unwrap().is_none(),
            "transport is not acceptance"
        );
        assert_eq!(f.owner.workspace_tokens(), vec![f.token.clone()]);
        assert_eq!(f.trace.lock().unwrap().starts.len(), 1);
        f.acknowledge(&lease, &request, success);
        let result = wait(|| observer.try_poll().unwrap());
        if success {
            let accepted = result.unwrap();
            assert_eq!(accepted.lease(), &lease);
            assert_eq!(accepted.opening_incarnation(), incarnation);
            assert_eq!(accepted.request_id(), request);
            assert_eq!(
                accepted.armed().operation,
                f.record.original.intent.operation
            );
        } else {
            let error = result.unwrap_err();
            assert_eq!(error.code, ErrorCode::Rejected);
            assert!(error.detail.contains("native original denial"));
        }
        assert_eq!(f.prompt_count(), 1);
        f.assert_armed_without_replay();
    }
}

#[test]
fn reserved_owner_refuses_foreign_stale_or_closed_admission_without_effects() {
    for case in 0..8 {
        let mut f = Fixture::new();
        let (mut lease, incarnation) = f.attach();
        let mut token = f.token.clone();
        let winner = f.winner();
        let expected = match case {
            0 => {
                token.owner += 1;
                ErrorCode::StaleService
            }
            1 => {
                token.sequence += 1;
                ErrorCode::StaleService
            }
            2 => {
                token.workspace.workspace = f.stores.workspace.workspace.clone();
                ErrorCode::WrongBackend
            }
            3 => {
                lease.service.epoch += 1;
                ErrorCode::StaleService
            }
            4 => {
                lease.session.session = SessionId::new("other-session");
                ErrorCode::WrongBackend
            }
            5 => {
                f.owner
                    .hold_shutdown_admission(Instant::now() + Duration::from_secs(5))
                    .unwrap();
                ErrorCode::Closed
            }
            6 => {
                f.owner
                    .slots
                    .get_mut(&f.token.workspace)
                    .unwrap()
                    .retirement = Some(Shutdown {
                    deadline: Instant::now() + Duration::from_secs(5),
                    error: None,
                });
                ErrorCode::Closed
            }
            7 => {
                let SlotState::Ready(host) =
                    &mut f.owner.slots.get_mut(&f.token.workspace).unwrap().state
                else {
                    unreachable!();
                };
                host.closed = true;
                ErrorCode::Closed
            }
            _ => unreachable!(),
        };
        let result = f
            .owner
            .dispatch_reserved_prompt(&token, lease, incarnation, winner);
        assert_eq!(result.err().unwrap().code, expected, "case {case}");
        assert_eq!(f.prompt_count(), 0, "case {case}");
        assert_eq!(f.trace.lock().unwrap().starts.len(), 1);
        f.assert_armed_without_replay();
        // The artificial closed projection must not bypass physical cleanup.
        if let SlotState::Ready(host) =
            &mut f.owner.slots.get_mut(&f.token.workspace).unwrap().state
        {
            host.closed = false;
        }
    }
}

#[test]
fn reserved_owner_refuses_unready_slots_without_joining_or_recreating_them() {
    for case in 0..4 {
        let mut f = Fixture::new();
        let (lease, incarnation) = f.attach();
        let winner = f.winner();
        let slot = f.owner.slots.get_mut(&f.token.workspace).unwrap();
        let mut retained = Some(std::mem::replace(&mut slot.state, SlotState::Retired));
        slot.state = match case {
            0 => SlotState::Failed(BackendError::new(ErrorCode::ReadFailed, "retained failure")),
            1 => SlotState::Retired,
            2 => {
                let original = retained.take().unwrap();
                SlotState::Composing(thread::spawn(move || match original {
                    SlotState::Ready(host) => Ok(*host),
                    _ => unreachable!(),
                }))
            }
            3 => SlotState::Retired,
            _ => unreachable!(),
        };
        // A composing slot still owns its host; forwarding must not join or
        // create a replacement. Other projections retain the original here.
        let removed = (case == 3).then(|| f.owner.slots.remove(&f.token.workspace).unwrap());
        let expected = [
            ErrorCode::ReadFailed,
            ErrorCode::Closed,
            ErrorCode::Busy,
            ErrorCode::NotFound,
        ][case];
        let result = f
            .owner
            .dispatch_reserved_prompt(&f.token, lease, incarnation, winner);
        assert_eq!(result.err().unwrap().code, expected, "case {case}");
        if let Some(slot) = removed {
            f.owner.slots.insert(f.token.workspace.clone(), slot);
        }
        let slot = f.owner.slots.get_mut(&f.token.workspace).unwrap();
        let state = std::mem::replace(&mut slot.state, SlotState::Retired);
        slot.state = match state {
            SlotState::Composing(job) => SlotState::Ready(Box::new(job.join().unwrap().unwrap())),
            _ => retained.unwrap(),
        };
        assert_eq!(f.prompt_count(), 0);
        assert_eq!(f.trace.lock().unwrap().starts.len(), 1);
        f.assert_armed_without_replay();
    }
}

#[test]
fn reserved_owner_does_not_open_or_start_an_unattached_reserved_session() {
    let f = Fixture::new();
    let lease = RuntimeLease {
        service: f.handle.identity(),
        session: f.key(),
        generation: 41,
    };
    let observer = f
        .owner
        .dispatch_reserved_prompt(&f.token, lease, 1, f.winner())
        .unwrap();
    assert!(wait(|| observer.try_poll().unwrap()).is_err());
    assert!(f.trace.lock().unwrap().starts.is_empty());
    assert_eq!(f.prompt_count(), 0);
    f.assert_armed_without_replay();
}

#[test]
fn reserved_owner_forwarding_does_not_wait_for_registry_io() {
    let f = Fixture::new();
    let (lease, incarnation) = f.attach();
    let winner = f.winner();
    f.trace.lock().unwrap().hold_commands = true;
    let registry = f.owner.registry();
    let (entered, observed) = std::sync::mpsc::channel();
    let (release, held) = std::sync::mpsc::channel();
    let blocker = thread::spawn(move || {
        registry.hold_state_for_test(entered, held, Duration::from_secs(3));
    });
    observed.recv_timeout(Duration::from_secs(1)).unwrap();
    let observer = f
        .owner
        .dispatch_reserved_prompt(&f.token, lease.clone(), incarnation, winner)
        .unwrap();
    // Sending before the holder's watchdog fires proves forwarding did not
    // perform the winner's durable membership read on this caller.
    release.send(()).unwrap();
    blocker.join().unwrap();
    let request = wait(|| {
        f.trace
            .lock()
            .unwrap()
            .commands
            .iter()
            .find(|(_, _, command)| command["type"] == "prompt")
            .map(|(_, request, _)| request.clone())
    });
    f.acknowledge(&lease, &request, true);
    assert!(wait(|| observer.try_poll().unwrap()).is_ok());
    assert_eq!(f.prompt_count(), 1);
    f.assert_armed_without_replay();
}

#[test]
fn reserved_owner_retirement_settles_only_the_original_without_replay() {
    let mut f = Fixture::new();
    let (lease, incarnation) = f.attach();
    f.trace.lock().unwrap().hold_commands = true;
    let observer = f
        .owner
        .dispatch_reserved_prompt(&f.token, lease.clone(), incarnation, f.winner())
        .unwrap();
    let request = wait(|| {
        f.trace
            .lock()
            .unwrap()
            .commands
            .iter()
            .find(|(_, _, command)| command["type"] == "prompt")
            .map(|(_, request, _)| request.clone())
    });
    f.owner
        .begin_workspace_retirement(&f.token, Instant::now() + Duration::from_secs(3))
        .unwrap();
    let error = wait(|| observer.try_poll().unwrap()).unwrap_err();
    assert_eq!(error.code, ErrorCode::UnknownOutcome);
    // Admission retirement does not manufacture semantic settlement or stop
    // this generation. The exact late ACK releases the original receipt; it
    // must not change the observer's already-terminal UnknownOutcome.
    f.acknowledge(&lease, &request, true);
    wait(
        || match f.owner.poll_workspace_retirement(&f.token).unwrap() {
            OwnerShutdownPoll::Pending => None,
            OwnerShutdownPoll::Complete => Some(()),
            OwnerShutdownPoll::Failed(error) => panic!("original retirement failed: {error}"),
        },
    );
    assert_eq!(f.prompt_count(), 1);
    assert_eq!(f.trace.lock().unwrap().starts.len(), 1);
    f.assert_armed_without_replay();
}

#[test]
fn reserved_owner_explicit_release_drains_original_without_ack_or_replay() {
    let mut f = Fixture::new();
    let (lease, incarnation) = f.attach();
    f.trace.lock().unwrap().hold_commands = true;
    let observer = f
        .owner
        .dispatch_reserved_prompt(&f.token, lease.clone(), incarnation, f.winner())
        .unwrap();
    wait(|| (f.prompt_count() == 1).then_some(()));
    assert!(observer.try_poll().unwrap().is_none());

    let released = f.wait_command(Command::ReleaseSession {
        lease: lease.clone(),
    });
    assert!(matches!(
        released,
        CommandResult::Released { lease: released } if released == lease
    ));
    f.owner
        .begin_workspace_retirement(&f.token, Instant::now() + Duration::from_secs(3))
        .unwrap();
    let error = wait(|| observer.try_poll().unwrap()).unwrap_err();
    assert_eq!(error.code, ErrorCode::UnknownOutcome);
    // No ACK is manufactured: the exact stop closes the in-memory source,
    // then a later poll must drain that generation and its producer custody.
    wait(
        || match f.owner.poll_workspace_retirement(&f.token).unwrap() {
            OwnerShutdownPoll::Pending => None,
            OwnerShutdownPoll::Complete => Some(()),
            OwnerShutdownPoll::Failed(error) => panic!("original retirement failed: {error}"),
        },
    );
    let trace = f.trace.lock().unwrap();
    assert_eq!(trace.stops.len(), 1);
    assert_eq!(trace.stops[0].0, lease.session.session);
    assert!(!trace.running.contains_key(&lease.session.session));
    assert_eq!(trace.starts.len(), 1);
    drop(trace);
    assert_eq!(f.prompt_count(), 1);
    f.assert_armed_without_replay();
}

#[test]
fn reserved_owner_observer_drop_does_not_resubmit_or_reacquire() {
    let f = Fixture::new();
    let (lease, incarnation) = f.attach();
    f.trace.lock().unwrap().hold_commands = true;
    let observer = f
        .owner
        .dispatch_reserved_prompt(&f.token, lease.clone(), incarnation, f.winner())
        .unwrap();
    drop(observer);
    let request = wait(|| {
        f.trace
            .lock()
            .unwrap()
            .commands
            .iter()
            .find(|(_, _, command)| command["type"] == "prompt")
            .map(|(_, request, _)| request.clone())
    });
    f.acknowledge(&lease, &request, true);
    f.assert_armed_without_replay();
    assert_eq!(f.prompt_count(), 1);
    assert_eq!(f.owner.workspace_tokens(), vec![f.token.clone()]);
    assert_eq!(f.trace.lock().unwrap().starts.len(), 1);
}
