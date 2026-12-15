//! Private pre-workspace draft documents. Only explicit, revision-checked
//! transitions can add evidence. Loading a document never dispatches work.
use octarium_api::{
    BackendError, ErrorCode,
    workspace::drafts::{
        ClientWindowId, MAX_SETTLED_WORKSPACE_DRAFTS, WorkspaceDraft, WorkspaceDraftAcceptance,
        WorkspaceDraftContent, WorkspaceDraftExecution, WorkspaceDraftHandoff, WorkspaceDraftId,
        WorkspaceDraftIntent, WorkspaceDraftJob, WorkspaceDraftPersistence, WorkspaceDraftProposal,
        WorkspaceDraftProvisioningOriginal, WorkspaceDraftReservation, WorkspaceProvisioningId,
    },
};
use octarium_client_store::base::Directory;
use std::{
    io::Read,
    path::{Component, Path, PathBuf},
    sync::mpsc::{self, SyncSender, TrySendError},
};
use tokio::sync::oneshot;

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use octarium_api::{
        SessionKey,
        workspace::{
            drafts::{
                WorkspaceDraftAgent, WorkspaceDraftAttachment, WorkspaceDraftPayload,
                WorkspaceDraftTarget,
            },
            provisioning::WorkspaceReservationState,
        },
    };
    use octarium_domain::{SessionId, workspace::ProjectId};
    use tempfile::tempdir;

    fn run(job: Result<WorkspaceDraftJob, BackendError>) -> Outcome {
        crate::store::tests::runtime().block_on(job?)
    }
    fn saved(job: Result<WorkspaceDraftJob, BackendError>) -> WorkspaceDraft {
        run(job).unwrap().unwrap()
    }
    fn content(text: &str) -> WorkspaceDraftContent {
        WorkspaceDraftContent {
            target: Some(WorkspaceDraftTarget {
                worktree_base: None,
                backend: crate::store::tests::workspace("local", "workspace").backend,
                project: ProjectId::from_persisted_path(Path::new("/tmp/project")).unwrap(),
                agent: WorkspaceDraftAgent::Session { agent: "pi".into() },
                settings: Default::default(),
            }),
            payload: WorkspaceDraftPayload {
                text: text.into(),
                attachments: vec![
                    WorkspaceDraftAttachment::TextFile {
                        name: "a.txt".into(),
                        text: "body".into()
                    };
                    2
                ],
            },
            project_selection: None,
        }
    }

    #[test]
    fn dropped_receipt_survives_reopen_and_stale_writer_cannot_overwrite() {
        let root = tempdir().unwrap();
        let store = WorkspaceDraftStore::open(root.path()).unwrap();
        let window = store.primary_window();
        let draft = WorkspaceDraftId::generate().unwrap();
        assert!(run(store.load(window.clone())).unwrap().is_none());
        drop(
            store
                .save(window.clone(), draft.clone(), 0, content("第一条"))
                .unwrap(),
        );
        let doc = saved(store.load(window.clone()));
        assert_eq!(doc.content, content("第一条"));
        let reopened = WorkspaceDraftStore::open(root.path()).unwrap();
        assert_eq!(reopened.primary_window(), window);
        assert_eq!(saved(reopened.load(window.clone())), doc);
        let updated = saved(reopened.save(window.clone(), draft.clone(), 1, content("second")));
        for (id, revision) in [
            (draft.clone(), 0),
            (draft, 1),
            (WorkspaceDraftId::generate().unwrap(), 2),
        ] {
            assert_eq!(
                run(store.save(window.clone(), id, revision, content("stale")))
                    .unwrap_err()
                    .code,
                ErrorCode::Conflict
            );
        }
        assert_eq!(saved(store.load(window)), updated);
        assert!(
            run(store.load(ClientWindowId::generate().unwrap()))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn uncertain_execution_cannot_be_reissued_and_new_edits_survive_settlement() {
        let root = tempdir().unwrap();
        let store = WorkspaceDraftStore::open(root.path()).unwrap();
        let w = store.primary_window();
        let d = WorkspaceDraftId::generate().unwrap();
        let operation = WorkspaceProvisioningId::generate().unwrap();
        let key = SessionKey {
            workspace: crate::store::tests::workspace("local", "workspace"),
            session: SessionId::new("draft-session"),
        };
        saved(store.save(w.clone(), d.clone(), 0, content("original")));
        let frozen = saved(store.freeze(w.clone(), d.clone(), 1, operation.clone()));
        assert!(
            run(store.freeze(
                w.clone(),
                d.clone(),
                2,
                WorkspaceProvisioningId::generate().unwrap()
            ))
            .is_err()
        );
        let original = WorkspaceDraftProvisioningOriginal {
            intent: frozen.intent.unwrap(),
            workspace: key.workspace.workspace.clone(),
            session: key.session.clone(),
        };
        saved(store.prepare_provisioning(w.clone(), d.clone(), 2, original.clone()));
        let reservation = WorkspaceDraftReservation {
            state: WorkspaceReservationState::Reserved,
            revision: 7,
            destination: key.clone(),
            membership_epoch: 7,
            effective_agent: "pi".into(),
            effective_settings: Default::default(),
        };
        saved(store.retain_reservation(w.clone(), d.clone(), 3, reservation.clone()));
        let execution = WorkspaceDraftExecution {
            backend: key.workspace.backend.clone(),
            service_epoch: u128::MAX,
            sequence: 9,
        };
        drop(
            store
                .begin_execution(w.clone(), d.clone(), 4, execution.clone())
                .unwrap(),
        );
        assert_eq!(
            saved(store.load(w.clone())).execution,
            Some(execution.clone())
        );
        drop(store);
        let store = WorkspaceDraftStore::open(root.path()).unwrap();
        assert_eq!(
            run(store.begin_execution(w.clone(), d.clone(), 5, execution))
                .unwrap_err()
                .code,
            ErrorCode::Conflict
        );
        let edited = saved(store.save(w.clone(), d.clone(), 5, content("later")));
        assert_eq!(
            saved(store.prepare_provisioning(w.clone(), d.clone(), 2, original.clone())),
            edited
        );
        assert_eq!(
            saved(store.retain_reservation(w.clone(), d.clone(), 3, reservation)),
            edited
        );
        let ack = WorkspaceDraftAcceptance {
            operation: operation.clone(),
            destination: key,
            service_epoch: u128::MAX,
            generation: 5,
            opening_incarnation: 3,
            request_id: "prompt".into(),
            dispatch_revision: 8,
        };
        let accepted = saved(store.retain_acceptance(w.clone(), d.clone(), 6, ack.clone()));
        assert_eq!(
            saved(store.retain_acceptance(w.clone(), d.clone(), 6, ack)),
            accepted
        );
        let handoff = WorkspaceDraftHandoff::from_source(&accepted).unwrap();
        let settled = saved(store.settle_source(w.clone(), d.clone(), 7, handoff, true));
        assert_eq!(settled.content, content("later"));
        assert_eq!(
            settled.settled_original(&operation).unwrap().intent,
            original.intent
        );
        assert!(run(store.freeze(w.clone(), d, 8, operation)).is_err());
        assert_eq!(saved(store.load(w)), settled);
    }

    #[test]
    fn corrupt_document_is_never_replaced_with_a_fresh_draft() {
        let root = tempdir().unwrap();
        let store = WorkspaceDraftStore::open(root.path()).unwrap();
        let w = store.primary_window();
        let path = root
            .path()
            .join(DIRECTORY)
            .join(format!("{}.json", w.as_str()));
        saved(store.save(
            w.clone(),
            WorkspaceDraftId::generate().unwrap(),
            0,
            content("old"),
        ));
        std::fs::write(&path, b"{").unwrap();
        assert!(run(store.load(w.clone())).is_err());
        assert!(
            run(store.save(w, WorkspaceDraftId::generate().unwrap(), 0, content("new"))).is_err()
        );
        assert_eq!(std::fs::read(path).unwrap(), b"{");
    }

    #[test]
    fn first_send_rejects_substitution_and_keeps_both_appends_after_receipt_drop() {
        let root = tempdir().unwrap();
        let store = WorkspaceDraftStore::open(root.path()).unwrap();
        let window = store.primary_window();
        let draft = WorkspaceDraftId::generate().unwrap();
        let before = saved(store.save(window.clone(), draft.clone(), 0, content("first")));
        let mut original = WorkspaceDraftProvisioningOriginal {
            intent: WorkspaceDraftIntent {
                operation: WorkspaceProvisioningId::generate().unwrap(),
                draft,
                source_revision: before.revision,
                target: before.content.target.clone().unwrap(),
                payload: before.content.payload.clone(),
            },
            workspace: crate::store::tests::workspace("local", "workspace").workspace,
            session: SessionId::new("draft-session"),
        };
        original.intent.payload.text = "changed".into();
        assert!(run(store.freeze_with_proposal(window.clone(), original.clone())).is_err());
        assert_eq!(saved(store.load(window.clone())), before);
        original.intent.payload.text = "first".into();
        drop(
            store
                .freeze_with_proposal(window.clone(), original.clone())
                .unwrap(),
        );
        let pending = saved(store.load(window.clone()));
        assert_eq!(pending.revision, before.revision + 2);
        assert!(run(store.freeze_with_proposal(window.clone(), original.clone())).is_err());
        let reopened = WorkspaceDraftStore::open(root.path()).unwrap();
        assert_eq!(saved(reopened.load(window)), pending);
        assert_eq!(pending.intent, Some(original.intent));
        let proposal = pending.provisioning.unwrap();
        assert_eq!(proposal.workspace, original.workspace);
        assert_eq!(proposal.session, original.session);
    }
}

const DIRECTORY: &str = "workspace-drafts";
const PRIMARY: &str = "primary";
// A frozen document contains two escaped payloads. Each archived handoff
// retains its original too. Bound corrupt files before allocating from them.
const MAX_BYTES: u64 = (MAX_SETTLED_WORKSPACE_DRAFTS as u64 + 2) * 25 * 1024 * 1024;

type Outcome = Result<Option<WorkspaceDraft>, BackendError>;
type Operation = Box<dyn FnOnce(Option<WorkspaceDraft>) -> Result<Change, BackendError> + Send>;
struct Job {
    window: ClientWindowId,
    apply: Operation,
    reply: oneshot::Sender<Outcome>,
}
enum Change {
    Read(Option<WorkspaceDraft>),
    Write(WorkspaceDraft),
    Prepare(Box<WorkspaceDraft>, Box<WorkspaceDraft>),
}

/// One FIFO per store. Admission never waits for filesystem IO and dropping
/// a receipt leaves the original request in the queue.
#[derive(Clone)]
pub struct WorkspaceDraftStore {
    primary: ClientWindowId,
    jobs: SyncSender<Job>,
}

fn conflict() -> BackendError {
    BackendError::new(
        ErrorCode::Conflict,
        "workspace draft revision or original changed",
    )
}
fn stopped() -> BackendError {
    BackendError::new(ErrorCode::Closed, "workspace draft writer stopped")
}
fn read_error(error: impl std::fmt::Display) -> BackendError {
    BackendError::new(ErrorCode::ReadFailed, error.to_string())
}
fn write_error(error: impl std::fmt::Display) -> BackendError {
    BackendError::new(ErrorCode::WriteFailed, error.to_string())
}

struct Files {
    path: PathBuf,
    dir: Directory,
}
impl Files {
    fn read<T: serde::de::DeserializeOwned>(
        &self,
        stem: &str,
        limit: u64,
    ) -> Result<Option<T>, BackendError> {
        let Some(file) = self.dir.read(stem)? else {
            return Ok(None);
        };
        if file.metadata().map_err(read_error)?.len() > limit {
            return Err(BackendError::new(
                ErrorCode::Oversized,
                "workspace draft exceeds document limit",
            ));
        }
        let reader = std::io::BufReader::new((&file).take(limit + 1));
        let document = serde_json::from_reader(reader).map_err(read_error)?;
        // A previous rename may have succeeded without returning a receipt.
        self.dir.sync(&file)?;
        Ok(Some(document))
    }
    fn primary(&self) -> Result<ClientWindowId, BackendError> {
        let _lock = self.dir.lock(PRIMARY, true)?.ok_or_else(stopped)?;
        let id = match self.read(PRIMARY, 128)? {
            Some(id) => id,
            None => {
                let id = ClientWindowId::generate()?;
                self.dir
                    .write(PRIMARY, &serde_json::to_vec(&id).map_err(write_error)?)?;
                id
            }
        };
        self.dir.verify_path(&self.path)?;
        Ok(id)
    }
    fn encode(next: &WorkspaceDraft) -> Result<Vec<u8>, BackendError> {
        next.validate()?;
        let bytes = serde_json::to_vec(next).map_err(write_error)?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err(BackendError::new(
                ErrorCode::Oversized,
                "workspace draft exceeds document limit",
            ));
        }
        Ok(bytes)
    }
    fn transact(&self, window: &ClientWindowId, apply: Operation) -> Outcome {
        let stem = window.as_str();
        let _lock = self.dir.lock(stem, true)?.ok_or_else(stopped)?;
        self.dir.verify_path(&self.path)?;
        let current: Option<WorkspaceDraft> = self.read(stem, MAX_BYTES)?;
        if let Some(doc) = &current {
            if &doc.window != window {
                return Err(conflict());
            }
            doc.validate()?;
        }
        let result = match apply(current)? {
            Change::Read(current) => current,
            Change::Prepare(frozen, proposed) => {
                // Validate both before the first write. Each custody fact still
                // has its own durable revision, under the same window lock.
                let first = Self::encode(&frozen)?;
                let second = Self::encode(&proposed)?;
                self.dir.write(stem, &first)?;
                self.dir.verify_path(&self.path)?;
                self.dir.write(stem, &second)?;
                Some(*proposed)
            }
            Change::Write(next) => {
                let bytes = Self::encode(&next)?;
                self.dir.write(stem, &bytes)?;
                Some(next)
            }
        };
        self.dir.verify_path(&self.path)?;
        Ok(result)
    }
}

