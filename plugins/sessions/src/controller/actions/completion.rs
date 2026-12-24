//! Session-controller-owned command discovery. Retain the one startup/discovery request;
//! observation replacement revokes adoption, never authorizes replay.
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use octarium_api::{
    BackendHandle, Command, CommandResult, ErrorCode, RequestHandle, RequestPoll, ServiceId,
    SessionKey, identity::RuntimeLease, queries::SessionCommand, snapshots::SessionSnapshot,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscoveryTarget {
    pub service: ServiceId,
    pub session: SessionKey,
    pub incarnation: u64,
    pub generation: Option<u64>,
}
impl DiscoveryTarget {
    fn from_snapshot(service: &ServiceId, snapshot: &SessionSnapshot) -> Option<Self> {
        let incarnation = snapshot.opening.as_ref()?.incarnation;
        if incarnation == 0
            || snapshot.generation == Some(0)
            || service.epoch == 0
            || service.validate_workspace(&snapshot.key.workspace).is_err()
        {
            return None;
        }
        Some(Self {
            service: service.clone(),
            session: snapshot.key.clone(),
            incarnation,
            generation: snapshot.generation,
        })
    }
    fn same_opening(&self, other: &Self) -> bool {
        self.service == other.service
            && self.session == other.session
            && self.incarnation == other.incarnation
    }
    fn lease(&self) -> Option<RuntimeLease> {
        Some(RuntimeLease {
            service: self.service.clone(),
            session: self.session.clone(),
            generation: self.generation?,
        })
    }
}

pub struct DiscoveryIntent {
    pub submission: u64,
    pub target: DiscoveryTarget,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandInventory {
    pub lease: RuntimeLease,
    pub incarnation: u64,
    /// None is the original receipt, which carries no catalog version. A live
    /// versioned snapshot always takes precedence over that receipt.
    pub version: Option<u64>,
    pub commands: Vec<SessionCommand>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DiscoveryState {
    #[default]
    Idle,
    Pending,
    Ready,
    Refused,
    Uncertain,
}
#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub struct CompletionView {
    pub target: Option<DiscoveryTarget>,
    /// None is undiscovered; Some with no commands is a known empty catalog.
    pub inventory: Option<Arc<CommandInventory>>,
    pub state: DiscoveryState,
    pub enabled: bool,
    pub command_targets: bool,
    pub compaction: bool,
    /// Worker click-processing watermark, not proof of discovery success.
    pub submission: u64,
    pub status: String,
}

struct Original {
    target: DiscoveryTarget,
    connection: u64,
    handle: RequestHandle<CommandResult>,
    terminal: bool,
    adoptable: bool,
    state: DiscoveryState,
    status: String,
    inventory: Option<Arc<CommandInventory>>,
    observed_generation: Option<u64>,
}
#[derive(Default)]
pub(super) struct Discoveries {
    originals: Vec<Original>,
    catalogs: HashMap<SessionKey, (DiscoveryTarget, Arc<CommandInventory>)>,
    submissions: HashMap<SessionKey, u64>,
}
impl Discoveries {
    pub fn acknowledge_submission(&mut self, session: &SessionKey, submission: u64) {
        let watermark = self.submissions.entry(session.clone()).or_default();
        *watermark = (*watermark).max(submission);
    }
    pub fn withdraw(&mut self) {
        self.catalogs.clear();
        for original in &mut self.originals {
            original.adoptable = false;
        }
    }
    pub(super) fn withdrawn(&self) -> bool {
        self.catalogs.is_empty() && self.originals.iter().all(|original| !original.adoptable)
    }
    pub fn is_settled(&self) -> bool {
        self.originals.iter().all(|original| original.terminal)
    }
    pub fn reconcile(
        &mut self,
        connection: u64,
        service: Option<&ServiceId>,
        snapshots: &HashMap<SessionKey, Arc<SessionSnapshot>>,
    ) -> Vec<SessionKey> {
        let mut changed = HashSet::new();
        for original in &mut self.originals {
            let previous_adoptable = original.adoptable;
            let previous_observed_generation = original.observed_generation;
            let current = service.and_then(|service| {
                snapshots
                    .get(&original.target.session)
                    .and_then(|snapshot| DiscoveryTarget::from_snapshot(service, snapshot))
            });
            let valid = current.as_ref().is_some_and(|target| {
                if !original.target.same_opening(target) || original.connection != connection {
                    return false;
                }
                if let Some(expected) = original.target.generation.or(original.observed_generation)
                    && target.generation != Some(expected)
                {
                    return false;
                }
                if let Some(generation) = target.generation {
                    original.observed_generation = Some(generation);
                    if original
                        .inventory
                        .as_ref()
                        .is_some_and(|catalog| catalog.lease.generation != generation)
                    {
                        return false;
                    }
                }
                true
            });
            original.adoptable &= valid;
            if original.adoptable != previous_adoptable
                || original.observed_generation != previous_observed_generation
            {
                changed.insert(original.target.session.clone());
            }
        }
        self.catalogs.retain(|key, (target, _)| {
            let keep = service
                .and_then(|service| {
                    snapshots
                        .get(key)
                        .and_then(|snapshot| DiscoveryTarget::from_snapshot(service, snapshot))
                })
                .as_ref()
                == Some(target);
            if !keep {
                changed.insert(key.clone());
            }
            keep
        });
        changed.into_iter().collect()
    }
    fn admission_custodian(&self, target: &DiscoveryTarget) -> Option<&Original> {
        // Startup legitimately replaces the opening incarnation. Neither that
        // transition nor independent reopen/generation/connection changes prove
        // an unresolved original ended. Adoption keeps its stricter scope below.
        self.originals.iter().rev().find(|original| {
            original.target.service == target.service
                && original.target.session == target.session
                && (!original.terminal || original.state == DiscoveryState::Uncertain)
        })
    }
    fn latest(&self, target: &DiscoveryTarget) -> Option<&Original> {
        self.originals.iter().rev().find(|original| {
            let generation = original.target.generation.or_else(|| {
                original
                    .inventory
                    .as_ref()
                    .map(|catalog| catalog.lease.generation)
            });
            original.target.same_opening(target)
                && (generation == target.generation
                    // Unresolved startup owns discovery until a correlated
                    // receipt identifies its generation. A receipt arriving
                    // before the generation snapshot also forbids replay.
                    || generation.is_none()
                    || (original.target.generation.is_none() && target.generation.is_none()))
        })
    }
    pub fn view(
        &mut self,
        snapshot: &SessionSnapshot,
        service: Option<&ServiceId>,
        connection: u64,
    ) -> CompletionView {
        let target = service.and_then(|service| DiscoveryTarget::from_snapshot(service, snapshot));
        let Some(target) = target else {
            return CompletionView {
                submission: self
                    .submissions
                    .get(&snapshot.key)
                    .copied()
                    .unwrap_or_default(),
                ..CompletionView::default()
            };
        };
        for original in &mut self.originals {
            if original.target.session == target.session
                && (!original.target.same_opening(&target)
                    || original.connection != connection
                    || original.inventory.as_ref().is_some_and(|catalog| {
                        target
                            .generation
                            .is_some_and(|generation| generation != catalog.lease.generation)
                    })
                    || original
                        .target
                        .generation
                        .is_some_and(|generation| Some(generation) != target.generation))
            {
                original.adoptable = false;
            }
        }
        if self
            .catalogs
            .get(&target.session)
            .is_some_and(|(scope, _)| scope != &target)
        {
            self.catalogs.remove(&target.session);
        }
        if let (Some(lease), Some(catalog)) = (target.lease(), &snapshot.commands) {
            let replace = self
                .catalogs
                .get(&target.session)
                .is_none_or(|(_, old)| old.version.is_none_or(|version| catalog.version > version));
            if replace {
                self.catalogs.insert(
                    target.session.clone(),
                    (
                        target.clone(),
                        Arc::new(CommandInventory {
                            lease,
                            incarnation: target.incarnation,
                            version: Some(catalog.version),
                            commands: catalog.commands.clone(),
                        }),
                    ),
                );
            }
        }
        let scoped_original = self.latest(&target);
        let original = self.admission_custodian(&target).or(scoped_original);
        let inventory = self
            .catalogs
            .get(&target.session)
            .map(|(_, catalog)| catalog.clone())
            .or_else(|| {
                scoped_original
                    .filter(|original| original.adoptable && original.connection == connection)
                    .and_then(|original| original.inventory.as_ref())
                    .filter(|catalog| Some(catalog.lease.clone()) == target.lease())
                    .cloned()
            });
        let state = original.map_or_else(
            || {
                if inventory.is_some() {
                    DiscoveryState::Ready
                } else {
                    DiscoveryState::Idle
                }
            },
            |original| {
                if original.state == DiscoveryState::Ready && inventory.is_none() {
                    DiscoveryState::Uncertain
                } else {
                    original.state
                }
            },
        );
        CompletionView {
            compaction: target.generation.is_some()
                && snapshot
                    .input_capabilities
                    .is_some_and(|capabilities| capabilities.compaction),
            target: Some(target),
            inventory,
            state,
            enabled: !snapshot.transition_prepared
                && original.is_none_or(|original| original.state == DiscoveryState::Refused),
            command_targets: snapshot
                .input_capabilities
                .as_ref()
                .is_some_and(|capabilities| capabilities.command_targets),
            submission: self
                .submissions
                .get(&snapshot.key)
                .copied()
                .unwrap_or_default(),
            status: if state == DiscoveryState::Uncertain
                && original.is_some_and(|original| original.state == DiscoveryState::Ready)
            {
                "Original discovery completed, but its inventory is not valid for the current observation. No replay.".into()
            } else {
                original
                    .map(|original| original.status.clone())
                    .unwrap_or_default()
            },
        }
    }
    pub fn submit(
        &mut self,
        backend: &BackendHandle,
        snapshot: &SessionSnapshot,
        connection: u64,
        intent: DiscoveryIntent,
    ) -> Result<(), String> {
        let view = self.view(snapshot, Some(&backend.identity()), connection);
        if !view.enabled || view.target.as_ref() != Some(&intent.target) {
            return Err("Command discovery was not submitted: its session or connection changed, or an original request still owns discovery.".into());
        }
        let handle = backend
            .command(Command::DiscoverSessionCommands {
                session: intent.target.session.clone(),
            })
            .map_err(|error| error.to_string())?;
        self.originals.push(Original {
            target: intent.target,
            connection,
            handle,
            terminal: false,
            adoptable: true,
            state: DiscoveryState::Pending,
            status: String::new(),
            inventory: None,
            observed_generation: None,
        });
        Ok(())
    }
    pub fn tick(&mut self) -> bool {
        let mut changed = false;
        for original in &mut self.originals {
            if original.terminal {
                continue;
            }
            let result = match original.handle.try_poll() {
                Ok(RequestPoll::Pending) => continue,
                Err(error) if error.code == ErrorCode::Busy => continue,
                Err(error) => {
                    let status =
                        format!("Cannot read original command discovery: {error}. No replay.");
                    changed |= original.status != status;
                    original.status = status;
                    original.state = DiscoveryState::Uncertain;
                    continue;
                }
                Ok(RequestPoll::Ready(result)) => result,
            };
            changed = true;
            original.terminal = true;
            let request = original.handle.id();
            let correlated = request.service == original.target.service && request.sequence != 0;
            match result {
                Ok(CommandResult::SessionCommandsDiscovered { lease, commands })
                    if correlated
                        && lease.service == original.target.service
                        && lease.session == original.target.session
                        && lease.generation != 0
                        && original
                            .target
                            .generation
                            .is_none_or(|generation| generation == lease.generation) =>
                {
                    if original
                        .observed_generation
                        .is_some_and(|generation| generation != lease.generation)
                    {
                        original.adoptable = false;
                    }
                    original.inventory = Some(Arc::new(CommandInventory {
                        lease,
                        incarnation: original.target.incarnation,
                        version: None,
                        commands,
                    }));
                    original.state = DiscoveryState::Ready;
                    original.status.clear();
                }
                Err(error) if correlated && definitive_refusal(error.code) => {
                    original.state = DiscoveryState::Refused;
                    original.status = format!(
                        "Command discovery refused: {error}. An explicit retry is available."
                    );
                }
                _ => {
                    original.state = DiscoveryState::Uncertain;
                    original.status =
                        "Original command discovery outcome is unknown or malformed. No replay."
                            .into();
                }
            }
        }
        changed
    }
}
fn definitive_refusal(code: ErrorCode) -> bool {
    matches!(
        code,
        ErrorCode::Rejected
            | ErrorCode::Busy
            | ErrorCode::Backpressure
            | ErrorCode::NotFound
            | ErrorCode::StaleGeneration
            | ErrorCode::Unsupported
    )
}

#[cfg(test)]
mod tests {
    use std::{num::NonZeroUsize, sync::Arc};

    use octarium_api::{
        BackendId, CommandResult, SessionKey, WorkspaceKey,
        identity::RuntimeLease,
        requests::RequestQueue,
        snapshots::{OpeningSnapshot, SettingsSnapshot},
    };
    use octarium_domain::{
        ConversationSnapshot, ConversationState, RuntimeState, SessionId, SessionSummary,
        session::provenance::TranscriptSnapshot, workspace::WorkspaceId,
    };

    use super::*;

    fn key() -> SessionKey {
        SessionKey {
            workspace: WorkspaceKey {
                backend: BackendId::parse("discovery").unwrap(),
                workspace: WorkspaceId::parse("workspace").unwrap(),
            },
            session: SessionId::new("session"),
        }
    }

    fn service() -> ServiceId {
        ServiceId {
            backend: BackendId::parse("discovery").unwrap(),
            epoch: 1,
        }
    }

    fn snapshot(generation: u64) -> Arc<SessionSnapshot> {
        let key = key();
        Arc::new(SessionSnapshot {
            key: key.clone(),
            summary: SessionSummary {
                id: key.session,
                session_file: None,
                workspace_root: Default::default(),
                name: None,
                name_display: None,
                first_message: None,
                last_activity: 0,
                runtime_state: RuntimeState::Idle,
                unread_activity: false,
            },
            opening: Some(OpeningSnapshot {
                incarnation: 1,
                history_loading: false,
                history_error: None,
                source_revision: 1,
            }),
            generation: Some(generation),
            input_capabilities: None,
            permissions: Vec::new(),
            permission_timeout: None,
            commands: None,
            transition_prepared: false,
            extension_request_version: None,
            editor_text: None,
            revision: 5,
            transcript: TranscriptSnapshot::default(),
            conversation: ConversationSnapshot::from(&ConversationState::default()),
            settings: SettingsSnapshot::default(),
            runtime: RuntimeState::Idle,
            queue: Vec::new(),
            queue_state: None,
            reading_window: None,
            read_state: Default::default(),
        })
    }

    fn original() -> Original {
        let (queue, _receiver) =
            RequestQueue::<(), CommandResult>::bounded(service(), NonZeroUsize::new(1).unwrap());
        Original {
            target: DiscoveryTarget {
                service: service(),
                session: key(),
                incarnation: 1,
                generation: Some(1),
            },
            connection: 7,
            handle: queue.submit(()).unwrap(),
            terminal: false,
            adoptable: true,
            state: DiscoveryState::Ready,
            status: String::new(),
            inventory: None,
            observed_generation: None,
        }
    }

    #[test]
    fn reconcile_marks_changed_targets_and_removes_stale_catalogs() {
        let service = service();
        let key = key();
        let target = DiscoveryTarget {
            service: service.clone(),
            session: key.clone(),
            incarnation: 1,
            generation: Some(1),
        };
        let inventory = Arc::new(CommandInventory {
            lease: RuntimeLease {
                service: service.clone(),
                session: key.clone(),
                generation: 1,
            },
            incarnation: 1,
            version: Some(1),
            commands: Vec::new(),
        });
        let mut discoveries = Discoveries::default();
        discoveries.originals.push(original());
        discoveries
            .catalogs
            .insert(key.clone(), (target, inventory));
        let before = discoveries.view(&snapshot(1), Some(&service), 7);
        assert!(before.inventory.is_some());

        let changed = discoveries.reconcile(
            7,
            Some(&service),
            &HashMap::from([(key.clone(), snapshot(2))]),
        );
        assert_eq!(changed, vec![key.clone()]);
        assert!(!discoveries.originals[0].adoptable);
        assert!(discoveries.catalogs.is_empty());
        let after = discoveries.view(&snapshot(2), Some(&service), 7);
        assert!(after.inventory.is_none());
        assert_eq!(snapshot(2).revision, 5, "revision did not have to change");
    }
}
