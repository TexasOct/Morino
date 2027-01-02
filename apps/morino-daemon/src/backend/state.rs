//! Daemon-owned backend state.
//!
//! One process owns the store, the agents and every workspace handle; clients
//! only reference slots by identity. The owner is serialized behind a mutex
//! because its mutating methods borrow it exclusively, while each composed
//! workspace exposes a thread-safe `BackendHandle` for business operations.
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use morino_agent_protocol::process_host::ProcessHost;
use morino_api::{
    BackendError, BackendHandle, ErrorCode, PermissionDecisionOwner, QueueRecoveryOwner, ServiceId,
    SessionCloseOwner, WorkspaceKey, backend::HistoryPageOwner, commands::ReleasePreparation,
    workspace::drafts::WorkspaceProvisioningId,
};
use morino_domain::{
    session::permission::PermissionConsumerGuard,
    workspace::{ProjectId, SyncedTabKey, TerminalAgentKind, WorkspaceTerminalId},
};
use morino_host::{
    LocalBackendOwner, OwnerShutdownPoll, WorkspaceAcquirePoll, WorkspaceAcquireToken,
};
use morino_protocol::BackendInfo;
use morino_store::{
    persistence::FileOperationJournal,
    workspaces::{RegistryAccess, WorkspaceRegistryAdapter},
};
use morino_sync::PoisonExt;
use morino_wire::{
    WIRE_SCHEMA_VERSION,
    catalog::{
        WireBootstrap, WireCapabilities, WireProjectMetadata, WireProjectRegistered,
        WireRegistrySnapshot, WireRetired, WireWorkspaceDefinition, WireWorkspacePoll,
        WireWorkspaceRegistered,
    },
    error::{WireBackendError, WireErrorCode},
    ids::{WireServiceId, WireWorkspaceKey},
    lifecycle::{
        WireCancellation, WirePermissionGrant, WirePermissionReleased, WireProjectAgentSettings,
    },
    pty::{WirePtyAgent, WirePtyMapping, WirePtyOutputAttach, WirePtyOutputGrant, WirePtySize},
    registry::WireCapturedRegistryAuthority,
};
use tokio::sync::{OwnedRwLockReadGuard, RwLock, RwLockReadGuard};

use super::{
    agents_config::AgentsConfigStore,
    files::FileService,
    git::GitService,
    host::lock::StoreLock,
    pty::{AgentLaunch, PtyService},
    surface::SurfaceService,
};
use crate::ipc::control::{
    intent_ledger::{IntentLedger, IntentPrincipal},
    ledger::Ledger,
};

mod archive;
mod checkout;
mod provisioning;
mod removal;
#[cfg(test)]
pub(crate) mod tests;

/// How long a retiring workspace may take to release its handle.
const RETIREMENT_TIMEOUT: Duration = Duration::from_secs(10);
/// Permission interests one connection may retain before backpressure.
const MAX_GRANTS_PER_CONNECTION: usize = 256;
/// Unmatched cancellation records one connection may retain.
const MAX_PENDING_CANCELS_PER_CONNECTION: usize = 64;
/// How long an unmatched cancellation can wait for its operation to begin.
const PENDING_CANCEL_TTL: Duration = Duration::from_secs(30);

/// The single owner of backend execution for this process.
pub struct DaemonState {
    pub(crate) local_tls: Option<crate::local_tls::Control>,
    pub(crate) remote_tls: Option<crate::remote_tls::Control>,
    pub(crate) updater: Option<Arc<crate::updater::HostUpdater>>,
    pub(crate) agents_config: Arc<AgentsConfigStore>,
    info: BackendInfo,
    service: ServiceId,
    capabilities: WireCapabilities,
    owner: Mutex<LocalBackendOwner>,
    workspaces: Mutex<HashMap<WorkspaceKey, WorkspaceSlot>>,
    /// Serializes acquisition publication with captured registry deletion.
    /// Normal admissions try-lock so a draining removal never blocks a caller.
    workspace_admission: Arc<RwLock<()>>,
    #[cfg(test)]
    provisioning_preflight: Mutex<
        Option<
            Arc<
                dyn morino_api::workspace::provisioning::WorkspaceReservationPreflight
                    + Send
                    + Sync,
            >,
        >,
    >,
    tickets: Mutex<HashMap<u64, Ticket>>,
    /// Internal execution interests are not authenticated connection IDs.
    provisioning_holds: Mutex<HashSet<WorkspaceKey>>,
    provisioning_running: AtomicUsize,
    provisioning_executions:
        Mutex<HashMap<WorkspaceProvisioningId, provisioning::execution::Execution>>,
    next_ticket: AtomicU64,
    ledger: Ledger,
    intent_ledger: IntentLedger,
    sync_telemetry: Arc<morino_telemetry::sync::SyncTelemetryCounters>,
    pub(crate) outputs: pty_output::OutputRegistry,
    pub(crate) git: GitService,
    pub(crate) pty: PtyService,
    pub(crate) files: FileService,
    pub(crate) surface: SurfaceService,
    pub(crate) notifications: Arc<morino_host::NotificationService>,
    worktrees_root: PathBuf,
    file_operations: FileOperationJournal,
    stopping: AtomicBool,
    in_flight: AtomicUsize,
    grants: Mutex<HashMap<u64, PermissionGrant>>,
    next_grant: AtomicU64,
    recovery_grants: Mutex<HashMap<u64, RecoveryGrant>>,
    next_recovery_grant: AtomicU64,
    inflight: Mutex<HashMap<(u64, u64), InflightRequest>>,
    history_page_owners: Mutex<HashMap<u64, HistoryPageOwner>>,
    close_owners: Mutex<HashMap<u64, SessionCloseOwner>>,
    origin_capabilities: Mutex<HashMap<u64, (bool, bool)>>,
    origin_wire_schemas: Mutex<HashMap<u64, u32>>,
    origin_devices: Mutex<HashMap<u64, String>>,
    origin_presences: Mutex<HashMap<u64, crate::ipc::streams::presence::OriginPresenceHandle>>,
    // An IPC job may still be in a blocking phase at the shutdown deadline.
    // Keep the store locked for as long as that job owns daemon state.
    store_lock: Option<StoreLock>,
    process_host: Option<Arc<dyn ProcessHost>>,
}

mod file_create;
pub(crate) mod pty_output;
mod recovery;

struct RecoveryGrant {
    origin: u64,
    workspace: WorkspaceKey,
    owner: QueueRecoveryOwner,
}

/// A permission consumer retained for one connected client.
struct PermissionGrant {
    origin: u64,
    workspace: WorkspaceKey,
    owner: PermissionDecisionOwner,
    _guard: PermissionConsumerGuard,
}

/// One accepted request that a client may still cancel or ask about.
struct InflightRequest {
    workspace: Option<WorkspaceKey>,
    api: Option<morino_api::RequestId>,
    cancelled: bool,
    created: Instant,
}

/// A composed workspace and the token that keeps it admitted.
pub struct WorkspaceSlot {
    handle: BackendHandle,
    ticket: u64,
    token: WorkspaceAcquireToken,
    /// Connected clients that still hold this slot, with acquire counts.
    owners: HashMap<u64, usize>,
    release: Option<(ReleasePreparation, bool)>,
    release_revision: u64,
    /// External file effects remain active through journal receipt publication.
    active_file_creates: usize,
}

struct Ticket {
    workspace: WorkspaceKey,
    token: WorkspaceAcquireToken,
    /// Clients that attached before the workspace finished composing.
    owners: HashMap<u64, usize>,
}

