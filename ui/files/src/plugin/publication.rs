//! Latest-wins Files publication payload and snapshot updates.

use std::sync::{Arc, Mutex};

use octarium_sync::PoisonExt;
use octarium_ui_core::runtime::scope::{PublicationSlot, ScopeStamp, Scoped};
use tokio::sync::Notify;

use crate::browser::FilesView;

/// Latest-wins publication payload emitted by [`super::FilesFeature`] to the UI.
#[derive(Clone, Default, PartialEq)]
pub struct FilesPublication {
    pub view: FilesView,
    pub editor_error: Option<String>,
}

#[derive(Clone)]
pub(super) struct Publisher {
    slot: Arc<PublicationSlot<FilesPublication>>,
    latest: Arc<Mutex<Scoped<FilesPublication>>>,
}

impl Publisher {
    pub(super) fn new(ui_wake: Arc<Notify>) -> Self {
        Self {
            slot: Arc::new(PublicationSlot::new(ui_wake)),
            latest: Arc::new(Mutex::new(Scoped {
                scope: ScopeStamp::default(),
                value: FilesPublication::default(),
            })),
        }
    }

    pub(super) fn try_take(&self) -> Option<Scoped<FilesPublication>> {
        self.slot.try_take()
    }

    pub(super) fn try_take_for_scope(
        &self,
        scope: &ScopeStamp,
    ) -> Option<Scoped<FilesPublication>> {
        self.slot.try_take_if(|pending| pending.matches(scope))
    }

    pub(super) fn snapshot(&self) -> Scoped<FilesPublication> {
        self.latest.lock_or_recover().clone()
    }

    pub(super) fn snapshot_for_scope(
        &self,
        scope: &ScopeStamp,
    ) -> Option<Scoped<FilesPublication>> {
        let latest = self.latest.lock_or_recover();
        latest.scope.matches(scope).then(|| latest.clone())
    }

    pub(super) fn publish(&self, scope: ScopeStamp, next: FilesPublication) -> bool {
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

    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn publish_for_test(&self, scope: ScopeStamp, publication: FilesPublication) {
        *self.latest.lock_or_recover() = Scoped {
            scope: scope.clone(),
            value: publication.clone(),
        };
        self.slot.publish(scope, publication);
    }
}
