//! Ports of the pre-extraction worker regressions. Exercise the real channel,
//! admission and row projection, rather than rebuilding the retired App worker.
use std::{
    num::NonZeroUsize,
    path::Path,
    sync::{Mutex, atomic::Ordering},
    time::{Duration, Instant},
};

use octarium_api::{
    Backend, BackendError, Cancellation, Capabilities, ErrorCode, LocalLifetimePolicy, Query,
    QueryResult, RequestHandle, RequestId, SnapshotSubscription, Wake,
    identity::ResourceKey,
    requests::{RequestQueue, RequestReceiver},
    snapshots::{SessionCommandInventory, SettingAction, SettingChoice, SettingControl},
};
use octarium_domain::session::{
    conversation::TimelineItem,
    message::{ContentBlock, MessageRole, NormalizedMessage},
};
use octarium_ui_message::navigation::PublishedProjection;
use serde_json::json;

use super::*;

#[test]
fn creation_sequence_advances_only_on_admission() {
    use octarium_api::BackendId;
    use octarium_domain::workspace::WorkspaceId;

    let (mailbox, inbox) = channel();
    let workspace = |key| WorkspaceKey {
        backend: BackendId::parse("create-mailbox").unwrap(),
        workspace: WorkspaceId::parse(key).unwrap(),
    };
    assert_eq!(mailbox.try_create(workspace("first"), None), Ok(1));
    assert!(mailbox.try_create(workspace("other"), None).is_err());
    let first = inbox.take_creation().unwrap();
    assert_eq!((first.workspace, first.submission), (workspace("first"), 1));
    assert_eq!(mailbox.try_create(workspace("other"), None), Ok(2));
    let second = inbox.take_creation().unwrap();
    assert_eq!(
        (second.workspace, second.submission),
        (workspace("other"), 2)
    );
    mailbox.close();
    assert!(mailbox.try_create(workspace("other"), None).is_err());
    assert!(inbox.take_creation().is_none());
}
use crate::controller::{
    DraftFactory, drafts::composer::test_snapshot, workspace::client::tests::CommandBackend,
};

struct Fixture {
    backend: Arc<CommandBackend>,
    owner: SessionController,
    handle: SessionHandle,
    mailbox: SessionMailbox,
    inbox: SessionInbox,
    snapshots: HashMap<SessionKey, Arc<SessionSnapshot>>,
    rows: Vec<SessionRow>,
    project: ProjectId,
}

impl Fixture {
    fn new() -> Self {
        let backend = CommandBackend::new(8);
        let observed: BackendHandle = backend.clone();
        let mut owner =
            SessionController::observe_workspace(observed, backend.workspace.clone(), None)
                .unwrap();
        let mut factory = Some(DraftFactory::new(|_| {
            panic!("stale picker/discovery intents must not open or edit draft storage")
        }));
        let handle = owner.inherit_custody(&mut [], &mut factory).unwrap();
        let snapshot = Arc::new(test_snapshot(&backend.session("source")));
        let rows = vec![SessionRow::from_snapshot(
            &snapshot,
            Arc::new(Vec::new()),
            0,
        )];
        let snapshots = HashMap::from([(snapshot.key.clone(), snapshot)]);
        let (mailbox, inbox) = channel();
        Self {
            backend,
            owner,
            handle,
            mailbox,
            inbox,
            snapshots,
            rows,
            project: ProjectId::from_persisted_path(Path::new("/workspace")).unwrap(),
        }
    }

    fn project(&mut self, connected: bool) {
        let project = self.project.clone();
        let _ = self.inbox.project(
            &self.handle,
            &mut self.rows,
            Projection {
                request: 1,
                service: connected.then_some(&self.backend.service),
                owner: Some(&self.owner),
                snapshots: &self.snapshots,
                project: &|_| Some(project.clone()),
                dirty: &HashSet::new(),
                all: true,
            },
        );
    }

    fn dispatch_stale(&mut self) {
        let backend: BackendHandle = self.backend.clone();
        let project = self.project.clone();
        let outcome = self.inbox.dispatch(
            &mut self.handle,
            Admission {
                request: 1,
                published: 1,
                backend: Some(&backend),
                owner: Some(&mut self.owner),
                snapshots: &self.snapshots,
                project: &|_| Some(project.clone()),
            },
        );
        assert!(outcome.changed, "the stale command was actually dequeued");
        assert!(outcome.error.is_none());
        assert_eq!(self.backend.admitted.load(Ordering::SeqCst), 0);
        assert!(self.backend.try_next().is_none());
        assert!(self.inbox.settled());
        assert!(self.mailbox.take_applied_edits().is_empty());
        assert!(self.mailbox.take_created().is_empty());
    }
}

#[test]
fn saved_tab_restores_without_a_snapshot_once_per_service() {
    use octarium_api::{BackendError, RequestHandle, SessionDraft, SessionDraftPersistence};
    struct Memory(ServiceId);
    impl Memory {
        fn ready(&self, draft: SessionDraft) -> Result<RequestHandle<SessionDraft>, BackendError> {
            let (queue, receiver) = octarium_api::requests::RequestQueue::bounded(
                self.0.clone(),
                std::num::NonZeroUsize::new(1).unwrap(),
            );
            let handle = queue.submit(draft)?;
            let admitted = receiver.try_recv().unwrap();
            assert!(admitted.completion.begin_execution()?);
            admitted.completion.complete(Ok(admitted.payload))?;
            Ok(handle)
        }
    }
    impl SessionDraftPersistence for Memory {
        fn load(&self, _: SessionKey) -> Result<RequestHandle<SessionDraft>, BackendError> {
            self.ready(SessionDraft::default())
        }
        fn commit(
            &self,
            _: SessionKey,
            revision: u64,
            drafts: octarium_domain::ConversationDrafts,
            imported: Vec<octarium_api::QueueRecoveryKey>,
        ) -> Result<RequestHandle<SessionDraft>, BackendError> {
            self.ready(SessionDraft::new(revision + 1, drafts, imported))
        }
    }
    let mut f = Fixture::new();
    let store = Arc::new(Memory(f.backend.service.clone()));
    let mut factory = Some(DraftFactory::new(move |_| Ok(store.clone())));
    let mut owner =
        SessionController::observe_workspace(f.backend.clone(), f.backend.workspace.clone(), None)
            .unwrap();
    let mut handle = owner.inherit_custody(&mut [], &mut factory).unwrap();
    f.snapshots.clear();
    let key = f.backend.session("saved");
    let backend: BackendHandle = f.backend.clone();
    // Publication lag consumes the queue entry, not restoration authority.
    f.mailbox
        .restore(1, f.backend.service.clone(), key.clone())
        .unwrap();
    f.inbox.dispatch(
        &mut handle,
        Admission {
            request: 1,
            published: 0,
            backend: Some(&backend),
            owner: Some(&mut owner),
            snapshots: &f.snapshots,
            project: &|_| None,
        },
    );
    assert!(f.backend.try_next().is_none());
    // Repeated reconciliation while rows are absent submits one original.
    f.mailbox
        .restore(1, f.backend.service.clone(), key.clone())
        .unwrap();
    f.mailbox
        .restore(1, f.backend.service.clone(), key.clone())
        .unwrap();
    let project = f.project.clone();
    let outcome = f.inbox.dispatch(
        &mut handle,
        Admission {
            request: 1,
            published: 1,
            backend: Some(&backend),
            owner: Some(&mut owner),
            snapshots: &f.snapshots,
            project: &|_| Some(project.clone()),
        },
    );
    assert!(outcome.error.is_none(), "{:?}", outcome.error);
    let admitted = f
        .backend
        .try_next()
        .expect("restore admits Open without a row");
    assert!(
        matches!(&admitted.payload, octarium_api::Command::OpenSession { session } if session == &key)
    );
    admitted
        .completion
        .complete(Ok(octarium_api::CommandResult::SessionOpened(key.clone())))
        .unwrap();
    owner.poll_draft_receipts();
    // A new UI request in the same service must not replay the original.
    f.mailbox
        .restore(2, f.backend.service.clone(), key)
        .unwrap();
    f.inbox.dispatch(
        &mut handle,
        Admission {
            request: 2,
            published: 2,
            backend: Some(&backend),
            owner: Some(&mut owner),
            snapshots: &f.snapshots,
            project: &|_| Some(project.clone()),
        },
    );
    assert!(f.backend.try_next().is_none());
}

#[test]
fn stale_saved_tab_restore_cannot_open_in_a_replacement_workspace() {
    let mut f = Fixture::new();
    f.snapshots.clear();
    f.mailbox
        .restore(2, f.backend.service.clone(), f.backend.session("saved"))
        .unwrap();
    f.dispatch_stale();
}

