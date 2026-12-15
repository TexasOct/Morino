//! Typed command catalog and domain payloads.
use std::{path::PathBuf, sync::Arc};

use octarium_domain::{
    files::{FileFingerprint, LineEnding},
    session::prompt::PromptImage,
    workspace::{ProjectId, ProjectMetadata, WorkspaceDefinition},
};

use crate::{
    error::BackendError,
    files::SaveTarget,
    identity::{
        BackendId, ExtensionRequestVersion, FileKey, PreparationToken, QueueItemId, RequestId,
        RuntimeLease, ServiceId, SessionKey, WorkspaceKey,
    },
    session::MessageKey,
};

mod queue;
mod session;
mod workspace;

pub use queue::{
    QueueControlKind, QueueControlReceipt, QueueControlRecovery, QueueItemAction,
    QueueItemDisposition, QueueItemReceipt, QueuePayload, QueueRecoveryKey, QueueRecoverySnapshot,
    QueuedText,
};
pub use session::{
    DeliveryReceipt, ExtensionAnswer, InitialModel, ModelChoice, PromptMode, SessionInitialState,
    SessionOpenSource, SessionSettingsFence, SettingsChange, SettingsIntent, ThinkingChoice,
};
pub use workspace::{CapturedRegistryAuthority, PreparedOpening, ReleasePreparation};

#[derive(Clone, Debug)]
pub enum Command {
    /// Claims the immutable batch for one live recovery consumer.
    ClaimQueueRecovery {
        key: QueueRecoveryKey,
    },
    /// Acknowledges only the exact claimed batch after client import.
    AcknowledgeQueueRecovery {
        key: QueueRecoveryKey,
        claim: RequestId,
    },
    /// Registers/loads history and catalogs without starting Pi.
    OpenSession {
        session: SessionKey,
    },
    /// Retains explicit history provenance independently of the creation root.
    OpenSessionAt {
        session: SessionKey,
        source: SessionOpenSource,
        workspace_root: PathBuf,
    },
    OpenSessionInitialized {
        session: SessionKey,
        source: SessionOpenSource,
        workspace_root: PathBuf,
        initial: SessionInitialState,
    },
    CreateSession {
        workspace: WorkspaceKey,
    },
    /// Backend atomically admits membership and immutable agent ownership
    /// before client snapshots or a mounted panel can publish the session.
    CreateSessionInitialized {
        workspace: WorkspaceKey,
        initial: SessionInitialState,
    },
    /// Creates a fresh session and changes its project's default agent in the
    /// same durable registry transaction. Existing sessions never change agents.
    CreateSessionWithProjectAgent {
        workspace: WorkspaceKey,
        agent: String,
    },
    /// Explicitly starts or joins the runtime of an already open session,
    /// without submitting a prompt or changing its native name. Admission does
    /// not establish attachment: the original request remains pending until
    /// `RuntimeAttached` or a terminal refusal. Opening selection is settled
    /// before a start is reserved; native settings confirmation is separate.
    EnsureSessionRuntime {
        session: SessionKey,
    },
    /// Starts or joins the exact open runtime and discovers its command catalog
    /// under one original request. Dropping the UI observer does not cancel the
    /// admitted continuation; legacy catalog queries remain attached-only reads.
    DiscoverSessionCommands {
        session: SessionKey,
    },
    Prompt {
        session: SessionKey,
        text: String,
        mode: PromptMode,
    },
    PromptWithImages {
        session: SessionKey,
        text: String,
        images: Vec<PromptImage>,
        mode: PromptMode,
    },
    /// Persistent rename with one retained original outcome. Backend validates
    /// before startup, waits for opening reads and exact runtime attachment under
    /// the original deadline, then revalidates and dispatches once. UI must not
    /// split this into EnsureSessionRuntime followed by a second rename request.
    /// The captured service and public opening incarnation are checked once at
    /// admission; normal startup transitions then use the private retained owner.
    RenameSession {
        session: SessionKey,
        name: String,
        expected_service: ServiceId,
        expected_opening_incarnation: u64,
    },
    /// Persists a retained session's display title without invoking the agent.
    /// None clears the user override and restores native/history title discovery.
    SetSessionTitle {
        session: SessionKey,
        name: Option<String>,
    },
    /// Persists this service's read position through a canonical branch message.
    /// The position is service-persisted, not client-local UI progress.
    MarkRead {
        service: ServiceId,
        through: MessageKey,
    },
    Settings {
        session: SessionKey,
        intent: SettingsIntent,
    },
    /// Manual compaction is sent through Pi RPC `compact` and admitted only
    /// while the exact runtime is idle.
    CompactSession {
        lease: RuntimeLease,
        custom_instructions: Option<String>,
    },
    /// Answers one exact agent permission request. Admission is not completion;
    /// the original handle settles when the adapter enqueues its exact reply.
    DecidePermission {
        lease: RuntimeLease,
        request: String,
        decision: octarium_domain::session::permission::PermissionDecision,
    },
    ClearQueue {
        lease: RuntimeLease,
    },
    ChangeQueueItem {
        lease: RuntimeLease,
        item: QueueItemId,
        action: QueueItemAction,
    },
    /// Clear queue acknowledgement precedes abort; does not release the process.
    StopWork {
        lease: RuntimeLease,
    },
    InspectSubagentObservation {
        lease: RuntimeLease,
        request: octarium_domain::session::subagents::observation::ObservationInspectRequest,
    },
    /// Explicit read-only rediscovery on an already running exact lease.
    /// Completes after dispatch AND adoption of a current-owner observation
    /// received after admission, under one backend-owned deadline.
    RefreshSubagentObservation {
        lease: RuntimeLease,
    },
    SteerSubagentObservation {
        lease: RuntimeLease,
        request: octarium_domain::session::subagents::observation::ObservationSteerRequest,
    },
    CancelSubagentInspection {
        lease: RuntimeLease,
        request_id: String,
    },
    /// Stop/drain completion must match this exact generation.
    ReleaseSession {
        lease: RuntimeLease,
    },
    PrepareSessionClose {
        session: SessionKey,
    },
    /// Refuse before preparation if the observed opening or runtime changed.
    PrepareSessionCloseAt {
        session: SessionKey,
        incarnation: u64,
        lease: Option<RuntimeLease>,
    },
    /// Local bounded admission; retains this original request while runtime
    /// ownership is temporarily contended, before any preparation effects.
    PrepareSessionCloseAtBy {
        session: SessionKey,
        incarnation: u64,
        lease: Option<RuntimeLease>,
        admission_deadline: std::time::Instant,
    },
    CancelSessionClose {
        token: PreparationToken,
    },
    CommitSessionClose {
        token: PreparationToken,
    },
    RespondToExtension {
        lease: RuntimeLease,
        request: String,
        version: ExtensionRequestVersion,
        answer: ExtensionAnswer,
    },
    ArchiveSession {
        session: SessionKey,
        archived_at: u64,
    },
    RestoreSession {
        session: SessionKey,
    },
    SaveFile {
        file: FileKey,
        generation: u64,
        text: Arc<String>,
        line_ending: LineEnding,
        target: SaveTarget,
    },
    RegisterProject {
        root: PathBuf,
        display_name: String,
        description: Option<String>,
    },
    UpdateProject {
        project: ProjectMetadata,
    },
    /// Changes the name at the exact registry version captured by the dialog.
    RenameProject {
        backend: BackendId,
        project: ProjectId,
        expected_generation: String,
        expected_revision: u64,
        name: String,
    },
    /// Changes the project default for future sessions, never existing ownership.
    SetProjectAgent {
        project: ProjectId,
        agent: String,
    },
    RemoveProject {
        project: ProjectId,
    },
    RegisterWorkspace {
        definition: WorkspaceDefinition,
    },
    UpdateWorkspace {
        definition: WorkspaceDefinition,
    },
    /// Name-only mutation against the naming fence observed with this identity.
    /// Neither session membership nor the project association is replaced.
    RenameWorkspace {
        workspace: WorkspaceKey,
        expected_revision: u64,
        name: String,
    },
    RemoveWorkspace {
        workspace: WorkspaceKey,
    },
    PrepareWorkspaceRelease {
        workspace: WorkspaceKey,
    },
    PrepareWorkspaceReleaseBy {
        workspace: WorkspaceKey,
        admission_deadline: std::time::Instant,
    },
    ApproveWorkspaceRelease {
        token: PreparationToken,
        leases: Vec<RuntimeLease>,
    },
    CancelWorkspaceRelease {
        token: PreparationToken,
    },
    CommitWorkspaceRelease {
        token: PreparationToken,
    },
    FlushPersistence,
}

