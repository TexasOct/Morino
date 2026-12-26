//! Stable terminal identities and their current acquisition authority.
use std::{
    collections::HashMap,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

use morino_api::{ServiceId, WorkspaceKey};
use morino_domain::workspace::{TerminalAgentKind, TerminalAgentRestore, WorkspaceTerminalId};

use crate::{
    controller::{TerminalController, TerminalScope, TerminalState},
    pty::PtyOpener,
};

/// Process-local binding request identities. Restored layout tabs reserve their
/// persisted request so their panel resource key stays stable across restarts.
static BINDING: AtomicU64 = AtomicU64::new(1 << 63);
static INCARNATION: AtomicU64 = AtomicU64::new(1);

/// Deterministic internal mount key derived from a canonical `WorkspaceTerminalId`.
/// Sets bit 62 and clears bit 63 so it stays disjoint from small test ids and `BINDING`.
pub(crate) fn stable_mount_key(id: &WorkspaceTerminalId) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in id.as_str().as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    (hash & ((1_u64 << 62) - 1)) | (1_u64 << 62)
}

mod admission;
mod closing;
mod retained;
mod saved;
pub use admission::{Admission, BindingOwner};
pub use retained::Retained;
pub use saved::SavedTerminal;

pub use crate::plugin::{TerminalHandle, build};

#[derive(Clone)]
pub struct Binding<O> {
    /// Binding identity is independent of the workspace observation request.
    pub request: u64,
    pub incarnation: u64,
    pub authority_request: u64,
    pub retired: Arc<AtomicBool>,
    pub controller: TerminalController,
    pub scope: TerminalScope,
    pub opener: PtyOpener,
    pub agent_intent: Option<TerminalAgentRestore>,
    pub owner: O,
    pub control_service: ServiceId,
}

impl<O> Binding<O> {
    pub fn prepare(
        request: u64,
        scope: TerminalScope,
        opener: crate::daemon::PtyOpener,
        owner: O,
        control_service: ServiceId,
    ) -> Result<Self, String> {
        Ok(Self {
            request,
            incarnation: INCARNATION.fetch_add(1, Ordering::Relaxed),
            authority_request: request,
            retired: Arc::new(AtomicBool::new(false)),
            controller: TerminalController::start().map_err(|error| error.to_string())?,
            scope,
            opener: Arc::new(opener),
            agent_intent: None,
            owner,
            control_service,
        })
    }

    pub fn saved(&self) -> SavedTerminal {
        let id = self.scope.terminal().clone();
        match self.agent_intent.as_ref() {
            Some(intent) => {
                let restore = match self
                    .controller
                    .latest()
                    .and_then(|view| view.resume_selection.clone())
                {
                    Some(locator) => intent.clone().with_locator(locator),
                    None => intent.clone(),
                };
                SavedTerminal::Managed { id, restore }
            }
            None => SavedTerminal::Shell(id),
        }
    }

    pub fn launch(self) -> Result<(), String> {
        self.controller
            .launch_once(self.request, self.scope, self.opener)
    }

    pub fn launch_with_size(self, size: crate::runtime::TerminalSize) -> Result<(), String> {
        self.controller
            .launch_once_with_size(self.request, self.scope, self.opener, size)
    }

    pub fn launch_if_idle(self) -> Result<(), String> {
        if self
            .controller
            .latest()
            .is_none_or(|view| view.state == TerminalState::Idle)
        {
            return self.launch();
        }
        Ok(())
    }
}

impl<O> PartialEq for Binding<O> {
    fn eq(&self, other: &Self) -> bool {
        self.request == other.request
            && self.incarnation == other.incarnation
            && self.authority_request == other.authority_request
            && self.scope == other.scope
    }
}

/// One active binding as the retained view reads it, without the owner type.
///
/// The view mounts the native leaf and compares the binding set; the owner is
/// only used for launch and admission, which stay on the client side.
#[derive(Clone)]
pub struct BindingView {
    pub request: u64,
    pub incarnation: u64,
    pub authority_request: u64,
    pub controller: TerminalController,
    pub scope: TerminalScope,
    pub opener: PtyOpener,
    pub agent_intent: Option<TerminalAgentRestore>,
}

