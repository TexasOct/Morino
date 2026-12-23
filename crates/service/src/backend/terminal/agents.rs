//! Bounded ingress; only the backend worker reduces and publishes observations.
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
};

use octarium_agent_protocol::AgentRuntimeHost;
use octarium_api::{
    BackendError, ErrorCode, WorkspaceKey,
    events::BackendEvent,
    terminal_agents::{
        TerminalAgentCoverage, TerminalAgentLifecycle, TerminalAgentObservation,
        TerminalAgentRunId, TerminalAgentSnapshot, TerminalAgentTurn, TerminalAgentWork,
    },
};
use octarium_domain::workspace::{TerminalAgentKind, WorkspaceTerminalId};

use crate::backend::{LocalBackend, LocalBackendWorker, handle::Inner};

pub(in crate::backend) type Inbox = Receiver<Message>;
pub(in crate::backend) type Sender = SyncSender<Message>;
pub(in crate::backend) enum Message {
    Register(Arc<Watch>),
    Observe(TerminalAgentRunId, TerminalAgentObservation),
}

pub(in crate::backend) struct Watch {
    snapshot: Mutex<Arc<TerminalAgentSnapshot>>,
    overflow: AtomicBool,
    // A full activity queue must not lose a rename, native selection or clear.
    name: Mutex<Option<Option<String>>>,
    locator: Mutex<Option<Option<String>>>,
    // Physical settlement must survive a saturated activity queue. Otherwise
    // replaced foreground runs remain live forever and cannot be pruned.
    lifecycle: Mutex<Option<TerminalAgentObservation>>,
}

/// An admitted run keeps its ingress and latest worker-projected state across view changes.
#[derive(Clone)]
pub struct TerminalAgentReporter {
    run: TerminalAgentRunId,
    sender: Sender,
    watch: Arc<Watch>,
}

/// Captured by an admitted terminal factory before a workspace can retire.
pub struct TerminalAgentAdmission(Arc<Inner>);

impl TerminalAgentAdmission {
    pub fn admit(
        &self,
        terminal: WorkspaceTerminalId,
        kind: TerminalAgentKind,
    ) -> Result<TerminalAgentReporter, BackendError> {
        LocalBackend {
            inner: self.0.clone(),
        }
        .admit_terminal_agent(terminal, kind)
    }
}

impl TerminalAgentReporter {
    pub fn snapshot(&self) -> Arc<TerminalAgentSnapshot> {
        self.watch
            .snapshot
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn observe(&self, observation: TerminalAgentObservation) {
        if matches!(
            observation,
            TerminalAgentObservation::Started
                | TerminalAgentObservation::Stopping
                | TerminalAgentObservation::Exited { .. }
                | TerminalAgentObservation::StartFailed
        ) {
            let mut pending = self
                .watch
                .lifecycle
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if !matches!(
                *pending,
                Some(
                    TerminalAgentObservation::Exited { .. } | TerminalAgentObservation::StartFailed
                )
            ) && !(matches!(*pending, Some(TerminalAgentObservation::Stopping))
                && matches!(observation, TerminalAgentObservation::Started))
            {
                *pending = Some(observation);
            }
            return;
        }
        match observation {
            TerminalAgentObservation::SessionName { name } => {
                *self.watch.name.lock().unwrap_or_else(|e| e.into_inner()) = Some(clean_name(name));
                return;
            }
            TerminalAgentObservation::ResumeLocator { locator } => {
                *self.watch.locator.lock().unwrap_or_else(|e| e.into_inner()) = Some(locator);
                return;
            }
            _ => {}
        }
        if self
            .sender
            .try_send(Message::Observe(self.run.clone(), observation))
            .is_err()
        {
            self.watch.overflow.store(true, Ordering::Release);
        }
    }
}

pub(in crate::backend) struct Run {
    watch: Arc<Watch>,
    state: TerminalAgentSnapshot,
    waits: HashMap<String, TerminalAgentWork>,
    lost: bool,
    dirty: bool,
}

impl LocalBackend {
    pub fn terminal_agent_admission(&self) -> TerminalAgentAdmission {
        TerminalAgentAdmission(self.inner.clone())
    }

