//! Private pre-workspace draft documents. Only explicit, revision-checked
//! transitions can add evidence. Loading a document never dispatches work.
use crate::store::private::Directory;
use octarium_api::{BackendError, ErrorCode, workspace::drafts::*};
use std::{
    io::Read,
    path::{Component, Path, PathBuf},
    sync::mpsc::{self, SyncSender, TrySendError},
};
use tokio::sync::oneshot;

#[cfg(all(test, unix))]
mod tests;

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