impl WorkspaceDraftStore {
    /// Open on a blocking executor. The primary logical window is allocated
    /// once and reused across native window recreation and process restart.
    pub fn open(data_dir: &Path) -> Result<Self, BackendError> {
        if !data_dir.is_absolute() || data_dir.components().any(|c| c == Component::ParentDir) {
            return Err(read_error(
                "workspace draft directory must be absolute without traversal",
            ));
        }
        let path = data_dir.join(DIRECTORY);
        let files = Files {
            dir: Directory::open(&path)?,
            path,
        };
        let primary = files.primary()?;
        let (jobs, queue) = mpsc::sync_channel::<Job>(4);
        std::thread::Builder::new()
            .name("workspace-drafts".into())
            .spawn(move || {
                for job in queue {
                    let result = files.transact(&job.window, job.apply);
                    let _ = job.reply.send(result);
                }
            })
            .map_err(write_error)?;
        Ok(Self { primary, jobs })
    }
    pub fn primary_window(&self) -> ClientWindowId {
        self.primary.clone()
    }
    fn enqueue(
        &self,
        window: ClientWindowId,
        apply: impl FnOnce(Option<WorkspaceDraft>) -> Result<Change, BackendError> + Send + 'static,
    ) -> Result<WorkspaceDraftJob, BackendError> {
        let (reply, receipt) = oneshot::channel();
        self.jobs
            .try_send(Job {
                window,
                apply: Box::new(apply),
                reply,
            })
            .map_err(|err| match err {
                TrySendError::Full(_) => {
                    BackendError::new(ErrorCode::Backpressure, "workspace draft queue full")
                }
                TrySendError::Disconnected(_) => stopped(),
            })?;
        Ok(Box::pin(
            async move { receipt.await.map_err(|_| stopped())? },
        ))
    }

