//! Worker-side [`WorkerPlugin`] implementation for Terminal bindings.

use std::sync::{Arc, atomic::AtomicU64};

use octarium_ui_core::runtime::worker::{DetachReason, WorkerEvent, WorkerHost, WorkerPlugin};

use crate::binding::{BindingOwner, Retained};

pub struct TerminalFeature<O> {
    pub(super) retained: Retained<O>,
    pub(super) request: Arc<AtomicU64>,
}

impl<O: BindingOwner + Send + Sync + 'static> WorkerPlugin for TerminalFeature<O> {
    fn id(&self) -> &'static str {
        "octarium.terminal"
    }

    fn event(&mut self, event: WorkerEvent<'_>, _host: &mut dyn WorkerHost) {
        match event {
            WorkerEvent::ScopeAttached { scope } => {
                let Ok(owner) = scope.owner.clone().downcast::<O>() else {
                    return;
                };
                let _ = self.retained.admission(&self.request).publish_observation(
                    scope.request,
                    scope.workspace,
                    scope.root,
                    scope.daemon_service.clone(),
                    &owner,
                );
            }
            WorkerEvent::ScopeDetached { scope, reason } => {
                match reason {
                    DetachReason::Archived | DetachReason::LinkLost | DetachReason::Parked => {
                        self.retained.withdraw_current(scope.workspace);
                    }
                    DetachReason::Stopped | DetachReason::Reset | DetachReason::Released => {
                        let _ = self.retained.clear_current();
                    }
                    DetachReason::Reconnect | DetachReason::Unselected => {
                        if matches!(reason, DetachReason::Unselected) && scope.reconnecting {
                            let _ = self.retained.clear_current();
                        }
                    }
                }
                self.retained.park_current();
            }
            WorkerEvent::Revalidate { .. } => self.retained.wake_current(),
            WorkerEvent::Archived { key } => self.retained.withdraw_current(key),
            WorkerEvent::Shutdown => self.retained.park_current(),
            WorkerEvent::ActivityChanged(_) | WorkerEvent::MemoryWarning => {}
            _ => {}
        }
    }
}
