//! Non-blocking workspace runtime commands and handle for archive, rename,
//! project creation, and worktree/draft settings discovery.

use std::{
    future::Future,
    path::PathBuf,
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    time::Instant,
};

use morino_api::{BackendId, ServiceId, WorkspaceKey, snapshots::RegistryVersion};
use morino_domain::workspace::ProjectId;
use morino_sync::PoisonExt;
use morino_ui_core::runtime::{
    scope::WorkspaceCatalog,
    worker::{RuntimeEnv, WorkerEvent, WorkerHost},
};
use morino_wire::{
    host_agents::{
        WireHostAgentPresetUpsertRequest, WireHostAgentsSnapshot, WireHostNamingUpdateRequest,
        WireHostSessionAgentUpsertRequest, WireHostTerminalAgentReorderRequest,
        WireHostTerminalAgentUpsertRequest,
    },
    host_paths::{
        WireHostBrowseDirectoriesResult, WireHostCloneRepositoryResult,
        WireHostCreateDirectoryResult,
    },
    host_update::{
        WireHostUpdateApplyRequest, WireHostUpdateSetChannelRequest, WireHostUpdateSnapshot,
    },
    pairing::{
        WireHostTransportsSnapshot, WirePairingAck, WirePairingRevokeResult, WirePairingSession,
        WirePairingStatus, WireTransportDirectSet, WireTransportUpdate, WireTransportUpsert,
        WireTransportUpsertResult,
    },
};
use tokio::sync::Notify;

use self::rename::{AppliedRename, OriginalObservation, PreparedRename, Publication};
pub use self::rename::{
    NameError, Phase, ProjectCapture, RegistryCapture, RenameQueue, RenameTicket, WorkspaceCapture,
    WorkspaceRenames, validate_name, validate_registry_name,
};
pub use crate::registry::{DraftSettings, DraftSettingsReceipt, WorktreeBranch, WorktreeSource};
use crate::{
    registry::rename::Capture,
    snapshot::{HostChange, RemoveProject, Snapshot},
    workers::WorkspaceWorkers,
};

pub mod rename;

pub type HostReply = Receiver<Result<(), String>>;
pub type LocalTlsReply = Receiver<Result<bool, String>>;
pub type CreateWorkspaceResult = Arc<Mutex<Option<Result<(WorkspaceKey, ProjectId), String>>>>;
pub type DraftSettingsResult = Arc<Mutex<Option<DraftSettingsReceipt>>>;
pub type DraftWorktreeReceipt = Receiver<Result<Vec<WorktreeBranch>, String>>;

pub struct ArchiveAction {
    pub request: u64,
    pub service: ServiceId,
    pub change: Option<(WorkspaceKey, RegistryVersion, bool)>,
    pub allow_stale_refresh: bool,
    pub reply: Option<SyncSender<Result<(), String>>>,
}

pub struct HostAction {
    pub service: ServiceId,
    pub version: RegistryVersion,
    pub change: HostChange,
    pub reply: SyncSender<Result<(), String>>,
}

pub struct LocalTlsAction {
    pub service: ServiceId,
    pub enabled: Option<bool>,
    pub reply: SyncSender<Result<bool, String>>,
}

pub struct PairingAction {
    pub service: ServiceId,
    pub request: PairingRequest,
}

pub enum PairingRequest {
    Begin(SyncSender<Result<WirePairingSession, String>>),
    Status(SyncSender<Result<WirePairingStatus, String>>),
    Decide {
        request_id: String,
        approve: bool,
        reply: SyncSender<Result<WirePairingAck, String>>,
    },
    Cancel(SyncSender<Result<WirePairingAck, String>>),
    Revoke {
        device_id: String,
        reply: SyncSender<Result<WirePairingRevokeResult, String>>,
    },
    TransportsGet(SyncSender<Result<WireHostTransportsSnapshot, String>>),
    TransportDirectSet {
        request: WireTransportDirectSet,
        reply: SyncSender<Result<WireHostTransportsSnapshot, String>>,
    },
    TransportUpsert {
        request: WireTransportUpsert,
        reply: SyncSender<Result<WireTransportUpsertResult, String>>,
    },
    TransportUpdate {
        request: WireTransportUpdate,
        reply: SyncSender<Result<WireHostTransportsSnapshot, String>>,
    },
    TransportRemove {
        endpoint_id: String,
        reply: SyncSender<Result<WireHostTransportsSnapshot, String>>,
    },
    HostUpdateStatus(SyncSender<Result<WireHostUpdateSnapshot, String>>),
    HostUpdateCheck(SyncSender<Result<WireHostUpdateSnapshot, String>>),
    HostUpdateApply {
        request: WireHostUpdateApplyRequest,
        reply: SyncSender<Result<WireHostUpdateSnapshot, String>>,
    },
    HostUpdateSetChannel {
        request: WireHostUpdateSetChannelRequest,
        reply: SyncSender<Result<WireHostUpdateSnapshot, String>>,
    },
}