    /// Admit both appends together. Dropping the first receipt or filling
    /// the queue cannot strand the original between freeze and proposal.
    pub fn freeze_with_proposal(
        &self,
        window: ClientWindowId,
        original: WorkspaceDraftProvisioningOriginal,
    ) -> Result<WorkspaceDraftJob, BackendError> {
        self.enqueue(window, move |current| {
            let mut frozen = current
                .filter(|doc| {
                    doc.draft == original.intent.draft
                        && doc.revision == original.intent.source_revision
                })
                .ok_or_else(conflict)?;
            freeze_source(&mut frozen, original.intent.operation.clone())?;
            frozen.revision = frozen.revision.checked_add(1).ok_or_else(conflict)?;
            let mut proposed = frozen.clone();
            retain_proposal(&mut proposed, original)?;
            proposed.revision = proposed.revision.checked_add(1).ok_or_else(conflict)?;
            Ok(Change::Prepare(Box::new(frozen), Box::new(proposed)))
        })
    }

    fn append(
        &self,
        window: ClientWindowId,
        draft: WorkspaceDraftId,
        expected: u64,
        edit: impl FnOnce(&mut WorkspaceDraft) -> Result<bool, BackendError> + Send + 'static,
    ) -> Result<WorkspaceDraftJob, BackendError> {
        self.enqueue(window, move |current| {
            let mut doc = current
                .filter(|doc| doc.draft == draft)
                .ok_or_else(conflict)?;
            // An exact existing fact may be observed after further edits.
            // A new append always requires the caller's original revision.
            if !edit(&mut doc)? {
                return Ok(Change::Read(Some(doc)));
            }
            if doc.revision != expected {
                return Err(conflict());
            }
            doc.revision = expected.checked_add(1).ok_or_else(conflict)?;
            Ok(Change::Write(doc))
        })
    }
}