#[derive(Clone, Debug)]
pub enum CommandResult {
    /// A fresh Stop observed an existing physical owner without issuing a
    /// second clear. Returned work remains with that original recovery key.
    StopAfterQueueReconciliation {
        request: RequestId,
        operation: RequestId,
        lease: RuntimeLease,
        observed: QueueRecoveryKey,
        abort: Option<Result<(), BackendError>>,
        error: Option<BackendError>,
    },
    QueueRecoveryClaimed {
        request: RequestId,
        key: QueueRecoveryKey,
        claim: RequestId,
        payloads: Vec<QueuePayload>,
    },
    QueueRecoveryAcknowledged {
        request: RequestId,
        key: QueueRecoveryKey,
        claim: RequestId,
    },
    Applied {
        revision: u64,
    },
    SessionOpened(SessionKey),
    SessionCreated(SessionKey),
    /// The exact runtime generation owned at completion. This is an attachment
    /// receipt, not semantic Running, settings confirmation or agent completion.
    RuntimeAttached {
        lease: RuntimeLease,
    },
    SessionCommandsDiscovered {
        lease: RuntimeLease,
        commands: Vec<crate::queries::SessionCommand>,
    },
    Delivered(DeliveryReceipt),
    QueueControlled(QueueControlReceipt),
    QueueItemChanged(QueueItemReceipt),
    ObservationInspectionDispatched {
        lease: RuntimeLease,
        request: octarium_domain::session::subagents::observation::ObservationInspectRequest,
    },
    ChildSteeringDispatched {
        lease: RuntimeLease,
        request: octarium_domain::session::subagents::observation::ObservationSteerRequest,
    },
    Released {
        lease: RuntimeLease,
    },
    FileSaved {
        file: FileKey,
        generation: u64,
        fingerprint: FileFingerprint,
    },
    ProjectRegistered(ProjectMetadata),
    ProjectRenamed {
        backend: BackendId,
        project: ProjectId,
        generation: String,
        revision: u64,
        name: String,
    },
    WorkspaceRegistered(WorkspaceKey),
    WorkspaceRenamed {
        workspace: WorkspaceKey,
        name: String,
        naming: octarium_domain::workspace::WorkspaceNaming,
        /// Global registry revision; distinct from `naming.revision`.
        revision: u64,
    },
    Prepared(ReleasePreparation),
    SessionClosePrepared {
        token: PreparationToken,
        session: SessionKey,
        lease: Option<RuntimeLease>,
    },
    PersistenceFlushed {
        revision: u64,
    },
}