    pub fn admit_terminal_agent(
        &self,
        terminal: WorkspaceTerminalId,
        kind: TerminalAgentKind,
    ) -> Result<TerminalAgentReporter, BackendError> {
        let generation = self.inner.terminal_sequence.fetch_add(1, Ordering::Relaxed);
        let run =
            TerminalAgentRunId::new(self.inner.identity.service.clone(), terminal, generation);
        let watch = Arc::new(Watch {
            snapshot: Mutex::new(Arc::new(TerminalAgentSnapshot::starting(
                run.clone(),
                self.inner.workspace.clone(),
                kind,
            ))),
            overflow: AtomicBool::new(false),
            name: Mutex::new(None),
            locator: Mutex::new(None),
            lifecycle: Mutex::new(None),
        });
        self.inner
            .terminal_ingress
            .try_send(Message::Register(watch.clone()))
            .map_err(|_| {
                BackendError::new(ErrorCode::Busy, "terminal agent ingress unavailable")
            })?;
        Ok(TerminalAgentReporter {
            run,
            sender: self.inner.terminal_ingress.clone(),
            watch,
        })
    }
}

pub(in crate::backend) fn channel() -> (Sender, Inbox) {
    mpsc::sync_channel(512)
}

impl<A: AgentRuntimeHost + 'static> LocalBackendWorker<A> {
    pub(in crate::backend) fn drain_terminal_agents(&mut self) {
        let mut changed = false;
        for _ in 0..512 {
            let Ok(message) = self.terminal_rx.try_recv() else {
                break;
            };
            match message {
                Message::Register(watch) => {
                    let state =
                        (**watch.snapshot.lock().unwrap_or_else(|e| e.into_inner())).clone();
                    self.state.terminal.terminal_agents.insert(
                        state.run.clone(),
                        Run {
                            watch,
                            state,
                            waits: HashMap::new(),
                            lost: false,
                            dirty: true,
                        },
                    );
                    changed = true;
                }
                Message::Observe(id, observation) => {
                    if let Some(run) = self.state.terminal.terminal_agents.get_mut(&id) {
                        changed |= run.reduce(observation);
                    }
                }
            }
        }
        for run in self.state.terminal.terminal_agents.values_mut() {
            if run.watch.overflow.swap(false, Ordering::AcqRel) {
                changed |= run.reduce(TerminalAgentObservation::Lost);
            }
            changed |= run.drain_metadata();
            let lifecycle = run
                .watch
                .lifecycle
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            if let Some(observation) = lifecycle {
                changed |= run.reduce(observation);
            }
        }
        if changed {
            // Reporters can outlive backend history (PTY replay retains one).
            // Publish final settlement before evicting a run from that history.
            for run in self.state.terminal.terminal_agents.values_mut() {
                run.publish();
            }
            // Retain every live run, and a bounded tail of settled runs.
            while self.state.terminal.terminal_agents.len() > 128 {
                let oldest = self
                    .state
                    .terminal
                    .terminal_agents
                    .iter()
                    .filter(|(_, r)| r.settled())
                    .min_by_key(|(id, _)| id.generation)
                    .map(|(id, _)| id.clone());
                let Some(id) = oldest else { break };
                self.state.terminal.terminal_agents.remove(&id);
            }
            let snapshots = self
                .state
                .terminal
                .terminal_agents
                .values()
                .map(|run| {
                    run.watch
                        .snapshot
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .clone()
                })
                .collect::<Vec<_>>();
            let _ = self.inner.hub.publish(|state| {
                state.terminal_agents = snapshots.clone();
                BackendEvent::TerminalAgentsChanged(snapshots)
            });
        }
    }
}

fn clean_name(name: Option<String>) -> Option<String> {
    name.and_then(|name| {
        let clean: String = name.chars().filter(|c| !c.is_control()).take(256).collect();
        let clean = clean.trim();
        (!clean.is_empty()).then(|| clean.to_owned())
    })
}

impl Run {
    fn drain_metadata(&mut self) -> bool {
        let name = self
            .watch
            .name
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        let locator = self
            .watch
            .locator
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        let renamed =
            name.is_some_and(|name| self.reduce(TerminalAgentObservation::SessionName { name }));
        let relocated = locator.is_some_and(|locator| {
            self.reduce(TerminalAgentObservation::ResumeLocator { locator })
        });
        renamed || relocated
    }