fn lease_denied(ticket: u64) -> WireWorkspacePoll {
    WireWorkspacePoll::Failed {
        ticket,
        error: WireBackendError::new(
            WireErrorCode::Denied,
            format!("workspace ticket {ticket} is not leased to this connection"),
        ),
    }
}

impl DaemonState {
    #[cfg(test)]
    pub fn new(
        owner: LocalBackendOwner,
        info: BackendInfo,
        capabilities: WireCapabilities,
        service: ServiceId,
    ) -> Self {
        Self::new_with_container(owner, info, capabilities, service, None)
    }

    pub fn new_with_container(
        owner: LocalBackendOwner,
        info: BackendInfo,
        capabilities: WireCapabilities,
        service: ServiceId,
        container: Option<process_supervisor::container::client::ContainerClient>,
    ) -> Self {
        let worktrees_root = owner.paths().root().join("worktrees");
        let file_operations = FileOperationJournal::new(
            owner.paths().root().join("daemon-file-operations-v1"),
            owner.backend_id().clone(),
        );
        let seed_state = owner.registry().backend_state_snapshot().ok();
        let surface = SurfaceService::open(
            morino_store::persistence::surface_state_path(owner.paths().root()),
            owner.backend_id().clone(),
            seed_state.as_ref(),
        );
        let notifications = morino_host::NotificationService::open(
            service.clone(),
            Some(owner.paths().root().join("notifications")),
        );
        let allow_loopback_push_http =
            std::env::var_os("MORINO_PUSH_ALLOW_LOOPBACK_HTTP").is_some_and(|v| v == "1");
        notifications.set_allow_loopback_push_http(allow_loopback_push_http);
        let push_dispatcher = crate::push::DaemonPushOutbox::start(
            Arc::clone(&notifications),
            crate::push::PushOutboxConfig::default_for_daemon(allow_loopback_push_http),
        );
        notifications.set_push_dispatcher(Some(push_dispatcher));
        let pty = PtyService::with_resume_root_and_container(
            owner.paths().root().join("daemon-pty-resume-v1"),
            container,
        );
        pty.set_surface(surface.clone());
        Self {
            local_tls: None,
            remote_tls: None,
            updater: None,
            agents_config: Arc::new(AgentsConfigStore::in_memory()),
            info,
            service,
            capabilities,
            owner: Mutex::new(owner),
            workspaces: Mutex::new(HashMap::new()),
            workspace_admission: Arc::new(RwLock::new(())),
            #[cfg(test)]
            provisioning_preflight: Mutex::new(None),
            tickets: Mutex::new(HashMap::new()),
            provisioning_holds: Mutex::new(HashSet::new()),
            provisioning_running: AtomicUsize::new(0),
            provisioning_executions: Mutex::new(HashMap::new()),
            next_ticket: AtomicU64::new(0),
            ledger: Ledger::new(),
            intent_ledger: IntentLedger::default(),
            sync_telemetry: Arc::new(morino_telemetry::sync::SyncTelemetryCounters::new()),
            outputs: pty_output::OutputRegistry::default(),
            git: GitService::default(),
            pty,
            files: FileService::default(),
            surface,
            notifications,
            worktrees_root,
            file_operations,
            stopping: AtomicBool::new(false),
            in_flight: AtomicUsize::new(0),
            grants: Mutex::new(HashMap::new()),
            next_grant: AtomicU64::new(0),
            recovery_grants: Mutex::new(HashMap::new()),
            next_recovery_grant: AtomicU64::new(0),
            inflight: Mutex::new(HashMap::new()),
            history_page_owners: Mutex::new(HashMap::new()),
            close_owners: Mutex::new(HashMap::new()),
            origin_capabilities: Mutex::new(HashMap::new()),
            origin_wire_schemas: Mutex::new(HashMap::new()),
            origin_devices: Mutex::new(HashMap::new()),
            origin_presences: Mutex::new(HashMap::new()),
            store_lock: None,
            process_host: None,
        }
    }

    pub(crate) fn with_store_lock(mut self, lock: StoreLock) -> Self {
        self.store_lock = Some(lock);
        self
    }

    pub(crate) fn with_worktrees_root(mut self, root: PathBuf) -> Self {
        self.worktrees_root = root;
        self
    }

    pub(crate) fn worktrees_root(&self) -> &Path {
        &self.worktrees_root
    }

    pub(crate) fn reconcile_surface(&self) -> usize {
        let Ok(backend_state) = self
            .owner
            .lock_or_recover()
            .registry()
            .backend_state_snapshot()
        else {
            return 0;
        };
        let live_terminals = self.pty.live_terminal_ids();
        self.surface.reconcile(
            |ws_id| backend_state.workspaces.contains_key(ws_id),
            |ws_id, record| match &record.key {
                SyncedTabKey::Session { session } => {
                    backend_state.open_sessions.contains(session)
                        && backend_state.session_owner(session) == Some(ws_id)
                }
                SyncedTabKey::Terminal { terminal } => {
                    live_terminals.contains(&(ws_id.clone(), terminal.clone()))
                }
                SyncedTabKey::File { .. } | SyncedTabKey::Git | SyncedTabKey::Browser { .. } => {
                    true
                }
            },
        )
    }

    pub(crate) fn with_process_host(mut self, process_host: Option<Arc<dyn ProcessHost>>) -> Self {
        self.process_host = process_host;
        self
    }

    #[cfg(test)]
    pub(crate) fn set_provisioning_preflight(
        &self,
        preflight: Arc<
            dyn morino_api::workspace::provisioning::WorkspaceReservationPreflight + Send + Sync,
        >,
    ) {
        *self.provisioning_preflight.lock_or_recover() = Some(preflight);
    }

    #[cfg(test)]
    pub(crate) fn replace_workspace_handle(&self, key: &WorkspaceKey, handle: BackendHandle) {
        self.workspaces
            .lock_or_recover()
            .get_mut(key)
            .unwrap()
            .handle = handle;
    }

    pub fn info(&self) -> &BackendInfo {
        &self.info
    }

    pub(crate) fn backend_id(&self) -> morino_api::BackendId {
        self.service.backend.clone()
    }

    pub(crate) fn acquire_internal_handle(
        &self,
        workspace: &WorkspaceKey,
        timeout: Duration,
    ) -> Result<BackendHandle, WireBackendError> {
        let deadline = Instant::now() + timeout;
        let mut poll = self.acquire_interest(None, workspace);
        loop {
            match poll {
                WireWorkspacePoll::Ready { .. } => {
                    if self.stopping.load(Ordering::Acquire) {
                        return Err(WireBackendError::new(
                            WireErrorCode::Closed,
                            "daemon is stopping",
                        ));
                    }
                    let slots = self.workspaces.lock_or_recover();
                    return slots
                        .get(workspace)
                        .map(|slot| slot.handle.clone())
                        .ok_or_else(|| {
                            WireBackendError::new(
                                WireErrorCode::NotOpen,
                                "workspace disappeared after acquisition",
                            )
                        });
                }
                WireWorkspacePoll::Pending { ticket } if Instant::now() < deadline => {
                    if self.stopping.load(Ordering::Acquire) {
                        return Err(WireBackendError::new(
                            WireErrorCode::Closed,
                            "daemon is stopping",
                        ));
                    }
                    thread::sleep(Duration::from_millis(5));
                    poll = self.poll_admitted(None, ticket);
                }
                WireWorkspacePoll::Pending { .. } => {
                    return Err(WireBackendError::new(
                        WireErrorCode::DeadlineExceeded,
                        "workspace acquisition timed out",
                    ));
                }
                WireWorkspacePoll::Failed { error, .. } => return Err(error),
            }
        }
    }