pub type PairingBeginReply = Receiver<Result<WirePairingSession, String>>;
pub type PairingStatusReply = Receiver<Result<WirePairingStatus, String>>;
pub type PairingAckReply = Receiver<Result<WirePairingAck, String>>;
pub type PairingRevokeReply = Receiver<Result<WirePairingRevokeResult, String>>;
pub type HostTransportsGetReply = Receiver<Result<WireHostTransportsSnapshot, String>>;
pub type HostTransportUpsertReply = Receiver<Result<WireTransportUpsertResult, String>>;
pub type HostUpdateReply = Receiver<Result<WireHostUpdateSnapshot, String>>;
pub type HostAgentsReply = Receiver<Result<WireHostAgentsSnapshot, String>>;

pub struct HostAgentsAction {
    pub service: ServiceId,
    pub request: HostAgentsRequest,
}

pub enum HostAgentsRequest {
    Get {
        reply: SyncSender<Result<WireHostAgentsSnapshot, String>>,
    },
    SessionAgentUpsert {
        request: WireHostSessionAgentUpsertRequest,
        reply: SyncSender<Result<WireHostAgentsSnapshot, String>>,
    },
    SessionAgentRemove {
        id: String,
        reply: SyncSender<Result<WireHostAgentsSnapshot, String>>,
    },
    SessionAgentProbe {
        id: String,
        reply: SyncSender<Result<WireHostAgentsSnapshot, String>>,
    },
    AgentPresetUpsert {
        request: WireHostAgentPresetUpsertRequest,
        reply: SyncSender<Result<WireHostAgentsSnapshot, String>>,
    },
    AgentPresetRemove {
        id: String,
        reply: SyncSender<Result<WireHostAgentsSnapshot, String>>,
    },
    NamingUpdate {
        request: WireHostNamingUpdateRequest,
        reply: SyncSender<Result<WireHostAgentsSnapshot, String>>,
    },
    TerminalAgentUpsert {
        request: WireHostTerminalAgentUpsertRequest,
        reply: SyncSender<Result<WireHostAgentsSnapshot, String>>,
    },
    TerminalAgentRemove {
        id: String,
        reply: SyncSender<Result<WireHostAgentsSnapshot, String>>,
    },
    TerminalAgentReorder {
        request: WireHostTerminalAgentReorderRequest,
        reply: SyncSender<Result<WireHostAgentsSnapshot, String>>,
    },
    TerminalAgentProbe {
        id: String,
        reply: SyncSender<Result<WireHostAgentsSnapshot, String>>,
    },
}

pub struct HostPathsAction {
    pub service: ServiceId,
    pub request: HostPathsRequest,
}

pub enum HostPathsRequest {
    Browse {
        query: String,
        limit: u32,
        reply: SyncSender<Result<WireHostBrowseDirectoriesResult, String>>,
    },
    CreateDirectory {
        parent: String,
        name: String,
        reply: SyncSender<Result<WireHostCreateDirectoryResult, String>>,
    },
    CloneRepository {
        url: String,
        parent: String,
        folder_name: Option<String>,
        reply: SyncSender<Result<WireHostCloneRepositoryResult, String>>,
    },
}

pub type HostBrowseReply = Receiver<Result<WireHostBrowseDirectoriesResult, String>>;
pub type HostCreateDirReply = Receiver<Result<WireHostCreateDirectoryResult, String>>;
pub type HostCloneRepoReply = Receiver<Result<WireHostCloneRepositoryResult, String>>;

pub struct DraftWorktreeJob {
    pub source: WorktreeSource,
    pub reply: SyncSender<Result<Vec<WorktreeBranch>, String>>,
}

pub struct CreateWorkspaceAction {
    pub request: u64,
    pub service: ServiceId,
    pub project: ProjectId,
    pub title: String,
    pub worktree_base: Option<String>,
    pub placeholder_name: bool,
    pub result: CreateWorkspaceResult,
}

pub enum WorkspaceCommand<Obs: OriginalObservation + 'static> {
    RemoveProject(RemoveProject),
    ChangeHost(HostAction),
    LocalTls(LocalTlsAction),
    Pairing(PairingAction),
    HostPaths(HostPathsAction),
    HostAgents(HostAgentsAction),
    Archive(ArchiveAction),
    Rename(RenameQueue<Obs>),
    CreateWorkspace(CreateWorkspaceAction),
    DraftSettings(DraftSettings, DraftSettingsResult),
    DraftWorktree(DraftWorktreeJob),
}

