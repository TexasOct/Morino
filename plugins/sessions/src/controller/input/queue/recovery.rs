//! Discovery never imports. Exact claim → immutable local commit → matching ACK.
use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

use morino_api::{
    BackendHandle, Command, CommandResult, ErrorCode, QueueRecoveryConsumer, RequestHandle,
    RequestId, RequestPoll, ServiceId, SessionKey, WorkspaceKey,
    commands::{QueuePayload, QueueRecoveryKey, QueueRecoverySnapshot},
    snapshots::SessionSnapshot,
};

use super::control::valid_request;
use crate::controller::input::drafts::composer::Composers;

enum Phase {
    Claim,
    Claiming(RequestHandle<CommandResult>),
    Imported {
        claim: RequestId,
        payloads: Vec<QueuePayload>,
    },
    Acking {
        claim: RequestId,
        handle: RequestHandle<CommandResult>,
    },
    Done,
    Blocked,
}
struct Transfer {
    key: QueueRecoveryKey,
    phase: Phase,
    retry: Instant,
    failures: u32,
    status: String,
    unresolved: Option<RequestHandle<CommandResult>>,
}
struct Custody {
    service: ServiceId,
    workspace: WorkspaceKey,
    consumer: Option<QueueRecoveryConsumer>,
    transfers: Vec<Transfer>,
}
#[derive(Default)]
pub(crate) struct Recoveries {
    custody: Option<Custody>,
    unavailable: Option<String>,
    retired: Vec<Custody>,
    read_only: bool,
}
impl Recoveries {
    pub(crate) fn attach(&mut self, backend: &BackendHandle, workspace: &WorkspaceKey) {
        self.withdraw();
        if self.read_only {
            self.unavailable = None;
            self.custody = Some(Custody {
                service: backend.identity(),
                workspace: workspace.clone(),
                consumer: None,
                transfers: Vec::new(),
            });
            return;
        }
        match backend.queue_recovery_consumer(workspace) {
            Ok(consumer) => {
                self.unavailable = None;
                self.custody = Some(Custody {
                    service: backend.identity(),
                    workspace: workspace.clone(),
                    consumer: Some(consumer),
                    transfers: Vec::new(),
                });
            }
            Err(error) => {
                self.unavailable = Some(format!(
                    "Queue recovery unavailable: {error}. Select the workspace again to retry."
                ))
            }
        }
    }