    pub fn bootstrap(&self) -> WireBootstrap {
        WireBootstrap {
            schema: WIRE_SCHEMA_VERSION,
            service: WireServiceId::from(&self.service),
            capabilities: self.capabilities.clone(),
            can_manage_host: false,
            can_manage_pairing: false,
            route_revision: 0,
            host_info: self
                .updater
                .as_ref()
                .map(|u| u.host_app_info())
                .unwrap_or_default(),
        }
    }

    pub(crate) fn register_origin_capabilities(
        &self,
        origin: u64,
        can_manage_host: bool,
        can_manage_pairing: bool,
    ) {
        self.origin_capabilities
            .lock_or_recover()
            .insert(origin, (can_manage_host, can_manage_pairing));
    }

    pub(crate) fn register_origin_wire_schema(&self, origin: u64, wire_schema: u32) {
        self.origin_wire_schemas
            .lock_or_recover()
            .insert(origin, wire_schema);
    }

    pub(crate) fn origin_wire_schema(&self, origin: u64) -> Option<u32> {
        self.origin_wire_schemas
            .lock_or_recover()
            .get(&origin)
            .copied()
    }

    pub(crate) fn register_origin_device(&self, origin: u64, device_id: String) {
        self.origin_devices
            .lock_or_recover()
            .insert(origin, device_id);
    }

    pub(crate) fn paired_device_id(&self, origin: u64) -> Option<String> {
        self.origin_devices.lock_or_recover().get(&origin).cloned()
    }

    pub(crate) fn register_origin_presence(
        &self,
        origin: u64,
    ) -> crate::ipc::streams::presence::OriginPresenceHandle {
        let handle = crate::ipc::streams::presence::OriginPresenceHandle::new_active();
        self.origin_presences
            .lock_or_recover()
            .insert(origin, handle.clone());
        handle
    }

    pub(crate) fn origin_presence(
        &self,
        origin: u64,
    ) -> crate::ipc::streams::presence::OriginPresenceHandle {
        self.origin_presences
            .lock_or_recover()
            .get(&origin)
            .cloned()
            .unwrap_or_default()
    }

    pub(crate) fn set_origin_presence(
        &self,
        origin: u64,
        presence: morino_wire::lifecycle::WireClientPresence,
    ) -> Duration {
        let handle = self
            .origin_presences
            .lock_or_recover()
            .entry(origin)
            .or_default()
            .clone();
        handle.set(presence);
        handle.coalesce_window()
    }

    pub(crate) fn bootstrap_for_origin(&self, origin: u64) -> WireBootstrap {
        let (can_manage_host, can_manage_pairing) = self
            .origin_capabilities
            .lock_or_recover()
            .get(&origin)
            .copied()
            .unwrap_or((false, false));
        let route_revision = if self.paired_device_id(origin).is_some() {
            self.remote_tls
                .as_ref()
                .map(|ctrl| ctrl.current_route_revision())
                .unwrap_or(0)
        } else {
            0
        };
        let host_info = self
            .updater
            .as_ref()
            .map(|u| u.host_app_info())
            .unwrap_or_default();
        WireBootstrap {
            schema: self
                .origin_wire_schema(origin)
                .unwrap_or(WIRE_SCHEMA_VERSION),
            service: WireServiceId::from(&self.service),
            capabilities: self.capabilities.clone(),
            can_manage_host,
            can_manage_pairing,
            route_revision,
            host_info,
        }
    }

    pub fn ledger(&self) -> &Ledger {
        &self.ledger
    }

    pub(crate) fn intent_ledger(&self) -> &IntentLedger {
        &self.intent_ledger
    }

    pub(crate) fn sync_telemetry(&self) -> &Arc<morino_telemetry::sync::SyncTelemetryCounters> {
        &self.sync_telemetry
    }

    pub(crate) fn origin_principal(&self, origin: u64) -> IntentPrincipal {
        if let Some(device_id) = self.paired_device_id(origin) {
            IntentPrincipal::PairedDevice(device_id)
        } else if self
            .origin_capabilities
            .lock_or_recover()
            .get(&origin)
            .is_some_and(|(can_manage_host, _)| *can_manage_host)
        {
            IntentPrincipal::Local
        } else {
            IntentPrincipal::Unauthenticated
        }
    }

    /// Retain a workspace slot, or attach to the one already retained.
    pub fn acquire(&self, origin: u64, workspace: &WorkspaceKey) -> WireWorkspacePoll {
        self.acquire_interest(Some(origin), workspace)
    }

    /// None is the internal provisioning hold, never a fabricated client ID.
    fn acquire_interest(&self, origin: Option<u64>, workspace: &WorkspaceKey) -> WireWorkspacePoll {
        let Ok(_admission) = self.workspace_admission.try_read() else {
            return WireWorkspacePoll::Failed {
                ticket: 0,
                error: WireBackendError::new(
                    WireErrorCode::Busy,
                    "workspace acquisition is fenced by registry removal",
                ),
            };
        };
        let wire_workspace = WireWorkspaceKey::from(workspace);
        // Acquisition lookup and ticket publication share the same lock order
        // as promotion. No caller can miss both sides of that transition.
        let mut workspaces = self.workspaces.lock_or_recover();
        // Teardown unregisters the origin before taking the workspace lock.
        // A queued request can reach this point after the connection closes.
        if origin.is_some_and(|origin| !self.close_owners.lock_or_recover().contains_key(&origin)) {
            return WireWorkspacePoll::Failed {
                ticket: 0,
                error: WireBackendError::new(WireErrorCode::Closed, "workspace connection closed"),
            };
        }
        if let Some(slot) = workspaces.get_mut(workspace) {
            if let Some(origin) = origin {
                *slot.owners.entry(origin).or_insert(0) += 1;
            }
            return WireWorkspacePoll::Ready {
                ticket: slot.ticket,
                service: WireServiceId::from(&slot.handle.identity()),
                workspace: wire_workspace,
            };
        }
        let mut tickets = self.tickets.lock_or_recover();
        if let Some((ticket, entry)) = tickets
            .iter_mut()
            .find(|(_, ticket)| &ticket.workspace == workspace)
        {
            if let Some(origin) = origin {
                *entry.owners.entry(origin).or_insert(0) += 1;
            }
            return WireWorkspacePoll::Pending { ticket: *ticket };
        }
        let acquired = {
            let mut owner = self.owner.lock_or_recover();
            owner.try_acquire_workspace(workspace.clone())
        };
        match acquired {
            Ok(Some(token)) => {
                let ticket = self.next_ticket.fetch_add(1, Ordering::Relaxed) + 1;
                tickets.insert(
                    ticket,
                    Ticket {
                        workspace: workspace.clone(),
                        token,
                        owners: origin.into_iter().map(|origin| (origin, 1)).collect(),
                    },
                );
                drop(tickets);
                drop(workspaces);
                self.poll_admitted(origin, ticket)
            }
            Ok(None) => WireWorkspacePoll::Failed {
                ticket: 0,
                error: WireBackendError::new(
                    WireErrorCode::Busy,
                    "the workspace registry is contended; retry acquisition",
                ),
            },
            Err(error) => WireWorkspacePoll::Failed {
                ticket: 0,
                error: WireBackendError::from(&error),
            },
        }
    }