/// Non-blocking UI handle for workspace registry, archive, rename, and draft commands.
pub struct WorkspaceHandle<Obs: OriginalObservation + 'static> {
    request: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    worker_notify: Arc<Notify>,
    commands: SyncSender<WorkspaceCommand<Obs>>,
}

impl<Obs: OriginalObservation + 'static> Clone for WorkspaceHandle<Obs> {
    fn clone(&self) -> Self {
        Self {
            request: self.request.clone(),
            stop: self.stop.clone(),
            worker_notify: self.worker_notify.clone(),
            commands: self.commands.clone(),
        }
    }
}

impl<Obs: OriginalObservation + Send + 'static> WorkspaceHandle<Obs> {
    fn send(&self, cmd: WorkspaceCommand<Obs>, busy_error: &str) -> Result<(), String> {
        self.commands
            .try_send(cmd)
            .map_err(|_| busy_error.to_owned())?;
        self.worker_notify.notify_one();
        Ok(())
    }

    pub fn remove_project(&self, action: RemoveProject) -> Result<(), String> {
        self.send(
            WorkspaceCommand::RemoveProject(action),
            "Unable to queue project removal",
        )
    }

    pub fn change_host(
        &self,
        service: ServiceId,
        version: RegistryVersion,
        change: HostChange,
    ) -> Result<HostReply, String> {
        let (reply, receiver) = mpsc::sync_channel(1);
        self.send(
            WorkspaceCommand::ChangeHost(HostAction {
                service,
                version,
                change,
                reply,
            }),
            "Unable to queue the host change",
        )?;
        Ok(receiver)
    }

    pub fn local_tls(
        &self,
        service: ServiceId,
        enabled: Option<bool>,
    ) -> Result<LocalTlsReply, String> {
        let (reply, receiver) = mpsc::sync_channel(1);
        self.send(
            WorkspaceCommand::LocalTls(LocalTlsAction {
                service,
                enabled,
                reply,
            }),
            "Unable to queue secure listener settings",
        )?;
        Ok(receiver)
    }

    pub fn pairing_begin(&self, service: ServiceId) -> Result<PairingBeginReply, String> {
        let (reply, receiver) = mpsc::sync_channel(1);
        self.send(
            WorkspaceCommand::Pairing(PairingAction {
                service,
                request: PairingRequest::Begin(reply),
            }),
            "Unable to queue pairing session",
        )?;
        Ok(receiver)
    }

    pub fn pairing_status(&self, service: ServiceId) -> Result<PairingStatusReply, String> {
        let (reply, receiver) = mpsc::sync_channel(1);
        self.send(
            WorkspaceCommand::Pairing(PairingAction {
                service,
                request: PairingRequest::Status(reply),
            }),
            "Unable to queue pairing status",
        )?;
        Ok(receiver)
    }

    pub fn pairing_decide(
        &self,
        service: ServiceId,
        request_id: String,
        approve: bool,
    ) -> Result<PairingAckReply, String> {
        let (reply, receiver) = mpsc::sync_channel(1);
        self.send(
            WorkspaceCommand::Pairing(PairingAction {
                service,
                request: PairingRequest::Decide {
                    request_id,
                    approve,
                    reply,
                },
            }),
            "Unable to queue pairing decision",
        )?;
        Ok(receiver)
    }

    pub fn pairing_cancel(&self, service: ServiceId) -> Result<PairingAckReply, String> {
        let (reply, receiver) = mpsc::sync_channel(1);
        self.send(
            WorkspaceCommand::Pairing(PairingAction {
                service,
                request: PairingRequest::Cancel(reply),
            }),
            "Unable to queue pairing cancel",
        )?;
        Ok(receiver)
    }

    pub fn pairing_revoke(
        &self,
        service: ServiceId,
        device_id: String,
    ) -> Result<PairingRevokeReply, String> {
        let (reply, receiver) = mpsc::sync_channel(1);
        self.send(
            WorkspaceCommand::Pairing(PairingAction {
                service,
                request: PairingRequest::Revoke { device_id, reply },
            }),
            "Unable to queue device revocation",
        )?;
        Ok(receiver)
    }

    pub fn transports_get(&self, service: ServiceId) -> Result<HostTransportsGetReply, String> {
        let (reply, receiver) = mpsc::sync_channel(1);
        self.send(
            WorkspaceCommand::Pairing(PairingAction {
                service,
                request: PairingRequest::TransportsGet(reply),
            }),
            "Unable to queue host transports query",
        )?;
        Ok(receiver)
    }

    pub fn transport_direct_set(
        &self,
        service: ServiceId,
        request: WireTransportDirectSet,
    ) -> Result<HostTransportsGetReply, String> {
        let (reply, receiver) = mpsc::sync_channel(1);
        self.send(
            WorkspaceCommand::Pairing(PairingAction {
                service,
                request: PairingRequest::TransportDirectSet { request, reply },
            }),
            "Unable to queue direct transport update",
        )?;
        Ok(receiver)
    }

    pub fn transport_upsert(
        &self,
        service: ServiceId,
        request: WireTransportUpsert,
    ) -> Result<HostTransportUpsertReply, String> {
        let (reply, receiver) = mpsc::sync_channel(1);
        self.send(
            WorkspaceCommand::Pairing(PairingAction {
                service,
                request: PairingRequest::TransportUpsert { request, reply },
            }),
            "Unable to queue transport upsert",
        )?;
        Ok(receiver)
    }

    pub fn transport_update(
        &self,
        service: ServiceId,
        request: WireTransportUpdate,
    ) -> Result<HostTransportsGetReply, String> {
        let (reply, receiver) = mpsc::sync_channel(1);
        self.send(
            WorkspaceCommand::Pairing(PairingAction {
                service,
                request: PairingRequest::TransportUpdate { request, reply },
            }),
            "Unable to queue transport update",
        )?;
        Ok(receiver)
    }

    pub fn transport_remove(
        &self,
        service: ServiceId,
        endpoint_id: String,
    ) -> Result<HostTransportsGetReply, String> {
        let (reply, receiver) = mpsc::sync_channel(1);
        self.send(
            WorkspaceCommand::Pairing(PairingAction {
                service,
                request: PairingRequest::TransportRemove { endpoint_id, reply },
            }),
            "Unable to queue transport removal",
        )?;
        Ok(receiver)
    }

    pub fn host_update_status(&self, service: ServiceId) -> Result<HostUpdateReply, String> {
        let (reply, receiver) = mpsc::sync_channel(1);
        self.send(
            WorkspaceCommand::Pairing(PairingAction {
                service,
                request: PairingRequest::HostUpdateStatus(reply),
            }),
            "Unable to queue host update status query",
        )?;
        Ok(receiver)
    }

    pub fn host_update_check(&self, service: ServiceId) -> Result<HostUpdateReply, String> {
        let (reply, receiver) = mpsc::sync_channel(1);
        self.send(
            WorkspaceCommand::Pairing(PairingAction {
                service,
                request: PairingRequest::HostUpdateCheck(reply),
            }),
            "Unable to queue host update check",
        )?;
        Ok(receiver)
    }

    pub fn host_update_apply(
        &self,
        service: ServiceId,
        request: WireHostUpdateApplyRequest,
    ) -> Result<HostUpdateReply, String> {
        let (reply, receiver) = mpsc::sync_channel(1);
        self.send(
            WorkspaceCommand::Pairing(PairingAction {
                service,
                request: PairingRequest::HostUpdateApply { request, reply },
            }),
            "Unable to queue host upgrade",
        )?;
        Ok(receiver)
    }

    pub fn host_update_set_channel(
        &self,
        service: ServiceId,
        request: WireHostUpdateSetChannelRequest,
    ) -> Result<HostUpdateReply, String> {
        let (reply, receiver) = mpsc::sync_channel(1);
        self.send(
            WorkspaceCommand::Pairing(PairingAction {
                service,
                request: PairingRequest::HostUpdateSetChannel { request, reply },
            }),
            "Unable to queue host update channel switch",
        )?;
        Ok(receiver)
    }

    pub fn host_agents_get(&self, service: ServiceId) -> Result<HostAgentsReply, String> {
        let (reply, receiver) = mpsc::sync_channel(1);
        self.send(
            WorkspaceCommand::HostAgents(HostAgentsAction {
                service,
                request: HostAgentsRequest::Get { reply },
            }),
            "Unable to queue host agents query",
        )?;
        Ok(receiver)
    }

    pub fn host_session_agent_upsert(
        &self,
        service: ServiceId,
        request: WireHostSessionAgentUpsertRequest,
    ) -> Result<HostAgentsReply, String> {
        let (reply, receiver) = mpsc::sync_channel(1);
        self.send(
            WorkspaceCommand::HostAgents(HostAgentsAction {
                service,
                request: HostAgentsRequest::SessionAgentUpsert { request, reply },
            }),
            "Unable to queue session agent update",
        )?;
        Ok(receiver)
    }

    pub fn host_session_agent_remove(
        &self,
        service: ServiceId,
        id: String,
    ) -> Result<HostAgentsReply, String> {
        let (reply, receiver) = mpsc::sync_channel(1);
        self.send(
            WorkspaceCommand::HostAgents(HostAgentsAction {
                service,
                request: HostAgentsRequest::SessionAgentRemove { id, reply },
            }),
            "Unable to queue session agent removal",
        )?;
        Ok(receiver)
    }

    pub fn host_session_agent_probe(
        &self,
        service: ServiceId,
        id: String,
    ) -> Result<HostAgentsReply, String> {
        let (reply, receiver) = mpsc::sync_channel(1);
        self.send(
            WorkspaceCommand::HostAgents(HostAgentsAction {
                service,
                request: HostAgentsRequest::SessionAgentProbe { id, reply },
            }),
            "Unable to queue session agent probe",
        )?;
        Ok(receiver)
    }

    pub fn host_agent_preset_upsert(
        &self,
        service: ServiceId,
        request: WireHostAgentPresetUpsertRequest,
    ) -> Result<HostAgentsReply, String> {
        let (reply, receiver) = mpsc::sync_channel(1);
        self.send(
            WorkspaceCommand::HostAgents(HostAgentsAction {
                service,
                request: HostAgentsRequest::AgentPresetUpsert { request, reply },
            }),
            "Unable to queue agent preset update",
        )?;
        Ok(receiver)
    }

    pub fn host_agent_preset_remove(
        &self,
        service: ServiceId,
        id: String,
    ) -> Result<HostAgentsReply, String> {
        let (reply, receiver) = mpsc::sync_channel(1);
        self.send(
            WorkspaceCommand::HostAgents(HostAgentsAction {
                service,
                request: HostAgentsRequest::AgentPresetRemove { id, reply },
            }),
            "Unable to queue agent preset removal",
        )?;
        Ok(receiver)
    }

    pub fn host_naming_update(
        &self,
        service: ServiceId,
        request: WireHostNamingUpdateRequest,
    ) -> Result<HostAgentsReply, String> {
        let (reply, receiver) = mpsc::sync_channel(1);
        self.send(
            WorkspaceCommand::HostAgents(HostAgentsAction {
                service,
                request: HostAgentsRequest::NamingUpdate { request, reply },
            }),
            "Unable to queue session naming update",
        )?;
        Ok(receiver)
    }

    pub fn host_terminal_agent_upsert(
        &self,
        service: ServiceId,
        request: WireHostTerminalAgentUpsertRequest,
    ) -> Result<HostAgentsReply, String> {
        let (reply, receiver) = mpsc::sync_channel(1);
        self.send(
            WorkspaceCommand::HostAgents(HostAgentsAction {
                service,
                request: HostAgentsRequest::TerminalAgentUpsert { request, reply },
            }),
            "Unable to queue terminal agent update",
        )?;
        Ok(receiver)
    }

    pub fn host_terminal_agent_remove(
        &self,
        service: ServiceId,
        id: String,
    ) -> Result<HostAgentsReply, String> {
        let (reply, receiver) = mpsc::sync_channel(1);
        self.send(
            WorkspaceCommand::HostAgents(HostAgentsAction {
                service,
                request: HostAgentsRequest::TerminalAgentRemove { id, reply },
            }),
            "Unable to queue terminal agent removal",
        )?;
        Ok(receiver)
    }

    pub fn host_terminal_agent_reorder(
        &self,
        service: ServiceId,
        request: WireHostTerminalAgentReorderRequest,
    ) -> Result<HostAgentsReply, String> {
        let (reply, receiver) = mpsc::sync_channel(1);
        self.send(
            WorkspaceCommand::HostAgents(HostAgentsAction {
                service,
                request: HostAgentsRequest::TerminalAgentReorder { request, reply },
            }),
            "Unable to queue terminal agent reorder",
        )?;
        Ok(receiver)
    }

    pub fn host_terminal_agent_probe(
        &self,
        service: ServiceId,
        id: String,
    ) -> Result<HostAgentsReply, String> {
        let (reply, receiver) = mpsc::sync_channel(1);
        self.send(
            WorkspaceCommand::HostAgents(HostAgentsAction {
                service,
                request: HostAgentsRequest::TerminalAgentProbe { id, reply },
            }),
            "Unable to queue terminal agent probe",
        )?;
        Ok(receiver)
    }

    pub fn host_browse_directories(
        &self,
        service: ServiceId,
        query: String,
        limit: u32,
    ) -> Result<HostBrowseReply, String> {
        let (reply, receiver) = mpsc::sync_channel(1);
        self.send(
            WorkspaceCommand::HostPaths(HostPathsAction {
                service,
                request: HostPathsRequest::Browse {
                    query,
                    limit,
                    reply,
                },
            }),
            "Unable to queue directory lookup",
        )?;
        Ok(receiver)
    }

    pub fn host_create_directory(
        &self,
        service: ServiceId,
        parent: String,
        name: String,
    ) -> Result<HostCreateDirReply, String> {
        let (reply, receiver) = mpsc::sync_channel(1);
        self.send(
            WorkspaceCommand::HostPaths(HostPathsAction {
                service,
                request: HostPathsRequest::CreateDirectory {
                    parent,
                    name,
                    reply,
                },
            }),
            "Unable to queue folder creation",
        )?;
        Ok(receiver)
    }

    pub fn host_clone_repository(
        &self,
        service: ServiceId,
        url: String,
        parent: String,
        folder_name: Option<String>,
    ) -> Result<HostCloneRepoReply, String> {
        let (reply, receiver) = mpsc::sync_channel(1);
        self.send(
            WorkspaceCommand::HostPaths(HostPathsAction {
                service,
                request: HostPathsRequest::CloneRepository {
                    url,
                    parent,
                    folder_name,
                    reply,
                },
            }),
            "Unable to queue repository clone",
        )?;
        Ok(receiver)
    }

    pub fn workspace_archive(
        &self,
        request: u64,
        service: ServiceId,
        change: Option<(WorkspaceKey, RegistryVersion, bool)>,
    ) -> Result<(), String> {
        self.send(
            WorkspaceCommand::Archive(ArchiveAction {
                request,
                service,
                change,
                allow_stale_refresh: false,
                reply: None,
            }),
            "Unable to queue workspace archive operation",
        )
    }

    pub fn workspace_archive_with_reply(
        &self,
        request: u64,
        service: ServiceId,
        key: WorkspaceKey,
        version: RegistryVersion,
        archived: bool,
    ) -> Result<Receiver<Result<(), String>>, String> {
        let (reply, receiver) = mpsc::sync_channel(1);
        self.send(
            WorkspaceCommand::Archive(ArchiveAction {
                request,
                service,
                change: Some((key, version, archived)),
                allow_stale_refresh: true,
                reply: Some(reply),
            }),
            "Unable to queue workspace archive operation",
        )?;
        Ok(receiver)
    }

    pub fn rename_workspace(
        &self,
        capture: WorkspaceCapture,
        name: String,
    ) -> Result<RenameTicket<Obs>, String> {
        self.rename_registry(RegistryCapture::Workspace(capture), name)
    }

    pub fn rename_project(
        &self,
        capture: ProjectCapture,
        name: String,
    ) -> Result<RenameTicket<Obs>, String> {
        self.rename_registry(RegistryCapture::Project(capture), name)
    }

    fn rename_registry(
        &self,
        capture: RegistryCapture,
        name: String,
    ) -> Result<RenameTicket<Obs>, String> {
        if self.stop.load(Ordering::Acquire)
            || self.request.load(Ordering::Acquire) != Capture::scope(&capture).0
        {
            return Err("The captured registry observation changed".into());
        }
        let (queued, ticket) = RenameQueue::new(capture, name);
        self.send(
            WorkspaceCommand::Rename(queued),
            "The rename command mailbox is busy or unavailable",
        )?;
        Ok(RenameTicket(ticket))
    }

    pub fn create_workspace(
        &self,
        request: u64,
        service: ServiceId,
        project: ProjectId,
        title: String,
        worktree_base: Option<String>,
    ) -> Result<CreateWorkspaceResult, String> {
        self.create_workspace_with_naming(request, service, project, title, worktree_base, false)
    }

    pub fn create_workspace_with_naming(
        &self,
        request: u64,
        service: ServiceId,
        project: ProjectId,
        title: String,
        worktree_base: Option<String>,
        placeholder_name: bool,
    ) -> Result<CreateWorkspaceResult, String> {
        let result = Arc::new(Mutex::new(None));
        self.send(
            WorkspaceCommand::CreateWorkspace(CreateWorkspaceAction {
                request,
                service,
                project,
                title,
                worktree_base,
                placeholder_name,
                result: result.clone(),
            }),
            "Workspace creation mailbox busy or unavailable",
        )?;
        Ok(result)
    }

    pub fn discover_draft_settings(
        &self,
        backend: BackendId,
        service: ServiceId,
        request: u64,
        project: PathBuf,
        agent: Option<String>,
    ) -> Result<DraftSettingsResult, String> {
        let result = Arc::new(Mutex::new(None));
        self.send(
            WorkspaceCommand::DraftSettings(
                DraftSettings {
                    backend,
                    service,
                    request,
                    project,
                    agent,
                },
                result.clone(),
            ),
            "Draft settings request mailbox busy or unavailable",
        )?;
        Ok(result)
    }

    pub fn draft_worktree(&self, source: WorktreeSource) -> Result<DraftWorktreeReceipt, String> {
        let (reply, receipt) = mpsc::sync_channel(1);
        self.send(
            WorkspaceCommand::DraftWorktree(DraftWorktreeJob { source, reply }),
            "The connection is busy or unavailable",
        )?;
        Ok(receipt)
    }
}

