//! Filesystem authority and bounded, connection-owned observation resources.
use std::{
    collections::HashMap,
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex},
    thread::Builder,
    time::{Duration, Instant},
};

use morino_protocol::{OperationRequest, Outcome};
pub(in crate::backend) mod create;
#[cfg(test)]
mod tests;

pub(crate) use create::wire::answer_create;
use morino_api::WorkspaceKey;
use morino_domain::{
    files::{FileOperationError, MAX_IMAGE_BYTES},
    workspace::{ProjectId, ProjectMetadata, WorkspaceFileId},
};
use morino_store::{
    files::{StructureWatch, StructureWatchPool, WorkspaceError, WorkspaceService},
    workspaces::registry::ProjectIdExt as _,
};
use morino_sync::PoisonExt;
use morino_wire::{
    WIRE_SCHEMA_VERSION,
    error::{WireBackendError, WireErrorCode},
    files::{
        FILE_IMAGE_CHUNK_BYTES, MAX_FILE_WATCH_DIRECTORIES, WireDirectoryChanges, WireFileAccess,
        WireFileFailure, WireFileNode, WireFileOperation, WireFileReply, WireFileValue,
        WireSaveTarget,
    },
    ids::WirePath,
};

use super::state::DaemonState;

const RESOURCE_IDLE: Duration = Duration::from_secs(30);
const MAX_WATCHES: usize = 64;
const MAX_ORIGIN_WATCHES: usize = 4;
const MAX_ORIGIN_IMAGES: usize = 4;
const MAX_IMAGE_MEMORY: usize = 64 * 1024 * 1024;
struct Image {
    workspace: WorkspaceKey,
    bytes: Arc<[u8]>,
    used: Instant,
}
struct Watch {
    workspace: WorkspaceKey,
    native: StructureWatch,
    used: Instant,
}
#[derive(Default)]
struct Origin {
    images: HashMap<u64, Image>,
    watches: HashMap<u64, Watch>,
    scopes: HashMap<WorkspaceKey, u64>,
    creates: HashMap<u64, create::Create>,
}
#[derive(Default)]
struct State {
    origins: HashMap<u64, Origin>,
    tree_holds: HashMap<WorkspaceKey, usize>,
    loading_images: HashMap<u64, u64>,
    loading_creates: HashMap<u64, u64>,
    next: u64,
    stopping: bool,
}
// A read reserves its worst-case allocation BEFORE touching the filesystem.
// The reservation survives origin loss until the actual reader has finished.
struct ImageReservation {
    state: Arc<Mutex<State>>,
    id: u64,
}
impl Drop for ImageReservation {
    fn drop(&mut self) {
        self.state.lock_or_recover().loading_images.remove(&self.id);
    }
}
/// In-flight directory producer custody, independent of a revocable file scope.
pub(crate) struct TreeHold<'a> {
    service: &'a FileService,
    workspace: &'a WorkspaceKey,
}

impl Drop for TreeHold<'_> {
    fn drop(&mut self) {
        let mut state = self.service.state.lock_or_recover();
        let count = state
            .tree_holds
            .get_mut(self.workspace)
            .expect("registered Files tree hold");
        *count -= 1;
        if *count == 0 {
            state.tree_holds.remove(self.workspace);
        }
    }
}

