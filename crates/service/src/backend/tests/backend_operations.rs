use super::*;

#[test]
fn open_session_admits_completes_and_retains_its_outcome() {
    let mut h = harness();
    let key = h.session_key("sess-1");
    let handle = h
        .backend
        .command(Command::OpenSession {
            session: key.clone(),
        })
        .unwrap();

    // Admission returns before the worker has executed: the request is pending.
    assert!(matches!(handle.try_poll().unwrap(), RequestPoll::Pending));

    h.worker.run_once();

    let RequestPoll::Ready(result) = handle.try_poll().unwrap() else {
        panic!("expected a completed command");
    };
    let octarium_api::CommandResult::SessionOpened(opened) = result.unwrap() else {
        panic!("expected a session-opened receipt");
    };
    assert_eq!(opened, key);

    // The outcome is retained for later lookup by identity, independent of the
    // event stream.
    let outcome = h
        .backend
        .query(Query::RequestOutcome {
            request: handle.id().clone(),
        })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(outcome) = outcome.try_poll().unwrap() else {
        panic!("expected an outcome");
    };
    let octarium_api::QueryResult::RequestOutcome(retained) = outcome.unwrap() else {
        panic!("expected a retained outcome");
    };
    assert!(matches!(
        retained,
        octarium_api::requests::RetainedOutcome::Command(Ok(_))
    ));

    // The real runtime service retained the identity as a dormant open session.
    assert!(h.worker.is_session_open(&h.session_key("sess-1")));
}

#[test]
fn a_full_admission_queue_is_a_structured_refusal() {
    let h = harness();
    // Never run the worker: admission fills the bounded queue exactly once.
    let mut rejected = None;
    for i in 0..(REQUEST_CAPACITY + 5) {
        let cmd = Command::OpenSession {
            session: h.session_key(&format!("sess-{i}")),
        };
        if let Err(error) = h.backend.command(cmd) {
            rejected = Some(error);
            break;
        }
    }
    let error = rejected.expect("the bounded queue must eventually refuse");
    assert_eq!(error.code, ErrorCode::QueueFull);
}

#[test]
fn cancellation_before_execution_prevents_effects() {
    let h = harness();
    let handle = h
        .backend
        .command(Command::OpenSession {
            session: h.session_key("sess-cancel"),
        })
        .unwrap();
    // Not yet executed: cancellation prevents the effect and is reported.
    let cancellation = h.backend.cancel(handle.id()).unwrap();
    assert_eq!(cancellation, Cancellation::CancelledBeforeExecution);

    let RequestPoll::Ready(result) = handle.try_poll().unwrap() else {
        panic!("expected a terminal outcome");
    };
    assert_eq!(result.unwrap_err().code, ErrorCode::Cancelled);

    // A second cancellation observes the write-once completion.
    assert_eq!(
        h.backend.cancel(handle.id()).unwrap(),
        Cancellation::AlreadyCompleted
    );
}

#[test]
fn cancellation_after_completion_is_not_replayed() {
    let mut h = harness();
    let handle = h
        .backend
        .command(Command::OpenSession {
            session: h.session_key("sess-done"),
        })
        .unwrap();
    h.worker.run_once();
    // The operation already completed; cancelling cannot undo it.
    assert_eq!(
        h.backend.cancel(handle.id()).unwrap(),
        Cancellation::AlreadyCompleted
    );
}

#[test]
fn snapshot_and_subscription_share_one_revision_barrier() {
    let h = harness();
    let bootstrap = h.backend.snapshot_subscribe(vec![], None).unwrap();
    // The initial snapshot already carries the durable registry adopted at
    // composition, under the same cursor the subscription observes.
    assert_eq!(
        bootstrap.snapshot.cursor.service,
        h.backend.identity(),
        "snapshot cursor is scoped to this service epoch"
    );
    assert_eq!(bootstrap.snapshot.registry.workspaces.len(), 1);
    assert_eq!(bootstrap.snapshot.registry.projects.len(), 1);
}

#[test]
fn querying_the_registry_reads_the_durable_adapter() {
    let mut h = harness();
    let handle = h.backend.query(Query::Registry).unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(result) = handle.try_poll().unwrap() else {
        panic!("expected a registry result");
    };
    let octarium_api::QueryResult::Registry(snapshot) = result.unwrap() else {
        panic!("expected a registry snapshot");
    };
    assert_eq!(snapshot.workspaces.len(), 1);
    assert_eq!(snapshot.projects.len(), 1);
}

#[test]
fn a_foreign_workspace_scope_is_refused_before_any_effect() {
    let mut h = harness();
    let foreign = WorkspaceKey {
        backend: BackendId::parse("other-backend").unwrap(),
        workspace: WorkspaceId::parse("ws-other").unwrap(),
    };
    let handle = h
        .backend
        .command(Command::OpenSession {
            session: octarium_api::identity::SessionKey {
                workspace: foreign,
                session: SessionId::new("sess-foreign"),
            },
        })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(result) = handle.try_poll().unwrap() else {
        panic!("expected a terminal outcome");
    };
    assert_eq!(result.unwrap_err().code, ErrorCode::WrongBackend);
}

#[test]
fn a_stale_service_epoch_cannot_cancel_a_live_request() {
    let h = harness();
    let handle = h
        .backend
        .command(Command::OpenSession {
            session: h.session_key("sess-epoch"),
        })
        .unwrap();
    let mut stale = handle.id().clone();
    stale.service.epoch = stale.service.epoch.wrapping_add(1);
    let error = h.backend.cancel(&stale).unwrap_err();
    assert_eq!(error.code, ErrorCode::StaleService);
}