/// Host port implemented by the client worker to execute daemon-bound workspace commands.
pub trait WorkspaceRuntimeHost<Obs: OriginalObservation + 'static> {
    type PreparedRename: PreparedRename<Observation = Obs> + Send + 'static;

    fn is_stopping(&self) -> bool;
    fn current_request(&self) -> u64;
    fn snapshot(&self) -> &Snapshot;
    fn snapshot_mut(&mut self) -> &mut Snapshot;
    fn current_registry(&self, request: u64, service: &ServiceId) -> bool;
    fn refresh_registry(&mut self, request: u64, service: &ServiceId);
    fn remove_project(&mut self, action: RemoveProject, workers: &mut WorkspaceWorkers);
    fn change_host(&mut self, action: HostAction);
    fn local_tls(&self, action: LocalTlsAction);
    fn pairing(&self, action: PairingAction);
    fn host_paths(&self, action: HostPathsAction);
    fn host_agents(&self, action: HostAgentsAction);
    fn workspace_archive(&mut self, action: ArchiveAction, workers: &mut WorkspaceWorkers);
    fn create_workspace(
        &mut self,
        action: &CreateWorkspaceAction,
    ) -> Result<(WorkspaceKey, ProjectId), String>;
    fn read_draft_settings(&mut self, draft: DraftSettings, result: DraftSettingsResult);
    fn draft_worktree(&self, job: DraftWorktreeJob);
    fn prepare_registry_rename(
        &self,
        capture: &RegistryCapture,
        name: &str,
    ) -> Result<Self::PreparedRename, String>;
    fn spawn_rename(&self, future: Pin<Box<dyn Future<Output = ()> + Send>>);
}