fn freeze_source(
    doc: &mut WorkspaceDraft,
    operation: WorkspaceProvisioningId,
) -> Result<(), BackendError> {
    if doc.intent.is_some() || doc.settled_original(&operation).is_some() {
        return Err(conflict());
    }
    let target = doc.content.target.clone().ok_or_else(|| {
        BackendError::new(
            ErrorCode::InvalidInput,
            "workspace draft needs a selected target",
        )
    })?;
    doc.intent = Some(WorkspaceDraftIntent {
        operation,
        draft: doc.draft.clone(),
        source_revision: doc.revision,
        target,
        payload: doc.content.payload.clone(),
    });
    doc.source_unchanged = true;
    Ok(())
}
fn retain_proposal(
    doc: &mut WorkspaceDraft,
    original: WorkspaceDraftProvisioningOriginal,
) -> Result<bool, BackendError> {
    if doc.intent.as_ref() != Some(&original.intent) {
        return Err(conflict());
    }
    original.validate()?;
    retain(
        &mut doc.provisioning,
        WorkspaceDraftProposal {
            operation: original.intent.operation,
            workspace: original.workspace,
            session: original.session,
        },
    )
}

fn retain<T: PartialEq>(slot: &mut Option<T>, value: T) -> Result<bool, BackendError> {
    match slot {
        Some(existing) if existing == &value => Ok(false),
        Some(_) => Err(conflict()),
        None => {
            *slot = Some(value);
            Ok(true)
        }
    }
}