    pub(in crate::backend) fn snapshot(&self) -> Arc<TerminalAgentSnapshot> {
        self.watch
            .snapshot
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn publish(&mut self) {
        if std::mem::take(&mut self.dirty) {
            self.state.revision += 1;
            *self
                .watch
                .snapshot
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = Arc::new(self.state.clone());
        }
    }

    pub(in crate::backend) fn in_workspace(&self, workspace: &WorkspaceKey) -> bool {
        &self.state.workspace == workspace
    }

    fn settled(&self) -> bool {
        matches!(
            self.state.lifecycle,
            TerminalAgentLifecycle::Exited | TerminalAgentLifecycle::StartFailed
        )
    }

    fn reduce(&mut self, observation: TerminalAgentObservation) -> bool {
        if self.settled()
            && !matches!(
                observation,
                TerminalAgentObservation::SessionName { .. }
                    | TerminalAgentObservation::ResumeLocator { .. }
            )
        {
            return false;
        }
        let before = self.state.clone();
        match observation {
            TerminalAgentObservation::SessionSelected => {
                self.waits.clear();
                self.state.work = TerminalAgentWork::Unknown;
                self.state.last_turn = TerminalAgentTurn::Unknown;
            }
            TerminalAgentObservation::ResumeLocator { locator } => {
                self.state.resume_observed = true;
                self.state.resume_locator = locator.filter(|value| {
                    !value.is_empty() && value.len() <= 8192 && !value.chars().any(char::is_control)
                });
            }
            TerminalAgentObservation::SessionName { name } => {
                self.state.session_name = clean_name(name);
            }
            TerminalAgentObservation::Started => {
                if self.state.lifecycle != TerminalAgentLifecycle::Stopping {
                    self.state.lifecycle = TerminalAgentLifecycle::Alive;
                }
            }
            TerminalAgentObservation::StartFailed => {
                self.state.lifecycle = TerminalAgentLifecycle::StartFailed;
                self.state.work = TerminalAgentWork::Unknown;
            }
            TerminalAgentObservation::Connected { complete } => {
                // A transport handshake is neither idle evidence nor a reset of
                // active waits. Only an authoritative state can repair a gap.
                self.state.coverage = if complete && !self.lost {
                    TerminalAgentCoverage::Healthy
                } else {
                    TerminalAgentCoverage::Partial
                };
            }
            TerminalAgentObservation::Idle => {
                self.lost = false;
                self.waits.clear();
                self.state.work = TerminalAgentWork::Ready;
            }
            TerminalAgentObservation::State {
                working,
                input,
                permission,
                last_turn,
            } => {
                if input.len() + permission.len() > 128
                    || input
                        .iter()
                        .chain(&permission)
                        .any(|id| id.is_empty() || id.len() > 256)
                {
                    self.lost = true;
                    self.waits.clear();
                    self.state.work = TerminalAgentWork::Unknown;
                    self.state.coverage = TerminalAgentCoverage::Partial;
                } else {
                    self.lost = false;
                    self.waits = input
                        .into_iter()
                        .map(|id| (id, TerminalAgentWork::WaitingForInput))
                        .chain(
                            permission
                                .into_iter()
                                .map(|id| (id, TerminalAgentWork::WaitingForPermission)),
                        )
                        .collect();
                    self.state.work = self
                        .waits
                        .values()
                        .copied()
                        .find(|work| *work == TerminalAgentWork::WaitingForPermission)
                        .or_else(|| self.waits.values().copied().next())
                        .unwrap_or(if working {
                            TerminalAgentWork::Working
                        } else {
                            TerminalAgentWork::Ready
                        });
                    self.state.last_turn = if working {
                        TerminalAgentTurn::InProgress
                    } else {
                        last_turn
                    };
                }
            }
            TerminalAgentObservation::Working => {
                self.state.last_turn = TerminalAgentTurn::InProgress;
                self.state.work = self
                    .waits
                    .values()
                    .copied()
                    .find(|w| *w == TerminalAgentWork::WaitingForPermission)
                    .or_else(|| self.waits.values().copied().next())
                    .unwrap_or(TerminalAgentWork::Working);
            }
            TerminalAgentObservation::WaitingForInput { request }
            | TerminalAgentObservation::WaitingForPermission { request }
                if request.is_empty()
                    || request.len() > 256
                    || (self.waits.len() >= 128 && !self.waits.contains_key(&request)) =>
            {
                self.lost = true;
                self.waits.clear();
                self.state.work = TerminalAgentWork::Unknown;
                self.state.coverage = TerminalAgentCoverage::Partial;
            }
            TerminalAgentObservation::WaitingForInput { request } => {
                self.waits
                    .insert(request, TerminalAgentWork::WaitingForInput);
                self.state.last_turn = TerminalAgentTurn::InProgress;
                self.state.work = TerminalAgentWork::WaitingForInput;
            }
            TerminalAgentObservation::WaitingForPermission { request } => {
                self.waits
                    .insert(request, TerminalAgentWork::WaitingForPermission);
                self.state.last_turn = TerminalAgentTurn::InProgress;
                self.state.work = TerminalAgentWork::WaitingForPermission;
            }
            TerminalAgentObservation::RequestResolved { request } => {
                let was_waiting = !self.waits.is_empty();
                self.waits.remove(&request);
                if !self.waits.is_empty() {
                    self.state.work = self
                        .waits
                        .values()
                        .copied()
                        .find(|w| *w == TerminalAgentWork::WaitingForPermission)
                        .or_else(|| self.waits.values().copied().next())
                        .unwrap_or(TerminalAgentWork::Working);
                } else if was_waiting {
                    self.state.work = TerminalAgentWork::Working;
                }
            }
            TerminalAgentObservation::Ready { turn } => {
                self.lost = false;
                self.waits.clear();
                self.state.work = TerminalAgentWork::Ready;
                self.state.last_turn = turn;
            }
            TerminalAgentObservation::StopAttempt => self.state.work = TerminalAgentWork::Unknown,
            TerminalAgentObservation::SessionEnded => {
                self.waits.clear();
                self.state.work = TerminalAgentWork::Unknown;
                if self.state.last_turn == TerminalAgentTurn::InProgress {
                    self.state.last_turn = TerminalAgentTurn::Ended;
                }
            }
            TerminalAgentObservation::Interrupted => {
                self.waits.clear();
                self.state.work = TerminalAgentWork::Unknown;
                self.state.last_turn = TerminalAgentTurn::Interrupted;
            }
            TerminalAgentObservation::Lost => {
                self.lost = true;
                self.waits.clear();
                self.state.work = TerminalAgentWork::Unknown;
                self.state.coverage = TerminalAgentCoverage::Partial;
            }
            TerminalAgentObservation::Unsupported => {
                self.state.work = TerminalAgentWork::Unknown;
                self.state.coverage = TerminalAgentCoverage::Unsupported;
            }
            TerminalAgentObservation::Stopping => {
                self.waits.clear();
                self.state.lifecycle = TerminalAgentLifecycle::Stopping;
                self.state.work = TerminalAgentWork::Unknown;
            }
            TerminalAgentObservation::Exited { code } => {
                self.waits.clear();
                self.state.lifecycle = TerminalAgentLifecycle::Exited;
                self.state.exit_code = code;
                self.state.work = TerminalAgentWork::Unknown;
            }
        }
        if self.lost {
            self.state.work = TerminalAgentWork::Unknown;
        }
        let changed = before != self.state;
        self.dirty |= changed;
        changed
    }
}

#[cfg(test)]
mod tests {
    use std::{num::NonZeroUsize, sync::atomic::AtomicBool};