#[test]
fn file_queries_drive_the_contained_service() {
    let mut h = harness();
    fs::write(h.project_root.join("readme.txt"), "hello").unwrap();

    // Resolve a lexical id to its live canonical identity.
    let resolve = h
        .backend
        .query(Query::ResolveFile {
            workspace: h.workspace.clone(),
            path: WorkspaceFileId::new("readme.txt").unwrap(),
        })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(Ok(octarium_api::QueryResult::FileResolved(key))) =
        resolve.try_poll().unwrap()
    else {
        panic!("expected a resolved file key");
    };
    assert_eq!(key.workspace, h.workspace);

    // Load it under the current (zero) generation.
    let load = h
        .backend
        .query(Query::LoadFile {
            file: key.clone(),
            generation: 0,
        })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(Ok(octarium_api::QueryResult::FileLoaded { text, .. })) =
        load.try_poll().unwrap()
    else {
        panic!("expected loaded text");
    };
    assert_eq!(text.text, "hello");
}

#[test]
fn handle_drop_does_not_cancel_or_replay_an_admitted_operation() {
    let mut h = harness();
    let handle = h
        .backend
        .command(Command::OpenSession {
            session: h.session_key("sess-drop"),
        })
        .unwrap();
    let id = handle.id().clone();
    drop(handle);
    // The admitted operation still executes exactly once.
    h.worker.run_once();
    let outcome = h
        .backend
        .query(Query::RequestOutcome { request: id })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(Ok(octarium_api::QueryResult::RequestOutcome(retained))) =
        outcome.try_poll().unwrap()
    else {
        panic!("expected retained outcome");
    };
    assert!(matches!(
        retained,
        octarium_api::requests::RetainedOutcome::Command(Ok(_))
    ));
    assert!(h.worker.is_session_open(&h.session_key("sess-drop")));
}

/// One more composition invariant: the OpenSession command captures the
/// registered workspace root from the durable registry rather than the process
/// working directory.
#[test]
fn open_session_uses_the_registered_root_not_the_process_cwd() {
    let mut h = harness();
    let key = h.session_key("sess-root");
    let handle = h
        .backend
        .command(Command::OpenSession { session: key })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(Ok(_)) = handle.try_poll().unwrap() else {
        panic!("expected acceptance");
    };
    assert_eq!(
        h.worker.session_root_of(&h.session_key("sess-root")),
        Some(h.project_root.clone())
    );
    assert_ne!(h.project_root, std::env::current_dir().unwrap());
}

#[test]
fn registering_a_project_persists_and_publishes_to_observers() {
    let mut h = harness();
    use octarium_api::events::{BackendEvent, SubscriptionPoll};
    // Subscribe before the mutation so the event is observable under the hub's
    // single revision barrier.
    let bootstrap = h.backend.snapshot_subscribe(vec![], None).unwrap();
    let second_root = h.project_root.join("second");
    fs::create_dir_all(&second_root).unwrap();

    let handle = h
        .backend
        .command(Command::RegisterProject {
            root: second_root.clone(),
            display_name: "Second".into(),
            description: Some("a second project".into()),
        })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(result) = handle.try_poll().unwrap() else {
        panic!("expected a registered project");
    };
    let octarium_api::CommandResult::ProjectRegistered(project) = result.unwrap() else {
        panic!("expected a project receipt");
    };
    assert_eq!(project.display_name, "Second");

    // The durable registry now carries the new project, and the observer saw a
    // registry change published under the same revision barrier.
    let mut seen_registry_change = false;
    while let SubscriptionPoll::Event(event) = bootstrap.subscription.try_poll().unwrap() {
        if let BackendEvent::RegistryChanged(snapshot) = event.value {
            assert!(snapshot.projects.iter().any(|p| p.id == project.id));
            seen_registry_change = true;
        }
    }
    assert!(seen_registry_change, "a registry change must be published");

    // A fresh snapshot also reports the new project count.
    let snapshot = h.backend.snapshot_subscribe(vec![], None).unwrap().snapshot;
    assert_eq!(snapshot.registry.projects.len(), 2);
}

#[test]
fn workspace_rename_publishes_and_retains_the_exact_naming_fence() {
    use octarium_api::events::{BackendEvent, SubscriptionPoll};
    use octarium_domain::workspace::WorkspaceNameProvenance;

    let mut h = harness();
    let bootstrap = h.backend.snapshot_subscribe(vec![], None).unwrap();
    let before = &bootstrap.snapshot.registry;
    let definition = before.workspaces[0].clone();
    let previous = &before.workspace_naming[&definition.id];
    let handle = h
        .backend
        .command(Command::RenameWorkspace {
            workspace: h.workspace.clone(),
            expected_revision: previous.revision,
            name: "Background rename".into(),
        })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(Ok(octarium_api::CommandResult::WorkspaceRenamed {
        workspace,
        name,
        naming,
        revision,
    })) = handle.try_poll().unwrap()
    else {
        panic!("expected the exact workspace rename receipt");
    };
    assert_eq!(workspace, h.workspace);
    assert_eq!(name, "Background rename");
    assert_eq!(naming.revision, previous.revision + 1);
    assert_eq!(naming.provenance, WorkspaceNameProvenance::User);
    assert!(naming.auto_name_settled);
    assert!(revision >= naming.revision);

    let mut published = None;
    while let SubscriptionPoll::Event(event) = bootstrap.subscription.try_poll().unwrap() {
        if let BackendEvent::RegistryChanged(snapshot) = event.value {
            published = Some(snapshot);
        }
    }
    let published = published.expect("rename must publish its durable snapshot");
    assert_eq!(published.workspace_naming[&definition.id], naming);
    let after = published
        .workspaces
        .iter()
        .find(|w| w.id == definition.id)
        .unwrap();
    assert_eq!(after.name, name);
    assert_eq!(after.project_id, definition.project_id);
    assert_eq!(after.session_ids, definition.session_ids);

    let retained = h
        .backend
        .query(Query::RequestOutcome {
            request: handle.id().clone(),
        })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(Ok(octarium_api::QueryResult::RequestOutcome(
        octarium_api::requests::RetainedOutcome::Command(Ok(receipt)),
    ))) = retained.try_poll().unwrap()
    else {
        panic!("rename must keep its original exact receipt");
    };
    let octarium_api::CommandResult::WorkspaceRenamed {
        workspace: retained_workspace,
        name: retained_name,
        naming: retained_naming,
        revision: retained_revision,
    } = *receipt
    else {
        panic!("retained receipt must still identify the rename");
    };
    assert_eq!(retained_workspace, workspace);
    assert_eq!(retained_name, name);
    assert_eq!(retained_naming, naming);
    assert_eq!(retained_revision, revision);

    let stale = h
        .backend
        .command(Command::RenameWorkspace {
            workspace: h.workspace.clone(),
            expected_revision: previous.revision,
            name: "Stale rename".into(),
        })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(Err(error)) = stale.try_poll().unwrap() else {
        panic!("a stale background dialog must be refused");
    };
    assert_eq!(error.code, ErrorCode::StaleRevision);
    let snapshot = h.backend.snapshot_subscribe(vec![], None).unwrap().snapshot;
    assert_eq!(snapshot.registry.workspace_naming[&definition.id], naming);
    assert_eq!(snapshot.registry.workspaces[0].name, name);
    while let SubscriptionPoll::Event(event) = bootstrap.subscription.try_poll().unwrap() {
        assert!(!matches!(event.value, BackendEvent::RegistryChanged(_)));
    }
}