#[test]
fn stale_discovery_releases_its_watermark_and_projects_the_live_catalog_without_edits() {
    let mut fixture = Fixture::new();
    fixture.project(true);
    let before = fixture.rows[0].composer.clone();
    let target = fixture.rows[0].completion.target.clone().unwrap();
    assert!(fixture.rows[0].completion.inventory.is_none());
    fixture
        .mailbox
        .discover_commands(
            2,
            DiscoveryIntent {
                target,
                submission: 7,
            },
        )
        .unwrap();
    fixture.dispatch_stale();
    fixture.project(true);
    assert_eq!(fixture.rows[0].completion.submission, 7);
    assert!(fixture.rows[0].composer == before);

    let key = fixture.rows[0].key.clone();
    let snapshot = Arc::make_mut(fixture.snapshots.get_mut(&key).unwrap());
    snapshot.commands = Some(SessionCommandInventory::new(4, Vec::new()));
    fixture.project(true);
    let catalog = fixture.rows[0].completion.inventory.as_ref().unwrap();
    assert_eq!(catalog.version, Some(4));
    assert!(
        catalog.commands.is_empty(),
        "known empty is not undiscovered"
    );
    assert!(fixture.rows[0].composer == before);
    fixture.project(false);
    assert!(fixture.rows[0].completion.target.is_none());
    assert!(fixture.rows[0].completion.inventory.is_none());
}

#[test]
fn stale_agent_click_releases_its_watermark_without_rewriting_advertisement_or_drafts() {
    let mut fixture = Fixture::new();
    let key = fixture.rows[0].key.clone();
    let choice = SettingChoice::new(
        "opaque-agent-choice",
        "Advertised agent",
        SettingAction::NewAgentSession {
            project: fixture.project.clone(),
            agent: "backend-agent-id".into(),
        },
    );
    let advertised = SettingControl::new("Current agent", true, vec![choice.clone()]);
    Arc::make_mut(fixture.snapshots.get_mut(&key).unwrap())
        .settings
        .controls
        .agent = Some(advertised.clone());
    fixture.project(true);
    assert_eq!(fixture.rows[0].agent.control, Some(advertised.clone()));
    let before = fixture.rows[0].composer.clone();
    fixture
        .mailbox
        .new_agent_session(
            2,
            AgentIntent {
                target: fixture.rows[0].agent.target.clone().unwrap(),
                choice,
                submission: 7,
            },
        )
        .unwrap();
    fixture.dispatch_stale();
    fixture.project(true);
    assert_eq!(fixture.inbox.watermarks().agent, 7);
    assert_eq!(fixture.rows[0].agent.control, Some(advertised));
    assert!(fixture.rows[0].composer == before);
    fixture.project(false);
    assert!(!fixture.rows[0].agent.enabled);
    assert!(fixture.rows[0].agent.target.is_none());
}

#[test]
fn attachment_mailbox_persists_then_delivers_real_contents() {
    use octarium_api::{Command as BackendCommand, CommandResult, SessionDraft};
    use octarium_domain::ConversationDrafts;
    let mut f = Fixture::new();
    let key = f.rows[0].key.clone();
    let backend: BackendHandle = f.backend.clone();
    let directory = tempfile::tempdir().unwrap();
    let store = crate::controller::SessionDraftStore::new(
        directory.path().join("drafts"),
        octarium_store::persistence::DraftScope::new(
            key.workspace.backend.clone(),
            key.workspace.workspace.clone(),
        ),
    );
    let port = store.start().unwrap();
    f.handle
        .with(|owner| {
            owner
                .composers
                .insert_loaded_test_draft(key.clone(), port, SessionDraft::default())
        })
        .unwrap();
    f.handle.reconcile(
        f.snapshots.get(&key).unwrap(),
        Some(&f.backend.service),
        false,
    );
    f.handle.focus(&backend, &key).unwrap();
    let open = f.backend.try_next().unwrap();
    open.completion
        .complete(Ok(CommandResult::SessionOpened(key.clone())))
        .unwrap();
    f.owner.poll_draft_receipts();
    let path = directory.path().join("actual.txt");
    std::fs::write(&path, "original file bytes 中文\n").unwrap();
    let current = f
        .handle
        .composer_view(f.snapshots.get(&key).unwrap(), Some(&f.backend.service));
    f.mailbox
        .import_attachments(ImportAttachments {
            key: key.clone(),
            slot: current.slot,
            binding: current.binding,
            restoration: current.restoration,
            sources: vec![super::super::AttachmentSource::Path(path.clone()); 2],
        })
        .unwrap();
    let outcome = f.inbox.dispatch(
        &mut f.handle,
        Admission {
            request: 1,
            published: 1,
            backend: Some(&backend),
            owner: Some(&mut f.owner),
            snapshots: &f.snapshots,
            project: &|_| None,
        },
    );
    assert!(outcome.error.is_none(), "{:?}", outcome.error);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    let view = loop {
        f.owner.poll_draft_receipts();
        let view = f
            .handle
            .composer_view(f.snapshots.get(&key).unwrap(), Some(&f.backend.service));
        if view.sendable {
            break view;
        }
        assert!(std::time::Instant::now() < deadline, "{:?}", view.status);
        std::thread::sleep(std::time::Duration::from_millis(2));
    };
    assert!(view.text.is_empty());
    assert_eq!(view.files.len(), 2);
    assert_eq!(view.attachments.len(), 2);
    assert_ne!(
        view.attachments[0].occurrence,
        view.attachments[1].occurrence
    );
    f.mailbox
        .send(
            1,
            SendIntent {
                submission: 1,
                key: key.clone(),
                service: f.backend.service.clone(),
                generation: Some(1),
                incarnation: Some(1),
                slot: view.slot,
                mode: view.mode.unwrap(),
                text: view.text,
                images: view.images,
                files: view.files,
                occurrences: view
                    .attachments
                    .iter()
                    .map(|item| item.occurrence)
                    .collect(),
                binding: view.binding,
                restoration: view.restoration,
                durable_revision: view.durable_revision.unwrap(),
            },
        )
        .unwrap();
    f.inbox.dispatch(
        &mut f.handle,
        Admission {
            request: 1,
            published: 1,
            backend: Some(&backend),
            owner: Some(&mut f.owner),
            snapshots: &f.snapshots,
            project: &|_| None,
        },
    );
    let send = f
        .backend
        .try_next()
        .expect("actual Backend prompt, not mock attachment control");
    let BackendCommand::PromptWithImages {
        session,
        text,
        images,
        ..
    } = &send.payload
    else {
        panic!("actual content delivery")
    };
    assert_eq!(session, &key);
    assert!(images.is_empty());
    let (_, files) = octarium_domain::session::prompt::split_prompt_files(text).unwrap();
    assert_eq!(files[0].text.as_ref(), "original file bytes 中文\n");
    assert_eq!(files[1], files[0]);
    assert!(
        !text.contains(directory.path().to_str().unwrap()),
        "local path must not be delivered"
    );
    let request = send.completion.id().clone();
    send.completion
        .complete(Ok(CommandResult::Delivered(
            octarium_api::commands::DeliveryReceipt {
                request,
                lease: octarium_api::identity::RuntimeLease {
                    service: f.backend.service.clone(),
                    session: key.clone(),
                    generation: 1,
                },
                prompt_version: None,
            },
        )))
        .unwrap();
    f.owner.poll_draft_receipts();
    let accepted = f
        .handle
        .composer_view(f.snapshots.get(&key).unwrap(), Some(&f.backend.service));
    assert!(accepted.files.is_empty());
    assert!(accepted.attachments.is_empty());
    assert_eq!(accepted.text, ConversationDrafts::default().prompt);
    assert!(f.backend.try_next().is_none(), "original is never replayed");
}

