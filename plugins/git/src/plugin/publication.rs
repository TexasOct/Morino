//! Latest-wins Git publication payload and snapshot updates.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use octarium_api::WorkspaceKey;
use octarium_sync::PoisonExt;
use octarium_ui_core::runtime::scope::{PublicationSlot, ScopeStamp, Scoped};
use tokio::sync::Notify;

use crate::reader::{GitView, WorkspaceGitSummary};

#[derive(Clone, Default, PartialEq)]
pub struct GitPublication {
    pub view: GitView,
    pub summaries: HashMap<WorkspaceKey, WorkspaceGitSummary>,
}

#[derive(Clone)]
pub(super) struct Publisher {
    slot: Arc<PublicationSlot<GitPublication>>,
    latest: Arc<Mutex<Scoped<GitPublication>>>,
}

impl Publisher {
    pub(super) fn new(ui_wake: Arc<Notify>) -> Self {
        Self {
            slot: Arc::new(PublicationSlot::new(ui_wake)),
            latest: Arc::new(Mutex::new(Scoped {
                scope: ScopeStamp::default(),
                value: GitPublication::default(),
            })),
        }
    }

    pub(super) fn try_take(&self) -> Option<Scoped<GitPublication>> {
        self.slot.try_take()
    }

    pub(super) fn snapshot(&self) -> GitPublication {
        self.latest.lock_or_recover().value.clone()
    }

    pub(super) fn snapshot_for_scope(&self, scope: &ScopeStamp) -> Option<Scoped<GitPublication>> {
        let latest = self.latest.lock_or_recover();
        latest.scope.matches(scope).then(|| latest.clone())
    }

    pub(super) fn publish(&self, scope: ScopeStamp, next: GitPublication) -> bool {
        let mut latest = self.latest.lock_or_recover();
        if latest.value == next && latest.scope == scope {
            return false;
        }
        *latest = Scoped {
            scope: scope.clone(),
            value: next.clone(),
        };
        drop(latest);
        self.slot.publish(scope, next);
        true
    }
}