#[test]
fn workspace_rename_keeps_its_committed_receipt_when_event_publication_fails() {
    let mut h = harness();
    let before = h.worker.state.services.registry.snapshot();
    let expected_revision = before.workspace_naming[&h.workspace.workspace].revision;
    let handle = h
        .backend
        .command(Command::RenameWorkspace {
            workspace: h.workspace.clone(),
            expected_revision,
            name: "Committed despite stream closure".into(),
        })
        .unwrap();
    // Failure happens after admission, independently of durable mutation and
    // completion custody. A closed observer stream cannot undo the commit.
    h.worker.inner.inner.hub.close().unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(Ok(octarium_api::CommandResult::WorkspaceRenamed {
        workspace,
        name,
        naming,
        revision,
    })) = handle.try_poll().unwrap()
    else {
        panic!("a publication failure must not discard a committed receipt");
    };
    assert_eq!(workspace, h.workspace);
    assert_eq!(naming.revision, expected_revision + 1);
    assert!(revision >= naming.revision);
    let durable = h.worker.state.services.registry.snapshot();
    assert_eq!(durable.workspaces[0].name, name);
    assert_eq!(durable.workspace_naming[&workspace.workspace], naming);
    assert!(h.backend.snapshot_subscribe(vec![], None).is_err());

    let outcome = h
        .backend
        .query(Query::RequestOutcome {
            request: handle.id().clone(),
        })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(Ok(octarium_api::QueryResult::RequestOutcome(
        octarium_api::requests::RetainedOutcome::Command(Ok(receipt)),
    ))) = outcome.try_poll().unwrap()
    else {
        panic!("the exact committed outcome must remain readable");
    };
    let octarium_api::CommandResult::WorkspaceRenamed {
        workspace: retained_workspace,
        name: retained_name,
        naming: retained_naming,
        revision: retained_revision,
    } = *receipt
    else {
        panic!("expected the original rename receipt");
    };
    assert_eq!(retained_workspace, workspace);
    assert_eq!(retained_name, name);
    assert_eq!(retained_naming, naming);
    assert_eq!(retained_revision, revision);
}

#[test]
fn workspace_rename_rejects_foreign_and_missing_targets_without_mutation() {
    let mut h = harness();
    let before = h
        .backend
        .snapshot_subscribe(vec![], None)
        .unwrap()
        .snapshot
        .registry;
    let revision = before.workspace_naming[&h.workspace.workspace].revision;
    let foreign = WorkspaceKey {
        backend: BackendId::parse("other-backend").unwrap(),
        workspace: h.workspace.workspace.clone(),
    };
    let missing = WorkspaceKey {
        backend: h.workspace.backend.clone(),
        workspace: WorkspaceId::parse("missing-workspace").unwrap(),
    };
    // Even an unknown local ID is outside this service's exact workspace scope.
    for workspace in [foreign, missing] {
        let handle = h
            .backend
            .command(Command::RenameWorkspace {
                workspace,
                expected_revision: revision,
                name: "Must not apply".into(),
            })
            .unwrap();
        h.worker.run_once();
        let RequestPoll::Ready(Err(error)) = handle.try_poll().unwrap() else {
            panic!("an invalid rename target must be refused");
        };
        assert_eq!(error.code, ErrorCode::WrongBackend);
    }
    let after = h
        .backend
        .snapshot_subscribe(vec![], None)
        .unwrap()
        .snapshot
        .registry;
    assert_eq!(after.workspace_naming, before.workspace_naming);
    assert_eq!(after.workspaces, before.workspaces);
}

#[test]
fn workspace_rename_cannot_bypass_host_retirement() {
    let mut h = harness();
    let before = h
        .backend
        .snapshot_subscribe(vec![], None)
        .unwrap()
        .snapshot
        .registry;
    h.backend.begin_retirement().unwrap();
    h.worker.inner.begin_retirement();
    assert!(
        h.backend
            .command(Command::RenameWorkspace {
                workspace: h.workspace.clone(),
                expected_revision: before.workspace_naming[&h.workspace.workspace].revision,
                name: "Too late".into(),
            })
            .is_err()
    );
    assert_eq!(
        h.worker.state.services.registry.snapshot().workspaces,
        before.workspaces
    );
}