#[test]
fn queue_mailbox_projects_backend_cards_dispatches_all_actions_and_fences_stale_ime() {
    use octarium_api::{
        Command as BackendCommand, CommandResult,
        commands::{PromptMode, QueueItemAction, QueueItemDisposition, QueueItemReceipt},
        identity::{QueueItemId, RuntimeLease},
        snapshots::{InputCapabilities, QueueItemSnapshot},
    };
    for action in [
        QueueItemAction::Edit,
        QueueItemAction::Delete,
        QueueItemAction::Priority,
        QueueItemAction::Resume,
    ] {
        let mut f = Fixture::new();
        let key = f.rows[0].key.clone();
        let lease = RuntimeLease {
            service: f.backend.service.clone(),
            session: key.clone(),
            generation: 1,
        };
        let item = QueueItemId::new(lease.clone(), std::num::NonZeroU64::new(7).unwrap());
        let snapshot = Arc::make_mut(f.snapshots.get_mut(&key).unwrap());
        snapshot.input_capabilities =
            Some(InputCapabilities::new(false, true, false).with_queue_resume(true));
        snapshot.queue = vec![QueueItemSnapshot {
            item: item.clone(),
            mode: PromptMode::FollowUp,
            text: "same\n ".into(),
            image_count: 2,
            mutable: true,
        }];
        snapshot.queue_state = Some(octarium_domain::session::queue::QueueState::new(Some(
            octarium_domain::session::queue::QueuePauseReason::Stopped,
        )));
        snapshot.settings.confirmed_lease = Some(lease.clone());
        f.project(true);
        assert_eq!(f.rows[0].queue.cards[0].text, "same\n ");
        let target = f.rows[0].queue.target.clone().unwrap();
        let intent = |submission| QueueIntent {
            submission,
            target: target.clone(),
            item: item.clone(),
            action,
        };
        let backend: BackendHandle = f.backend.clone();
        // A stale request is acknowledged only as a processed click, never admitted.
        f.mailbox.change_queue_item(2, intent(1)).unwrap();
        let outcome = f.inbox.dispatch(
            &mut f.handle,
            Admission {
                request: 1,
                published: 1,
                backend: Some(&backend),
                owner: Some(&mut f.owner),
                snapshots: &f.snapshots,
                project: &|_| None,
            },
        );
        assert!(outcome.error.is_some());
        assert_eq!(f.inbox.watermarks().queue, 1);
        assert!(f.backend.try_next().is_none());
        let pin = f.mailbox.pin_composition(&key).unwrap();
        f.mailbox.change_queue_item(1, intent(2)).unwrap();
        assert!(
            f.inbox
                .dispatch(
                    &mut f.handle,
                    Admission {
                        request: 1,
                        published: 1,
                        backend: Some(&backend),
                        owner: Some(&mut f.owner),
                        snapshots: &f.snapshots,
                        project: &|_| None
                    }
                )
                .error
                .is_some()
        );
        assert!(f.backend.try_next().is_none());
        let replacement = f.mailbox.pin_composition(&key).unwrap();
        let sibling = f.backend.session("other-composer");
        let _sibling_pin = f.mailbox.pin_composition(&sibling).unwrap();
        drop(pin);
        assert!(
            f.inbox.pinned(&key),
            "retiring one host must not release the replacement"
        );
        drop(replacement);
        assert!(!f.inbox.pinned(&key));
        assert!(f.inbox.pinned(&sibling));
        f.mailbox.change_queue_item(1, intent(3)).unwrap();
        assert!(
            f.inbox
                .dispatch(
                    &mut f.handle,
                    Admission {
                        request: 1,
                        published: 1,
                        backend: Some(&backend),
                        owner: Some(&mut f.owner),
                        snapshots: &f.snapshots,
                        project: &|_| None
                    }
                )
                .error
                .is_none()
        );
        assert_eq!(f.inbox.watermarks().queue, 3);
        let request = f.backend.try_next().unwrap();
        assert!(
            matches!(&request.payload, BackendCommand::ChangeQueueItem { lease: actual, item: selected, action: a } if actual == &lease && selected == &item && *a == action)
        );
        request
            .completion
            .complete(Ok(CommandResult::QueueItemChanged(QueueItemReceipt {
                request: request.completion.id().clone(),
                operation: request.completion.id().clone(),
                lease,
                item,
                action,
                disposition: QueueItemDisposition::Applied,
                recovery: vec![],
                error: None,
            })))
            .unwrap();
        f.handle.poll_queue(&f.snapshots, &|_| false, false);
        let snapshot = Arc::make_mut(f.snapshots.get_mut(&key).unwrap());
        snapshot.revision += 1;
        snapshot.queue.clear();
        f.project(true);
        assert!(
            f.rows[0].queue.cards.is_empty(),
            "cards must come from fresh authoritative snapshot, not local ledger"
        );
        assert!(f.backend.try_next().is_none());
    }
}

#[test]
fn compact_uses_native_command_and_clears_draft_only_after_success() {
    use octarium_api::{Command as BackendCommand, CommandResult, snapshots::InputCapabilities};
    use octarium_domain::ConversationDrafts;

    let mut f = Fixture::new();
    let key = f.rows[0].key.clone();
    let backend: BackendHandle = f.backend.clone();
    let directory = tempfile::tempdir().unwrap();
    let store = crate::controller::SessionDraftStore::new(
        directory.path(),
        octarium_store::persistence::DraftScope::new(
            key.workspace.backend.clone(),
            key.workspace.workspace.clone(),
        ),
    );
    let text = "/compact  保留测试细节 ";
    let saved = store
        .commit(
            &key,
            0,
            ConversationDrafts {
                prompt: text.into(),
                ..Default::default()
            },
            vec![],
        )
        .unwrap();
    f.handle
        .with(|owner| {
            owner
                .composers
                .insert_loaded_test_draft(key.clone(), store.start().unwrap(), saved)
        })
        .unwrap();
    f.handle.reconcile(
        f.snapshots.get(&key).unwrap(),
        Some(&f.backend.service),
        false,
    );
    f.handle.focus(&backend, &key).unwrap();
    f.backend
        .try_next()
        .unwrap()
        .completion
        .complete(Ok(CommandResult::SessionOpened(key.clone())))
        .unwrap();
    f.owner.poll_draft_receipts();

    for submission in 1..=3 {
        Arc::make_mut(f.snapshots.get_mut(&key).unwrap()).input_capabilities =
            Some(InputCapabilities::new(false, false, submission != 1));
        let view = f
            .handle
            .composer_view(&f.snapshots[&key], Some(&f.backend.service));
        assert!(view.sendable, "{:?}", view.status);
        assert_eq!(view.text, text);
        f.mailbox
            .send(
                1,
                SendIntent {
                    submission,
                    key: key.clone(),
                    service: f.backend.service.clone(),
                    generation: Some(1),
                    incarnation: Some(1),
                    slot: view.slot,
                    mode: view.mode.unwrap(),
                    text: view.text,
                    images: view.images,
                    files: view.files,
                    occurrences: vec![],
                    binding: view.binding,
                    restoration: view.restoration,
                    durable_revision: view.durable_revision.unwrap(),
                },
            )
            .unwrap();
        let outcome = f.inbox.dispatch(
            &mut f.handle,
            Admission {
                request: 1,
                published: 1,
                backend: Some(&backend),
                owner: Some(&mut f.owner),
                snapshots: &f.snapshots,
                project: &|_| None,
            },
        );
        assert!(outcome.error.is_none(), "{:?}", outcome.error);
        let view = f
            .handle
            .composer_view(&f.snapshots[&key], Some(&f.backend.service));
        assert_eq!(view.text, text);
        if submission == 1 {
            assert!(f.backend.try_next().is_none());
            assert!(view.notice.is_some());
            continue;
        }
        let send = f.backend.try_next().expect("native compact request");
        let BackendCommand::CompactSession {
            lease,
            custom_instructions,
        } = &send.payload
        else {
            panic!("/compact must not be submitted as a prompt");
        };
        assert_eq!(lease.session, key);
        assert_eq!(lease.service, f.backend.service);
        assert_eq!(lease.generation, 1);
        assert_eq!(custom_instructions.as_deref(), Some("保留测试细节"));
        assert!(f.backend.try_next().is_none());
        send.completion
            .complete(if submission == 2 {
                Err(BackendError::new(ErrorCode::Busy, "Runtime is busy"))
            } else {
                Ok(CommandResult::Applied { revision: 0 })
            })
            .unwrap();
        f.owner.poll_draft_receipts();
    }
    assert!(
        f.handle
            .composer_view(&f.snapshots[&key], Some(&f.backend.service))
            .text
            .is_empty()
    );
}