#[derive(Default)]
pub struct FileService {
    state: Arc<Mutex<State>>,
    pub(crate) watches: StructureWatchPool,
}
impl FileService {
    pub fn register_origin(&self, origin: u64) {
        let mut state = self.state.lock_or_recover();
        if !state.stopping {
            state.origins.entry(origin).or_default();
        }
    }
    pub fn start_cleanup(&self) {
        let weak = Arc::downgrade(&self.state);
        Builder::new()
            .name("daemon-file-resource-cleanup".into())
            .spawn(move || {
                loop {
                    std::thread::sleep(Duration::from_secs(1));
                    let Some(shared) = weak.upgrade() else { break };
                    let mut state = shared.lock_or_recover();
                    if state.stopping {
                        break;
                    }
                    expire(&mut state);
                }
            })
            .expect("file resource cleanup worker");
    }
    pub fn acquire_scope(&self, origin: u64, workspace: &WorkspaceKey) {
        let mut state = self.state.lock_or_recover();
        if state
            .origins
            .get(&origin)
            .is_some_and(|owner| owner.scopes.contains_key(workspace))
        {
            return;
        }
        let Ok(generation) = next(&mut state) else {
            return;
        };
        if let Some(owner) = state.origins.get_mut(&origin) {
            owner.scopes.insert(workspace.clone(), generation);
        }
    }
    pub(crate) fn scope_generation(&self, origin: u64, workspace: &WorkspaceKey) -> Option<u64> {
        self.state
            .lock_or_recover()
            .origins
            .get(&origin)?
            .scopes
            .get(workspace)
            .copied()
    }

    /// Admit a short, non-I/O action against an existing Files scope only.
    pub(crate) fn with_current_scope<T>(
        &self,
        origin: u64,
        workspace: &WorkspaceKey,
        generation: u64,
        action: impl FnOnce() -> T,
    ) -> Option<T> {
        let state = self.state.lock_or_recover();
        let current = state.origins.get(&origin)?.scopes.get(workspace)?;
        (*current == generation).then(action)
    }

