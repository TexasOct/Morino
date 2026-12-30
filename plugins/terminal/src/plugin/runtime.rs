//! Worker-side [`WorkerPlugin`] implementation for Terminal bindings.

use std::{
    collections::HashSet,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    task::Waker,
};

use morino_api::{ServiceId, WorkspaceKey};
use morino_domain::workspace::WorkspaceTerminalId;
use morino_ui_core::runtime::worker::{DetachReason, WorkerEvent, WorkerHost, WorkerPlugin};

use crate::{
    binding::{BindingOwner, Retained},
    daemon::PtyOpener,
};

pub struct TerminalFeature<O> {
    pub(super) retained: Retained<O>,
    pub(super) request: Arc<AtomicU64>,
    pub(super) live_dirty: Arc<AtomicBool>,
}

impl<O: BindingOwner + Send + Sync + 'static> TerminalFeature<O> {
    fn refresh_live_terminals(
        &self,
        authority_request: u64,
        workspace: WorkspaceKey,
        service: ServiceId,
        opener: PtyOpener,
        waker: Waker,
    ) {
        let retained = self.retained.clone();
        let current_request = self.request.clone();
        let dirty = self.live_dirty.clone();
        crate::executor::runtime().spawn_blocking(move || {
            let Ok(summaries) = opener.list_terminals() else {
                return;
            };
            if current_request.load(Ordering::Acquire) != authority_request {
                return;
            }
            let identities: HashSet<WorkspaceTerminalId> = summaries
                .into_iter()
                .filter_map(|summary| summary.identity)
                .filter_map(|raw| WorkspaceTerminalId::parse(raw).ok())
                .collect();
            retained.set_live_terminals(workspace, service, identities);
            dirty.store(true, Ordering::Release);
            waker.wake();
        });
    }
}

impl<O: BindingOwner + Send + Sync + 'static> WorkerPlugin for TerminalFeature<O> {
    fn id(&self) -> &'static str {
        "morino.terminal"
    }

    fn event(&mut self, event: WorkerEvent<'_>, host: &mut dyn WorkerHost) {
        match event {
            WorkerEvent::ScopeAttached { scope } => {
                let Ok(owner) = scope.owner.clone().downcast::<O>() else {
                    return;
                };
                self.retained.clear_live_terminals_for(None);
                let _ = self.retained.admission(&self.request).publish_observation(
                    scope.request,
                    scope.workspace,
                    scope.root,
                    scope.daemon_service.clone(),
                    &owner,
                );
                self.refresh_live_terminals(
                    scope.request,
                    scope.workspace.clone(),
                    scope.daemon_service.clone(),
                    owner.pty_opener(),
                    host.tasks().waker().clone(),
                );
            }
            WorkerEvent::ScopeDetached { scope, reason } => {
                match reason {
                    DetachReason::Archived | DetachReason::Parked => {
                        self.retained.withdraw_current(scope.workspace);
                        self.retained.park_current();
                    }
                    DetachReason::LinkLost => {
                        self.retained.withdraw_current(scope.workspace);
                        self.retained.detach_current_keeping_display();
                    }
                    DetachReason::Stopped | DetachReason::Reset | DetachReason::Released => {
                        let _ = self.retained.clear_current();
                        self.retained.park_current();
                    }
                    DetachReason::Reconnect | DetachReason::Unselected => {
                        if matches!(reason, DetachReason::Unselected) && scope.reconnecting {
                            let _ = self.retained.clear_current();
                        }
                        self.retained.park_current();
                    }
                }
            }
            WorkerEvent::Revalidate { .. } => {
                self.retained.wake_current();
                if let Some((authority_request, workspace, service, opener)) =
                    self.retained.current_refresh_target()
                {
                    self.refresh_live_terminals(
                        authority_request,
                        workspace,
                        service,
                        opener,
                        host.tasks().waker().clone(),
                    );
                }
            }
            WorkerEvent::Archived { key } => self.retained.withdraw_current(key),
            WorkerEvent::Shutdown => self.retained.park_current(),
            WorkerEvent::ActivityChanged(_) | WorkerEvent::MemoryWarning => {}
            _ => {}
        }
    }

    fn poll(&mut self, host: &mut dyn WorkerHost) -> bool {
        if self.live_dirty.swap(false, Ordering::AcqRel) {
            host.wake_ui();
        }
        false
    }
}