    use octarium_api::{BackendId, ServiceId, WorkspaceKey};
    use octarium_domain::workspace::{TerminalAgentKind, WorkspaceId};

    use super::*;

    fn run() -> Run {
        let service = ServiceId {
            backend: BackendId::parse("backend").unwrap(),
            epoch: 1,
        };
        let run = TerminalAgentRunId::new(
            service.clone(),
            WorkspaceTerminalId::parse("term-1").unwrap(),
            0,
        );
        let workspace = WorkspaceKey {
            backend: service.backend,
            workspace: WorkspaceId::new(),
        };
        let state = TerminalAgentSnapshot::starting(run, workspace, TerminalAgentKind::ClaudeCode);
        let watch = Arc::new(Watch {
            snapshot: Mutex::new(Arc::new(state.clone())),
            overflow: AtomicBool::new(false),
            name: Mutex::new(None),
            locator: Mutex::new(None),
            lifecycle: Mutex::new(None),
        });
        Run {
            watch,
            state,
            waits: HashMap::new(),
            lost: false,
            dirty: true,
        }
    }

    #[test]
    fn latest_metadata_survives_a_full_ingress_and_name_updates_after_exit() {
        use std::collections::VecDeque;

        use octarium_sessions::service::{RuntimeService, WorkerSpawner};

        use crate::{
            backend::LocalBackendConfig,
            files::{FileServiceAdapter, WorkspaceService},
            test_support::{Runtime, Trace, reader, stores},
            workspaces::WorkspaceRegistryAdapter,
        };
        let stores = stores();
        let runtime = RuntimeService::with_runtime(
            crate::backend::allocate_service_id(stores.workspace.backend.clone()),
            Runtime {
                trace: Arc::new(Mutex::new(Trace::default())),
                stop_entered: None,
                stop_gate: None,
            },
            WorkerSpawner::queued(Arc::new(Mutex::new(VecDeque::new()))),
            stores.directory.path().join("sessions"),
        );
        let files = FileServiceAdapter::new(
            WorkspaceService::for_workspace(&stores.root, stores.workspace.workspace.clone())
                .unwrap(),
            stores.workspace.clone(),
        );
        let paths = stores.paths.clone();
        let generation = crate::persistence::load_activation(&paths)
            .unwrap()
            .unwrap()
            .generation;
        let registry = WorkspaceRegistryAdapter::open_published(
            paths,
            generation,
            stores.workspace.backend.clone(),
        )
        .unwrap();
        let (backend, mut worker) = LocalBackend::new(
            LocalBackendConfig {
                backend_id: stores.workspace.backend.clone(),
                workspace: stores.workspace.clone(),
                capabilities: crate::capabilities::desktop(),
                offline_reader: reader(),
            },
            runtime,
            files,
            registry,
        );
        let reporter = backend
            .terminal_agent_admission()
            .admit(
                WorkspaceTerminalId::parse("term-mailbox").unwrap(),
                TerminalAgentKind::Codex,
            )
            .unwrap();
        worker.pump();
        let unchanged = backend
            .terminal_agent_admission()
            .admit(WorkspaceTerminalId::new(), TerminalAgentKind::Pi)
            .unwrap();
        worker.pump();
        let retained = unchanged.snapshot();
        let queried = worker
            .state
            .terminal
            .terminal_agents
            .get(&unchanged.run)
            .unwrap()
            .snapshot();
        assert!(Arc::ptr_eq(&retained, &queried));
        let restarted = backend
            .terminal_agent_admission()
            .admit(unchanged.run.terminal.clone(), TerminalAgentKind::Pi)
            .unwrap();
        worker.pump();
        assert_ne!(
            restarted.snapshot().run,
            retained.run,
            "a new run never inherits cached restart identity"
        );
        assert!(Arc::ptr_eq(&retained, &unchanged.snapshot()));
        for expected in [Some("first"), Some("latest rename"), None] {
            for _ in 0..512 {
                reporter.observe(TerminalAgentObservation::Working);
            }
            assert!(matches!(
                reporter.sender.try_send(Message::Observe(
                    reporter.run.clone(),
                    TerminalAgentObservation::Working
                )),
                Err(mpsc::TrySendError::Full(_))
            ));
            let before = reporter.snapshot();
            reporter.observe(TerminalAgentObservation::SessionName {
                name: Some("coalesced obsolete name".into()),
            });
            reporter.observe(TerminalAgentObservation::SessionName {
                name: expected.map(str::to_owned),
            });
            reporter.observe(TerminalAgentObservation::ResumeLocator {
                locator: Some("obsolete-locator".into()),
            });
            reporter.observe(TerminalAgentObservation::ResumeLocator {
                locator: expected.map(str::to_owned),
            });
            assert_eq!(
                reporter.snapshot(),
                before,
                "only the worker publishes snapshots"
            );
            worker.pump();
            assert_eq!(reporter.snapshot().session_name.as_deref(), expected);
            assert!(reporter.snapshot().resume_observed);
            assert_eq!(reporter.snapshot().resume_locator.as_deref(), expected);
            assert!(Arc::ptr_eq(&retained, &unchanged.snapshot()));
            assert_eq!(retained.revision, unchanged.snapshot().revision);
            let bootstrap = backend
                .inner
                .hub
                .snapshot_subscribe(NonZeroUsize::new(8).unwrap(), None)
                .unwrap();
            let event_snapshot = bootstrap
                .snapshot
                .terminal_agents
                .iter()
                .find(|s| s.run == unchanged.run)
                .unwrap();
            assert!(Arc::ptr_eq(&retained, event_snapshot));
            let current = reporter.snapshot();
            reporter.observe(TerminalAgentObservation::SessionName {
                name: expected.map(str::to_owned),
            });
            worker.pump();
            assert!(
                Arc::ptr_eq(&current, &reporter.snapshot()),
                "identical observations do not publish"
            );
            assert!(matches!(
                bootstrap.subscription.try_poll().unwrap(),
                octarium_api::events::SubscriptionPoll::Empty
            ));
            // Physical exit must survive a full activity queue, including an
            // earlier Stopping and a later stale lifecycle observation.
            for _ in 0..512 {
                reporter.observe(TerminalAgentObservation::Working);
            }
            reporter.observe(TerminalAgentObservation::Stopping);
            reporter.observe(TerminalAgentObservation::Exited { code: Some(7) });
            reporter.observe(TerminalAgentObservation::Stopping);
            worker.pump();
            assert_eq!(
                reporter.snapshot().lifecycle,
                TerminalAgentLifecycle::Exited
            );
            assert_eq!(reporter.snapshot().exit_code, Some(7));
        }
        assert!(reporter.watch.name.lock().unwrap().is_none());

        // Dynamic foreground replacement can fill history while the oldest PTY
        // still retains its reporter. Settlement must reach it even if evicted.
        let oldest = backend
            .terminal_agent_admission()
            .admit(WorkspaceTerminalId::new(), TerminalAgentKind::Codex)
            .unwrap();
        oldest.observe(TerminalAgentObservation::Started);
        worker.pump();
        for _ in 0..129 {
            let newer = backend
                .terminal_agent_admission()
                .admit(WorkspaceTerminalId::new(), TerminalAgentKind::Codex)
                .unwrap();
            newer.observe(TerminalAgentObservation::Started);
        }
        worker.pump();
        oldest.observe(TerminalAgentObservation::Exited { code: None });
        worker.pump();
        assert_eq!(oldest.snapshot().lifecycle, TerminalAgentLifecycle::Exited);
        assert!(
            !worker
                .state
                .terminal
                .terminal_agents
                .contains_key(&oldest.run)
        );
    }