#[test]
fn a_rejected_registry_mutation_leaves_the_snapshot_unchanged() {
    let mut h = harness();
    // Removing the project that still owns the registered workspace is refused.
    let projects = h.backend.query(Query::Registry).unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(Ok(octarium_api::QueryResult::Registry(snapshot))) =
        projects.try_poll().unwrap()
    else {
        panic!("expected a registry snapshot");
    };
    let project = snapshot.projects[0].id.clone();

    let remove = h
        .backend
        .command(Command::RemoveProject {
            project: project.clone(),
        })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(result) = remove.try_poll().unwrap() else {
        panic!("expected a terminal outcome");
    };
    assert!(
        result.is_err(),
        "a project that owns a workspace cannot be removed"
    );

    // The refused mutation did not publish a change: a fresh snapshot still
    // carries the original registry.
    let after = h.backend.snapshot_subscribe(vec![], None).unwrap().snapshot;
    assert_eq!(after.registry.projects.len(), 1);
    assert_eq!(after.registry.workspaces.len(), 1);
}

#[test]
fn saving_a_file_writes_through_the_contained_service_and_advances_generation() {
    let mut h = harness();
    fs::write(h.project_root.join("notes.txt"), "original").unwrap();

    let resolve = h
        .backend
        .query(Query::ResolveFile {
            workspace: h.workspace.clone(),
            path: WorkspaceFileId::new("notes.txt").unwrap(),
        })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(Ok(octarium_api::QueryResult::FileResolved(key))) =
        resolve.try_poll().unwrap()
    else {
        panic!("expected a resolved file key");
    };

    // Read the current fingerprint under the initial generation.
    let stat = h
        .backend
        .query(Query::StatFile {
            file: key.clone(),
            generation: 0,
        })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(Ok(octarium_api::QueryResult::FileStat { fingerprint, .. })) =
        stat.try_poll().unwrap()
    else {
        panic!("expected a stat fingerprint");
    };

    let save = h
        .backend
        .command(Command::SaveFile {
            file: key.clone(),
            generation: 0,
            text: Arc::new("edited".to_owned()),
            line_ending: octarium_domain::files::LineEnding::Lf,
            target: octarium_api::files::SaveTarget::Existing {
                expected: fingerprint,
            },
        })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(result) = save.try_poll().unwrap() else {
        panic!("expected a terminal outcome");
    };
    let octarium_api::CommandResult::FileSaved { generation, .. } = result.unwrap() else {
        panic!("expected a file-saved receipt");
    };
    assert_eq!(generation, 1, "a successful save advances the generation");
    assert_eq!(
        fs::read_to_string(h.project_root.join("notes.txt")).unwrap(),
        "edited"
    );

    // A save against the stale generation is now refused rather than silently
    // rewriting the freshly saved disk state.
    let stale = h
        .backend
        .command(Command::SaveFile {
            file: key,
            generation: 0,
            text: Arc::new("stale".to_owned()),
            line_ending: octarium_domain::files::LineEnding::Lf,
            target: octarium_api::files::SaveTarget::RecreateConfirmed,
        })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(result) = stale.try_poll().unwrap() else {
        panic!("expected a terminal outcome");
    };
    assert_eq!(result.unwrap_err().code, ErrorCode::StaleRevision);
    assert_eq!(
        fs::read_to_string(h.project_root.join("notes.txt")).unwrap(),
        "edited"
    );
}

// ---- B2-L1 session execution, close and release arms ----------------------

#[test]
fn create_session_and_discover_reports_the_new_identity() {
    let mut h = harness();

    let create = h
        .backend
        .command(Command::CreateSession {
            workspace: h.workspace.clone(),
        })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(Ok(octarium_api::CommandResult::SessionCreated(created))) =
        create.try_poll().unwrap()
    else {
        panic!("expected a created session");
    };
    assert_eq!(created.workspace, h.workspace);

    let discover = h
        .backend
        .query(Query::DiscoverSessions {
            workspace: h.workspace.clone(),
        })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(Ok(octarium_api::QueryResult::Sessions(records))) =
        discover.try_poll().unwrap()
    else {
        panic!("expected session records");
    };
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].summary.id, created.session);
    // The dormant identity captured the registered root, not the cwd.
    assert_eq!(records[0].summary.workspace_root, h.project_root);
    assert_eq!(
        records[0].summary.runtime_state,
        crate::domain::RuntimeState::Dormant
    );
}

#[test]
fn opening_a_session_reads_history_without_starting_pi() {
    let mut h = harness();
    let key = h.session_key("dormant-1");
    let handle = h
        .backend
        .command(Command::OpenSession {
            session: key.clone(),
        })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(Ok(_)) = handle.try_poll().unwrap() else {
        panic!("expected acceptance");
    };

    // The identity is retained but no generation is attached: opening is
    // dormant and never starts Pi.
    assert!(h.worker.is_session_open(&key));
    assert_eq!(h.worker.attached_generation(&key), None);
    assert_eq!(h.worker.session_root_of(&key), Some(h.project_root.clone()));

    // Only the read-only catalog discovery ran; no start job was queued.
    assert!(h.jobs.lock().unwrap().is_empty());
}

#[test]
fn a_first_prompt_on_a_dormant_session_defers_with_a_version() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "prompt-dormant");

    // Re-open the same identity is idempotent, and the first prompt attaches.
    let prompt = h
        .backend
        .command(Command::Prompt {
            session: key.clone(),
            text: "hello".into(),
            mode: octarium_api::commands::PromptMode::Prompt,
        })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(Ok(octarium_api::CommandResult::Delivered(receipt))) =
        prompt.try_poll().unwrap()
    else {
        panic!("expected a delivery receipt");
    };
    // A delivered first prompt reports the exact attached generation lease.
    assert_eq!(
        receipt.lease.generation,
        h.worker.attached_generation(&key).unwrap()
    );
    assert_eq!(receipt.lease.session, key);
}