impl<O> From<&Binding<O>> for BindingView {
    fn from(binding: &Binding<O>) -> Self {
        Self {
            request: binding.request,
            incarnation: binding.incarnation,
            authority_request: binding.authority_request,
            controller: binding.controller.clone(),
            scope: binding.scope.clone(),
            opener: binding.opener.clone(),
            agent_intent: binding.agent_intent.clone(),
        }
    }
}

impl PartialEq for BindingView {
    fn eq(&self, other: &Self) -> bool {
        self.request == other.request
            && self.incarnation == other.incarnation
            && self.authority_request == other.authority_request
            && self.scope == other.scope
    }
}

/// The current lookup can be cleared without dropping historical bindings
/// that still hold close receipts or saved terminal identities.
pub struct Registry<O> {
    bindings: HashMap<u64, Binding<O>>,
    current: HashMap<WorkspaceKey, u64>,
    restore_ids: HashMap<WorkspaceKey, WorkspaceTerminalId>,
}

impl<O> Default for Registry<O> {
    fn default() -> Self {
        Self {
            bindings: HashMap::new(),
            current: HashMap::new(),
            restore_ids: HashMap::new(),
        }
    }
}

impl<O: Clone> Registry<O> {
    fn prune_retired(&mut self) {
        self.bindings
            .retain(|_, binding| !binding.retired.load(Ordering::Acquire));
        self.current.retain(|_, id| self.bindings.contains_key(id));
    }

    pub fn publish(&mut self, binding: Binding<O>) {
        self.prune_retired();
        self.current
            .insert(binding.scope.workspace().clone(), binding.request);
        self.bindings.insert(binding.request, binding);
    }

    pub fn clear_current(&mut self) {
        self.current.clear();
    }

    pub fn withdraw_current(&mut self, workspace: &WorkspaceKey) {
        self.current.remove(workspace);
    }

    pub fn restore_identity(&mut self, workspace: WorkspaceKey, id: WorkspaceTerminalId) {
        self.restore_ids.insert(workspace, id);
    }

    pub fn take_restore_identity(
        &mut self,
        workspace: &WorkspaceKey,
    ) -> Option<WorkspaceTerminalId> {
        self.restore_ids.remove(workspace)
    }

    pub fn retained(&self, request: u64) -> Option<Binding<O>> {
        self.bindings.get(&request).cloned()
    }

    pub fn binding_by_terminal(&self, id: &WorkspaceTerminalId) -> Option<Binding<O>> {
        self.bindings
            .values()
            .find(|binding| {
                !binding.retired.load(Ordering::Acquire) && binding.scope.terminal() == id
            })
            .cloned()
    }

    pub fn retire_binding(&mut self, request: u64) {
        if let Some(binding) = self.bindings.get(&request) {
            binding.retired.store(true, Ordering::Release);
        }
        self.prune_retired();
    }

    pub fn current(&self, workspace: &WorkspaceKey) -> Option<&Binding<O>> {
        self.bindings.get(self.current.get(workspace)?)
    }

    pub fn active_bindings(&mut self) -> Vec<Binding<O>> {
        self.prune_retired();
        let mut bindings: Vec<_> = self
            .bindings
            .values()
            .filter(|binding| !binding.retired.load(Ordering::Acquire))
            .cloned()
            .collect();
        bindings.sort_by_key(|binding| binding.request);
        bindings
    }

    pub fn create(
        &mut self,
        current: &mut Binding<O>,
        opener: crate::daemon::PtyOpener,
        agent: Option<TerminalAgentKind>,
    ) -> Result<Binding<O>, String> {
        self.allocate(
            current,
            opener,
            WorkspaceTerminalId::new(),
            agent.map(|kind| (kind, None)),
            None,
            false,
        )
    }