    #[test]
    fn only_changed_run_publishes_once_per_turn_and_identical_state_keeps_revision() {
        let mut run = run();
        run.publish();
        let before = run.snapshot();
        assert_eq!(before.revision, 1);
        run.reduce(TerminalAgentObservation::Started);
        run.reduce(TerminalAgentObservation::Working);
        run.publish();
        let current = run.snapshot();
        assert_eq!(current.revision, before.revision + 1);
        assert!(!Arc::ptr_eq(&before, &current));
        let observation = || TerminalAgentObservation::State {
            working: true,
            input: vec![],
            permission: vec![],
            last_turn: TerminalAgentTurn::InProgress,
        };
        assert!(!run.reduce(observation()));
        run.publish();
        assert!(Arc::ptr_eq(&current, &run.snapshot()));
        run.reduce(TerminalAgentObservation::Lost);
        run.publish();
        assert_eq!(run.snapshot().coverage, TerminalAgentCoverage::Partial);
        assert!(run.reduce(observation()), "full state repairs loss");
        run.publish();
        assert_eq!(run.snapshot().work, TerminalAgentWork::Working);
        run.reduce(TerminalAgentObservation::Exited { code: Some(4) });
        run.publish();
        let settled = run.snapshot();
        assert!(!run.reduce(TerminalAgentObservation::Started));
        run.publish();
        assert!(Arc::ptr_eq(&settled, &run.snapshot()));
        assert_eq!(settled.exit_code, Some(4));
    }