pub struct WorkspaceRuntime<Obs: OriginalObservation + 'static> {
    commands: Receiver<WorkspaceCommand<Obs>>,
    renames: WorkspaceRenames<Obs>,
    workers: WorkspaceWorkers,
}

impl<Obs: OriginalObservation + Send + 'static> WorkspaceRuntime<Obs> {
    pub fn install(env: &RuntimeEnv, workers: WorkspaceWorkers) -> (WorkspaceHandle<Obs>, Self) {
        let (commands_tx, commands_rx) = mpsc::sync_channel(32);
        let handle = WorkspaceHandle {
            request: env.request.clone(),
            stop: env.stop.clone(),
            worker_notify: env.worker_notify.clone(),
            commands: commands_tx,
        };
        let runtime = Self {
            commands: commands_rx,
            renames: WorkspaceRenames::default(),
            workers,
        };
        (handle, runtime)
    }

    pub fn workers(&self) -> &WorkspaceWorkers {
        &self.workers
    }

    pub fn workers_mut(&mut self) -> &mut WorkspaceWorkers {
        &mut self.workers
    }

    /// Deliver the catalog change, then poll every worker.
    pub fn tick_workers(
        &mut self,
        catalog: Option<&WorkspaceCatalog>,
        host: &mut dyn WorkerHost,
    ) -> bool {
        if let Some(catalog) = catalog {
            self.workers
                .event(WorkerEvent::CatalogUpdated { catalog }, host);
        }
        self.workers.poll(host)
    }

    pub fn shutdown(&mut self, host: &mut dyn WorkerHost) {
        self.workers.event(WorkerEvent::Shutdown, host);
    }

    pub fn finish(&mut self) {
        self.workers.finish();
    }

    pub fn all_settled(&self) -> bool {
        self.workers.all_settled()
    }

    pub fn next_deadline(&self) -> Option<Instant> {
        self.workers.next_deadline()
    }

    pub fn drain(&mut self, host: &mut impl WorkspaceRuntimeHost<Obs>) -> bool {
        let mut changed = false;
        for _ in 0..16 {
            let Ok(command) = self.commands.try_recv() else {
                break;
            };
            changed = true;
            match command {
                WorkspaceCommand::RemoveProject(action) => {
                    host.remove_project(action, &mut self.workers);
                }
                WorkspaceCommand::ChangeHost(action) => host.change_host(action),
                WorkspaceCommand::LocalTls(action) => host.local_tls(action),
                WorkspaceCommand::Pairing(action) => host.pairing(action),
                WorkspaceCommand::HostPaths(action) => host.host_paths(action),
                WorkspaceCommand::HostAgents(action) => host.host_agents(action),
                WorkspaceCommand::Archive(action) => {
                    host.workspace_archive(action, &mut self.workers);
                }
                WorkspaceCommand::Rename(queued) => self.begin_rename(queued, host),
                WorkspaceCommand::CreateWorkspace(action) => {
                    let created = host.create_workspace(&action);
                    *action.result.lock_or_recover() = Some(created);
                }
                WorkspaceCommand::DraftSettings(draft, result) => {
                    host.read_draft_settings(draft, result);
                }
                WorkspaceCommand::DraftWorktree(job) => host.draft_worktree(job),
            }
        }
        changed
    }

    pub fn begin_rename(
        &mut self,
        queued: RenameQueue<Obs>,
        host: &impl WorkspaceRuntimeHost<Obs>,
    ) {
        let executor = self.renames.begin(
            queued,
            || host.is_stopping(),
            || host.current_request(),
            |capture, name| host.prepare_registry_rename(capture, name),
        );
        if let Some(executor) = executor {
            host.spawn_rename(executor);
        }
    }

    pub fn poll_renames(&mut self, host: &mut impl WorkspaceRuntimeHost<Obs>) -> bool {
        let mut renames = std::mem::take(&mut self.renames);
        let changed = renames.poll(|request, service, publication| match publication {
            Publication::Applied(AppliedRename::Workspace(rename)) => {
                let model = host.snapshot_mut();
                if model.registry_service.as_ref() == Some(service)
                    && let Some(row) = model
                        .workspaces
                        .iter_mut()
                        .find(|row| &row.key == rename.key())
                {
                    rename.patch(
                        model.registry_service.as_ref(),
                        &mut row.title,
                        &mut row.naming,
                    );
                }
                if let Some(daemon) = model
                    .daemons
                    .iter_mut()
                    .find(|daemon| daemon.service.as_ref() == Some(service))
                    && let Some(row) = daemon
                        .workspaces
                        .iter_mut()
                        .find(|row| &row.key == rename.key())
                {
                    rename.patch(daemon.service.as_ref(), &mut row.title, &mut row.naming);
                }
                host.refresh_registry(request, service);
            }
            Publication::Applied(AppliedRename::Project(rename)) => {
                let covered = host.current_registry(request, service) && {
                    let model = host.snapshot();
                    let (projection_service, projects) = if model
                        .registry_service
                        .as_ref()
                        .is_some_and(|s| s.backend == service.backend)
                    {
                        (model.registry_service.as_ref(), model.projects.as_slice())
                    } else if let Some(daemon) = model.daemon_for_backend(&service.backend) {
                        (daemon.service.as_ref(), daemon.projects.as_slice())
                    } else {
                        (None, &[][..])
                    };
                    rename.covered_by(
                        projection_service,
                        projects
                            .iter()
                            .map(|row| (&row.id, row.version.as_ref(), row.title.as_str())),
                    )
                };
                if !covered {
                    host.refresh_registry(request, service);
                }
            }
            Publication::Readback => host.refresh_registry(request, service),
        });
        self.renames = renames;
        changed
    }

    pub fn unresolved(&self) -> impl Iterator<Item = &BackendId> {
        self.renames.unresolved()
    }

    pub fn begin_rename_with<P: PreparedRename<Observation = Obs> + Send + 'static>(
        &mut self,
        queued: RenameQueue<Obs>,
        stopped: impl Fn() -> bool,
        request: impl Fn() -> u64,
        prepare: impl FnOnce(&RegistryCapture, &str) -> Result<P, String>,
    ) -> Option<Pin<Box<dyn Future<Output = ()> + Send>>> {
        self.renames.begin(queued, stopped, request, prepare)
    }

    pub fn refuse_all(&mut self) {
        while let Ok(command) = self.commands.try_recv() {
            match command {
                WorkspaceCommand::CreateWorkspace(action) => {
                    *action.result.lock_or_recover() = Some(Err(
                        "The connection closed before the workspace was created".into(),
                    ));
                }
                WorkspaceCommand::DraftSettings(draft, result) => {
                    *result.lock_or_recover() = Some(draft.receipt(Err(
                        "The connection closed before draft settings were read".into(),
                    )));
                }
                WorkspaceCommand::RemoveProject(_)
                | WorkspaceCommand::ChangeHost(_)
                | WorkspaceCommand::LocalTls(_)
                | WorkspaceCommand::Pairing(_)
                | WorkspaceCommand::HostPaths(_)
                | WorkspaceCommand::HostAgents(_)
                | WorkspaceCommand::Archive(_)
                | WorkspaceCommand::Rename(_)
                | WorkspaceCommand::DraftWorktree(_) => {}
            }
        }
    }
}

#[cfg(test)]
mod tests;