#[test]
fn multiple_sends_enqueue_exact_files_images_caption_and_keep_new_unsent_occurrences() {
    use octarium_api::{
        Command as BackendCommand, CommandResult,
        commands::{DeliveryReceipt, PromptMode},
        identity::RuntimeLease,
        snapshots::InputCapabilities,
    };
    use octarium_domain::{
        ConversationDrafts, RuntimeState,
        session::{PromptFile, PromptImage},
    };
    let mut f = Fixture::new();
    let key = f.rows[0].key.clone();
    let backend: BackendHandle = f.backend.clone();
    let directory = tempfile::tempdir().unwrap();
    let store = crate::controller::SessionDraftStore::new(
        directory.path(),
        octarium_store::persistence::DraftScope::new(
            key.workspace.backend.clone(),
            key.workspace.workspace.clone(),
        ),
    );
    let file = PromptFile {
        name: "same.txt".into(),
        text: " exact file 中文\n".into(),
    };
    let image = PromptImage {
        mime_type: "image/png".into(),
        data: "original encoded image".into(),
        display_name: Some("same.png".into()),
    };
    let drafts = ConversationDrafts {
        prompt: "hidden unsent".into(),
        prompt_files: vec![file.clone()],
        follow_up: "  caption\n".into(),
        follow_up_files: vec![file.clone(); 2],
        follow_up_images: vec![image.clone(); 2],
        ..Default::default()
    };
    let saved = store.commit(&key, 0, drafts, vec![]).unwrap();
    f.handle
        .with(|o| {
            o.composers
                .insert_loaded_test_draft(key.clone(), store.clone().start().unwrap(), saved)
        })
        .unwrap();
    let snapshot = Arc::make_mut(f.snapshots.get_mut(&key).unwrap());
    snapshot.runtime = RuntimeState::Running;
    snapshot.input_capabilities = Some(InputCapabilities::new(false, true, false));
    f.handle.reconcile(
        f.snapshots.get(&key).unwrap(),
        Some(&f.backend.service),
        false,
    );
    f.handle.focus(&backend, &key).unwrap();
    f.backend
        .try_next()
        .unwrap()
        .completion
        .complete(Ok(CommandResult::SessionOpened(key.clone())))
        .unwrap();
    f.owner.poll_draft_receipts();
    let wait = |f: &mut Fixture| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        loop {
            f.owner.poll_draft_receipts();
            let v = f
                .handle
                .composer_view(f.snapshots.get(&key).unwrap(), Some(&f.backend.service));
            if v.durable_revision.is_some() {
                break v;
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    };
    for (submission, caption, count) in [(1, "  caption\n", 2), (2, "second exact\n", 1)] {
        let view = wait(&mut f);
        assert_eq!(view.mode, Some(PromptMode::FollowUp));
        assert!(view.sendable, "{:?}", view.status);
        assert_eq!(view.text, caption);
        let binding = view.binding;
        f.mailbox
            .send(
                1,
                SendIntent {
                    submission,
                    key: key.clone(),
                    service: f.backend.service.clone(),
                    generation: Some(1),
                    incarnation: Some(1),
                    slot: view.slot,
                    mode: view.mode.unwrap(),
                    text: view.text,
                    images: view.images,
                    files: view.files,
                    occurrences: view.attachments.iter().map(|a| a.occurrence).collect(),
                    binding,
                    restoration: view.restoration,
                    durable_revision: view.durable_revision.unwrap(),
                },
            )
            .unwrap();
        assert!(
            f.inbox
                .dispatch(
                    &mut f.handle,
                    Admission {
                        request: 1,
                        published: 1,
                        backend: Some(&backend),
                        owner: Some(&mut f.owner),
                        snapshots: &f.snapshots,
                        project: &|_| None
                    }
                )
                .error
                .is_none()
        );
        let send = f.backend.try_next().unwrap();
        let BackendCommand::PromptWithImages {
            text, images, mode, ..
        } = &send.payload
        else {
            panic!("actual prompt")
        };
        assert_eq!(*mode, PromptMode::FollowUp);
        assert!(text.starts_with(caption));
        assert_eq!(
            images,
            &vec![image.clone(); if submission == 1 { 2 } else { 0 }]
        );
        let (_, files) = octarium_domain::session::prompt::split_prompt_files(text).unwrap();
        assert_eq!(files.len(), count);
        assert_eq!(files[0], file);
        // A new equal file and newer caption arrive after frozen Send.
        let view = f
            .handle
            .composer_view(f.snapshots.get(&key).unwrap(), Some(&f.backend.service));
        if submission == 1 {
            // User caption edits remain independent while original delivery is pending.
            f.handle
                .apply_edit(
                    EditAck {
                        key: key.clone(),
                        slot: view.slot,
                        binding,
                        restoration: view.restoration,
                        version: 1,
                    },
                    "second exact\n".into(),
                )
                .unwrap();
            let source = super::super::AttachmentSource::Path(directory.path().join("same.txt"));
            std::fs::write(directory.path().join("same.txt"), file.text.as_ref()).unwrap();
            f.handle
                .import_attachments(
                    ImportAttachments {
                        key: key.clone(),
                        slot: view.slot,
                        binding,
                        restoration: view.restoration,
                        sources: vec![source],
                    },
                    f.snapshots.get(&key).map(AsRef::as_ref),
                    Some(&f.backend.service),
                )
                .unwrap();
        }
        send.completion
            .complete(Ok(CommandResult::Delivered(DeliveryReceipt {
                request: send.completion.id().clone(),
                lease: RuntimeLease {
                    service: f.backend.service.clone(),
                    session: key.clone(),
                    generation: 1,
                },
                prompt_version: None,
            })))
            .unwrap();
        f.owner.poll_draft_receipts();
        assert!(f.backend.try_next().is_none());
        if submission == 1 {
            // There is one new text-file occurrence, but no new image was fabricated.
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
            loop {
                f.owner.poll_draft_receipts();
                let v = f
                    .handle
                    .composer_view(f.snapshots.get(&key).unwrap(), Some(&f.backend.service));
                if v.sendable {
                    assert_eq!(v.files.len(), 1);
                    assert!(v.images.is_empty());
                    break;
                }
                assert!(std::time::Instant::now() < deadline);
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        }
    }
    let final_view = wait(&mut f);
    assert!(
        final_view.text.is_empty() && final_view.images.is_empty() && final_view.files.is_empty()
    );
    let saved = store.load(&key).unwrap();
    assert_eq!(saved.drafts().prompt, "hidden unsent");
    assert_eq!(saved.drafts().prompt_files, vec![file]);
}

#[test]
fn permission_receipt_dirties_its_row_without_a_backend_revision() {
    use octarium_api::CommandResult;
    use octarium_domain::session::permission::{PermissionDecision, PermissionRequest};

    use crate::controller::DecisionIntent;

    let mut f = Fixture::new();
    let key = f.rows[0].key.clone();
    f.backend
        .publish_session(f.snapshots[&key].summary.clone(), false, None);
    f.backend.mutate_session(&key.session, |snapshot| {
        snapshot.permissions = vec![PermissionRequest::new(
            "permission".into(),
            "tool".into(),
            "Confirm action".into(),
            Vec::new(),
        )];
    });
    f.owner.poll();
    let snapshot = f
        .owner
        .workspace_observation()
        .snapshot
        .unwrap()
        .sessions
        .iter()
        .find(|snapshot| snapshot.key == key)
        .unwrap()
        .clone();
    let revision = snapshot.revision;
    f.snapshots.insert(key.clone(), snapshot);
    f.project(true);
    let view = f.rows[0].permissions[0].clone();
    assert!(view.enabled);
    f.owner
        .decide_permission(DecisionIntent {
            submission: 1,
            target: view.target,
            request: view.request,
            decision: PermissionDecision::Cancel,
        })
        .unwrap();
    f.inbox.mark_dirty(key.clone());
    f.project(true);
    assert!(!f.rows[0].permissions[0].enabled);
    let submitting = f.rows[0].permissions[0].status.clone();
    f.backend
        .try_next()
        .unwrap()
        .completion
        .complete(Ok(CommandResult::Applied { revision: 1 }))
        .unwrap();
    let result = f.owner.poll();
    assert_eq!(result.dirty_sessions, vec![key.clone()]);
    for changed in result.dirty_sessions {
        f.inbox.mark_dirty(changed);
    }
    let project = f.project.clone();
    assert_eq!(
        f.inbox.project(
            &f.handle,
            &mut f.rows,
            Projection {
                request: 1,
                service: Some(&f.backend.service),
                owner: Some(&f.owner),
                snapshots: &f.snapshots,
                project: &|_| Some(project.clone()),
                dirty: &HashSet::new(),
                all: false,
            }
        ),
        vec![key.clone()]
    );
    assert_ne!(f.rows[0].permissions[0].status, submitting);
    assert!(
        f.rows[0].permissions[0]
            .status
            .contains("Response accepted")
    );
    assert_eq!(f.snapshots[&key].revision, revision);
}

#[test]
fn asynchronous_draft_receipt_dirties_only_its_row_without_a_backend_revision() {
    use octarium_api::{CommandResult, SessionDraft};

    let mut f = Fixture::new();
    let key = f.rows[0].key.clone();
    let other = f.backend.session("unchanged");
    let snapshot = Arc::new(test_snapshot(&other));
    f.rows.push(SessionRow::from_snapshot(
        &snapshot,
        Arc::new(Vec::new()),
        0,
    ));
    f.snapshots.insert(other, snapshot);
    let directory = tempfile::tempdir().unwrap();
    let store = crate::controller::SessionDraftStore::new(
        directory.path(),
        octarium_store::persistence::DraftScope::new(
            key.workspace.backend.clone(),
            key.workspace.workspace.clone(),
        ),
    );
    f.handle
        .with(|owner| {
            owner.composers.insert_loaded_test_draft(
                key.clone(),
                store.start().unwrap(),
                SessionDraft::default(),
            );
        })
        .unwrap();
    let backend: BackendHandle = f.backend.clone();
    f.handle.reconcile(
        f.snapshots.get(&key).unwrap(),
        Some(&f.backend.service),
        false,
    );
    f.handle.focus(&backend, &key).unwrap();
    f.backend
        .try_next()
        .unwrap()
        .completion
        .complete(Ok(CommandResult::SessionOpened(key.clone())))
        .unwrap();
    f.owner.poll();
    f.project(true);
    let view = f.rows[0].composer.clone();
    let revision = f.snapshots[&key].revision;
    let untouched = f.rows[1].clone();
    f.handle
        .apply_edit(
            EditAck {
                key: key.clone(),
                slot: view.slot,
                binding: view.binding,
                restoration: view.restoration,
                version: 1,
            },
            "asynchronous draft receipt".into(),
        )
        .unwrap();
    f.inbox.mark_dirty(key.clone());
    let project = f.project.clone();
    let project_dirty = |f: &mut Fixture| {
        f.inbox.project(
            &f.handle,
            &mut f.rows,
            Projection {
                request: 1,
                service: Some(&f.backend.service),
                owner: Some(&f.owner),
                snapshots: &f.snapshots,
                project: &|_| Some(project.clone()),
                dirty: &HashSet::new(),
                all: false,
            },
        )
    };
    assert_eq!(project_dirty(&mut f), vec![key.clone()]);
    assert!(!f.rows[0].composer.sendable);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    let mut saw_receipt = false;
    while !f.rows[0].composer.sendable {
        let result = f.owner.poll();
        saw_receipt |= !result.dirty_sessions.is_empty();
        for changed in result.dirty_sessions {
            assert_eq!(changed, key);
            f.inbox.mark_dirty(changed);
        }
        assert!(project_dirty(&mut f).iter().all(|changed| changed == &key));
        assert!(f.rows[1].same_record(&untouched));
        assert_eq!(f.rows[1].publication(), untouched.publication());
        assert!(
            std::time::Instant::now() < deadline,
            "{:?}",
            f.rows[0].composer.status
        );
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert!(saw_receipt);
    assert_eq!(f.snapshots[&key].revision, revision);
    assert_eq!(f.rows[0].composer.text, "asynchronous draft receipt");
    assert!(
        f.rows[0]
            .composer
            .durable_revision
            .is_some_and(|revision| revision > 0)
    );
}

#[test]
fn dirty_projection_rebuilds_only_the_touched_rows_and_covers_local_ack() {
    let mut f = Fixture::new();
    let workspace = f.backend.session("source").workspace;
    let keys: Vec<SessionKey> = (0..50)
        .map(|n| SessionKey {
            workspace: workspace.clone(),
            session: octarium_domain::SessionId::new(format!("row-{n}")),
        })
        .collect();
    let mut snapshots = HashMap::new();
    let mut rows = Vec::new();
    for key in &keys {
        let snapshot = Arc::new(test_snapshot(key));
        rows.push(SessionRow::from_snapshot(
            &snapshot,
            Arc::new(Vec::new()),
            0,
        ));
        snapshots.insert(key.clone(), snapshot);
    }
    f.rows = rows;
    f.snapshots = snapshots;
    let project = f.project.clone();
    let project = |f: &mut Fixture| {
        f.inbox.project(
            &f.handle,
            &mut f.rows,
            Projection {
                request: 1,
                service: Some(&f.backend.service),
                owner: Some(&f.owner),
                snapshots: &f.snapshots,
                project: &|_| Some(project.clone()),
                dirty: &HashSet::new(),
                all: false,
            },
        )
    };
    assert_eq!(
        project(&mut f).len(),
        0,
        "an untouched mailbox projects nothing"
    );

    let target = keys[7].clone();
    f.inbox
        .observe(&mut f.handle, &Command::Bound(1, target.clone(), 1, 1));
    assert_eq!(
        project(&mut f),
        vec![target.clone()],
        "a local acknowledgment dirties its key"
    );
    let after_ack: Vec<_> = f.rows.iter().map(SessionRow::publication).collect();

    f.inbox.mark_dirty(target.clone());
    assert_eq!(project(&mut f).len(), 1);
    assert!(
        f.rows
            .iter()
            .enumerate()
            .all(|(n, row)| n == 7 || row.publication() == after_ack[n])
    );

    f.inbox.mark_all_dirty();
    assert_eq!(
        project(&mut f).len(),
        50,
        "locale re-projects every retained row"
    );
}

#[test]
fn composer_settings_cache_reuses_equal_data_and_only_replaces_with_new_observations() {
    let mut f = Fixture::new();
    let key = f.rows[0].key.clone();
    let snapshot = Arc::make_mut(f.snapshots.get_mut(&key).unwrap());
    snapshot.settings.controls.model = Some(SettingControl::new("Model A", true, vec![]));
    snapshot.settings.controls.thinking = Some(SettingControl::new("High", true, vec![]));
    f.project(true);

    let cached = f.rows[0].session_settings.clone();
    assert_eq!(cached.model.as_ref().unwrap().value, "Model A");
    assert_eq!(cached.thinking.as_ref().unwrap().value, "High");
    assert!(cached.enabled);

    let mut refreshed = (*f.snapshots.remove(&key).unwrap()).clone();
    // No replacement snapshot is available (including after a failed pull).
    f.project(true);
    assert!(Arc::ptr_eq(&cached, &f.rows[0].session_settings));

    // An identical successful refresh can arrive in a new snapshot allocation.
    f.snapshots.insert(key.clone(), Arc::new(refreshed.clone()));
    f.project(true);
    assert!(Arc::ptr_eq(&cached, &f.rows[0].session_settings));

    // Content can advance at the same session revision. An authoritative empty
    // control is different from a failed read; don't recover an old label.
    refreshed.settings.controls.model = Some(SettingControl::new("Model B", true, vec![]));
    refreshed.settings.controls.thinking = None;
    f.snapshots.insert(key, Arc::new(refreshed));
    f.project(true);
    let current = &f.rows[0].session_settings;
    assert!(!Arc::ptr_eq(&cached, current));
    assert_eq!(current.model.as_ref().unwrap().value, "Model B");
    assert!(current.thinking.is_none());

    f.project(false);
    assert!(f.rows[0].session_settings.target.is_none());
    assert!(!f.rows[0].session_settings.enabled);
}

#[test]
fn context_meter_updates_on_detail_only_and_clears_on_withdrawal() {
    use octarium_domain::session::usage::UsageSnapshot;

    let mut fixture = Fixture::new();
    let key = fixture.rows[0].key.clone();
    let control = fixture.snapshots[&key].clone();
    let mut detail = (*control).clone();
    let mut usage = UsageSnapshot::default();
    usage.context_tokens = Some(0);
    usage.context_window = Some(200_000);
    usage.counters_available = Some(false);
    detail.conversation.usage = Some(usage.clone());
    fixture
        .inbox
        .update_detail_reading(key.clone(), Some(Arc::new(detail.clone())));
    fixture.project(true);
    let meter = fixture.rows[0].composer.context_usage.unwrap();
    assert_eq!(
        (meter.used, meter.window, meter.total),
        (Some(0), Some(200_000), None)
    );

    usage.context_tokens = Some(42_000);
    usage.counters_available = None;
    usage.last.input = 35_000;
    usage.last.output = 7_000;
    usage.last.total = 42_000;
    usage.total = usage.last.clone();
    detail.conversation.context_tokens = usage.context_tokens;
    detail.conversation.usage = Some(usage);
    fixture
        .inbox
        .update_detail_reading(key.clone(), Some(Arc::new(detail.clone())));
    let rebuilt = fixture.inbox.project(
        &fixture.handle,
        &mut fixture.rows,
        Projection {
            request: 1,
            service: Some(&fixture.backend.service),
            owner: Some(&fixture.owner),
            snapshots: &fixture.snapshots,
            project: &|_| None,
            dirty: &HashSet::new(),
            all: false,
        },
    );
    assert_eq!(rebuilt, std::slice::from_ref(&key));
    let meter = fixture.rows[0].composer.context_usage.unwrap();
    assert_eq!(meter.used, Some(42_000));
    assert_eq!(meter.total.unwrap().input, 35_000);
    assert_eq!(meter.total.unwrap().output, 7_000);
    assert!(Arc::ptr_eq(&control, &fixture.snapshots[&key]));

    fixture.inbox.update_detail_reading(key.clone(), None);
    fixture.project(true);
    assert!(fixture.rows[0].composer.context_usage.is_none());

    detail.generation = Some(control.generation.unwrap_or_default() + 1);
    fixture
        .inbox
        .update_detail_reading(key, Some(Arc::new(detail)));
    fixture.project(true);
    assert!(fixture.rows[0].composer.context_usage.is_none());
}

#[test]
fn only_detail_populates_a_reading_and_withdrawal_parks_it() {
    let mut fixture = Fixture::new();
    let key = fixture.rows[0].key.clone();
    let mut snapshot = (*fixture.snapshots[&key]).clone();
    snapshot
        .conversation
        .timeline
        .push(TimelineItem::Message(NormalizedMessage::new(
            MessageRole::User,
            vec![ContentBlock::Text("hello".into())],
            json!({ "id": "live" }),
        )));
    snapshot.conversation.leaf_id = Some("live".into());
    let detail = Arc::new(snapshot);
    fixture.snapshots.insert(key.clone(), detail.clone());
    fixture.project(true);
    assert!(fixture.rows[0].transcript.is_empty());
    assert_eq!(fixture.rows[0].reading_namespace, 0);
    assert!(!fixture.inbox.reading_available(&key));

    assert!(
        fixture
            .inbox
            .update_detail_reading(key.clone(), Some(detail))
    );
    fixture.project(true);
    let transcript = fixture.rows[0].transcript.clone();
    let namespace = fixture.rows[0].reading_namespace;
    assert!(!transcript.is_empty());
    assert_ne!(namespace, 0);

    assert!(fixture.inbox.update_detail_reading(key.clone(), None));
    fixture.project(true);
    assert!(!fixture.inbox.reading_available(&key));
    assert_eq!(fixture.rows[0].transcript, transcript);
    assert_eq!(fixture.rows[0].reading_namespace, namespace);
}

#[test]
fn navigation_is_fenced_by_the_published_reading_handle() {
    use octarium_ui_message::navigation::{
        Navigation, NavigationIntent, ViewportAnchor, ViewportSample,
    };

    let mut fixture = Fixture::new();
    let key = fixture.rows[0].key.clone();
    let mut snapshot = (*fixture.snapshots[&key]).clone();
    snapshot
        .conversation
        .timeline
        .push(TimelineItem::Message(NormalizedMessage::new(
            MessageRole::User,
            vec![ContentBlock::Text("hello".into())],
            json!({ "id": "live" }),
        )));
    snapshot.conversation.leaf_id = Some("live".into());
    fixture
        .inbox
        .update_detail_reading(key.clone(), Some(Arc::new(snapshot)));
    fixture.project(true);

    let namespace = fixture.rows[0].reading_namespace;
    let row = fixture.rows[0].transcript[0].id;
    let tail_sample = NavigationIntent {
        namespace,
        sequence: 1,
        action: Navigation::Viewport {
            sample: ViewportSample {
                anchor: ViewportAnchor { row, intra: 0.0 },
                visible: vec![row],
                following: true,
            },
            projection: PublishedProjection::new(&fixture.rows[0].transcript),
            measured_at: Instant::now(),
        },
    };
    assert!(fixture.inbox.history.navigate(&key, tail_sample).unwrap());
    let navigation = fixture.inbox.history_navigation(&key).unwrap();
    assert!(navigation.following, "sampling the tail must not pause it");
    assert!(navigation.anchor.is_none(), "tail sampling must not pin it");
    assert_eq!(fixture.inbox.history_viewport(&key).unwrap().visible, [row]);

    let follow = NavigationIntent {
        namespace,
        sequence: 2,
        action: Navigation::Follow(false),
    };
    assert!(fixture.inbox.history.navigate(&key, follow).unwrap());
    let intent = NavigationIntent {
        namespace,
        sequence: 3,
        action: Navigation::Viewport {
            sample: ViewportSample {
                anchor: ViewportAnchor { row, intra: 0.0 },
                visible: vec![row],
                following: false,
            },
            projection: PublishedProjection::new(&fixture.rows[0].transcript),
            measured_at: Instant::now(),
        },
    };
    assert!(
        fixture
            .inbox
            .history
            .navigate(&key, intent.clone())
            .unwrap()
    );
    let navigation = fixture.inbox.history_navigation(&key).unwrap();
    assert_eq!(navigation.anchor.map(|anchor| anchor.row), Some(row));
    assert_eq!(
        navigation.latest_revision, 0,
        "viewport navigation is not a JumpLatest epoch"
    );
    assert!(
        !fixture
            .inbox
            .history
            .navigate(&key, intent.clone())
            .unwrap(),
        "a stale sequence is ignored"
    );

    let jump = NavigationIntent {
        namespace,
        sequence: 4,
        action: Navigation::JumpLatest,
    };
    assert!(fixture.inbox.history.navigate(&key, jump).unwrap());
    assert!(fixture.inbox.history_viewport(&key).is_none());
    let navigation = fixture.inbox.history_navigation(&key).unwrap();
    assert!(navigation.following);
    assert!(navigation.anchor.is_none());
    assert_eq!(fixture.inbox.history_paging(&key).unwrap().pages, 0);

    // A reader can reverse direction before the jump's replacement namespace
    // is projected. Follow is a lane mode, so it must survive that splice.
    let follow_after_jump = NavigationIntent {
        namespace,
        sequence: 5,
        action: Navigation::Follow(false),
    };
    assert!(
        fixture
            .inbox
            .history
            .navigate(&key, follow_after_jump)
            .unwrap()
    );
    fixture.project(true);
    let navigation = fixture.inbox.history_navigation(&key).unwrap();
    assert!(!navigation.following);
    assert!(navigation.anchor.is_none());
    assert_eq!(navigation.latest_revision, 4);
}

#[test]
fn captures_require_visible_current_detail_even_when_rows_and_counters_repeat() {
    use octarium_domain::session::history::{CanonicalEntryKind, EntryMeta};
    use octarium_ui_message::navigation::ViewportAnchor;

    use crate::controller::details::Demand;

    let mut fixture = Fixture::new();
    let key = fixture.rows[0].key.clone();
    let mut snapshot = (*fixture.snapshots[&key]).clone();
    let mut message = NormalizedMessage::new(
        MessageRole::User,
        vec![ContentBlock::Text("visible committed text".into())],
        json!({}),
    );
    message.source_entry_id = Some("saved-entry".into());
    snapshot.conversation.timeline = vec![TimelineItem::HistoryMessage(message)];
    let mut meta = EntryMeta::without_raw(Some("saved-entry".into()), None, None);
    meta.canonical_kind = CanonicalEntryKind::Message;
    snapshot.conversation.history_entries = vec![meta];
    let stamp = ViewportSource {
        service: fixture.backend.service.clone(),
        publication: std::num::NonZeroU64::new(7).unwrap(),
    };
    fixture.inbox.update_detail_with_viewport_source(
        key.clone(),
        Some(Arc::new(snapshot.clone())),
        Some(stamp.clone()),
    );
    fixture.project(true);
    let rows = fixture.rows[0].transcript.clone();
    let row = rows[0].id;
    let namespace = fixture.rows[0].reading_namespace;
    let visible_since = Instant::now();
    let measured_at = visible_since + std::time::Duration::from_nanos(1);
    let send = |fixture: &Fixture, request, sequence, rows: &Arc<_>| {
        fixture
            .mailbox
            .navigate_messages(
                request,
                key.clone(),
                NavigationIntent {
                    namespace,
                    sequence,
                    action: Navigation::Viewport {
                        sample: ViewportSample {
                            anchor: ViewportAnchor { row, intra: 7.0 },
                            visible: vec![row],
                            following: true,
                        },
                        projection: PublishedProjection::new(rows),
                        measured_at,
                    },
                },
            )
            .unwrap();
    };
    let backend: BackendHandle = fixture.backend.clone();
    let root = tempfile::tempdir().unwrap();
    let mut bookmarks = viewport_cache::Cache::open_bookmarks(root.path().to_path_buf());
    let mut excerpts = viewport_cache::Cache::memory();
    let mut dispatch = |fixture: &mut Fixture, visible, request| {
        let demand = Arc::new(Mutex::new(Some(Demand::replace(
            None,
            request,
            fixture.backend.service.clone(),
            if visible {
                HashSet::from([key.clone()])
            } else {
                HashSet::new()
            },
            Some(key.clone()),
            visible_since,
        ))));
        let outcome = fixture.inbox.dispatch_reading(
            &mut fixture.handle,
            Admission {
                request,
                published: request,
                backend: Some(&backend),
                owner: Some(&mut fixture.owner),
                snapshots: &fixture.snapshots,
                project: &|_| None,
            },
            Some(&fixture.backend.service),
            &demand,
            &mut bookmarks,
            &mut excerpts,
        );
        assert!(!outcome.changed, "measurement does not publish a new model");
        (bookmarks.get(&key), excerpts.get(&key))
    };
    send(&fixture, 1, 1, &rows);
    let (bookmark, excerpt) = dispatch(&mut fixture, false, 1);
    assert!(bookmark.is_none());
    assert!(excerpt.is_none());
    assert!(fixture.inbox.reading_available(&key)); // Inspector may still need detail.
    assert!(fixture.inbox.captured_viewport(&key).is_none());
    send(&fixture, 1, 2, &rows);
    let (bookmark, excerpt) = dispatch(&mut fixture, true, 1);
    let bookmark = bookmark.unwrap();
    assert_eq!(bookmark.source, stamp);
    assert_eq!(bookmark.capture.following, Some(true));
    assert!(bookmark.capture.rows.is_empty());
    let excerpt = excerpt.unwrap();
    assert_eq!(excerpt.source, stamp);
    assert_eq!(excerpt.capture.intra, 7.0);
    let captured = fixture.inbox.captured_viewport(&key).unwrap();
    assert_eq!(captured.anchor.entry_id.as_ref(), "saved-entry");
    assert_eq!(
        captured.rows[0].blocks[0].text.as_ref(),
        "visible committed text"
    );
    assert_eq!(captured.intra, 7.0);
    assert_eq!(fixture.inbox.stamped_viewport(&key).unwrap().1, &stamp);
    assert!(fixture.inbox.history_navigation(&key).unwrap().following);

    fixture.inbox.update_detail_reading(key.clone(), None);
    assert!(fixture.inbox.captured_viewport(&key).is_none());
    assert!(fixture.inbox.stamped_viewport(&key).is_none());
    // A fresh baseline may repeat all its counters and even the exact RowId
    // but no longer confirm the record. Old measurements never cross it.
    snapshot.conversation.history_entries[0].canonical_kind = CanonicalEntryKind::Unknown;
    fixture
        .inbox
        .update_detail_reading(key.clone(), Some(Arc::new(snapshot.clone())));
    send(&fixture, 2, 3, &rows);
    dispatch(&mut fixture, true, 2);
    assert!(fixture.inbox.history_viewport(&key).is_none());
    fixture.project(true);
    let next = fixture.rows[0].transcript.clone();
    assert_eq!(next[0].id, row);
    assert_eq!(fixture.rows[0].reading_namespace, namespace);
    send(&fixture, 2, 4, &rows);
    dispatch(&mut fixture, true, 2);
    assert!(fixture.inbox.history_viewport(&key).is_none());
    send(&fixture, 1, 5, &next);
    dispatch(&mut fixture, true, 2);
    assert!(fixture.inbox.history_viewport(&key).is_none());
    send(&fixture, 2, 6, &next);
    dispatch(&mut fixture, true, 2);
    assert!(fixture.inbox.history_viewport(&key).is_some());
    // The excerpt is process-local preview material, not authority: a sample
    // from a rewritten record may be measured but can never be stamped.
    assert!(fixture.inbox.stamped_viewport(&key).is_none());

    snapshot.conversation.history_entries[0].canonical_kind = CanonicalEntryKind::Message;
    snapshot.transcript.sources += 1;
    fixture
        .inbox
        .update_detail_reading(key.clone(), Some(Arc::new(snapshot)));
    send(&fixture, 2, 7, &next);
    dispatch(&mut fixture, true, 2);
    assert!(fixture.inbox.history_viewport(&key).is_none());
    fixture.project(true);
    let current = fixture.rows[0].transcript.clone();
    send(&fixture, 2, 8, &current);
    dispatch(&mut fixture, true, 2);
    assert!(fixture.inbox.captured_viewport(&key).is_some());
    fixture.inbox.forget_detail_reading(&key);
    assert!(fixture.inbox.captured_viewport(&key).is_none());
    assert_eq!(fixture.backend.admitted.load(Ordering::SeqCst), 0);
}

#[test]
fn passive_viewports_coalesce_outside_the_command_queue() {
    use octarium_ui_message::navigation::ViewportAnchor;

    let mut fixture = Fixture::new();
    let key = fixture.rows[0].key.clone();
    let mut snapshot = (*fixture.snapshots[&key]).clone();
    snapshot
        .conversation
        .timeline
        .push(TimelineItem::Message(NormalizedMessage::new(
            MessageRole::User,
            vec![ContentBlock::Text("visible".into())],
            json!({ "id": "visible" }),
        )));
    snapshot.conversation.leaf_id = Some("visible".into());
    fixture
        .inbox
        .update_detail_reading(key.clone(), Some(Arc::new(snapshot)));
    fixture.project(true);
    let namespace = fixture.rows[0].reading_namespace;
    let row = fixture.rows[0].transcript[0].id;
    let projection = PublishedProjection::new(&fixture.rows[0].transcript);
    let sample = |sequence, intra| NavigationIntent {
        namespace,
        sequence,
        action: Navigation::Viewport {
            sample: ViewportSample {
                anchor: ViewportAnchor { row, intra },
                visible: vec![row],
                following: true,
            },
            projection: projection.clone(),
            measured_at: Instant::now(),
        },
    };
    // More measurements than the entire command budget leave room for the
    // user's navigation; only the most recent exact reading is sampled.
    for index in 1..=2 * COMMANDS as u64 {
        fixture
            .mailbox
            .navigate_messages(1, key.clone(), sample(index + 1, index as f32))
            .unwrap();
    }
    fixture
        .mailbox
        .navigate_messages(1, key.clone(), sample(1, 0.0))
        .unwrap();
    let backend: BackendHandle = fixture.backend.clone();
    let dispatch = |fixture: &mut Fixture, request| {
        fixture.inbox.dispatch_with_visible_viewports(
            &mut fixture.handle,
            Admission {
                request,
                published: request,
                backend: Some(&backend),
                owner: Some(&mut fixture.owner),
                snapshots: &fixture.snapshots,
                project: &|_| None,
            },
            |_, _| true,
        )
    };
    let outcome = dispatch(&mut fixture, 1);
    assert!(
        !outcome.changed,
        "passive tail sample needs no new publication"
    );
    assert_eq!(
        fixture.inbox.history_viewport(&key).unwrap().anchor.intra,
        (2 * COMMANDS) as f32
    );
    assert!(fixture.inbox.history_navigation(&key).unwrap().following);

    let sequence = 2 * COMMANDS as u64 + 2;
    fixture
        .mailbox
        .navigate_messages(1, key.clone(), sample(sequence, 1.0))
        .unwrap();
    fixture
        .mailbox
        .navigate_messages(
            1,
            key.clone(),
            NavigationIntent {
                namespace,
                sequence: sequence + 1,
                action: Navigation::JumpLatest,
            },
        )
        .expect("samples cannot fill the command queue");
    let outcome = dispatch(&mut fixture, 1);
    assert!(outcome.error.is_none());
    assert!(fixture.inbox.history_viewport(&key).is_none());
    assert_eq!(fixture.backend.admitted.load(Ordering::SeqCst), 0);
}

/// History paging needs a real query admission seam. `CommandBackend` only
/// serves command requests, so these mailbox tests use a minimal backend that
/// retains history queries for explicit answers by the test.
struct HistoryBackend {
    service: ServiceId,
    queue: RequestQueue<Query, QueryResult>,
    receiver: Mutex<RequestReceiver<Query, QueryResult>>,
    refusal: Mutex<Option<ErrorCode>>,
}

impl HistoryBackend {
    fn start(service: &ServiceId) -> Arc<Self> {
        let (queue, receiver) =
            RequestQueue::bounded(service.clone(), NonZeroUsize::new(8).unwrap());
        Arc::new(Self {
            service: service.clone(),
            queue,
            receiver: Mutex::new(receiver),
            refusal: Mutex::new(None),
        })
    }

    fn refuse(&self, code: ErrorCode) {
        *self.refusal.lock().unwrap() = Some(code);
    }

    fn answer(&self, result: Result<QueryResult, BackendError>) {
        let admitted = self
            .receiver
            .lock()
            .unwrap()
            .try_recv()
            .expect("a history query should be admitted");
        assert!(admitted.completion.begin_execution().unwrap());
        admitted.completion.complete(result).unwrap();
    }

    fn has_query(&self) -> bool {
        self.receiver.lock().unwrap().try_recv().is_ok()
    }
}

impl Backend for HistoryBackend {
    fn identity(&self) -> ServiceId {
        self.service.clone()
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            sessions: true,
            settings: false,
            extensions: false,
            files: false,
            file_save: false,
            workspace_registry: false,
            request_capacity: NonZeroUsize::new(8).unwrap(),
            subscription_capacity: NonZeroUsize::new(1).unwrap(),
            lifetime: LocalLifetimePolicy::desktop(),
        }
    }

    fn command(
        &self,
        _: octarium_api::Command,
    ) -> Result<RequestHandle<octarium_api::CommandResult>, BackendError> {
        Err(BackendError::new(
            ErrorCode::Unsupported,
            "history mailbox fixture has no commands",
        ))
    }

    fn query(&self, query: Query) -> Result<RequestHandle<QueryResult>, BackendError> {
        if let Some(code) = *self.refusal.lock().unwrap() {
            return Err(BackendError::new(code, "SECRET-history-request"));
        }
        self.queue.submit(query)
    }

    fn snapshot_subscribe(
        &self,
        _: Vec<ResourceKey>,
        _: Option<Wake>,
    ) -> Result<SnapshotSubscription, BackendError> {
        Err(BackendError::new(
            ErrorCode::Unsupported,
            "history mailbox fixture has no snapshots",
        ))
    }

    fn cancel(&self, _: &RequestId) -> Result<Cancellation, BackendError> {
        Err(BackendError::new(
            ErrorCode::Unsupported,
            "history mailbox fixture has no cancellation",
        ))
    }
}

#[test]
fn new_unnamed_session_does_not_query_for_earlier_messages() {
    let mut fixture = Fixture::new();
    let key = fixture.rows[0].key.clone();
    let snapshot = Arc::make_mut(fixture.snapshots.get_mut(&key).unwrap());
    assert!(snapshot.summary.name.is_none());
    // A provider can announce a session path before it writes any history.
    snapshot.summary.session_file = Some("announced.jsonl".into());
    snapshot.reading_window = Some(octarium_api::snapshots::ReadingWindow {
        timeline_start: 0,
        omitted_entries: 0,
    });
    let backend = HistoryBackend::start(&fixture.backend.service);
    let handle: BackendHandle = backend.clone();

    assert!(
        fixture
            .inbox
            .history
            .project(&key, &fixture.backend.service, snapshot)
            .is_some()
    );
    fixture.mailbox.load_older(1, key.clone(), None).unwrap();
    let project = fixture.project.clone();
    let outcome = fixture.inbox.dispatch(
        &mut fixture.handle,
        Admission {
            request: 1,
            published: 1,
            backend: Some(&handle),
            owner: Some(&mut fixture.owner),
            snapshots: &fixture.snapshots,
            project: &|_| Some(project.clone()),
        },
    );

    assert!(outcome.error.is_none());
    let paging = fixture.inbox.history_paging(&key).unwrap();
    assert!(!paging.has_older);
    assert!(!paging.loading);
    assert_eq!(paging.error, None);
    assert!(!backend.has_query());
}

#[test]
fn history_load_failure_is_published_by_the_pager_without_an_app_toast() {
    let mut fixture = Fixture::new();
    let key = fixture.rows[0].key.clone();
    fixture.inbox.update_detail_reading(
        key.clone(),
        Some(Arc::new(super::super::history::paging_snapshot(&key))),
    );
    let backend = HistoryBackend::start(&fixture.backend.service);
    backend.refuse(ErrorCode::ReadFailed);
    let handle: BackendHandle = backend.clone();

    fixture.mailbox.load_older(1, key.clone(), None).unwrap();
    let project = fixture.project.clone();
    let outcome = fixture.inbox.dispatch(
        &mut fixture.handle,
        Admission {
            request: 1,
            published: 1,
            backend: Some(&handle),
            owner: Some(&mut fixture.owner),
            snapshots: &fixture.snapshots,
            project: &|_| Some(project.clone()),
        },
    );

    assert!(outcome.changed, "the load command dirtied its lane");
    assert!(
        outcome.error.is_none(),
        "the pager owns a history failure; it must not become an App toast"
    );
    assert!(fixture.inbox.dirty.contains(&key));
    let paging = fixture.inbox.history_paging(&key).unwrap();
    assert_eq!(paging.error, Some(ErrorCode::ReadFailed));
    assert!(!paging.loading);
    assert_eq!(paging.pages, 0);
    assert!(paging.has_older);
    assert!(!backend.has_query(), "only the refused admission was made");
}

#[test]
fn history_retry_runs_after_dispatch_navigation_and_marks_its_lane_dirty() {
    use octarium_ui_message::navigation::{Navigation, NavigationIntent};

    let mut fixture = Fixture::new();
    let key = fixture.rows[0].key.clone();
    let service = fixture.backend.service.clone();
    let backend = HistoryBackend::start(&service);
    let handle: BackendHandle = backend.clone();
    let base = Instant::now();
    let ticks = Arc::new(AtomicU64::new(0));
    fixture.inbox.history.set_clock({
        let ticks = ticks.clone();
        move || base + Duration::from_millis(ticks.load(Ordering::SeqCst))
    });

    let snapshot = Arc::new(super::super::history::paging_snapshot(&key));
    fixture
        .inbox
        .update_detail_reading(key.clone(), Some(snapshot.clone()));
    let wait = |inbox: &mut SessionInbox| {
        inbox
            .history
            .request(&handle, &service, &snapshot, 1, false)
            .unwrap();
        backend.answer(Err(BackendError::new(
            ErrorCode::QueueFull,
            "SECRET-queue-full",
        )));
        assert!(inbox.history.poll_current(&key, 1));
        assert_eq!(inbox.history_paging(&key).unwrap().error, None);
    };

    wait(&mut fixture.inbox);
    fixture
        .mailbox
        .navigate_messages(
            1,
            key.clone(),
            NavigationIntent {
                namespace: 0,
                sequence: 1,
                action: Navigation::JumpLatest,
            },
        )
        .unwrap();
    let project = fixture.project.clone();
    let outcome = fixture.inbox.dispatch(
        &mut fixture.handle,
        Admission {
            request: 1,
            published: 1,
            backend: Some(&handle),
            owner: Some(&mut fixture.owner),
            snapshots: &fixture.snapshots,
            project: &|_| Some(project.clone()),
        },
    );
    assert!(outcome.changed);
    assert!(outcome.error.is_none());
    assert!(!backend.has_query(), "JumpLatest cancels the waiting retry");
    let paging = fixture.inbox.history_paging(&key).unwrap();
    assert!(!paging.loading);
    assert_eq!(paging.error, None);
    assert_eq!(paging.pages, 0);

    // A later due retry is admitted by the command pass itself; no timer wakes
    // the worker. Its lane is marked dirty so the row republishes.
    wait(&mut fixture.inbox);
    ticks.store(150, Ordering::SeqCst);
    let outcome = fixture.inbox.dispatch(
        &mut fixture.handle,
        Admission {
            request: 1,
            published: 1,
            backend: Some(&handle),
            owner: Some(&mut fixture.owner),
            snapshots: &fixture.snapshots,
            project: &|_| Some(project.clone()),
        },
    );
    assert!(outcome.changed, "an admitted retry dirties its lane");
    assert!(outcome.error.is_none());
    assert!(fixture.inbox.dirty.contains(&key));
    assert!(backend.has_query(), "the due retry reached the backend");
    assert!(fixture.inbox.history_paging(&key).unwrap().loading);
}

#[test]
fn load_older_reports_the_real_mailbox_capacity_and_carries_only_the_follow_pause() {
    use octarium_ui_message::navigation::{Navigation, NavigationIntent};

    let fixture = Fixture::new();
    let key = fixture.rows[0].key.clone();
    for _ in 0..COMMANDS - 1 {
        fixture.mailbox.load_older(1, key.clone(), None).unwrap();
    }
    let intent = NavigationIntent {
        namespace: 0,
        sequence: 1,
        action: Navigation::Follow(false),
    };
    fixture
        .mailbox
        .load_older(1, key.clone(), Some(intent))
        .expect("the final slot accepts the combined load");
    assert_eq!(
        fixture.mailbox.load_older(1, key.clone(), None),
        Err(ErrorCode::QueueFull)
    );

    // Drain through the real worker receiver: the combined pause is the last
    // accepted command, so it cannot be split into a refused second send.
    let mut last = None;
    for _ in 0..COMMANDS {
        last = Some(fixture.inbox.commands.try_recv().expect("accepted command"));
    }
    assert!(matches!(
        last,
        Some(Command::LoadOlder(
            _,
            _,
            Some(NavigationIntent {
                action: Navigation::Follow(false),
                ..
            }),
            HistoryRequest::Older,
        ))
    ));

    // The freed slot admits the next demand...
    fixture
        .mailbox
        .load_older(2, key.clone(), None)
        .expect("a drained slot accepts a new load");
    // ...and closing the worker half makes every later send terminal.
    drop(fixture.inbox);
    assert_eq!(
        fixture.mailbox.load_older(3, key, None),
        Err(ErrorCode::Closed)
    );
}