    /// Advance one retained acquisition.
    pub fn poll(&self, origin: u64, ticket: u64) -> WireWorkspacePoll {
        let Ok(_admission) = self.workspace_admission.try_read() else {
            return WireWorkspacePoll::Failed {
                ticket,
                error: WireBackendError::new(
                    WireErrorCode::Busy,
                    "workspace publication is fenced by registry removal",
                ),
            };
        };
        self.poll_admitted(Some(origin), ticket)
    }

    fn poll_admitted(&self, origin: Option<u64>, ticket: u64) -> WireWorkspacePoll {
        let workspaces = self.workspaces.lock_or_recover();
        let tickets = self.tickets.lock_or_recover();
        let found = tickets.get(&ticket).map(|entry| {
            (
                entry.workspace.clone(),
                entry.token.clone(),
                origin.is_none_or(|origin| entry.owners.contains_key(&origin)),
            )
        });
        let (workspace, token, owned) = match found {
            Some(found) => found,
            None => {
                // A concurrent first acquisition shares one pending ticket.
                // The first poll promotes it to a slot; later polls of that
                // same ticket observe the already-composed slot instead of
                // being told the ticket vanished.
                let ready = workspaces
                    .iter()
                    .find(|(_, slot)| slot.ticket == ticket)
                    .map(|(workspace, slot)| {
                        (
                            workspace.clone(),
                            WireServiceId::from(&slot.handle.identity()),
                            origin.is_none_or(|origin| slot.owners.contains_key(&origin)),
                        )
                    });
                return match ready {
                    Some((workspace, service, true)) => WireWorkspacePoll::Ready {
                        ticket,
                        service,
                        workspace: WireWorkspaceKey::from(&workspace),
                    },
                    Some((_, _, false)) => lease_denied(ticket),
                    None => WireWorkspacePoll::Failed {
                        ticket,
                        error: WireBackendError::new(
                            WireErrorCode::NotFound,
                            format!("workspace ticket {ticket} is not retained"),
                        ),
                    },
                };
            }
        };
        if !owned {
            return lease_denied(ticket);
        }
        drop(tickets);
        drop(workspaces);
        let polled = {
            let mut owner = self.owner.lock_or_recover();
            owner.poll_workspace(&token)
        };
        match polled {
            Ok(WorkspaceAcquirePoll::Pending) => WireWorkspacePoll::Pending { ticket },
            Ok(WorkspaceAcquirePoll::Ready { binding, handle }) => {
                let service = match binding.service() {
                    Some(service) => service.clone(),
                    None => {
                        self.tickets.lock_or_recover().remove(&ticket);
                        return WireWorkspacePoll::Failed {
                            ticket,
                            error: WireBackendError::new(
                                WireErrorCode::SynchronizationFailed,
                                "a composed workspace reported no service identity",
                            ),
                        };
                    }
                };
                let mut promoted = false;
                let allowed = {
                    let mut workspaces = self.workspaces.lock_or_recover();
                    let mut tickets = self.tickets.lock_or_recover();
                    if let Some(slot) = workspaces.get(&workspace) {
                        if slot.ticket != ticket {
                            return lease_denied(ticket);
                        }
                        // A second poll observes the first promotion, without
                        // replacing its owners or restoring a withdrawn origin.
                    } else if let Some(entry) = tickets.remove(&ticket) {
                        workspaces.insert(
                            workspace.clone(),
                            WorkspaceSlot {
                                handle,
                                ticket,
                                token,
                                owners: entry.owners,
                                release: None,
                                release_revision: 0,
                                active_file_creates: 0,
                            },
                        );
                        promoted = true;
                    } else {
                        return lease_denied(ticket);
                    }
                    origin.is_none_or(|origin| workspaces[&workspace].owners.contains_key(&origin))
                };
                if promoted {
                    self.pty.rebind_adopted_workspace(&workspace, &service);
                }
                if !allowed {
                    return lease_denied(ticket);
                }
                WireWorkspacePoll::Ready {
                    ticket,
                    service: WireServiceId::from(&service),
                    workspace: WireWorkspaceKey::from(&workspace),
                }
            }
            Ok(WorkspaceAcquirePoll::Failed(error)) | Err(error) => {
                self.tickets.lock_or_recover().remove(&ticket);
                WireWorkspacePoll::Failed {
                    ticket,
                    error: WireBackendError::from(&error),
                }
            }
        }
    }

    /// Register a project root before a client can resolve a workspace.
    ///
    /// Registry mutation belongs to the process that owns the store, so the
    /// daemon writes it here instead of asking a workspace backend that does
    /// not exist yet.
    pub(crate) fn data_root(&self) -> PathBuf {
        self.owner.lock_or_recover().paths().root().to_path_buf()
    }

    pub fn register_project(
        &self,
        root: &Path,
        display_name: String,
        description: Option<String>,
    ) -> Result<WireProjectRegistered, WireBackendError> {
        let project = super::files::validate(root)?;
        let _admission = self.workspace_operation()?;
        let owner = self.owner.lock_or_recover();
        let result = owner
            .registry()
            .register_project(
                project.id.as_path().to_path_buf(),
                display_name,
                description,
            )
            .map_err(|error| WireBackendError::from(&error))?;
        match result {
            morino_api::CommandResult::ProjectRegistered(project) => Ok(WireProjectRegistered {
                project: WireProjectMetadata::from(&project),
            }),
            other => Err(WireBackendError::unsupported(format!(
                "registration answered {other:?}"
            ))),
        }
    }

    /// Register the first workspace of an already registered project.
    pub fn register_workspace_with_naming(
        &self,
        definition: &WireWorkspaceDefinition,
        placeholder_name: bool,
    ) -> Result<WireWorkspaceRegistered, WireBackendError> {
        let _admission = self.workspace_operation()?;
        let owner = self.owner.lock_or_recover();
        let result = owner
            .registry()
            .register_workspace_with_naming(definition.to_api()?, placeholder_name)
            .map_err(|error| WireBackendError::from(&error))?;
        match result {
            morino_api::CommandResult::WorkspaceRegistered(key) => Ok(WireWorkspaceRegistered {
                workspace: WireWorkspaceKey::from(&key),
            }),
            other => Err(WireBackendError::unsupported(format!(
                "registration answered {other:?}"
            ))),
        }
    }

    /// Resolve a registered project root to the workspace identity clients
    /// address. Registration is the client's decision; resolution only reads.
    pub fn resolve(&self, root: &Path) -> Result<WireWorkspaceDefinition, WireBackendError> {
        let owner = self.owner.lock_or_recover();
        let registry = owner.registry();
        let snapshot = match registry
            .try_snapshot()
            .map_err(|error| WireBackendError::from(&error))?
        {
            RegistryAccess::Ready(snapshot) => snapshot,
            RegistryAccess::WouldBlock => {
                return Err(WireBackendError::new(
                    WireErrorCode::Busy,
                    "the workspace registry is contended; retry resolution",
                ));
            }
        };
        let normalized = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        snapshot
            .workspaces
            .iter()
            .find(|workspace| {
                snapshot.projects.iter().any(|project| {
                    project.id == workspace.project_id && workspace.root() == normalized
                })
            })
            .map(WireWorkspaceDefinition::from)
            .ok_or_else(|| {
                WireBackendError::new(
                    WireErrorCode::NotFound,
                    format!(
                        "no workspace is registered for {}; register the project first",
                        normalized.display()
                    ),
                )
            })
    }

