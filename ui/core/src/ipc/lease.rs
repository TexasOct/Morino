//! Workspace-scoped observation lease lifetimes and deferred revocation.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, Weak},
};

use octarium_api::WorkspaceKey;
use octarium_sync::PoisonExt;

pub type Wake = Arc<dyn Fn() + Send + Sync>;

/// Consumer handle registered on a workspace lease for deferred revocation on teardown.
pub trait Revocable: Send + Sync {
    fn revoke_deferred(&self, reason: String) -> Option<Wake>;
}

#[derive(Default)]
pub struct LeaseScopes(Mutex<Scopes>);

#[derive(Default)]
struct Scopes {
    closed: Option<String>,
    current: HashMap<WorkspaceKey, Arc<LeaseScope>>,
    all: Vec<(WorkspaceKey, Weak<LeaseScope>)>,
}

#[derive(Default)]
pub struct LeaseScope(Mutex<Scope>);

#[derive(Default)]
struct Scope {
    revoked: Option<String>,
    consumers: Vec<Weak<dyn Revocable>>,
}

impl LeaseScope {
    pub fn check(&self) -> Result<(), String> {
        match &self.0.lock_or_recover().revoked {
            Some(reason) => Err(reason.clone()),
            None => Ok(()),
        }
    }

    pub fn register<T: Revocable + 'static>(&self, consumer: &Arc<T>) -> Result<(), String> {
        let mut scope = self.0.lock_or_recover();
        if let Some(reason) = &scope.revoked {
            return Err(reason.clone());
        }
        scope
            .consumers
            .retain(|consumer| consumer.strong_count() != 0);
        let weak = Arc::downgrade(consumer) as Weak<dyn Revocable>;
        scope.consumers.push(weak);
        Ok(())
    }

    pub fn revoke(&self, reason: &str) {
        for wake in self.revoke_deferred(reason) {
            wake();
        }
    }

    fn revoke_deferred(&self, reason: &str) -> Vec<Wake> {
        let consumers = {
            let mut scope = self.0.lock_or_recover();
            scope.revoked.get_or_insert_with(|| reason.to_owned());
            std::mem::take(&mut scope.consumers)
        };
        consumers
            .into_iter()
            .filter_map(|consumer| consumer.upgrade())
            .filter_map(|consumer| consumer.revoke_deferred(reason.to_owned()))
            .collect()
    }
}

impl LeaseScopes {
    pub fn acquired(&self, key: WorkspaceKey) {
        let mut scopes = self.0.lock_or_recover();
        let scope = Arc::new(LeaseScope::default());
        if let Some(reason) = &scopes.closed {
            scope.revoke(reason);
        }
        scopes.all.retain(|(_, scope)| scope.strong_count() != 0);
        scopes.all.push((key.clone(), Arc::downgrade(&scope)));
        scopes.current.insert(key, scope);
    }

    pub fn scope(&self, key: &WorkspaceKey) -> Arc<LeaseScope> {
        let scopes = self.0.lock_or_recover();
        scopes.current.get(key).cloned().unwrap_or_else(|| {
            let scope = Arc::new(LeaseScope::default());
            scope.revoke("workspace output observation was not acquired");
            scope
        })
    }

    pub fn revoke_workspace(&self, key: &WorkspaceKey, reason: &str) {
        let victims: Vec<_> = {
            let mut scopes = self.0.lock_or_recover();
            scopes.current.remove(key);
            scopes
                .all
                .iter()
                .filter(|(workspace, _)| workspace == key)
                .filter_map(|(_, scope)| scope.upgrade())
                .collect()
        };
        let wakes: Vec<_> = victims
            .into_iter()
            .flat_map(|scope| scope.revoke_deferred(reason))
            .collect();
        for wake in wakes {
            wake();
        }
    }

    /// Revoke every inbox now; the caller owns notification ordering relative
    /// to original outcomes and subscription closure.
    pub fn revoke_all_deferred(&self, reason: &str) -> Vec<Wake> {
        let victims: Vec<_> = {
            let mut scopes = self.0.lock_or_recover();
            scopes.closed.get_or_insert_with(|| reason.to_owned());
            let victims = scopes
                .all
                .drain(..)
                .filter_map(|(_, scope)| scope.upgrade())
                .collect();
            scopes.current.clear();
            victims
        };
        victims
            .into_iter()
            .flat_map(|scope| scope.revoke_deferred(reason))
            .collect()
    }
}