    #[test]
    fn late_started_cannot_reopen_a_stopping_or_settled_run() {
        let mut run = run();
        run.reduce(TerminalAgentObservation::Stopping);
        assert!(!run.reduce(TerminalAgentObservation::Started));
        assert_eq!(run.state.lifecycle, TerminalAgentLifecycle::Stopping);
        run.reduce(TerminalAgentObservation::Exited { code: None });
        assert!(!run.reduce(TerminalAgentObservation::Started));
        assert_eq!(run.state.lifecycle, TerminalAgentLifecycle::Exited);
    }

    #[test]
    fn session_name_changes_are_presentation_only_and_clear_explicitly() {
        let mut run = run();
        run.reduce(TerminalAgentObservation::Started);
        run.reduce(TerminalAgentObservation::Working);
        let work = run.state.work;
        let coverage = run.state.coverage;
        let turn = run.state.last_turn;
        let lifecycle = run.state.lifecycle;
        assert!(run.reduce(TerminalAgentObservation::SessionName {
            name: Some("  会话\n名称\t ".into()),
        }));
        assert_eq!(run.state.session_name.as_deref(), Some("会话名称"));
        assert!(!run.reduce(TerminalAgentObservation::SessionName {
            name: Some("会话名称".into()),
        }));
        assert_eq!(
            (
                run.state.work,
                run.state.coverage,
                run.state.last_turn,
                run.state.lifecycle
            ),
            (work, coverage, turn, lifecycle)
        );
        assert!(run.reduce(TerminalAgentObservation::SessionName { name: None }));
        assert_eq!(run.state.session_name, None);
        assert_eq!(run.state.work, work);
    }