    /// Resolve filesystem authority before opening a path, never for resource
    /// polling/cleanup. Registry Busy is a read contention, not an admitted I/O
    /// operation: retry only this read, with a bounded deadline.
    pub(crate) fn file_workspace_root(
        &self,
        workspace: &WorkspaceKey,
    ) -> Result<PathBuf, WireBackendError> {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            match self
                .registry_snapshot()
                .and_then(|snapshot| snapshot.to_api())
            {
                Ok(snapshot) => {
                    return snapshot
                        .workspaces
                        .iter()
                        .find(|definition| definition.id == workspace.workspace)
                        .map(|definition| definition.root().to_path_buf())
                        .ok_or_else(|| {
                            WireBackendError::new(WireErrorCode::NotFound, "workspace disappeared")
                        });
                }
                Err(error)
                    if matches!(error.code, WireErrorCode::Busy) && Instant::now() < deadline =>
                {
                    std::thread::sleep(Duration::from_millis(2));
                }
                Err(error) => return Err(error),
            }
        }
    }

    /// Capture read access for a connection-level observer without acquiring a workspace.
    pub(crate) fn member_registry(&self) -> WorkspaceRegistryAdapter {
        self.owner.lock_or_recover().registry()
    }

    pub(crate) fn resident_sources(&self) -> HashMap<WorkspaceKey, BackendHandle> {
        self.workspaces
            .lock_or_recover()
            .iter()
            .filter(|(_, slot)| slot.release.is_none())
            .map(|(key, slot)| (key.clone(), slot.handle.clone()))
            .collect()
    }

    /// Read the registry without composition; used before a workspace exists.
    pub fn registry_snapshot(&self) -> Result<WireRegistrySnapshot, WireBackendError> {
        let owner = self.owner.lock_or_recover();
        match owner
            .registry()
            .try_snapshot()
            .map_err(|error| WireBackendError::from(&error))?
        {
            RegistryAccess::Ready(snapshot) => Ok(WireRegistrySnapshot::from(&snapshot)),
            RegistryAccess::WouldBlock => Err(WireBackendError::new(
                WireErrorCode::Busy,
                "the workspace registry is contended; retry",
            )),
        }
    }

    pub fn registry_authority(&self) -> Result<WireCapturedRegistryAuthority, WireBackendError> {
        let registry = self.owner.lock_or_recover().registry();
        registry
            .capture_release_authority()
            .map(|authority| WireCapturedRegistryAuthority::from(&authority))
            .map_err(|error| WireBackendError::from(&error))
    }

    /// Preselection registry mutations use the same daemon-owned authority as
    /// scoped commands. Runtime/session commands never enter this boundary.
    pub fn registry_command(
        &self,
        command: morino_api::Command,
    ) -> Result<morino_api::CommandResult, WireBackendError> {
        use morino_api::{Command, CommandResult};
        // Resolve chosen roots on this process before taking the registry lock.
        let command = match command {
            Command::RegisterProject {
                root,
                display_name,
                description,
            } => Command::RegisterProject {
                root: super::files::validate(&root)?.id.as_path().to_path_buf(),
                display_name,
                description,
            },
            other => other,
        };
        let _admission = self.workspace_operation()?;
        let owner = self.owner.lock_or_recover();
        let registry = owner.registry();
        let result = match command {
            Command::RegisterProject {
                root,
                display_name,
                description,
            } => registry.register_project(root, display_name, description),
            Command::UpdateProject { project } => registry.update_project(project),
            Command::RenameProject {
                backend,
                project,
                expected_generation,
                expected_revision,
                name,
            } => {
                if &backend != owner.backend_id() {
                    return Err(WireBackendError::from(&BackendError::new(
                        ErrorCode::WrongBackend,
                        "project belongs to another backend",
                    )));
                }
                registry
                    .rename_project(&project, &expected_generation, expected_revision, name)
                    .map(|(name, revision)| CommandResult::ProjectRenamed {
                        backend,
                        project,
                        generation: expected_generation,
                        revision,
                        name,
                    })
            }
            Command::RegisterWorkspace { definition } => {
                if definition.checkout.is_some() {
                    return Err(WireBackendError::invalid(
                        "Only the daemon can assign a workspace checkout",
                    ));
                }
                registry.register_workspace(definition)
            }
            Command::UpdateWorkspace { definition } => registry.update_workspace(definition),
            Command::RenameWorkspace {
                workspace,
                expected_revision,
                name,
            } => {
                if &workspace.backend != owner.backend_id() {
                    return Err(WireBackendError::from(&BackendError::new(
                        ErrorCode::WrongBackend,
                        "workspace belongs to another backend",
                    )));
                }
                registry.rename_workspace(&workspace.workspace, expected_revision, name)
            }
            Command::FlushPersistence => registry
                .flush()
                .map(|revision| CommandResult::Applied { revision }),
            // Removal requires the captured prepare/retire/client-ack protocol,
            // never an unfenced preselection shortcut.
            _ => {
                return Err(WireBackendError::unsupported(
                    "not a preselection registry command",
                ));
            }
        };
        result.map_err(|error| WireBackendError::from(&error))
    }

    /// Read the agent settings of a registered project.
    pub fn project_settings(
        &self,
        project: &Path,
        agent: Option<String>,
    ) -> Result<WireProjectAgentSettings, WireBackendError> {
        let project = ProjectId::from_persisted_path(project)
            .map_err(|error| WireBackendError::invalid(format!("project root: {error}")))?;
        let reader = {
            let owner = self.owner.lock_or_recover();
            owner.project_agent_settings_reader()
        };
        reader(project, agent)
            .map(|settings| WireProjectAgentSettings::from(&settings))
            .map_err(|detail| WireBackendError::new(WireErrorCode::Rejected, detail))
    }

    /// Choose the agent a project uses without acquiring its workspace.
    pub fn select_project_agent(
        &self,
        project: &Path,
        agent: String,
    ) -> Result<(), WireBackendError> {
        let project = ProjectId::from_persisted_path(project)
            .map_err(|error| WireBackendError::invalid(format!("project root: {error}")))?;
        let select = {
            let owner = self.owner.lock_or_recover();
            owner.project_agent_selection()
        };
        select(project, agent)
            .map_err(|detail| WireBackendError::new(WireErrorCode::Rejected, detail))
    }

    /// Release a workspace; accepted work drains before the slot disappears.
    /// Release an observation lease. A workspace runtime is owned by the daemon,
    /// not by the set of currently connected views. Only explicit retirement or
    /// daemon shutdown may drain it.
    pub fn release(
        &self,
        origin: u64,
        workspace: &WorkspaceKey,
    ) -> Result<WireRetired, WireBackendError> {
        let mut workspaces = self.workspaces.lock_or_recover();
        let slot = workspaces.get_mut(workspace).ok_or_else(|| {
            WireBackendError::new(WireErrorCode::NotOpen, "workspace is not acquired")
        })?;
        let references = slot.owners.get_mut(&origin).ok_or_else(|| {
            WireBackendError::new(
                WireErrorCode::Denied,
                "workspace is not leased to this connection",
            )
        })?;
        *references -= 1;
        if *references == 0 {
            slot.owners.remove(&origin);
            self.files.release_scope(origin, workspace);
            self.outputs.release_scope(origin, workspace);
        }
        Ok(WireRetired {
            workspace: WireWorkspaceKey::from(workspace),
        })
    }

    pub fn retire(
        &self,
        origin: u64,
        workspace: &WorkspaceKey,
    ) -> Result<WireRetired, WireBackendError> {
        let _admission = self.workspace_operation()?;
        let mut workspaces = self.workspaces.lock_or_recover();
        if self
            .provisioning_holds
            .lock_or_recover()
            .contains(workspace)
        {
            return Err(WireBackendError::new(
                WireErrorCode::Busy,
                "workspace provisioning still owns its original operation",
            ));
        }
        match workspaces.get_mut(workspace) {
            Some(slot) => match (slot.owners.len(), slot.owners.get_mut(&origin)) {
                (_, Some(count)) if *count > 1 => {
                    *count -= 1;
                    return Ok(WireRetired {
                        workspace: WireWorkspaceKey::from(workspace),
                    });
                }
                (owners, Some(_)) if owners > 1 => {
                    // Other clients still observe this workspace. Dropping this
                    // client's last reference must not begin a shared retirement.
                    slot.owners.remove(&origin);
                    self.files.release_scope(origin, workspace);
                    self.outputs.release_scope(origin, workspace);
                    return Ok(WireRetired {
                        workspace: WireWorkspaceKey::from(workspace),
                    });
                }
                (_, Some(_)) => {}
                (_, None) => {
                    return Err(WireBackendError::new(
                        WireErrorCode::Denied,
                        format!(
                            "workspace {} is not leased to this connection",
                            workspace.workspace.as_str()
                        ),
                    ));
                }
            },
            None => {
                return Err(WireBackendError::new(
                    WireErrorCode::NotOpen,
                    format!("workspace {} is not acquired", workspace.workspace.as_str()),
                ));
            }
        }
        if workspaces
            .get(workspace)
            .is_some_and(|slot| slot.active_file_creates != 0)
        {
            return Err(WireBackendError::new(
                WireErrorCode::Busy,
                "workspace file mutation has not settled",
            ));
        }
        // Begin retirement while the slot still owns its lease. If admission
        // fails, the slot and the closing connection's lease must survive so a
        // later retry can still retire it.
        {
            let slot = workspaces.get(workspace).expect("slot checked above");
            let mut owner = self.owner.lock_or_recover();
            owner
                .begin_workspace_retirement(&slot.token, Instant::now() + RETIREMENT_TIMEOUT)
                .map_err(|error| WireBackendError::from(&error))?;
        }
        let slot = {
            let slot = workspaces.get_mut(workspace).expect("slot checked above");
            slot.owners.remove(&origin);
            workspaces.remove(workspace).expect("slot checked above")
        };
        self.outputs.retire(workspace);
        drop(workspaces);
        self.git.retire(workspace);
        self.pty.retire(workspace);
        self.files.retire(workspace);
        // Retiring work can take seconds. Never hold the single owner mutex
        // while waiting: registry reads and unrelated acquisitions must stay
        // responsive while one workspace drains.
        let deadline = Instant::now() + RETIREMENT_TIMEOUT;
        loop {
            let polled = {
                let mut owner = self.owner.lock_or_recover();
                owner.poll_workspace_retirement(&slot.token)
            };
            match polled {
                Ok(OwnerShutdownPoll::Complete) => break,
                Ok(OwnerShutdownPoll::Pending) if Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(5));
                }
                Ok(OwnerShutdownPoll::Pending) => {
                    return Err(WireBackendError::new(
                        WireErrorCode::DeadlineExceeded,
                        "the workspace did not retire within its deadline",
                    ));
                }
                Ok(OwnerShutdownPoll::Failed(error)) => {
                    return Err(WireBackendError::from(&error));
                }
                Err(error) => return Err(WireBackendError::from(&error)),
            }
        }
        Ok(WireRetired {
            workspace: WireWorkspaceKey::from(workspace),
        })
    }

    /// Keep an admitted mutation inside the original registry generation until
    /// its receipt settles. Removal uses an exclusive, nonblocking fence.
    pub(crate) fn workspace_operation(&self) -> Result<RwLockReadGuard<'_, ()>, WireBackendError> {
        self.workspace_admission
            .try_read()
            .map_err(|_| workspace_fenced())
    }

    /// Hold the same nonblocking fence across an asynchronous command receipt.
    pub(crate) fn owned_workspace_operation(
        &self,
    ) -> Result<OwnedRwLockReadGuard<()>, WireBackendError> {
        self.workspace_admission
            .clone()
            .try_read_owned()
            .map_err(|_| workspace_fenced())
    }

    /// Resolve the handle a business operation runs against.
    pub fn handle(
        &self,
        origin: u64,
        workspace: &WorkspaceKey,
    ) -> Result<BackendHandle, WireBackendError> {
        let workspaces = self.workspaces.lock_or_recover();
        match workspaces.get(workspace) {
            Some(slot) if slot.owners.contains_key(&origin) => {
                self.files.acquire_scope(origin, workspace);
                Ok(slot.handle.clone())
            }
            Some(_) => Err(WireBackendError::new(
                WireErrorCode::Denied,
                format!(
                    "workspace {} is not leased to this connection",
                    workspace.workspace.as_str()
                ),
            )),
            None => Err(WireBackendError::new(
                WireErrorCode::NotOpen,
                format!(
                    "workspace {} is not acquired; call workspace.acquire first",
                    workspace.workspace.as_str()
                ),
            )),
        }
    }

    /// Read-only lease check: no workspace acquisition or file scope creation.
    pub(crate) fn with_leased_workspace<T>(
        &self,
        origin: u64,
        workspace: &WorkspaceKey,
        read: impl FnOnce(&BackendHandle) -> Result<T, WireBackendError>,
    ) -> Result<T, WireBackendError> {
        let slots = self.workspaces.try_lock().map_err(|_| {
            WireBackendError::new(
                WireErrorCode::Busy,
                "workspace lease is temporarily unavailable",
            )
        })?;
        let slot = slots
            .get(workspace)
            .filter(|slot| slot.release.is_none() && slot.owners.contains_key(&origin))
            .ok_or_else(|| {
                WireBackendError::new(
                    WireErrorCode::Denied,
                    "workspace is not leased to this connection",
                )
            })?;
        read(&slot.handle)
    }

    /// Capture or revalidate the exact leased workspace incarnation without
    /// creating a file observer or retaining another workspace reference.
    pub(crate) fn with_detail_source<T>(
        &self,
        origin: u64,
        workspace: &WorkspaceKey,
        expected: Option<u64>,
        use_grant: impl FnOnce(&BackendHandle, u64) -> Result<T, WireBackendError>,
    ) -> Result<T, WireBackendError> {
        let slots = if expected.is_some() {
            // Observation delivery revalidates on the reactor. A concurrent
            // retirement can hold this lock while it admits owner work.
            self.workspaces.try_lock().map_err(|_| {
                WireBackendError::new(WireErrorCode::Busy, "workspace detail lease is contended")
            })?
        } else {
            self.workspaces.lock_or_recover()
        };
        let slot = slots
            .get(workspace)
            .filter(|slot| slot.release.is_none() && slot.owners.contains_key(&origin))
            .ok_or_else(|| {
                WireBackendError::new(WireErrorCode::Denied, "workspace is not leased for detail")
            })?;
        // The scope serial is allocated on first use and revoked synchronously
        // with the last lease reference (even when the service remains resident).
        if expected.is_none() {
            self.files.acquire_scope(origin, workspace);
        }
        let generation = self
            .files
            .scope_generation(origin, workspace)
            .filter(|generation| expected.is_none_or(|expected| *generation == expected))
            .ok_or_else(|| {
                WireBackendError::new(WireErrorCode::Denied, "workspace detail grant was revoked")
            })?;
        use_grant(&slot.handle, generation)
    }

    /// PTY admission and workspace retirement share the slot lock. This only
    /// publishes a bounded worker; spawning and all child I/O run off-lock.
    pub(crate) fn open_pty(
        &self,
        origin: u64,
        workspace: WorkspaceKey,
        root: PathBuf,
        size: WirePtySize,
        identity: Option<String>,
        (agent, resume_only): (Option<WirePtyAgent>, bool),
    ) -> Result<WirePtyMapping, WireBackendError> {
        let _admission = self.workspace_operation()?;
        let workspaces = self.workspaces.lock_or_recover();
        let slot = workspaces.get(&workspace).ok_or_else(|| {
            WireBackendError::new(
                WireErrorCode::NotOpen,
                "PTY workspace is no longer acquired",
            )
        })?;
        if !slot.owners.contains_key(&origin) {
            return Err(WireBackendError::new(
                WireErrorCode::Denied,
                "PTY workspace is not leased to this connection",
            ));
        }
        if let Some(request) = &agent {
            request.validate()?;
        }
        let admission = self
            .owner
            .lock_or_recover()
            .terminal_agent_admission(&slot.token)
            .map_err(|error| WireBackendError::from(&error))?;
        let agent = AgentLaunch {
            request: agent,
            resume_only,
            admission,
        };
        let service = slot.handle.identity();
        let agent_kind = agent
            .request
            .as_ref()
            .map(|req| TerminalAgentKind::from(req.kind));
        let launch_overrides =
            agent_kind.and_then(|kind| self.agents_config.terminal_launch_overrides(kind));
        let id = self.pty.open_for_origin(
            workspace.clone(),
            service.clone(),
            root,
            size,
            identity.clone(),
            agent,
            Some(origin),
            launch_overrides,
        )?;
        if let Some(raw_id) = &identity
            && let Ok(term_id) = WorkspaceTerminalId::parse(raw_id)
        {
            self.surface
                .on_terminal_opened(&workspace, term_id, agent_kind);
        }
        self.pty
            .mapping_for_origin(&workspace, &service, id, Some(origin))
    }

    /// Issue while holding the workspace authority lock: release/reacquisition
    /// can never revive a capability from a former lease incarnation.
    pub(crate) fn attach_pty_output(
        &self,
        origin: u64,
        id: &morino_protocol::RequestId,
        request: WirePtyOutputAttach,
        program_status: bool,
    ) -> Result<WirePtyOutputGrant, WireBackendError> {
        morino_wire::check_schema(request.target.schema)?;
        let workspace = request.target.workspace.to_api()?;
        let service = request.service.to_api()?;
        let workspaces = self.workspaces.lock_or_recover();
        let slot = workspaces
            .get(&workspace)
            .filter(|s| s.owners.contains_key(&origin))
            .ok_or_else(|| {
                WireBackendError::new(
                    WireErrorCode::Denied,
                    "PTY output requires an acquired workspace",
                )
            })?;
        if slot.handle.identity() != service {
            return Err(WireBackendError::new(
                WireErrorCode::StaleService,
                "PTY output service changed",
            ));
        }
        let mapping = self
            .pty
            .mapping(&workspace, &service, request.target.terminal)?;
        if request.cursor > mapping.next {
            return Err(WireBackendError::invalid("PTY cursor is ahead of producer"));
        }
        self.ledger.transient(origin, id, || {
            self.outputs.issue(
                origin,
                (request.attach_seq, id.sequence),
                workspace,
                slot.handle.clone(),
                request.target.terminal,
                (request.cursor, program_status),
            )
        })
    }

    /// Count accepted IPC work even while a receipt observer is parked.
    /// Register before checking stopping. The sequentially consistent order
    /// shared with shutdown prevents both sides missing the other's update.
    pub(crate) fn track_operation(self: &Arc<Self>) -> Result<OperationActivity, WireBackendError> {
        self.in_flight.fetch_add(1, Ordering::SeqCst);
        let activity = OperationActivity(self.clone());
        if self.stopping.load(Ordering::SeqCst) {
            return Err(WireBackendError::new(
                WireErrorCode::Stopping,
                "the daemon is stopping and refuses new work",
            ));
        }
        Ok(activity)
    }

    /// Retain a permission consumer interest for one connection.
    pub fn acquire_permission(
        &self,
        origin: u64,
        workspace: &WorkspaceKey,
    ) -> Result<WirePermissionGrant, WireBackendError> {
        let handle = self.handle(origin, workspace)?;
        let grant = self.next_grant.fetch_add(1, Ordering::Relaxed) + 1;
        let mut grants = self.grants.lock_or_recover();
        if grants
            .values()
            .filter(|entry| entry.origin == origin)
            .count()
            >= MAX_GRANTS_PER_CONNECTION
        {
            return Err(WireBackendError::new(
                WireErrorCode::Backpressure,
                format!(
                    "this connection already holds {MAX_GRANTS_PER_CONNECTION} permission interests"
                ),
            ));
        }
        let guard = handle
            .permission_consumer(workspace)
            .map_err(|error| WireBackendError::from(&error))?;
        grants.insert(
            grant,
            PermissionGrant {
                origin,
                workspace: workspace.clone(),
                owner: PermissionDecisionOwner::default(),
                _guard: guard,
            },
        );
        Ok(WirePermissionGrant {
            grant,
            workspace: WireWorkspaceKey::from(workspace),
        })
    }

    /// Capture this authenticated grant's independent, host-local custody.
    /// Release revokes it even if another client keeps the aggregate epoch live.
    pub(crate) fn permission_owner(
        &self,
        origin: u64,
        workspace: &WorkspaceKey,
        grant: Option<u64>,
    ) -> Result<PermissionDecisionOwner, BackendError> {
        let grants = self.grants.lock_or_recover();
        grant.and_then(|id| grants.get(&id))
            .filter(|grant| grant.origin == origin && &grant.workspace == workspace)
            .map(|grant| grant.owner.clone())
            .ok_or_else(|| BackendError::new(
                ErrorCode::Denied,
                "this connection has no matching permission responding grant for this workspace",
            ))
    }

    /// Release one grant. Releasing an unknown grant is idempotent.
    pub fn release_permission(
        &self,
        origin: u64,
        grant: u64,
    ) -> Result<WirePermissionReleased, WireBackendError> {
        let mut grants = self.grants.lock_or_recover();
        if grants
            .get(&grant)
            .is_some_and(|entry| entry.origin != origin)
        {
            return Err(WireBackendError::new(
                WireErrorCode::Denied,
                "this permission grant belongs to another connection",
            ));
        }
        // Keep the entry visible until revocation completes: a concurrent,
        // idempotent release must not acknowledge an authority still in use.
        if let Some(entry) = grants.get(&grant) {
            entry.owner.revoke();
        }
        let released = grants.remove(&grant);
        drop(grants);
        // Guard destruction may wake observers; never do that under grants.
        drop(released);
        Ok(WirePermissionReleased { grant })
    }

    pub(crate) fn register_close_owner(&self, origin: u64) {
        self.outputs.register(origin);
        self.history_page_owners
            .lock_or_recover()
            .entry(origin)
            .or_default();
        self.close_owners
            .lock_or_recover()
            .insert(origin, SessionCloseOwner::default());
    }

    pub(crate) fn history_page_owner(
        &self,
        origin: u64,
    ) -> Result<HistoryPageOwner, WireBackendError> {
        self.history_page_owners
            .lock_or_recover()
            .get(&origin)
            .cloned()
            .ok_or_else(|| {
                WireBackendError::new(WireErrorCode::Closed, "history connection closed")
            })
    }

    pub(crate) fn close_owner(&self, origin: u64) -> Result<SessionCloseOwner, WireBackendError> {
        self.close_owners
            .lock_or_recover()
            .get(&origin)
            .cloned()
            .ok_or_else(|| {
                WireBackendError::new(
                    WireErrorCode::Closed,
                    "session-close connection was released",
                )
            })
    }

    /// Drop every grant, cancellation record, workspace lease, and retained
    /// outcome owned by a closed connection.
    pub fn release_origin(&self, origin: u64) {
        if let Some(owner) = self.history_page_owners.lock_or_recover().remove(&origin) {
            owner.revoke();
        }
        if let Some(owner) = self.close_owners.lock_or_recover().remove(&origin) {
            owner.revoke();
        }
        self.origin_capabilities.lock_or_recover().remove(&origin);
        self.origin_wire_schemas.lock_or_recover().remove(&origin);
        self.origin_devices.lock_or_recover().remove(&origin);
        self.origin_presences.lock_or_recover().remove(&origin);
        self.pty.release_origin(origin);
        if let Some(remote_tls) = &self.remote_tls {
            remote_tls.release_origin(origin);
        }
        self.release_recovery_origin(origin);
        self.git.release_origin(origin);
        self.files.release_origin(origin);
        let released = {
            let mut grants = self.grants.lock_or_recover();
            let ids: Vec<_> = grants
                .iter()
                .filter_map(|(id, grant)| (grant.origin == origin).then_some(*id))
                .collect();
            ids.into_iter()
                .filter_map(|id| grants.remove(&id))
                .collect::<Vec<_>>()
        };
        for grant in released {
            grant.owner.revoke();
            drop(grant);
        }

        {
            let mut workspaces = self.workspaces.lock_or_recover();
            let mut tickets = self.tickets.lock_or_recover();
            self.outputs.release_origin(origin);
            for slot in workspaces.values_mut() {
                slot.owners.remove(&origin);
            }
            // Sweep both states together so promotion cannot move a pending
            // owner into a ready slot after the ready sweep. Composition stays
            // available for a new observer.
            for ticket in tickets.values_mut() {
                ticket.owners.remove(&origin);
            }
        }
        self.ledger.release_origin(origin);
    }

    /// Record the backend request id after a query or command is admitted.
    ///
    /// Returns true when a cancellation arrived before the id was known.
    pub fn begin_inflight(
        &self,
        origin: u64,
        sequence: u64,
        workspace: &WorkspaceKey,
        api: morino_api::RequestId,
    ) -> bool {
        let mut inflight = self.inflight.lock_or_recover();
        match inflight.get_mut(&(origin, sequence)) {
            Some(entry) => {
                entry.workspace = Some(workspace.clone());
                entry.api = Some(api);
                entry.cancelled
            }
            None => {
                inflight.insert(
                    (origin, sequence),
                    InflightRequest {
                        workspace: Some(workspace.clone()),
                        api: Some(api),
                        cancelled: false,
                        created: Instant::now(),
                    },
                );
                false
            }
        }
    }

    pub fn finish_inflight(&self, origin: u64, sequence: u64) {
        self.inflight.lock_or_recover().remove(&(origin, sequence));
    }

    /// Ask the backend to cancel an accepted request.
    ///
    /// A request that has not reached the backend yet is reported uncertain:
    /// the daemon cannot promise it will not start between the two frames.
    pub fn cancel(&self, origin: u64, sequence: u64) -> WireCancellation {
        let now = Instant::now();
        let mut inflight = self.inflight.lock_or_recover();
        let is_tombstone =
            |entry: &InflightRequest| entry.api.is_none() && entry.workspace.is_none();
        inflight.retain(|(owner, _), entry| {
            *owner != origin
                || !is_tombstone(entry)
                || now.saturating_duration_since(entry.created) < PENDING_CANCEL_TTL
        });
        let mut tombstones: Vec<((u64, u64), Instant)> = inflight
            .iter()
            .filter(|((owner, _), entry)| *owner == origin && is_tombstone(entry))
            .map(|(key, entry)| (*key, entry.created))
            .collect();
        while tombstones.len() >= MAX_PENDING_CANCELS_PER_CONNECTION {
            tombstones.sort_by_key(|(_, created)| *created);
            inflight.remove(&tombstones.remove(0).0);
        }
        let key = (origin, sequence);
        let selected = match inflight.get_mut(&key) {
            Some(entry) => match entry.api.clone() {
                Some(api) => entry.workspace.clone().map(|workspace| (workspace, api)),
                None => {
                    entry.cancelled = true;
                    None
                }
            },
            None => {
                inflight.insert(
                    key,
                    InflightRequest {
                        workspace: None,
                        api: None,
                        cancelled: true,
                        created: now,
                    },
                );
                None
            }
        };
        drop(inflight);
        match selected {
            Some((workspace, api)) => match self.handle(origin, &workspace) {
                Ok(handle) => match handle.cancel(&api) {
                    Ok(cancellation) => WireCancellation::from(cancellation),
                    Err(_) => WireCancellation::OutcomeUncertain,
                },
                Err(_) => WireCancellation::OutcomeUncertain,
            },
            None => WireCancellation::OutcomeUncertain,
        }
    }

    /// Stop admitting work and wait for accepted operations to finish.
    pub fn begin_shutdown(&self) {
        {
            // Fresh execution admission holds this same lock through the host
            // enqueue. Shutdown wins before that enqueue or fences later work.
            let _slots = self.workspaces.lock_or_recover();
            self.stopping.store(true, Ordering::SeqCst);
        }
        self.outputs.shutdown();
        self.git.begin_shutdown();
        if self.pty.is_supervised() {
            self.pty.begin_handoff();
        } else {
            self.pty.begin_shutdown();
        }
        if let Some(host) = &self.process_host {
            // Freeze and checkpoint supervised agent stdio handles BEFORE
            // `owner.begin_shutdown` triggers agent `stop()` calls.
            host.begin_handoff();
        }
        self.files.shutdown();
    }

    pub fn quiesce(&self, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        while self.in_flight.load(Ordering::SeqCst) > 0 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
    }

    /// Drain and release the owned backend.
    pub fn shutdown(&self) -> Result<(), WireBackendError> {
        self.begin_shutdown();
        self.notifications.shutdown();
        self.surface.shutdown();
        self.quiesce(Duration::from_secs(5));
        if self.pty.is_supervised() {
            self.pty
                .drain_handoff(Instant::now() + Duration::from_secs(3))?;
        } else {
            self.pty.drain(Instant::now() + Duration::from_secs(2))?;
        }
        let mut owner = self.owner.lock_or_recover();
        owner
            .begin_shutdown(Duration::from_secs(10))
            .map_err(|error| WireBackendError::from(&error))?;
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match owner.poll_shutdown() {
                Ok(OwnerShutdownPoll::Complete) => return Ok(()),
                Ok(OwnerShutdownPoll::Pending) if Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(20));
                }
                Ok(OwnerShutdownPoll::Pending) => {
                    return Err(WireBackendError::new(
                        WireErrorCode::DeadlineExceeded,
                        "the backend did not finish draining within its deadline",
                    ));
                }
                Ok(OwnerShutdownPoll::Failed(error)) => {
                    return Err(WireBackendError::from(&error));
                }
                Err(error) => return Err(WireBackendError::from(&error)),
            }
        }
    }
}

fn workspace_fenced() -> WireBackendError {
    WireBackendError::new(
        WireErrorCode::Busy,
        "workspace operations are temporarily fenced by a registry transition",
    )
}

pub(crate) struct OperationActivity(Arc<DaemonState>);

impl Drop for OperationActivity {
    fn drop(&mut self) {
        self.0.in_flight.fetch_sub(1, Ordering::SeqCst);
    }
}
