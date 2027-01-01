//! Live evidence from retained owners. This hub has no session content, and a
//! subscriber holds neither a runtime lease nor a permission consumer grant.
use std::{
    collections::HashMap,
    num::{NonZeroU64, NonZeroUsize},
};

use morino_api::{
    BackendError, Wake,
    events::EventHub,
    identity::{ServiceId, SessionKey},
    observe::summary::{Attention, MemberSummary, ResidentChange, ResidentSubscription},
};
use morino_domain::RuntimeState;
use morino_sessions::resource::SessionResource;

use crate::SUBSCRIPTION_CAPACITY;

pub(super) struct ResidentHub(EventHub<HashMap<SessionKey, MemberSummary>, ResidentChange>);

impl ResidentHub {
    pub(super) fn new(service: ServiceId) -> Self {
        Self(EventHub::new(service, HashMap::new()))
    }

    pub(super) fn subscribe(
        &self,
        wake: Option<Wake>,
    ) -> Result<ResidentSubscription, BackendError> {
        self.0
            .snapshot_subscribe(NonZeroUsize::new(SUBSCRIPTION_CAPACITY).unwrap(), wake)
    }

    pub(super) fn update(
        &self,
        key: &SessionKey,
        resource: &SessionResource,
        epoch: Option<u64>,
    ) -> Result<(), BackendError> {
        let Some(membership_epoch) = epoch.and_then(NonZeroU64::new) else {
            return self.withdraw(key);
        };
        let next = MemberSummary {
            session: key.clone(),
            membership_epoch,
            // Runtime liveness and an idle process are not task result evidence.
            work: resource.member_work(),
            attention: Attention {
                permission: !resource.permissions().is_empty(),
                input: matches!(resource.runtime_state(), RuntimeState::WaitingForInput),
            },
            outcome_preview: resource.member_outcome_preview(),
        };
        self.0.publish_if(
            |rows| rows.get(key) != Some(&next),
            |rows| {
                rows.insert(key.clone(), next.clone());
                ResidentChange::Upsert(next.clone())
            },
        )?;
        Ok(())
    }

    pub(super) fn withdraw(&self, key: &SessionKey) -> Result<(), BackendError> {
        self.0.publish_if(
            |rows| rows.contains_key(key),
            |rows| {
                rows.remove(key);
                ResidentChange::Withdraw(key.clone())
            },
        )?;
        Ok(())
    }

    pub(super) fn close(&self) -> Result<(), BackendError> {
        self.0.close()
    }
}