    pub fn ensure_saved(
        &mut self,
        current: &mut Binding<O>,
        opener: crate::daemon::PtyOpener,
        binding_request: u64,
        saved: SavedTerminal,
        check_owner: impl Fn(&O) -> Result<(), String>,
    ) -> Result<Binding<O>, String> {
        let agent = match &saved {
            SavedTerminal::Shell(_) => None,
            SavedTerminal::Managed { restore, .. } => Some((
                restore
                    .kind()
                    .ok_or("Saved terminal agent is unsupported; retained without launching")?,
                Some(restore.clone()),
            )),
        };
        if let Some(binding) =
            self.retained_identity(current, saved.id(), |owner| check_owner(owner).is_ok())?
        {
            if binding.request != binding_request {
                return Err("Saved terminal tab request changed".into());
            }
            match (saved, binding.saved()) {
                (SavedTerminal::Shell(_), SavedTerminal::Shell(_)) => {}
                (SavedTerminal::Shell(_), _) => {
                    return Err("Saved shell identity belongs to a managed terminal".into());
                }
                (
                    SavedTerminal::Managed { restore, .. },
                    SavedTerminal::Managed {
                        restore: retained, ..
                    },
                ) if restore == retained => {}
                _ => {
                    return Err(
                        "Saved terminal launch intent does not match its retained owner".into(),
                    );
                }
            }
            return Ok(binding);
        }
        check_owner(&current.owner)?;
        self.allocate(
            current,
            opener,
            saved.id().clone(),
            agent,
            Some(binding_request),
            true,
        )
    }

    fn allocate(
        &mut self,
        current: &mut Binding<O>,
        opener: crate::daemon::PtyOpener,
        id: WorkspaceTerminalId,
        agent: Option<(TerminalAgentKind, Option<TerminalAgentRestore>)>,
        request: Option<u64>,
        attach_only: bool,
    ) -> Result<Binding<O>, String> {
        let request = match request {
            Some(request) => {
                if request == 0 || self.bindings.contains_key(&request) {
                    return Err("Saved terminal tab request is unavailable".into());
                }
                BINDING.fetch_max(request.saturating_add(1), Ordering::Relaxed);
                request
            }
            None => {
                let stable = stable_mount_key(&id);
                if !self.bindings.contains_key(&stable) {
                    stable
                } else {
                    BINDING.fetch_add(1, Ordering::Relaxed)
                }
            }
        };
        let (opener, agent_intent) = match agent {
            Some((kind, restore)) => {
                let intent = restore
                    .clone()
                    .unwrap_or_else(|| TerminalAgentRestore::new(kind));
                let opener = if attach_only {
                    opener.attach_existing(Some(kind))
                } else {
                    opener.managed(kind, restore)
                };
                (opener, Some(intent))
            }
            None => {
                let opener = if attach_only {
                    opener.attach_existing(None)
                } else {
                    Arc::new(opener) as PtyOpener
                };
                (opener, None)
            }
        };
        let binding = Binding {
            request,
            incarnation: INCARNATION.fetch_add(1, Ordering::Relaxed),
            authority_request: current.authority_request,
            retired: Arc::new(AtomicBool::new(false)),
            controller: TerminalController::start().map_err(|error| error.to_string())?,
            scope: TerminalScope::new(
                current.scope.workspace().clone(),
                current.scope.root().to_path_buf(),
                id,
            ),
            opener,
            agent_intent,
            owner: current.owner.clone(),
            control_service: current.control_service.clone(),
        };
        self.publish(binding.clone());
        *current = binding.clone();
        Ok(binding)
    }

    // A saved identity may never replace an uncertain/failed admitted owner.
    fn retained_identity(
        &self,
        current: &Binding<O>,
        id: &WorkspaceTerminalId,
        is_live: impl FnOnce(&O) -> bool,
    ) -> Result<Option<Binding<O>>, String> {
        let retained = self.bindings.values().find(|binding| {
            binding.scope.workspace() == current.scope.workspace() && binding.scope.terminal() == id
        });
        if let Some(binding) = retained
            && (binding.authority_request != current.authority_request
                || binding.scope.root() != current.scope.root()
                || binding.control_service != current.control_service
                || binding.retired.load(Ordering::Acquire)
                || !is_live(&binding.owner))
        {
            return Err("Saved terminal identity belongs to an unavailable retained owner".into());
        }
        Ok(retained.cloned())
    }