#[test]
fn a_prompt_before_attachment_defers_and_records_a_version() {
    let mut h = harness();
    // Open only: no worker job run, so no generation is attached.
    let key = h.session_key("prompt-deferred");
    let open = h
        .backend
        .command(Command::OpenSession {
            session: key.clone(),
        })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(Ok(_)) = open.try_poll().unwrap() else {
        panic!("expected acceptance");
    };

    let prompt = h
        .backend
        .command(Command::Prompt {
            session: key.clone(),
            text: "first-turn".into(),
            mode: octarium_api::commands::PromptMode::Prompt,
        })
        .unwrap();
    h.worker.run_once();
    let pending_version = h.worker.deferred_prompt_version(&key);
    assert!(pending_version.is_some_and(|version| version > 0));
    assert!(matches!(prompt.try_poll().unwrap(), RequestPoll::Pending));
    h.settle_start(&key.session);
    let RequestPoll::Ready(Ok(octarium_api::CommandResult::Delivered(receipt))) =
        prompt.try_poll().unwrap()
    else {
        panic!("expected a deferred delivery receipt");
    };
    // The start is in flight and the prompt is held with a version; it is not
    // silently dropped and not replayed.
    assert!(receipt.prompt_version.is_some());
    assert_eq!(pending_version, receipt.prompt_version);

    // Running the start job attaches the generation; the deferred prompt then
    // flushes exactly once and no longer has a pending version.
    h.settle_start(&key.session);
    assert!(h.worker.attached_generation(&key).is_some());
    assert_eq!(h.worker.deferred_prompt_version(&key), None);
}

#[test]
fn rename_and_settings_setters_require_a_live_generation() {
    let mut h = harness();
    let key = h.session_key("setters");
    let open = h
        .backend
        .command(Command::OpenSession {
            session: key.clone(),
        })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(Ok(_)) = open.try_poll().unwrap() else {
        panic!("expected acceptance");
    };

    // Reserve an actual start before testing attached setter eligibility.
    h.worker
        .state
        .services
        .runtime
        .ensure_runtime(&key.session, RecordedSelection::default())
        .unwrap();
    // Before a generation attaches, a model setter is a typed Starting refusal.
    let model = h
        .backend
        .command(Command::Settings {
            session: key.clone(),
            intent: octarium_api::commands::SettingsIntent::Model(
                octarium_api::commands::ModelChoice {
                    provider: "anthropic".into(),
                    id: "claude".into(),
                },
            ),
        })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(Err(error)) = model.try_poll().unwrap() else {
        panic!("expected a typed refusal");
    };
    assert_eq!(error.code, ErrorCode::Starting);

    // After attachment the setter is delivered.
    h.settle_start(&key.session);
    h.settle_attached_settings(&key);
    let model = h
        .backend
        .command(Command::Settings {
            session: key.clone(),
            intent: octarium_api::commands::SettingsIntent::Model(
                octarium_api::commands::ModelChoice {
                    provider: "anthropic".into(),
                    id: "claude".into(),
                },
            ),
        })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(Ok(octarium_api::CommandResult::Applied { .. })) =
        model.try_poll().unwrap()
    else {
        panic!("expected an applied setting");
    };

    // A second setter is single-flight while the first is unsettled: it is a
    // typed Busy refusal rather than an accepted duplicate.
    let busy = h
        .backend
        .command(Command::Settings {
            session: key.clone(),
            intent: octarium_api::commands::SettingsIntent::Refresh,
        })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(Err(error)) = busy.try_poll().unwrap() else {
        panic!("expected a busy refusal");
    };
    assert_eq!(error.code, ErrorCode::Busy);
}

