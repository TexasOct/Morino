//! UI-facing command and publication handle for the Git runtime plugin.

use std::rc::Rc;

use morino_api::ServiceId;
use morino_ui_core::runtime::{
    scope::{ScopeStamp, Scoped},
    worker::RuntimeEnv,
};
use tokio::sync::mpsc;

use super::publication::{GitPublication, Publisher};
use crate::reader::{GitIntent, OverviewDemand, Submit};

#[derive(Clone)]
pub struct GitHandle {
    pub(super) env: RuntimeEnv,
    pub(super) demand: OverviewDemand,
    pub(super) intents: mpsc::Sender<GitIntent>,
    pub(super) publisher: Publisher,
}

impl GitHandle {
    pub fn set_demand(&self, request: u64, service: Option<ServiceId>) {
        let live = self.env.current_request();
        if self.demand.update(live, request, service) {
            self.env.wake_worker();
        }
    }

    pub fn submit(&self, intent: GitIntent) -> Result<(), String> {
        if self.env.current_request() != Some(intent.scope.request) {
            return Err("Git connection changed".into());
        }
        self.intents
            .try_send(intent)
            .map_err(|_| "Git command mailbox busy or unavailable".to_owned())?;
        self.env.wake_worker();
        Ok(())
    }

    pub fn submit_callback(&self) -> Submit {
        let handle = self.clone();
        Rc::new(move |intent| handle.submit(intent))
    }

    pub fn try_take(&self) -> Option<Scoped<GitPublication>> {
        self.publisher.try_take()
    }

    pub fn snapshot(&self) -> GitPublication {
        self.publisher.snapshot()
    }

    pub fn snapshot_for_scope(&self, scope: &ScopeStamp) -> Option<Scoped<GitPublication>> {
        self.publisher.snapshot_for_scope(scope)
    }

    #[cfg(test)]
    pub(crate) fn for_test(env: RuntimeEnv) -> Self {
        Self {
            demand: OverviewDemand::default(),
            intents: mpsc::channel(4).0,
            publisher: Publisher::new(env.ui_wake.clone()),
            env,
        }
    }

    #[cfg(test)]
    pub(crate) fn for_test_with_rx(env: RuntimeEnv) -> (Self, mpsc::Receiver<GitIntent>) {
        let (tx, rx) = mpsc::channel(8);
        (
            Self {
                demand: OverviewDemand::default(),
                intents: tx,
                publisher: Publisher::new(env.ui_wake.clone()),
                env,
            },
            rx,
        )
    }

    #[cfg(test)]
    pub(crate) fn publish_for_test(&self, scope: ScopeStamp, publication: GitPublication) -> bool {
        self.publisher.publish(scope, publication)
    }
}