    /// Register under the caller's workspace admission guard, before opening a watch.
    pub(crate) fn hold_tree<'a>(
        &'a self,
        origin: u64,
        workspace: &'a WorkspaceKey,
        generation: u64,
    ) -> Option<TreeHold<'a>> {
        let mut state = self.state.lock_or_recover();
        if state.origins.get(&origin)?.scopes.get(workspace) != Some(&generation) {
            return None;
        }
        *state.tree_holds.entry(workspace.clone()).or_default() += 1;
        Some(TreeHold {
            service: self,
            workspace,
        })
    }

    /// Wait for the revoked workspace's producers to drop their own watch leases.
    /// Other workspaces may still be observing the same native root.
    pub(crate) fn drain_workspace(
        &self,
        workspace: &WorkspaceKey,
        deadline: Instant,
    ) -> Result<(), WireBackendError> {
        while self
            .state
            .lock_or_recover()
            .tree_holds
            .contains_key(workspace)
        {
            if Instant::now() >= deadline {
                return Err(WireBackendError::new(
                    WireErrorCode::DeadlineExceeded,
                    "workspace Files observations have not settled",
                ));
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(())
    }

    pub fn release_origin(&self, origin: u64) {
        self.state.lock_or_recover().origins.remove(&origin);
    }
    pub fn release_scope(&self, origin: u64, workspace: &WorkspaceKey) {
        if let Some(owner) = self.state.lock_or_recover().origins.get_mut(&origin) {
            owner.scopes.remove(workspace);
            owner
                .creates
                .retain(|_, create| &create.workspace != workspace);
            owner
                .images
                .retain(|_, image| &image.workspace != workspace);
            owner
                .watches
                .retain(|_, watch| &watch.workspace != workspace);
        }
    }
    pub fn retire(&self, workspace: &WorkspaceKey) {
        let mut state = self.state.lock_or_recover();
        for owner in state.origins.values_mut() {
            owner.scopes.remove(workspace);
            owner
                .creates
                .retain(|_, create| &create.workspace != workspace);
            owner
                .images
                .retain(|_, image| &image.workspace != workspace);
            owner
                .watches
                .retain(|_, watch| &watch.workspace != workspace);
        }
    }
    pub fn shutdown(&self) {
        let mut state = self.state.lock_or_recover();
        state.stopping = true;
        state.origins.clear();
    }
    fn reserve_image(
        &self,
        origin: u64,
        workspace: &WorkspaceKey,
        generation: u64,
    ) -> Result<ImageReservation, WireFileFailure> {
        let mut state = self.state.lock_or_recover();
        expire(&mut state);
        let retained: usize = state
            .origins
            .values()
            .flat_map(|o| o.images.values())
            .map(|i| i.bytes.len())
            .sum();
        let reserved = state
            .loading_images
            .len()
            .saturating_add(1)
            .saturating_mul(MAX_IMAGE_BYTES as usize);
        if retained.saturating_add(reserved) > MAX_IMAGE_MEMORY {
            return Err(read_failure("daemon image memory budget is full"));
        }
        let pending = state
            .loading_images
            .values()
            .filter(|&&owner| owner == origin)
            .count();
        let owner = owner_at(&mut state, origin, workspace, generation)?;
        if owner.images.len().saturating_add(pending) >= MAX_ORIGIN_IMAGES {
            return Err(read_failure("connection image limit reached"));
        }
        let id = next(&mut state)?;
        state.loading_images.insert(id, origin);
        Ok(ImageReservation {
            state: self.state.clone(),
            id,
        })
    }
    fn run(
        &self,
        origin: u64,
        workspace: &WorkspaceKey,
        service: impl FnOnce() -> Result<WorkspaceService, WireFileFailure>,
        operation: WireFileOperation,
    ) -> Result<WireFileValue, WireFileFailure> {
        let generation = self
            .state
            .lock_or_recover()
            .origins
            .get(&origin)
            .and_then(|o| o.scopes.get(workspace))
            .copied()
            .ok_or(WireFileFailure::Denied)?;
        match operation {
            WireFileOperation::Resolve { path } => {
                let file = file_id(path)?;
                let file = service()?
                    .editor_file_id(&file)
                    .map_err(workspace_failure)?;
                Ok(WireFileValue::Resolved {
                    path: wire_path(file.as_path())?,
                })
            }
            WireFileOperation::Load { path } => {
                let loaded = service()?
                    .load_editable_text(&workspace.workspace, &file_id(path)?)
                    .map_err(file_failure)?;
                Ok(WireFileValue::Loaded {
                    path: wire_path(loaded.file_id.as_path())?,
                    text: loaded.text,
                    fingerprint: (&loaded.fingerprint).into(),
                    line_ending: loaded.line_ending.into(),
                    logical_lines: loaded.logical_lines as u64,
                })
            }
            WireFileOperation::Stat { path } => Ok(WireFileValue::Fingerprint {
                fingerprint: (&service()?
                    .stat_file(&workspace.workspace, &file_id(path)?)
                    .map_err(file_failure)?)
                    .into(),
            }),
            WireFileOperation::Save {
                path,
                text,
                line_ending,
                target,
            } => {
                let file = file_id(path)?;
                let service = service()?;
                // Encoding and expected-fingerprint verification both happen here,
                // immediately before the daemon's atomic filesystem write.
                let encoded =
                    morino_domain::files::text::encode_line_endings(&text, line_ending.into());
                let fingerprint =
                    match target {
                        WireSaveTarget::Existing { expected } => service.save_existing_file(
                            &workspace.workspace,
                            &file,
                            &(&expected).into(),
                            &encoded,
                        ),
                        WireSaveTarget::RecreateConfirmed => service
                            .recreate_missing_file_confirmed(&workspace.workspace, &file, &encoded),
                    }
                    .map_err(file_failure)?;
                Ok(WireFileValue::Fingerprint {
                    fingerprint: (&fingerprint).into(),
                })
            }
            WireFileOperation::List { path } => {
                let path = directory(path)?;
                let nodes = service()?.list_dir(&path).map_err(workspace_failure)?;
                let entries = nodes
                    .into_iter()
                    .map(|node| {
                        Ok(WireFileNode {
                            name: node.name,
                            path: wire_path(&node.relative_path)?,
                            is_directory: node.is_directory,
                            is_symlink: node.is_symlink,
                            size: node.size,
                            modified: node.modified,
                        })
                    })
                    .collect::<Result<Vec<_>, WireFileFailure>>()?;
                Ok(WireFileValue::Directory { entries })
            }
            WireFileOperation::Rename { path, new_name } => {
                let file = relative_file_id(path)?;
                let renamed = service()?
                    .rename_entry(&file, &new_name)
                    .map_err(file_failure)?;
                Ok(WireFileValue::Renamed {
                    path: wire_path(renamed.as_path())?,
                })
            }
            WireFileOperation::Delete { path } => {
                let file = relative_file_id(path)?;
                service()?.delete_entry(&file).map_err(file_failure)?;
                Ok(WireFileValue::Deleted)
            }
            WireFileOperation::ImageOpen { path } => {
                let reservation = self.reserve_image(origin, workspace, generation)?;
                let image = service()?
                    .load_image(&workspace.workspace, &file_id(path)?)
                    .map_err(file_failure)?;
                let bytes = image.bytes();
                let mut state = self.state.lock_or_recover();
                let id = reservation.id;
                state.loading_images.remove(&id);
                let owner = owner_at(&mut state, origin, workspace, generation)?;
                let value = WireFileValue::Image {
                    image: id,
                    path: wire_path(image.file_id().as_path())?,
                    fingerprint: image.fingerprint().into(),
                    size: bytes.len() as u64,
                };
                owner.images.insert(
                    id,
                    Image {
                        workspace: workspace.clone(),
                        bytes,
                        used: Instant::now(),
                    },
                );
                drop(state);
                drop(reservation);
                Ok(value)
            }
            WireFileOperation::ImageRead { image, offset } => {
                let mut state = self.state.lock_or_recover();
                expire(&mut state);
                let image_data = state
                    .origins
                    .get_mut(&origin)
                    .and_then(|o| o.images.get_mut(&image))
                    .filter(|i| &i.workspace == workspace)
                    .ok_or(WireFileFailure::Denied)?;
                let start = usize::try_from(offset).map_err(|_| WireFileFailure::Denied)?;
                if start > image_data.bytes.len() {
                    return Err(WireFileFailure::Denied);
                }
                image_data.used = Instant::now();
                let end = start
                    .saturating_add(FILE_IMAGE_CHUNK_BYTES)
                    .min(image_data.bytes.len());
                Ok(WireFileValue::ImageChunk {
                    image,
                    offset,
                    bytes: image_data.bytes[start..end].to_vec(),
                })
            }
            WireFileOperation::ImageClose { image } => {
                let mut state = self.state.lock_or_recover();
                let owner = state
                    .origins
                    .get_mut(&origin)
                    .ok_or(WireFileFailure::Denied)?;
                if owner
                    .images
                    .get(&image)
                    .is_some_and(|i| &i.workspace != workspace)
                {
                    return Err(WireFileFailure::Denied);
                }
                owner.images.remove(&image);
                Ok(WireFileValue::Closed)
            }
            WireFileOperation::WatchOpen => {
                let service = service()?;
                let mut state = self.state.lock_or_recover();
                expire(&mut state);
                if state
                    .origins
                    .values()
                    .map(|o| o.watches.len())
                    .sum::<usize>()
                    >= MAX_WATCHES
                {
                    return Err(read_failure("daemon watch limit reached"));
                }
                let id = next(&mut state)?;
                let owner = owner_at(&mut state, origin, workspace, generation)?;
                if owner.watches.len() >= MAX_ORIGIN_WATCHES {
                    return Err(read_failure("connection watch limit reached"));
                }
                // Only spawn after admission. Construction publishes a bounded
                // worker; filesystem registration happens on that worker.
                let native = self
                    .watches
                    .subscribe(service, false)
                    .map_err(read_failure)?;
                owner.watches.insert(
                    id,
                    Watch {
                        workspace: workspace.clone(),
                        native,
                        used: Instant::now(),
                    },
                );
                Ok(WireFileValue::Watch { watch: id })
            }
            WireFileOperation::WatchPoll { watch, directories } => {
                if directories.len() > MAX_FILE_WATCH_DIRECTORIES {
                    return Err(WireFileFailure::Denied);
                }
                let directories = directories
                    .into_iter()
                    .map(directory)
                    .collect::<Result<Vec<_>, _>>()?;
                let mut state = self.state.lock_or_recover();
                expire(&mut state);
                let resource = state
                    .origins
                    .get_mut(&origin)
                    .and_then(|o| o.watches.get_mut(&watch))
                    .filter(|w| &w.workspace == workspace)
                    .ok_or(WireFileFailure::Denied)?;
                resource.used = Instant::now();
                resource.native.set_directories(directories);
                let changes = resource
                    .native
                    .take_changes()
                    .map(|changes| {
                        Ok(WireDirectoryChanges {
                            directories: changes
                                .directories()
                                .map(|path| {
                                    if path.as_os_str().is_empty() {
                                        Ok(None)
                                    } else {
                                        wire_path(path).map(Some)
                                    }
                                })
                                .collect::<Result<Vec<_>, WireFileFailure>>()?,
                            all: changes.is_full(),
                            failure: changes.failure().map(str::to_owned),
                        })
                    })
                    .transpose()?;
                Ok(WireFileValue::Changes { changes })
            }
            WireFileOperation::WatchClose { watch } => {
                let mut state = self.state.lock_or_recover();
                let owner = state
                    .origins
                    .get_mut(&origin)
                    .ok_or(WireFileFailure::Denied)?;
                if owner
                    .watches
                    .get(&watch)
                    .is_some_and(|w| &w.workspace != workspace)
                {
                    return Err(WireFileFailure::Denied);
                }
                owner.watches.remove(&watch);
                Ok(WireFileValue::Closed)
            }
        }
    }
}
/// Side-effect-free project root validation owned by the filesystem authority.
pub(crate) fn validate(path: &Path) -> Result<ProjectMetadata, WireBackendError> {
    let canonical = std::fs::canonicalize(path)
        .map_err(|error| WireBackendError::new(WireErrorCode::NotFound, error.to_string()))?;
    if !canonical.is_dir() {
        return Err(WireBackendError::invalid(
            "selected path is not a directory",
        ));
    }
    let id = ProjectId::from_canonical_root(&canonical)
        .map_err(|error| WireBackendError::invalid(error.to_string()))?;
    let display_name = canonical
        .file_name()
        .unwrap_or(canonical.as_os_str())
        .to_string_lossy()
        .trim()
        .to_owned();
    Ok(ProjectMetadata {
        id,
        display_name,
        description: None,
    })
}
fn owner_at<'a>(
    state: &'a mut State,
    origin: u64,
    workspace: &WorkspaceKey,
    generation: u64,
) -> Result<&'a mut Origin, WireFileFailure> {
    state
        .origins
        .get_mut(&origin)
        .filter(|o| o.scopes.get(workspace) == Some(&generation))
        .ok_or(WireFileFailure::Denied)
}
fn expire(state: &mut State) {
    for owner in state.origins.values_mut() {
        owner
            .creates
            .retain(|_, create| create.used.elapsed() < RESOURCE_IDLE);
        owner
            .images
            .retain(|_, image| image.used.elapsed() < RESOURCE_IDLE);
        owner
            .watches
            .retain(|_, watch| watch.used.elapsed() < RESOURCE_IDLE);
    }
}
fn next(state: &mut State) -> Result<u64, WireFileFailure> {
    state.next = state
        .next
        .checked_add(1)
        .ok_or_else(|| read_failure("file resource id exhausted"))?;
    Ok(state.next)
}
fn read_failure(detail: impl Into<String>) -> WireFileFailure {
    WireFileFailure::ReadFailed {
        detail: detail.into(),
    }
}
fn directory(path: Option<WirePath>) -> Result<PathBuf, WireFileFailure> {
    let path = path.map(|p| p.to_path_buf()).unwrap_or_default();
    if path
        .components()
        .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir))
    {
        return Err(WireFileFailure::Denied);
    }
    Ok(path)
}
fn relative_file_id(path: WirePath) -> Result<WorkspaceFileId, WireFileFailure> {
    let path = path.to_path_buf();
    if path.as_os_str().is_empty() || path.is_absolute() {
        return Err(WireFileFailure::Denied);
    }
    WorkspaceFileId::new(path).map_err(|_| WireFileFailure::Denied)
}
fn file_id(path: WirePath) -> Result<WorkspaceFileId, WireFileFailure> {
    let path = path.to_path_buf();
    if path.is_absolute() {
        WorkspaceFileId::from_absolute_path(path)
    } else {
        WorkspaceFileId::new(path)
    }
    .map_err(|_| WireFileFailure::Denied)
}
fn wire_path(path: &Path) -> Result<WirePath, WireFileFailure> {
    WirePath::from_path(path).map_err(|e| read_failure(e.detail))
}
fn workspace_failure(error: WorkspaceError) -> WireFileFailure {
    match error {
        WorkspaceError::Denied => WireFileFailure::Denied,
        WorkspaceError::Missing => WireFileFailure::Missing,
        WorkspaceError::Unreadable(detail) => read_failure(detail),
    }
}
fn file_failure(error: FileOperationError) -> WireFileFailure {
    match error {
        FileOperationError::Denied => WireFileFailure::Denied,
        FileOperationError::Missing => WireFileFailure::Missing,
        FileOperationError::NotRegularFile => WireFileFailure::NotRegularFile,
        FileOperationError::UnsupportedEncoding => WireFileFailure::UnsupportedEncoding,
        FileOperationError::Binary => WireFileFailure::Binary,
        FileOperationError::Oversized { size, limit } => WireFileFailure::Oversized { size, limit },
        FileOperationError::TooManyLines { lines, limit } => WireFileFailure::TooManyLines {
            lines: lines as u64,
            limit: limit as u64,
        },
        FileOperationError::Conflict(conflict) => WireFileFailure::Conflict {
            expected: Box::new((&conflict.expected).into()),
            actual: Box::new((&conflict.actual).into()),
        },
        FileOperationError::ChangedDuringOperation => WireFileFailure::ChangedDuringOperation,
        FileOperationError::ReadFailed(detail) => read_failure(detail),
        FileOperationError::WriteFailed(detail) => WireFileFailure::WriteFailed { detail },
    }
}
pub fn answer(state: &DaemonState, origin: u64, request: &OperationRequest) -> Outcome {
    use crate::ipc::{
        control::intent_ledger::{IntentAdmission, IntentKey, sha256_fingerprint},
        outcome::{completed, failed},
    };
    use morino_wire::lifecycle::{WireIntentOperationKind, is_valid_client_intent_id};

    let payload: WireFileAccess = match serde_json::from_value(request.arguments.clone()) {
        Ok(p) => p,
        Err(e) => return failed(WireBackendError::invalid(format!("file request: {e}"))),
    };
    if !morino_wire::schema_is_supported(payload.schema) {
        return failed(WireBackendError::new(
            WireErrorCode::Unsupported,
            "file schema mismatch",
        ));
    }
    let workspace = match payload.workspace.to_api() {
        Ok(w) => w,
        Err(e) => return failed(e),
    };
    let mut intent_key: Option<IntentKey> = None;
    if let Some(id) = payload.client_intent_id.as_deref() {
        if !is_valid_client_intent_id(id) {
            return failed(WireBackendError::invalid("invalid client_intent_id"));
        }
        if matches!(
            payload.operation,
            WireFileOperation::Save { .. }
                | WireFileOperation::Rename { .. }
                | WireFileOperation::Delete { .. }
        ) {
            let fingerprint = match sha256_fingerprint(&(&payload.workspace, &payload.operation)) {
                Ok(fp) => fp,
                Err(error) => return failed(error),
            };
            let key = IntentKey {
                principal: state.origin_principal(origin),
                workspace: workspace.clone(),
                kind: WireIntentOperationKind::FileAccess,
                intent_id: id.to_owned(),
            };
            match state.intent_ledger().begin(key.clone(), fingerprint) {
                IntentAdmission::Fresh => {
                    intent_key = Some(key);
                }
                IntentAdmission::Completed(outcome) => return outcome,
                IntentAdmission::Attached(receiver) => {
                    let waited = tokio::runtime::Handle::try_current()
                        .ok()
                        .and_then(|handle| {
                            handle
                                .block_on(tokio::time::timeout(
                                    crate::ipc::control::ledger::ATTACH_TIMEOUT,
                                    receiver,
                                ))
                                .ok()
                        })
                        .and_then(Result::ok);
                    return match waited.and_then(|v| serde_json::from_value(v).ok()) {
                        Some(outcome) => outcome,
                        None => Outcome::unknown(
                            "the original file mutation intent is still running; check request.intent_outcome later",
                        ),
                    };
                }
                IntentAdmission::Conflict => {
                    return failed(WireBackendError::new(
                        WireErrorCode::Conflict,
                        "client_intent_id reused with different file operation arguments",
                    ));
                }
                IntentAdmission::Full => {
                    return failed(WireBackendError::new(
                        WireErrorCode::QueueFull,
                        "the daemon intent ledger is full; retry after retained outcomes expire",
                    ));
                }
            }
        }
    }
    // Hold only the shared removal fence through the operation, never the
    // owner/slot mutex during filesystem I/O.
    let _admission = match state.workspace_operation() {
        Ok(g) => g,
        Err(e) => {
            let out = failed(e);
            if let Some(key) = &intent_key {
                state.intent_ledger().finish(key, &out);
            }
            return out;
        }
    };
    if let Err(e) = state.handle(origin, &workspace) {
        let out = failed(e);
        if let Some(key) = &intent_key {
            state.intent_ledger().finish(key, &out);
        }
        return out;
    }
    // Existing image/watch resources need neither a registry read nor a live
    // root. Registry contention must not terminate observation or prevent cleanup.
    // Only operations which actually open paths resolve current authority here.
    let service = || {
        let root = state
            .file_workspace_root(&workspace)
            .map_err(|error| read_failure(error.to_string()))?;
        WorkspaceService::for_workspace(root, workspace.workspace.clone())
            .map_err(|e| read_failure(e.to_string()))
    };
    let renamed_from = match &payload.operation {
        WireFileOperation::Rename { path, .. } => relative_file_id(path.clone()).ok(),
        _ => None,
    };
    let deleted_file = match &payload.operation {
        WireFileOperation::Delete { path } => relative_file_id(path.clone()).ok(),
        _ => None,
    };
    let outcome = state
        .files
        .run(origin, &workspace, service, payload.operation);
    match (&outcome, renamed_from, deleted_file) {
        (Ok(WireFileValue::Renamed { path }), Some(old_id), _) => {
            if let Ok(new_id) = relative_file_id(path.clone()) {
                state.surface.on_file_renamed(&workspace, &old_id, &new_id);
            }
        }
        (Ok(WireFileValue::Deleted), _, Some(file_id)) => {
            state.surface.on_file_deleted(&workspace, &file_id);
        }
        _ => {}
    }
    let reply = completed(&WireFileReply {
        schema: WIRE_SCHEMA_VERSION,
        workspace: payload.workspace,
        outcome,
    });
    if let Some(key) = &intent_key {
        state.intent_ledger().finish(key, &reply);
    }
    reply
}