#[test]
fn dormant_local_choices_are_independent_validated_and_refresh_preserves_explicit_selection() {
    use octarium_api::commands::{ModelChoice, SettingsIntent, ThinkingChoice};
    let mut h = harness();
    let catalog = |default: &str| {
        serde_json::from_value::<octarium_agent_protocol::ModelCatalog>(serde_json::json!({
        "models": [
            {"provider":"p","id":"a","name":"A","reasoning":true},
            {"provider":"p","id":"b","name":"B","reasoning":false}
        ],
        "capabilities": [
            {"model":{"provider":"p","modelId":"a"},"levels":["low","high"],"defaultThinking":"high","continuationThinking":"low","isVirtual":false},
            {"model":{"provider":"p","modelId":"b"},"levels":["off"],"defaultThinking":"off","continuationThinking":"off","isVirtual":false}
        ],
        "default":{"model":{"provider":"p","modelId":default},"thinking":if default == "a" {"high"} else {"off"}}
    })).unwrap()
    };
    let initial = catalog("a");
    h.set_offline_reader(Arc::new(move |_| Ok(initial.clone())));
    let a = h.session_key("local-a");
    let b = h.session_key("local-b");
    let c = h.session_key("local-default");
    let bootstrap = h.backend.snapshot_subscribe(vec![], None).unwrap();
    for key in [&a, &b, &c] {
        let open = h
            .backend
            .command(Command::OpenSession {
                session: key.clone(),
            })
            .unwrap();
        h.worker.run_once();
        assert!(matches!(
            open.try_poll().unwrap(),
            RequestPoll::Ready(Ok(_))
        ));
    }
    let submit = |h: &mut Harness, key: &octarium_api::identity::SessionKey, intent| {
        let handle = h
            .backend
            .command(Command::Settings {
                session: key.clone(),
                intent,
            })
            .unwrap();
        h.worker.run_once();
        handle.try_poll().unwrap()
    };
    for key in [&a, &b, &c] {
        assert!(matches!(
            submit(&mut h, key, SettingsIntent::Refresh),
            RequestPoll::Ready(Ok(_))
        ));
    }
    assert_eq!(
        h.worker.state.sessions.sessions[&a.session]
            .settings
            .startup_selection()
            .thinking,
        Some(octarium_agent_protocol::ThinkingLevel::High)
    );
    assert!(matches!(
        submit(
            &mut h,
            &a,
            SettingsIntent::Thinking(ThinkingChoice("low".into()))
        ),
        RequestPoll::Ready(Ok(_))
    ));
    assert!(matches!(
        submit(
            &mut h,
            &b,
            SettingsIntent::Model(ModelChoice {
                provider: "p".into(),
                id: "b".into()
            })
        ),
        RequestPoll::Ready(Ok(_))
    ));
    for intent in [
        SettingsIntent::Model(ModelChoice {
            provider: "wrong".into(),
            id: "b".into(),
        }),
        SettingsIntent::Model(ModelChoice {
            provider: "p".into(),
            id: "missing".into(),
        }),
        SettingsIntent::Thinking(ThinkingChoice("high".into())),
        SettingsIntent::Thinking(ThinkingChoice("future".into())),
    ] {
        let RequestPoll::Ready(Err(error)) = submit(&mut h, &b, intent) else {
            panic!("expected rejection")
        };
        assert_eq!(error.code, ErrorCode::Rejected);
        assert_eq!(
            h.settings_snapshot(&b).failure.unwrap().code,
            ErrorCode::Rejected
        );
    }
    assert!(matches!(
        submit(
            &mut h,
            &b,
            SettingsIntent::Thinking(ThinkingChoice("off".into()))
        ),
        RequestPoll::Ready(Ok(_))
    ));
    let changed = catalog("b");
    h.set_offline_reader(Arc::new(move |_| Ok(changed.clone())));
    assert!(matches!(
        submit(&mut h, &c, SettingsIntent::Retry),
        RequestPoll::Ready(Ok(_))
    ));
    assert_eq!(
        h.worker.state.sessions.sessions[&c.session]
            .settings
            .startup_selection()
            .model
            .unwrap()
            .id,
        "b"
    );
    h.worker
        .state
        .sessions
        .sessions
        .get_mut(&a.session)
        .unwrap()
        .settings
        .levels_model = Some(octarium_agent_protocol::ModelIdentity {
        provider: "p".into(),
        id: "b".into(),
    });
    let RequestPoll::Ready(Err(error)) = submit(
        &mut h,
        &a,
        SettingsIntent::Thinking(ThinkingChoice("high".into())),
    ) else {
        panic!("model-bound levels required")
    };
    assert_eq!(error.code, ErrorCode::Rejected);
    for intent in [SettingsIntent::Refresh, SettingsIntent::Retry] {
        assert!(matches!(
            submit(&mut h, &a, intent),
            RequestPoll::Ready(Ok(_))
        ));
    }
    let selected_a = h.worker.state.sessions.sessions[&a.session]
        .settings
        .startup_selection();
    let selected_b = h.worker.state.sessions.sessions[&b.session]
        .settings
        .startup_selection();
    assert_eq!(selected_a.model.unwrap().id, "a");
    assert_eq!(
        selected_a.thinking,
        Some(octarium_agent_protocol::ThinkingLevel::Low)
    );
    assert_eq!(selected_b.model.unwrap().id, "b");
    assert_eq!(
        selected_b.thinking,
        Some(octarium_agent_protocol::ThinkingLevel::Off)
    );
    for key in [&a, &b] {
        let settings = h.settings_snapshot(key);
        assert!(
            !h.worker.state.sessions.sessions[&key.session]
                .settings
                .runtime_confirmed
        );
        assert!(settings.confirmed_lease.is_none());
        assert!(
            h.worker
                .state
                .services
                .runtime
                .generation(&key.session)
                .is_none()
        );
        assert!(!h.worker.state.services.runtime.is_starting(&key.session));
    }
    assert!(h.jobs.lock().unwrap().is_empty());
    assert!(h.trace.lock().unwrap().commands.is_empty());
    let mut last = HashMap::new();
    let mut rejection_event = false;
    loop {
        match bootstrap.subscription.try_poll().unwrap() {
            octarium_api::events::SubscriptionPoll::Event(event) => {
                if let octarium_api::events::BackendEvent::SessionChanged(snapshot) = event.value {
                    rejection_event |= snapshot
                        .settings
                        .failure
                        .as_ref()
                        .is_some_and(|error| error.code == ErrorCode::Rejected);
                    last.insert(snapshot.key.session.clone(), snapshot.settings.clone());
                }
            }
            octarium_api::events::SubscriptionPoll::Empty => break,
            other => panic!("unexpected subscription result: {other:?}"),
        }
    }
    assert!(rejection_event);
    for key in [&a, &b, &c] {
        assert_eq!(
            format!("{:?}", last[&key.session]),
            format!("{:?}", h.settings_snapshot(key))
        );
    }
}

