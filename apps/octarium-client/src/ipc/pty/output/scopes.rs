//! Local observation lifetimes. An old opener never follows a reacquired lease.
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, Weak},
};

use octarium_api::WorkspaceKey;
use octarium_sync::PoisonExt;

use super::Shared;

#[derive(Default)]
pub(crate) struct OutputScopes(Mutex<Scopes>);
#[derive(Default)]
struct Scopes {
    closed: Option<String>,
    current: HashMap<WorkspaceKey, Arc<OutputScope>>,
    all: Vec<(WorkspaceKey, Weak<OutputScope>)>,
}
#[derive(Default)]
pub(crate) struct OutputScope(Mutex<Scope>);
#[derive(Default)]
struct Scope {
    revoked: Option<String>,
    streams: Vec<Weak<Shared>>,
}
impl OutputScope {
    pub(crate) fn check(&self) -> Result<(), String> {
        match &self.0.lock_or_recover().revoked {
            Some(reason) => Err(reason.clone()),
            None => Ok(()),
        }
    }
    pub(super) fn register(&self, stream: &Arc<Shared>) -> Result<(), String> {
        let mut scope = self.0.lock_or_recover();
        if let Some(reason) = &scope.revoked {
            return Err(reason.clone());
        }
        scope.streams.retain(|stream| stream.strong_count() != 0);
        scope.streams.push(Arc::downgrade(stream));
        Ok(())
    }
    pub(crate) fn revoke(&self, reason: &str) {
        for wake in self.revoke_deferred(reason) {
            wake();
        }
    }

    fn revoke_deferred(&self, reason: &str) -> Vec<super::Wake> {
        let streams = {
            let mut scope = self.0.lock_or_recover();
            scope.revoked.get_or_insert_with(|| reason.to_owned());
            std::mem::take(&mut scope.streams)
        };
        streams
            .into_iter()
            .filter_map(|stream| stream.upgrade())
            .filter_map(|stream| stream.revoke_deferred(reason.to_owned()))
            .collect()
    }
}
impl OutputScopes {
    pub(crate) fn acquired(&self, key: WorkspaceKey) {
        let mut scopes = self.0.lock_or_recover();
        let scope = Arc::new(OutputScope::default());
        if let Some(reason) = &scopes.closed {
            scope.revoke(reason);
        }
        scopes.all.retain(|(_, scope)| scope.strong_count() != 0);
        scopes.all.push((key.clone(), Arc::downgrade(&scope)));
        scopes.current.insert(key, scope);
    }
    pub(crate) fn scope(&self, key: &WorkspaceKey) -> Arc<OutputScope> {
        let scopes = self.0.lock_or_recover();
        scopes.current.get(key).cloned().unwrap_or_else(|| {
            let scope = Arc::new(OutputScope::default());
            scope.revoke("workspace output observation was not acquired");
            scope
        })
    }
    pub(crate) fn revoke_workspace(&self, key: &WorkspaceKey, reason: &str) {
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
    pub(crate) fn revoke_all_deferred(&self, reason: &str) -> Vec<super::Wake> {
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