    /// Rebind active or failed bindings whose previous owner/service died to
    /// the newly attached workspace observation, preserving logical `request`
    /// and `WorkspaceTerminalId`. Closing, closed, close-failed and exited
    /// bindings are never rebound.
    #[allow(clippy::too_many_arguments)]
    pub fn rebind_disconnected(
        &mut self,
        request: u64,
        workspace: &WorkspaceKey,
        root: &Path,
        service: &ServiceId,
        is_live: impl Fn(&O) -> bool,
        owner: &O,
        make_opener: impl Fn() -> crate::daemon::PtyOpener,
    ) -> Result<Vec<Binding<O>>, String> {
        self.prune_retired();
        let mut candidates: Vec<u64> = self
            .bindings
            .values()
            .filter(|binding| {
                binding.scope.workspace() == workspace
                    && binding.scope.root() == root
                    && !binding.retired.load(Ordering::Acquire)
                    && (&binding.control_service != service || !is_live(&binding.owner))
                    && binding.controller.latest().is_none_or(|view| {
                        !matches!(
                            view.state,
                            TerminalState::Closing
                                | TerminalState::Closed
                                | TerminalState::CloseFailed
                                | TerminalState::Exited
                        )
                    })
            })
            .map(|binding| binding.request)
            .collect();
        candidates.sort_unstable();
        let mut rebound = Vec::new();
        for request_id in candidates {
            let Some(old) = self.bindings.get(&request_id).cloned() else {
                continue;
            };
            let saved = old.saved();
            let (opener, agent_intent) = match saved {
                SavedTerminal::Shell(_) => (make_opener().attach_existing(None), None),
                SavedTerminal::Managed { restore, .. } => {
                    let Some(kind) = restore.kind() else {
                        continue;
                    };
                    (make_opener().attach_existing(Some(kind)), Some(restore))
                }
            };
            let replacement = Binding {
                request: old.request,
                incarnation: INCARNATION.fetch_add(1, Ordering::Relaxed),
                authority_request: request,
                retired: Arc::new(AtomicBool::new(false)),
                controller: TerminalController::start().map_err(|error| error.to_string())?,
                scope: old.scope.clone(),
                opener,
                agent_intent,
                owner: owner.clone(),
                control_service: service.clone(),
            };
            old.retired.store(true, Ordering::Release);
            self.bindings.insert(request_id, replacement.clone());
            self.current.entry(workspace.clone()).or_insert(request_id);
            rebound.push(replacement);
        }
        Ok(rebound)
    }

    /// A failed display may retain its saved identity. Only a reusable
    /// controller in the current index may become the default again.
    pub fn adopt(
        &mut self,
        request: u64,
        workspace: &WorkspaceKey,
        root: &Path,
        service: &ServiceId,
        is_live: impl Fn(&O) -> bool,
    ) -> Option<Binding<O>> {
        self.prune_retired();
        let same_owner = |binding: &Binding<O>| {
            binding.scope.workspace() == workspace
                && binding.scope.root() == root
                && &binding.control_service == service
                && !binding.retired.load(Ordering::Acquire)
                && is_live(&binding.owner)
        };
        for binding in self.bindings.values_mut() {
            if same_owner(binding)
                && binding.controller.latest().is_none_or(|view| {
                    !matches!(
                        view.state,
                        TerminalState::Closing | TerminalState::Closed | TerminalState::CloseFailed
                    )
                })
            {
                binding.authority_request = request;
            }
        }
        let binding = self.current(workspace)?;
        if same_owner(binding)
            && binding.controller.latest().is_none_or(|view| {
                matches!(
                    view.state,
                    TerminalState::Idle
                        | TerminalState::Launching
                        | TerminalState::Running
                        | TerminalState::Exited
                )
            })
        {
            let mut binding = binding.clone();
            binding.authority_request = request;
            return Some(binding);
        }
        None
    }
}