    pub(crate) fn set_readonly(
        &mut self,
        read_only: bool,
        backend: Option<&BackendHandle>,
        workspace: Option<&WorkspaceKey>,
    ) {
        self.read_only = read_only;
        if read_only {
            if let Some(custody) = &mut self.custody {
                custody.consumer = None;
            }
            return;
        }
        if let Some(custody) = &mut self.custody
            && custody.consumer.is_none()
            && let (Some(backend), Some(workspace)) = (backend, workspace)
            && workspace == &custody.workspace
        {
            match backend.queue_recovery_consumer(workspace) {
                Ok(consumer) => {
                    self.unavailable = None;
                    custody.consumer = Some(consumer);
                }
                Err(error) => {
                    self.unavailable = Some(format!(
                        "Queue recovery unavailable: {error}. Select the workspace again to retry."
                    ));
                }
            }
        }
    }
    pub(crate) fn withdraw(&mut self) {
        if let Some(mut custody) = self.custody.take() {
            custody.consumer = None; // withdraw custody, not accepted observers
            self.retired.push(custody);
        }
    }
    pub(crate) fn withdrawn(&self) -> bool {
        self.custody
            .iter()
            .chain(self.retired.iter())
            .all(|custody| custody.consumer.is_none())
    }
    pub(crate) fn discover(&mut self, recoveries: &[QueueRecoverySnapshot]) {
        for recovery in recoveries {
            self.discover_key(&recovery.key);
        }
        if let Some(custody) = &mut self.custody {
            for transfer in &mut custody.transfers {
                if matches!(transfer.phase, Phase::Claim)
                    && !recoveries.iter().any(|r| r.key == transfer.key)
                {
                    transfer.phase = Phase::Done;
                    transfer.status = "Returned queue work was already recovered.".into();
                }
            }
        }
    }
    pub(crate) fn discover_key(&mut self, key: &QueueRecoveryKey) {
        let Some(custody) = &mut self.custody else {
            return;
        };
        if key.lease.service != custody.service
            || key.lease.generation == 0
            || key.lease.session.workspace != custody.workspace
            || !valid_request(&key.operation, &custody.service)
            || custody
                .transfers
                .iter()
                .any(|transfer| transfer.key == *key)
        {
            return;
        }
        custody.transfers.push(Transfer {
            key: key.clone(),
            phase: Phase::Claim,
            retry: Instant::now(),
            failures: 0,
            status: "Waiting to claim returned queue work…".into(),
            unresolved: None,
        });
    }
    pub(crate) fn tick(
        &mut self,
        composers: &mut Composers,
        snapshots: &HashMap<SessionKey, Arc<SessionSnapshot>>,
        pinned: &dyn Fn(&SessionKey) -> bool,
        stopping: bool,
    ) -> bool {
        let now = Instant::now();
        let mut changed = false;
        for custody in self.custody.iter_mut().chain(self.retired.iter_mut()) {
            for transfer in &mut custody.transfers {
                let (handle, expected_claim) = match &transfer.phase {
                    Phase::Claiming(handle) => (Some(handle), None),
                    Phase::Acking { handle, claim } => (Some(handle), Some(claim.clone())),
                    _ => (None, None),
                };
                if let Some(handle) = handle {
                    let result = match handle.try_poll() {
                        Ok(RequestPoll::Pending) => continue,
                        Err(error) if error.code == ErrorCode::Busy => continue,
                        Err(error) => {
                            let status = format!(
                                "Original queue recovery receipt unreadable: {error}. No replay."
                            );
                            changed |= transfer.status != status;
                            transfer.status = status;
                            continue;
                        }
                        Ok(RequestPoll::Ready(result)) => result,
                    };
                    let request = handle.id().clone();
                    let original = handle.clone();
                    changed = true;
                    match result {
                        Ok(CommandResult::QueueRecoveryClaimed {
                            request: actual,
                            key,
                            claim,
                            payloads,
                        }) if expected_claim.is_none()
                            && actual == request
                            && key == transfer.key
                            && valid_request(&request, &custody.service)
                            && valid_request(&claim, &custody.service) =>
                        {
                            transfer.phase = Phase::Imported { claim, payloads };
                            transfer.status =
                            "Returned work claimed; waiting for atomic local draft persistence…"
                                .into();
                        }
                        Ok(CommandResult::QueueRecoveryAcknowledged {
                            request: actual,
                            key,
                            claim,
                        }) if actual == request
                            && key == transfer.key
                            && expected_claim.as_ref() == Some(&claim)
                            && valid_request(&request, &custody.service) =>
                        {
                            transfer.phase = Phase::Done;
                            transfer.status =
                                "Returned queue work saved locally and acknowledged.".into();
                        }
                        Err(error)
                            if error.code == ErrorCode::NotFound
                                && valid_request(&request, &custody.service) =>
                        {
                            transfer.phase = Phase::Done;
                            transfer.status = "Returned queue work was already recovered.".into();
                        }
                        Err(error)
                            if retryable(error.code)
                                && valid_request(&request, &custody.service) =>
                        {
                            transfer.phase = match expected_claim {
                                Some(claim) => Phase::Imported {
                                    claim,
                                    payloads: Vec::new(),
                                },
                                None => Phase::Claim,
                            };
                            transfer.defer(now, error.to_string());
                        }
                        _ => {
                            transfer.unresolved = Some(original);
                            transfer.phase = Phase::Blocked;
                            transfer.status =
                            "Queue recovery outcome unknown or malformed; no import/ACK replay."
                                .into();
                        }
                    }
                }
                if now < transfer.retry || custody.consumer.is_none() {
                    continue;
                }
                let command = match &transfer.phase {
                    Phase::Claim if !stopping => Some(Command::ClaimQueueRecovery {
                        key: transfer.key.clone(),
                    }),
                    Phase::Imported { claim, payloads } => {
                        let Some(snapshot) = snapshots.get(&transfer.key.lease.session) else {
                            continue;
                        };
                        if pinned(&transfer.key.lease.session) {
                            continue;
                        }
                        if let Err(error) = composers.observe(&transfer.key.lease.session) {
                            transfer.status =
                                format!("Returned work retained; local draft unavailable: {error}");
                            continue;
                        }
                        if !composers.recovery_durable(&transfer.key) {
                            changed |=
                                composers.import_recovery(&transfer.key, payloads, snapshot, true);
                            continue;
                        }
                        Some(Command::AcknowledgeQueueRecovery {
                            key: transfer.key.clone(),
                            claim: claim.clone(),
                        })
                    }
                    _ => None,
                };
                let Some(command) = command else {
                    continue;
                };
                match custody
                    .consumer
                    .as_ref()
                    .expect("active custody")
                    .command(command)
                {
                    Ok(handle) if valid_request(handle.id(), &custody.service) => {
                        transfer.phase = match &transfer.phase {
                            Phase::Imported { claim, .. } => Phase::Acking {
                                claim: claim.clone(),
                                handle,
                            },
                            _ => Phase::Claiming(handle),
                        };
                        changed = true;
                    }
                    Ok(handle) => {
                        transfer.unresolved = Some(handle);
                        transfer.phase = Phase::Blocked;
                        transfer.status = "Invalid recovery request identity; no replay.".into();
                        changed = true;
                    }
                    Err(error) if error.code == ErrorCode::NotFound => {
                        transfer.phase = Phase::Done;
                        transfer.status = "Returned queue work was already recovered.".into();
                        changed = true;
                    }
                    Err(error) if retryable(error.code) => transfer.defer(now, error.to_string()),
                    Err(error) => {
                        transfer.phase = Phase::Blocked;
                        transfer.status = format!("Queue recovery blocked: {error}. No replay.");
                        changed = true;
                    }
                }
            }
        }
        changed
    }
    pub(crate) fn is_settled(&self) -> bool {
        self.custody
            .iter()
            .chain(self.retired.iter())
            .all(|custody| {
                custody.transfers.iter().all(|transfer| {
                    if custody.consumer.is_none() {
                        !matches!(transfer.phase, Phase::Claiming(_) | Phase::Acking { .. })
                    } else {
                        matches!(transfer.phase, Phase::Done | Phase::Blocked | Phase::Claim)
                    }
                })
            })
    }
    pub(crate) fn status(&self, key: &SessionKey) -> String {
        if let Some(error) = &self.unavailable {
            return error.clone();
        }
        self.custody
            .as_ref()
            .map(|custody| {
                custody
                    .transfers
                    .iter()
                    .filter(|transfer| &transfer.key.lease.session == key)
                    .map(|transfer| transfer.status.as_str())
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default()
    }
}
impl Transfer {
    fn defer(&mut self, now: Instant, message: String) {
        self.retry = now + Duration::from_millis(100 << self.failures.min(5));
        self.failures = self.failures.saturating_add(1);
        self.status = format!(
            "Queue recovery temporarily refused: {message}. Retaining original transfer/token."
        );
    }
}
fn retryable(code: ErrorCode) -> bool {
    code == ErrorCode::Busy
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroUsize;

    use morino_api::{
        BackendError, BackendId, SessionDraft, SessionDraftPersistence,
        identity::RuntimeLease,
        requests::{RequestQueue, RequestReceiver},
    };
    use morino_domain::{
        ConversationDrafts, SessionId, session::PromptImage, workspace::WorkspaceId,
    };

    use super::*;
    pub(super) fn custody() -> (
        Recoveries,
        QueueRecoveryKey,
        RequestReceiver<Command, CommandResult>,
    ) {
        let service = ServiceId {
            backend: BackendId::parse("recovery-test").unwrap(),
            epoch: 8,
        };
        let workspace = WorkspaceKey {
            backend: service.backend.clone(),
            workspace: WorkspaceId::new(),
        };
        let key = QueueRecoveryKey {
            operation: RequestId {
                service: service.clone(),
                sequence: 77,
            },
            lease: RuntimeLease {
                service: service.clone(),
                session: SessionKey {
                    workspace: workspace.clone(),
                    session: SessionId::new("test"),
                },
                generation: 2,
            },
        };
        let (queue, receiver) =
            RequestQueue::bounded(service.clone(), NonZeroUsize::new(8).unwrap());
        let consumer = QueueRecoveryConsumer::new(move |command| queue.submit(command), || {});
        let recoveries = Recoveries {
            custody: Some(Custody {
                service,
                workspace,
                consumer: Some(consumer),
                transfers: Vec::new(),
            }),
            unavailable: None,
            retired: Vec::new(),
            read_only: false,
        };
        (recoveries, key, receiver)
    }
    #[test]
    fn discovery_only_claims_and_claim_payload_waits_for_local_hydration_not_ack() {
        let (mut recoveries, key, receiver) = custody();
        recoveries.discover(&[QueueRecoverySnapshot {
            key: key.clone(),
            payloads: vec![],
        }]);
        let mut composers = Composers::without_persistence();
        let snapshots = HashMap::new();
        recoveries.tick(&mut composers, &snapshots, &|_| false, false);
        let request = receiver.try_recv().unwrap();
        assert!(request.completion.begin_execution().unwrap());
        assert!(
            matches!(request.payload, Command::ClaimQueueRecovery { key: actual } if actual == key)
        );
        let claim = RequestId {
            service: key.lease.service.clone(),
            sequence: 88,
        };
        request
            .completion
            .complete(Ok(CommandResult::QueueRecoveryClaimed {
                request: request.completion.id().clone(),
                key: key.clone(),
                claim,
                payloads: vec![],
            }))
            .unwrap();
        recoveries.tick(&mut composers, &snapshots, &|_| false, false);
        assert!(receiver.try_recv().is_err());
        assert!(matches!(
            recoveries.custody.as_ref().unwrap().transfers[0].phase,
            Phase::Imported { .. }
        ));
        assert!(!composers.recovery_durable(&key));
    }
    #[test]
    fn not_found_claim_and_disappeared_discovery_settle_without_retry() {
        let (mut recoveries, key, receiver) = custody();
        recoveries.discover(&[QueueRecoverySnapshot {
            key: key.clone(),
            payloads: vec![],
        }]);
        let mut composers = Composers::without_persistence();
        let snapshots = HashMap::new();
        recoveries.tick(&mut composers, &snapshots, &|_| false, false);
        let request = receiver.try_recv().unwrap();
        assert!(request.completion.begin_execution().unwrap());
        request
            .completion
            .complete(Err(BackendError::new(
                ErrorCode::NotFound,
                "already claimed",
            )))
            .unwrap();
        recoveries.tick(&mut composers, &snapshots, &|_| false, false);
        assert!(matches!(
            recoveries.custody.as_ref().unwrap().transfers[0].phase,
            Phase::Done
        ));
        assert!(recoveries.is_settled());
        recoveries.tick(&mut composers, &snapshots, &|_| false, false);
        assert!(receiver.try_recv().is_err());

        // Pending Phase::Claim removed from discovery settles immediately.
        let (mut recoveries, key2, receiver2) = custody();
        recoveries.discover(&[QueueRecoverySnapshot {
            key: key2,
            payloads: vec![],
        }]);
        recoveries.discover(&[]);
        assert!(matches!(
            recoveries.custody.as_ref().unwrap().transfers[0].phase,
            Phase::Done
        ));
        recoveries.tick(&mut composers, &snapshots, &|_| false, false);
        assert!(receiver2.try_recv().is_err());
    }
    #[test]
    fn malformed_claim_does_not_import_or_ack_and_withdraw_retains_original_observer() {
        let (mut recoveries, key, receiver) = custody();
        recoveries.discover_key(&key);
        let mut composers = Composers::without_persistence();
        let snapshots = HashMap::new();
        recoveries.tick(&mut composers, &snapshots, &|_| false, false);
        let request = receiver.try_recv().unwrap();
        assert!(request.completion.begin_execution().unwrap());
        recoveries.withdraw();
        assert!(recoveries.custody.is_none());
        assert!(!recoveries.is_settled());
        request
            .completion
            .complete(Ok(CommandResult::Applied { revision: 1 }))
            .unwrap();
        recoveries.tick(&mut composers, &snapshots, &|_| false, false);
        assert!(recoveries.is_settled());
        assert!(receiver.try_recv().is_err());
        assert!(!composers.recovery_durable(&key));
    }

    #[test]
    fn readonly_mode_withdraws_consumer_keeps_in_flight_receipt_and_resumes_without_duplicate_claims()
    {
        let (mut recoveries, key, receiver) = custody();
        let (queue, reattach_receiver) =
            RequestQueue::bounded(key.lease.service.clone(), NonZeroUsize::new(8).unwrap());
        let workspace = key.lease.session.workspace.clone();
        let backend_handle: BackendHandle = Arc::new(ReattachBackend {
            service: key.lease.service.clone(),
            workspace: workspace.clone(),
            queue,
        });
        let second_key = QueueRecoveryKey {
            operation: RequestId {
                service: key.lease.service.clone(),
                sequence: 78,
            },
            lease: key.lease.clone(),
        };
        let (disk, disk_requests) =
            RequestQueue::bounded(key.lease.service.clone(), NonZeroUsize::new(8).unwrap());
        let mut composers = Composers::without_persistence();
        composers.insert_loaded_test_draft(
            key.lease.session.clone(),
            Arc::new(DraftPort { queue: disk }),
            SessionDraft::default(),
        );
        let snapshot = Arc::new(crate::controller::input::drafts::composer::test_snapshot(
            &key.lease.session,
        ));
        let snapshots = HashMap::from([(key.lease.session.clone(), snapshot)]);

        // Claim first item while interactive.
        recoveries.discover_key(&key);
        recoveries.tick(&mut composers, &snapshots, &|_| false, false);
        let first_claim = receiver.try_recv().unwrap();
        assert!(first_claim.completion.begin_execution().unwrap());

        // Enter read-only: consumer withdrawn, second key discovered while read-only must NOT claim.
        recoveries.set_readonly(true, None, None);
        assert!(recoveries.withdrawn());
        assert!(!recoveries.is_settled());
        recoveries.discover_key(&second_key);
        recoveries.tick(&mut composers, &snapshots, &|_| false, false);
        assert!(receiver.try_recv().is_err());

        // Already-accepted in-flight claim receipt still finishes while read-only.
        let claim = RequestId {
            service: key.lease.service.clone(),
            sequence: 89,
        };
        first_claim
            .completion
            .complete(Ok(CommandResult::QueueRecoveryClaimed {
                request: first_claim.completion.id().clone(),
                key: key.clone(),
                claim: claim.clone(),
                payloads: vec![],
            }))
            .unwrap();
        recoveries.tick(&mut composers, &snapshots, &|_| false, false);
        assert!(matches!(
            recoveries.custody.as_ref().unwrap().transfers[0].phase,
            Phase::Imported { .. }
        ));
        // Read-only must not even ACK/start new claims until interactive resumes.
        assert!(receiver.try_recv().is_err());
        assert!(disk_requests.try_recv().is_err());

        // Returning to interactive re-attaches consumer without duplicating the first claim.
        recoveries.set_readonly(false, Some(&backend_handle), Some(&workspace));
        assert!(!recoveries.withdrawn());
        recoveries.tick(&mut composers, &snapshots, &|_| false, false);
        let next = reattach_receiver.try_recv().unwrap();
        assert!(
            matches!(&next.payload, Command::ClaimQueueRecovery { key: actual } if actual == &second_key)
        );
        assert!(reattach_receiver.try_recv().is_err());
        composers.tick();
        let commit = disk_requests.try_recv().unwrap();
        assert!(commit.completion.begin_execution().unwrap());
        commit
            .completion
            .complete(Ok(SessionDraft::new(
                1,
                commit.payload.drafts().clone(),
                commit.payload.imported().to_vec(),
            )
            .with_claimed_imports(commit.payload.claimed_imported().to_vec())))
            .unwrap();
        composers.tick();
        recoveries.tick(&mut composers, &snapshots, &|_| false, false);
        let ack = reattach_receiver.try_recv().unwrap();
        assert!(
            matches!(&ack.payload, Command::AcknowledgeQueueRecovery { key: actual, claim: token } if actual == &key && token == &claim)
        );
    }

    struct ReattachBackend {
        service: ServiceId,
        workspace: WorkspaceKey,
        queue: RequestQueue<Command, CommandResult>,
    }

    impl morino_api::Backend for ReattachBackend {
        fn identity(&self) -> ServiceId {
            self.service.clone()
        }

        fn queue_recovery_consumer(
            &self,
            workspace: &WorkspaceKey,
        ) -> Result<QueueRecoveryConsumer, BackendError> {
            assert_eq!(workspace, &self.workspace);
            let queue = self.queue.clone();
            Ok(QueueRecoveryConsumer::new(
                move |command| queue.submit(command),
                || {},
            ))
        }

        fn capabilities(&self) -> morino_api::Capabilities {
            unimplemented!("unused in recovery test")
        }

        fn snapshot_subscribe(
            &self,
            _: Vec<morino_api::identity::ResourceKey>,
            _: Option<morino_api::Wake>,
        ) -> Result<morino_api::SnapshotSubscription, BackendError> {
            unimplemented!("unused in recovery test")
        }

        fn command(
            &self,
            _: Command,
        ) -> Result<RequestHandle<CommandResult>, BackendError> {
            unimplemented!("unused in recovery test")
        }

        fn cancel(
            &self,
            _: &RequestId,
        ) -> Result<morino_api::Cancellation, BackendError> {
            unimplemented!("unused in recovery test")
        }

        fn query(
            &self,
            _: morino_api::Query,
        ) -> Result<RequestHandle<morino_api::QueryResult>, BackendError> {
            unimplemented!("unused in recovery test")
        }
    }
    pub(super) struct DraftPort {
        pub(super) queue: RequestQueue<SessionDraft, SessionDraft>,
    }
    impl SessionDraftPersistence for DraftPort {
        fn commit_document(
            &self,
            _: SessionKey,
            document: SessionDraft,
        ) -> Result<RequestHandle<SessionDraft>, BackendError> {
            self.queue.submit(document)
        }
        fn load(&self, _: SessionKey) -> Result<RequestHandle<SessionDraft>, BackendError> {
            self.queue.submit(SessionDraft::default())
        }
        fn commit(
            &self,
            _: SessionKey,
            revision: u64,
            drafts: ConversationDrafts,
            imported: Vec<QueueRecoveryKey>,
        ) -> Result<RequestHandle<SessionDraft>, BackendError> {
            self.queue
                .submit(SessionDraft::new(revision, drafts, imported))
        }
    }
    #[test]
    fn successful_claim_waits_for_durable_proof_then_retries_ack_with_same_key_and_token() {
        let (mut recoveries, key, receiver) = custody();
        let (disk, disk_requests) =
            RequestQueue::bounded(key.lease.service.clone(), NonZeroUsize::new(8).unwrap());
        let mut composers = Composers::without_persistence();
        composers.insert_loaded_test_draft(
            key.lease.session.clone(),
            Arc::new(DraftPort { queue: disk }),
            SessionDraft::default(),
        );
        let snapshot = Arc::new(crate::controller::input::drafts::composer::test_snapshot(
            &key.lease.session,
        ));
        let snapshots = HashMap::from([(key.lease.session.clone(), snapshot.clone())]);
        recoveries.discover_key(&key);
        recoveries.tick(&mut composers, &snapshots, &|_| false, false);
        let request = receiver.try_recv().unwrap();
        assert!(request.completion.begin_execution().unwrap());
        let claim = RequestId {
            service: key.lease.service.clone(),
            sequence: 88,
        };
        let image = PromptImage {
            mime_type: "image/png".into(),
            data: "exact".into(),
            display_name: None,
        };
        request
            .completion
            .complete(Ok(CommandResult::QueueRecoveryClaimed {
                request: request.completion.id().clone(),
                key: key.clone(),
                claim: claim.clone(),
                payloads: vec![QueuePayload {
                    mode: morino_api::commands::PromptMode::FollowUp,
                    text: "  returned  ".into(),
                    images: vec![image.clone(), image.clone()],
                }],
            }))
            .unwrap();
        recoveries.tick(&mut composers, &snapshots, &|_| false, false);
        assert!(!composers.recovery_durable(&key));
        assert!(receiver.try_recv().is_err());
        composers.tick();
        let commit = disk_requests.try_recv().unwrap();
        assert!(commit.completion.begin_execution().unwrap());
        assert_eq!(commit.payload.drafts().prompt, "  returned  ");
        assert_eq!(
            commit.payload.drafts().prompt_images,
            vec![image.clone(), image]
        );
        assert_eq!(commit.payload.imported(), std::slice::from_ref(&key));
        recoveries.tick(&mut composers, &snapshots, &|_| false, false);
        assert!(receiver.try_recv().is_err()); // accepted disk request is not durability
        commit
            .completion
            .complete(Ok(SessionDraft::new(
                1,
                commit.payload.drafts().clone(),
                commit.payload.imported().to_vec(),
            )
            .with_claimed_imports(commit.payload.claimed_imported().to_vec())))
            .unwrap();
        composers.tick();
        assert!(composers.recovery_durable(&key));
        recoveries.tick(&mut composers, &snapshots, &|_| false, false);
        let ack = receiver.try_recv().unwrap();
        assert!(ack.completion.begin_execution().unwrap());
        assert!(
            matches!(&ack.payload, Command::AcknowledgeQueueRecovery { key: actual, claim: token } if actual == &key && token == &claim)
        );
        ack.completion
            .complete(Err(BackendError::new(ErrorCode::Busy, "known ACK refusal")))
            .unwrap();
        recoveries.tick(&mut composers, &snapshots, &|_| false, false);
        assert!(receiver.try_recv().is_err());
        recoveries.custody.as_mut().unwrap().transfers[0].retry = Instant::now();
        recoveries.tick(&mut composers, &snapshots, &|_| false, false);
        let retry = receiver.try_recv().unwrap();
        assert!(retry.completion.begin_execution().unwrap());
        assert!(
            matches!(&retry.payload, Command::AcknowledgeQueueRecovery { key: actual, claim: token } if actual == &key && token == &claim)
        );
        retry
            .completion
            .complete(Ok(CommandResult::QueueRecoveryAcknowledged {
                request: retry.completion.id().clone(),
                key: key.clone(),
                claim,
            }))
            .unwrap();
        recoveries.tick(&mut composers, &snapshots, &|_| false, false);
        assert!(matches!(
            recoveries.custody.as_ref().unwrap().transfers[0].phase,
            Phase::Done
        ));
        assert_eq!(
            composers.view(&snapshot, Some(&key.lease.service)).text,
            "  returned  "
        );
        assert!(receiver.try_recv().is_err());
        assert!(disk_requests.try_recv().is_err()); // ACK retry never reimports
    }

    mod receipt_origin_tests {
        use std::num::NonZeroUsize;

        use morino_api::{BackendError, DraftScope, SessionDraft, requests::RequestQueue};
        use morino_domain::{
            ConversationDrafts,
            session::{PromptFile, PromptImage},
        };

        use super::{super::*, DraftPort, custody};
        use crate::controller::SessionDraftStore;

        fn settle(composers: &mut Composers) {
            let deadline = Instant::now() + Duration::from_secs(3);
            loop {
                composers.tick();
                if composers.is_settled() {
                    break;
                }
                assert!(Instant::now() < deadline, "local store did not settle");
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        fn batch(text: &str) -> Vec<QueuePayload> {
            vec![QueuePayload {
                text: text.into(),
                images: vec![
                    PromptImage {
                        mime_type: "image/png".into(),
                        data: "equal encoded bytes".into(),
                        display_name: Some("same.png".into())
                    };
                    2
                ],
                mode: morino_api::commands::PromptMode::FollowUp,
            }]
        }
        #[test]
        fn direct_tail_then_same_key_late_flight_are_independent_durable_imports_across_reload() {
            let (mut recoveries, key, receiver) = custody();
            let directory = tempfile::tempdir().unwrap();
            let store = SessionDraftStore::new(
                directory.path(),
                DraftScope::new(
                    key.lease.service.backend.clone(),
                    key.lease.session.workspace.workspace.clone(),
                ),
            );
            let files = vec![
                PromptFile {
                    name: "same.txt".into(),
                    text: "exact file 中文".into()
                };
                2
            ];
            let drafts = ConversationDrafts {
                prompt: "unsent".into(),
                prompt_files: files.clone(),
                ..Default::default()
            };
            let first = store.commit(&key.lease.session, 0, drafts, vec![]).unwrap();
            let snapshot = Arc::new(crate::controller::input::drafts::composer::test_snapshot(
                &key.lease.session,
            ));
            let snapshots = HashMap::from([(key.lease.session.clone(), snapshot.clone())]);
            let mut composers = Composers::without_persistence();
            composers.insert_loaded_test_draft(
                key.lease.session.clone(),
                store.clone().start().unwrap(),
                first,
            );
            assert!(composers.import_item_receipt(&key, &batch("tail"), &snapshot));
            assert!(!composers.item_receipt_durable(&key));
            settle(&mut composers);
            let saved = store.load(&key.lease.session).unwrap();
            assert_eq!(saved.drafts().prompt, "unsent\n\ntail");
            assert_eq!(saved.receipt_imported(), std::slice::from_ref(&key));
            assert!(saved.claimed_imported().is_empty());
            drop(composers); // recreate worker/owner from the same durable document
            let mut composers = Composers::without_persistence();
            composers.insert_loaded_test_draft(
                key.lease.session.clone(),
                store.clone().start().unwrap(),
                saved,
            );
            assert!(!composers.import_item_receipt(&key, &batch("tail"), &snapshot));
            recoveries.discover_key(&key);
            recoveries.tick(&mut composers, &snapshots, &|_| false, false);
            let claim_request = receiver.try_recv().unwrap();
            claim_request.completion.begin_execution().unwrap();
            let claim = RequestId {
                service: key.lease.service.clone(),
                sequence: 99,
            };
            claim_request
                .completion
                .complete(Ok(CommandResult::QueueRecoveryClaimed {
                    request: claim_request.completion.id().clone(),
                    key: key.clone(),
                    claim: claim.clone(),
                    payloads: batch("late flight"),
                }))
                .unwrap();
            recoveries.tick(&mut composers, &snapshots, &|_| false, false);
            assert!(
                receiver.try_recv().is_err(),
                "import admission is not ACK authority"
            );
            assert!(!composers.recovery_durable(&key));
            settle(&mut composers);
            recoveries.tick(&mut composers, &snapshots, &|_| false, false);
            let ack = receiver.try_recv().unwrap();
            assert!(
                matches!(&ack.payload, Command::AcknowledgeQueueRecovery { key: actual, claim: token } if actual == &key && token == &claim)
            );
            ack.completion.begin_execution().unwrap();
            ack.completion
                .complete(Ok(CommandResult::QueueRecoveryAcknowledged {
                    request: ack.completion.id().clone(),
                    key: key.clone(),
                    claim,
                }))
                .unwrap();
            recoveries.tick(&mut composers, &snapshots, &|_| false, false);
            assert!(receiver.try_recv().is_err());
            let saved = store.load(&key.lease.session).unwrap();
            assert_eq!(saved.drafts().prompt, "unsent\n\ntail\n\nlate flight");
            assert_eq!(
                saved.drafts().prompt_images.len(),
                4,
                "equal occurrences are independent"
            );
            assert_eq!(saved.drafts().prompt_files, files);
            assert_eq!(saved.claimed_imported(), std::slice::from_ref(&key));
            drop(composers);
            let mut composers = Composers::without_persistence();
            composers.insert_loaded_test_draft(
                key.lease.session.clone(),
                store.start().unwrap(),
                saved.clone(),
            );
            assert!(!composers.import_item_receipt(&key, &batch("tail"), &snapshot));
            assert!(!composers.import_recovery(&key, &batch("late flight"), &snapshot, true));
            let mut other_lease = key.clone();
            other_lease.lease.generation += 1;
            assert!(!composers.recovery_durable(&other_lease));
            assert!(!composers.item_receipt_durable(&other_lease));
            assert!(composers.import_item_receipt(&other_lease, &batch("tail"), &snapshot));
            settle(&mut composers);
        }
        #[test]
        fn failed_persistence_never_authorizes_ack() {
            let (mut recoveries, key, receiver) = custody();
            let (disk, disk_requests) =
                RequestQueue::bounded(key.lease.service.clone(), NonZeroUsize::new(8).unwrap());
            let mut composers = Composers::without_persistence();
            let document = SessionDraft::new(
                1,
                ConversationDrafts {
                    prompt: "original".into(),
                    ..Default::default()
                },
                vec![],
            );
            composers.insert_loaded_test_draft(
                key.lease.session.clone(),
                Arc::new(DraftPort { queue: disk }),
                document,
            );
            let snapshot = Arc::new(crate::controller::input::drafts::composer::test_snapshot(
                &key.lease.session,
            ));
            let snapshots = HashMap::from([(key.lease.session.clone(), snapshot)]);
            recoveries.discover_key(&key);
            recoveries.tick(&mut composers, &snapshots, &|_| false, false);
            let request = receiver.try_recv().unwrap();
            request.completion.begin_execution().unwrap();
            request
                .completion
                .complete(Ok(CommandResult::QueueRecoveryClaimed {
                    request: request.completion.id().clone(),
                    key: key.clone(),
                    claim: RequestId {
                        service: key.lease.service.clone(),
                        sequence: 98,
                    },
                    payloads: batch("late"),
                }))
                .unwrap();
            recoveries.tick(&mut composers, &snapshots, &|_| false, false);
            composers.tick();
            let request = disk_requests.try_recv().unwrap();
            request.completion.begin_execution().unwrap();
            request
                .completion
                .complete(Err(BackendError::new(
                    ErrorCode::WriteFailed,
                    "disk refused",
                )))
                .unwrap();
            composers.tick();
            for _ in 0..3 {
                recoveries.tick(&mut composers, &snapshots, &|_| false, false);
            }
            assert!(!composers.recovery_durable(&key));
            assert!(receiver.try_recv().is_err(), "failed import must never ACK");
        }
    }
}