#[test]
fn dormant_settings_refuse_overlapping_operations_and_workspace_transition_without_starting() {
    use octarium_api::commands::{SettingsIntent, ThinkingChoice};
    let mut h = harness();
    let key = h.session_key("local-busy");
    h.worker.open_session(key.clone()).unwrap();
    h.worker
        .state
        .sessions
        .sessions
        .get_mut(&key.session)
        .unwrap()
        .settings
        .begin(
            crate::sessions::SettingsStage::Loading,
            std::time::Instant::now(),
        );
    let submit = |h: &mut Harness, intent| {
        let handle = h
            .backend
            .command(Command::Settings {
                session: key.clone(),
                intent,
            })
            .unwrap();
        h.worker.run_once();
        let RequestPoll::Ready(Err(error)) = handle.try_poll().unwrap() else {
            panic!("expected eligibility refusal")
        };
        assert_eq!(error.code, ErrorCode::Busy);
    };
    submit(
        &mut h,
        SettingsIntent::Thinking(ThinkingChoice("high".into())),
    );
    assert!(
        h.worker.state.sessions.sessions[&key.session]
            .settings
            .operation
            .is_some()
    );
    let resource = h.worker.state.sessions.get_mut(&key.session).unwrap();
    resource.settings.operation = None;
    resource.prepare_workspace_switch(1).unwrap();
    submit(&mut h, SettingsIntent::Refresh);
    submit(
        &mut h,
        SettingsIntent::Thinking(ThinkingChoice("high".into())),
    );
    assert!(h.jobs.lock().unwrap().is_empty());
    assert!(h.trace.lock().unwrap().commands.is_empty());
    assert!(!h.worker.state.services.runtime.is_starting(&key.session));
}

#[test]
fn clear_queue_stop_work_and_release_use_the_exact_lease() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "lifecycle");
    let generation = h.worker.attached_generation(&key).unwrap();
    let lease = octarium_api::identity::RuntimeLease {
        service: h.backend.identity(),
        session: key.clone(),
        generation,
    };

    let clear = h
        .backend
        .command(Command::ClearQueue {
            lease: lease.clone(),
        })
        .unwrap();
    h.worker.run_once();
    assert!(matches!(clear.try_poll().unwrap(), RequestPoll::Pending));
    let clear_id = h.issued("clear_queue");
    h.reply(
        &key,
        generation,
        &clear_id,
        true,
        Some(serde_json::json!({"steering":["  queued\n", ""],"followUp":["後で"]})),
    );
    let RequestPoll::Ready(Ok(octarium_api::CommandResult::QueueControlled(receipt))) =
        clear.try_poll().unwrap()
    else {
        panic!("expected a clear acknowledgement");
    };
    assert_eq!(receipt.kind, octarium_api::QueueControlKind::ClearQueue);
    assert_eq!(receipt.lease, lease);
    assert_eq!(receipt.request, *clear.id());
    assert_eq!(receipt.operation, *clear.id());
    assert_eq!(
        receipt.clear.unwrap(),
        octarium_api::QueuedText {
            steering: vec!["  queued\n".into(), "".into()],
            follow_up: vec!["後で".into()],
            ..Default::default()
        }
    );
    assert_eq!(receipt.abort, None);

    let stop = h
        .backend
        .command(Command::StopWork {
            lease: lease.clone(),
        })
        .unwrap();
    h.worker.run_once();
    assert!(matches!(stop.try_poll().unwrap(), RequestPoll::Pending));
    let stop_clear_id = h.issued("clear_queue");
    h.reply(
        &key,
        generation,
        &stop_clear_id,
        true,
        Some(serde_json::json!({"steering":["stop queue"],"followUp":["\t "]})),
    );
    assert!(matches!(stop.try_poll().unwrap(), RequestPoll::Pending));
    let abort_id = h.issued("abort");
    h.reply(&key, generation, &abort_id, true, None);
    let RequestPoll::Ready(Ok(octarium_api::CommandResult::QueueControlled(receipt))) =
        stop.try_poll().unwrap()
    else {
        panic!("expected a stop acknowledgement");
    };
    assert_eq!(receipt.kind, octarium_api::QueueControlKind::StopWork);
    assert_eq!(receipt.lease, lease);
    assert_eq!(receipt.request, *stop.id());
    assert_eq!(receipt.operation, *stop.id());
    assert_eq!(
        receipt.clear.unwrap(),
        octarium_api::QueuedText {
            steering: vec!["stop queue".into()],
            follow_up: vec!["\t ".into()],
            ..Default::default()
        }
    );
    assert_eq!(receipt.abort, Some(Ok(())));
    // Stop does not release the process: the generation is still attached.
    assert_eq!(h.worker.attached_generation(&key), Some(generation));

    // A stale service epoch cannot release this generation.
    let mut stale = lease.clone();
    stale.service.epoch = stale.service.epoch.wrapping_add(1);
    let refused = h
        .backend
        .command(Command::ReleaseSession { lease: stale })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(Err(error)) = refused.try_poll().unwrap() else {
        panic!("expected a stale refusal");
    };
    assert_eq!(error.code, ErrorCode::StaleService);

    // Release reports the lease only after the exact terminal acknowledgement.
    let release = h
        .backend
        .command(Command::ReleaseSession {
            lease: lease.clone(),
        })
        .unwrap();
    h.worker.run_once();
    assert!(matches!(release.try_poll().unwrap(), RequestPoll::Pending));
    h.run_jobs();
    h.worker.inner.pump();
    let RequestPoll::Ready(Ok(octarium_api::CommandResult::Released { lease: released })) =
        release.try_poll().unwrap()
    else {
        panic!("expected a release receipt");
    };
    assert_eq!(released, lease);
}