impl WorkspaceDraftPersistence for WorkspaceDraftStore {
    fn load(&self, window: ClientWindowId) -> Result<WorkspaceDraftJob, BackendError> {
        self.enqueue(window, |current| Ok(Change::Read(current)))
    }

    fn save(
        &self,
        window: ClientWindowId,
        draft: WorkspaceDraftId,
        expected: u64,
        content: WorkspaceDraftContent,
    ) -> Result<WorkspaceDraftJob, BackendError> {
        self.enqueue(window.clone(), move |current| {
            let mut doc = match current {
                None if expected == 0 => WorkspaceDraft {
                    window,
                    draft,
                    revision: 0,
                    content: Default::default(),
                    intent: None,
                    provisioning: None,
                    reservation: None,
                    execution: None,
                    acceptance: None,
                    source_unchanged: false,
                    settled: vec![],
                },
                Some(doc) if doc.draft == draft && doc.revision == expected => doc,
                _ => return Err(conflict()),
            };
            doc.revision = expected.checked_add(1).ok_or_else(conflict)?;
            doc.content = content;
            doc.source_unchanged = false;
            Ok(Change::Write(doc))
        })
    }
    fn freeze(
        &self,
        window: ClientWindowId,
        draft: WorkspaceDraftId,
        expected: u64,
        operation: WorkspaceProvisioningId,
    ) -> Result<WorkspaceDraftJob, BackendError> {
        self.append(window, draft, expected, move |doc| {
            freeze_source(doc, operation)?;
            Ok(true)
        })
    }
    fn prepare_provisioning(
        &self,
        window: ClientWindowId,
        draft: WorkspaceDraftId,
        expected: u64,
        original: WorkspaceDraftProvisioningOriginal,
    ) -> Result<WorkspaceDraftJob, BackendError> {
        self.append(window, draft, expected, move |doc| {
            retain_proposal(doc, original)
        })
    }
    fn retain_reservation(
        &self,
        window: ClientWindowId,
        draft: WorkspaceDraftId,
        expected: u64,
        reservation: WorkspaceDraftReservation,
    ) -> Result<WorkspaceDraftJob, BackendError> {
        self.append(window, draft, expected, move |doc| {
            retain(&mut doc.reservation, reservation)
        })
    }
    fn begin_execution(
        &self,
        window: ClientWindowId,
        draft: WorkspaceDraftId,
        expected: u64,
        execution: WorkspaceDraftExecution,
    ) -> Result<WorkspaceDraftJob, BackendError> {
        self.append(window, draft, expected, move |doc| {
            if doc.execution.is_some() {
                return Err(conflict());
            }
            doc.execution = Some(execution);
            Ok(true)
        })
    }
    fn retain_acceptance(
        &self,
        window: ClientWindowId,
        draft: WorkspaceDraftId,
        expected: u64,
        acceptance: WorkspaceDraftAcceptance,
    ) -> Result<WorkspaceDraftJob, BackendError> {
        self.append(window, draft, expected, move |doc| {
            retain(&mut doc.acceptance, acceptance)
        })
    }
    fn settle_source(
        &self,
        window: ClientWindowId,
        draft: WorkspaceDraftId,
        expected: u64,
        handoff: WorkspaceDraftHandoff,
        allow_clear: bool,
    ) -> Result<WorkspaceDraftJob, BackendError> {
        self.enqueue(window, move |current| {
            let doc = current
                .filter(|doc| doc.draft == draft && doc.revision == expected)
                .ok_or_else(conflict)?;
            Ok(Change::Write(
                doc.settlement_candidate(&handoff, allow_clear)?,
            ))
        })
    }
}
