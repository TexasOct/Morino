//! UI-facing command and publication handle for the Git runtime plugin.

use std::rc::Rc;

use octarium_api::ServiceId;
use octarium_ui_plugin::api::runtime::RuntimeEnv;
use octarium_ui_runtime::scope::Scoped;
use tokio::sync::mpsc;

use super::publication::{GitPublication, Publisher};
use crate::{
    reader::{GitIntent, OverviewDemand},
    view::git::Submit,
};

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
}