#[test]
fn session_close_prepare_cancel_and_commit_are_staged() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "close-1");
    let generation = h.worker.attached_generation(&key).unwrap();

    // Prepare captures the generation without releasing anything.
    let prepare = h
        .backend
        .command(Command::PrepareSessionClose {
            session: key.clone(),
        })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(Ok(octarium_api::CommandResult::SessionClosePrepared {
        token,
        session: prepared_session,
        lease,
    })) = prepare.try_poll().unwrap()
    else {
        panic!("expected a close preparation");
    };
    assert_eq!(prepared_session, key);
    assert_eq!(lease.unwrap().generation, generation);
    assert_eq!(h.worker.attached_generation(&key), Some(generation));

    // Cancel restores the open phase and releases nothing.
    let cancel = h
        .backend
        .command(Command::CancelSessionClose {
            token: token.clone(),
        })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(Ok(octarium_api::CommandResult::Applied { .. })) =
        cancel.try_poll().unwrap()
    else {
        panic!("expected cancel acceptance");
    };
    assert_eq!(h.worker.attached_generation(&key), Some(generation));

    // Successful removal publishes membership without failure or stream loss.
    let observed = h.backend.snapshot_subscribe(vec![], None).unwrap();
    // A second prepare then commits the captured generation.
    let prepare = h
        .backend
        .command(Command::PrepareSessionClose {
            session: key.clone(),
        })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(Ok(octarium_api::CommandResult::SessionClosePrepared { token, .. })) =
        prepare.try_poll().unwrap()
    else {
        panic!("expected a second close preparation");
    };
    let commit = h
        .backend
        .command(Command::CommitSessionClose {
            token: token.clone(),
        })
        .unwrap();
    h.worker.run_once();
    assert!(matches!(commit.try_poll().unwrap(), RequestPoll::Pending));
    h.run_jobs();
    h.worker.inner.pump();
    let RequestPoll::Ready(Ok(octarium_api::CommandResult::Released { lease })) =
        commit.try_poll().unwrap()
    else {
        panic!("expected a commit release");
    };
    assert_eq!(lease.generation, generation);
    let mut removed = false;
    loop {
        match observed.subscription.try_poll().unwrap() {
            octarium_api::SubscriptionPoll::Event(event) => match event.value {
                octarium_api::events::BackendEvent::SessionRemoved(session) => {
                    assert_eq!(session, key);
                    removed = true;
                }
                octarium_api::events::BackendEvent::Diagnostic { error, .. } => {
                    panic!("normal close diagnostic: {error}")
                }
                _ => {}
            },
            octarium_api::SubscriptionPoll::Empty => break,
            other => panic!("normal close lost stream: {other:?}"),
        }
    }
    assert!(removed);
    let current = h.backend.snapshot_subscribe(vec![], None).unwrap();
    assert!(!current.snapshot.sessions.iter().any(|s| s.key == key));
    // The committed token cannot be reused.
    let reuse = h
        .backend
        .command(Command::CommitSessionClose { token })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(Err(error)) = reuse.try_poll().unwrap() else {
        panic!("expected a not-found refusal");
    };
    assert_eq!(error.code, ErrorCode::NotFound);
}

#[test]
fn archive_and_restore_move_the_identity_between_orders() {
    let mut h = harness();
    let key = h.session_key("archive-1");
    let open = h
        .backend
        .command(Command::OpenSession {
            session: key.clone(),
        })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(Ok(_)) = open.try_poll().unwrap() else {
        panic!("expected acceptance");
    };

    let archive = h
        .backend
        .command(Command::ArchiveSession {
            session: key.clone(),
            archived_at: 42,
        })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(Ok(octarium_api::CommandResult::Applied { .. })) =
        archive.try_poll().unwrap()
    else {
        panic!("expected an archive acknowledgement");
    };

    let discover = h
        .backend
        .query(Query::DiscoverSessions {
            workspace: h.workspace.clone(),
        })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(Ok(octarium_api::QueryResult::Sessions(records))) =
        discover.try_poll().unwrap()
    else {
        panic!("expected records");
    };
    assert!(
        records.is_empty(),
        "an archived session leaves the active order"
    );

    let restore = h
        .backend
        .command(Command::RestoreSession {
            session: key.clone(),
        })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(Ok(octarium_api::CommandResult::Applied { .. })) =
        restore.try_poll().unwrap()
    else {
        panic!("expected a restore acknowledgement");
    };

    let discover = h
        .backend
        .query(Query::DiscoverSessions {
            workspace: h.workspace.clone(),
        })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(Ok(octarium_api::QueryResult::Sessions(records))) =
        discover.try_poll().unwrap()
    else {
        panic!("expected records");
    };
    assert_eq!(records.len(), 1);
    // Restoring a non-archived identity is a typed not-found refusal.
    let again = h
        .backend
        .command(Command::RestoreSession {
            session: key.clone(),
        })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(Err(error)) = again.try_poll().unwrap() else {
        panic!("expected a not-found refusal");
    };
    assert_eq!(error.code, ErrorCode::NotFound);
}

#[test]
fn search_workspace_files_runs_off_worker_respects_gitignore_and_starts_no_agent() {
    let mut h = harness();
    std::fs::write(h.project_root.join(".gitignore"), "ignored.tmp\n").unwrap();
    std::fs::write(h.project_root.join("ignored.tmp"), "skip").unwrap();
    std::fs::create_dir_all(h.project_root.join("src/nested")).unwrap();
    std::fs::write(
        h.project_root.join("src/nested/adapter.rs"),
        "pub fn ok() {}",
    )
    .unwrap();

    let query = h
        .backend
        .query(Query::SearchWorkspaceFiles {
            workspace: h.workspace.clone(),
            query: "adap".into(),
            limit: 10,
        })
        .unwrap();

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let matches = loop {
        h.worker.run_once();
        match query.try_poll().unwrap() {
            RequestPoll::Ready(Ok(octarium_api::QueryResult::WorkspaceFiles(matches))) => {
                break matches;
            }
            RequestPoll::Pending => {
                assert!(std::time::Instant::now() < deadline, "search timed out");
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            other => panic!("unexpected search result: {other:?}"),
        }
    };
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0].relative_path, "src/nested/adapter.rs");
    assert_eq!(matches[0].name, "adapter.rs");
    assert!(!matches[0].is_directory);
}