    #[test]
    fn stop_attempt_does_not_prove_ready() {
        let mut run = run();
        run.reduce(TerminalAgentObservation::Started);
        run.reduce(TerminalAgentObservation::Working);
        run.reduce(TerminalAgentObservation::StopAttempt);
        assert_eq!(run.state.work, TerminalAgentWork::Unknown);
        assert_eq!(run.state.last_turn, TerminalAgentTurn::InProgress);
        run.reduce(TerminalAgentObservation::SessionEnded);
        assert_eq!(run.state.work, TerminalAgentWork::Unknown);
        assert_eq!(run.state.last_turn, TerminalAgentTurn::Ended);
        run.reduce(TerminalAgentObservation::Ready {
            turn: TerminalAgentTurn::Ended,
        });
        assert_eq!(run.state.work, TerminalAgentWork::Ready);
        assert_eq!(run.state.last_turn, TerminalAgentTurn::Ended);
    }

    #[test]
    fn native_session_change_resets_activity_without_claiming_readiness() {
        let mut run = run();
        run.reduce(TerminalAgentObservation::Connected { complete: false });
        run.reduce(TerminalAgentObservation::WaitingForPermission {
            request: "previous".into(),
        });
        run.reduce(TerminalAgentObservation::SessionSelected);
        assert_eq!(run.state.work, TerminalAgentWork::Unknown);
        assert_eq!(run.state.last_turn, TerminalAgentTurn::Unknown);
        assert_eq!(run.state.coverage, TerminalAgentCoverage::Partial);
        run.reduce(TerminalAgentObservation::Working);
        assert_eq!(run.state.work, TerminalAgentWork::Working);
        run.reduce(TerminalAgentObservation::Lost);
        run.reduce(TerminalAgentObservation::SessionSelected);
        run.reduce(TerminalAgentObservation::Working);
        assert_eq!(run.state.work, TerminalAgentWork::Unknown);
    }

    #[test]
    fn lost_remains_unknown_even_after_reconnect() {
        let mut run = run();
        run.reduce(TerminalAgentObservation::Started);
        run.reduce(TerminalAgentObservation::Connected { complete: true });
        run.reduce(TerminalAgentObservation::Working);
        run.reduce(TerminalAgentObservation::Lost);
        run.reduce(TerminalAgentObservation::Connected { complete: true });
        run.reduce(TerminalAgentObservation::Working);
        assert_eq!(run.state.work, TerminalAgentWork::Unknown);
        assert_eq!(run.state.coverage, TerminalAgentCoverage::Partial);
    }

    #[test]
    fn native_idle_does_not_invent_a_completed_turn() {
        let mut run = run();
        run.reduce(TerminalAgentObservation::Connected { complete: false });
        run.reduce(TerminalAgentObservation::Idle);
        assert_eq!(run.state.work, TerminalAgentWork::Ready);
        assert_eq!(run.state.last_turn, TerminalAgentTurn::Unknown);
        run.reduce(TerminalAgentObservation::Connected { complete: false });
        assert_eq!(run.state.work, TerminalAgentWork::Ready);
    }

    #[test]
    fn state_resynchronizes_waits_after_loss_and_ready_recovers_idle() {
        let mut run = run();
        run.reduce(TerminalAgentObservation::Lost);
        run.reduce(TerminalAgentObservation::State {
            working: true,
            input: vec!["form".into()],
            permission: vec!["approval".into()],
            last_turn: TerminalAgentTurn::InProgress,
        });
        assert_eq!(run.state.work, TerminalAgentWork::WaitingForPermission);
        run.reduce(TerminalAgentObservation::State {
            working: false,
            input: Vec::new(),
            permission: Vec::new(),
            last_turn: TerminalAgentTurn::Ended,
        });
        assert_eq!(run.state.work, TerminalAgentWork::Ready);
        assert!(run.waits.is_empty());
        assert_eq!(run.state.last_turn, TerminalAgentTurn::Ended);
        run.reduce(TerminalAgentObservation::Lost);
        run.reduce(TerminalAgentObservation::Ready {
            turn: TerminalAgentTurn::Ended,
        });
        assert_eq!(run.state.work, TerminalAgentWork::Ready);
        assert_eq!(run.state.coverage, TerminalAgentCoverage::Partial);
    }

    #[test]
    fn incremental_waits_are_bounded_and_require_native_resynchronization_after_overflow() {
        let mut run = run();
        for request in 0..128 {
            run.reduce(TerminalAgentObservation::WaitingForInput {
                request: request.to_string(),
            });
        }
        assert_eq!(run.waits.len(), 128);
        run.reduce(TerminalAgentObservation::WaitingForPermission {
            request: "0".into(),
        });
        assert_eq!(
            run.waits.len(),
            128,
            "an existing request can change kind at capacity"
        );
        run.reduce(TerminalAgentObservation::WaitingForInput {
            request: "overflow".into(),
        });
        assert!(run.waits.is_empty());
        assert_eq!(run.state.work, TerminalAgentWork::Unknown);
        assert_eq!(run.state.coverage, TerminalAgentCoverage::Partial);
        run.reduce(TerminalAgentObservation::Working);
        assert_eq!(run.state.work, TerminalAgentWork::Unknown);
        run.reduce(TerminalAgentObservation::Idle);
        assert_eq!(run.state.work, TerminalAgentWork::Ready);
        run.reduce(TerminalAgentObservation::WaitingForInput {
            request: String::new(),
        });
        assert!(run.waits.is_empty());
        assert_eq!(run.state.work, TerminalAgentWork::Unknown);
    }

    #[test]
    fn parallel_waits_survive_until_resolved() {
        let mut run = run();
        run.reduce(TerminalAgentObservation::WaitingForPermission {
            request: "a".into(),
        });
        run.reduce(TerminalAgentObservation::WaitingForInput {
            request: "b".into(),
        });
        assert_eq!(run.state.work, TerminalAgentWork::WaitingForInput);
        run.reduce(TerminalAgentObservation::RequestResolved {
            request: "b".into(),
        });
        assert_eq!(run.state.work, TerminalAgentWork::WaitingForPermission);
        run.reduce(TerminalAgentObservation::RequestResolved {
            request: "a".into(),
        });
        assert_eq!(run.state.work, TerminalAgentWork::Working);
    }

    #[test]
    fn late_resolution_does_not_reopen_a_settled_turn() {
        let mut run = run();
        run.reduce(TerminalAgentObservation::WaitingForPermission {
            request: "a".into(),
        });
        run.reduce(TerminalAgentObservation::Ready {
            turn: TerminalAgentTurn::Ended,
        });
        run.reduce(TerminalAgentObservation::RequestResolved {
            request: "a".into(),
        });
        assert_eq!(run.state.work, TerminalAgentWork::Ready);
        assert_eq!(run.state.last_turn, TerminalAgentTurn::Ended);
        assert!(run.waits.is_empty());
    }

    #[test]
    fn exit_is_terminal_and_keeps_code() {
        let mut run = run();
        run.reduce(TerminalAgentObservation::Exited { code: Some(7) });
        assert_eq!(run.state.lifecycle, TerminalAgentLifecycle::Exited);
        assert_eq!(run.state.exit_code, Some(7));
        assert!(!run.reduce(TerminalAgentObservation::Started));
        assert_eq!(run.state.lifecycle, TerminalAgentLifecycle::Exited);
    }
}
