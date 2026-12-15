use std::{
    sync::{
        OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

use octarium_domain::{
    session::identity::SessionId,
    workspace::{WorkspaceFileId, WorkspaceId},
};
use serde::{Deserialize, Deserializer, Serialize, de};

use crate::error::{BackendError, ErrorCode};

/// Persisted once by backend storage; independent of endpoint and process address.
#[derive(Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd, Serialize)]
#[serde(transparent)]
pub struct BackendId(String);

impl BackendId {
    pub fn parse(value: impl Into<String>) -> Result<Self, &'static str> {
        let value = value.into();
        if value.is_empty()
            || value.len() > 128
            || value.chars().any(|c| c.is_control() || c.is_whitespace())
        {
            return Err("invalid backend identity");
        }
        Ok(Self(value))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
impl<'de> Deserialize<'de> for BackendId {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Self::parse(String::deserialize(d)?).map_err(de::Error::custom)
    }
}

/// A fresh epoch must be allocated for every service lifetime.
#[derive(Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub struct ServiceId {
    pub backend: BackendId,
    pub epoch: u128,
}

/// Allocates a fresh service identity for one service lifetime.
///
/// The same identity scopes the runtime service, the request/query queues and
/// the event hub, so a lease issued by the execution owner validates against
/// that backend. Distinct across rapid service lifetimes because it mixes a
/// process-wide counter with the wall clock.
pub fn allocate_service_id(backend_id: BackendId) -> Result<ServiceId, BackendError> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    static PREFIX: OnceLock<Result<u64, BackendError>> = OnceLock::new();
    allocate_service_epoch(
        &COUNTER,
        &PREFIX,
        SystemTime::now,
        std::process::id(),
        backend_id,
    )
}

/// Panicking form of [`allocate_service_id`] for call sites that cannot carry
/// an error: it panics once the service id space is exhausted.
pub fn allocate_service_id_or_panic(backend_id: BackendId) -> ServiceId {
    allocate_service_id(backend_id).expect("service id space is exhausted")
}

fn checked_service_prefix(now: SystemTime, pid: u32) -> Result<u64, BackendError> {
    let nanos = now
        .duration_since(UNIX_EPOCH)
        .map_err(|_| {
            BackendError::new(ErrorCode::Closed, "service epoch clock precedes UNIX epoch")
        })?
        .as_nanos();
    let nanos = u64::try_from(nanos).map_err(|_| {
        BackendError::new(ErrorCode::Closed, "service epoch clock prefix exceeds u64")
    })?;
    let prefix = nanos ^ u64::from(pid);
    if prefix == 0 {
        return Err(BackendError::new(
            ErrorCode::Closed,
            "service epoch clock/process prefix is zero",
        ));
    }
    Ok(prefix)
}

/// One process-wide checked namespace. The fixed prefix separates process
/// lifetimes probabilistically; within a process uniqueness is unconditional.
fn allocate_service_epoch(
    counter: &AtomicU64,
    prefix: &OnceLock<Result<u64, BackendError>>,
    now: impl FnOnce() -> SystemTime,
    pid: u32,
    backend_id: BackendId,
) -> Result<ServiceId, BackendError> {
    let prefix = prefix
        .get_or_init(|| checked_service_prefix(now(), pid))
        .clone()?;
    allocate_epoch(counter, prefix, backend_id)
}

/// Packs the namespace prefix into the high 64 bits and the per-process
/// sequence into the low 64 bits.
fn allocate_epoch(
    counter: &AtomicU64,
    prefix: u64,
    backend: BackendId,
) -> Result<ServiceId, BackendError> {
    let mut current = counter.load(Ordering::SeqCst);
    loop {
        let next = current.checked_add(1).ok_or_else(|| {
            BackendError::new(ErrorCode::Closed, "service epoch sequence exhausted")
        })?;
        match counter.compare_exchange(current, next, Ordering::SeqCst, Ordering::SeqCst) {
            Ok(_) => {
                return Ok(ServiceId {
                    backend,
                    epoch: (u128::from(prefix) << 64) | u128::from(next),
                });
            }
            Err(actual) => current = actual,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub struct WorkspaceKey {
    pub backend: BackendId,
    pub workspace: WorkspaceId,
}
/// Durable registry session IDs preserve whitespace, unlike editable labels.
pub(crate) fn is_durable_session_id(session: &SessionId) -> bool {
    !session.0.is_empty() && session.0.len() <= 512 && !session.0.chars().any(char::is_control)
}

#[derive(Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub struct SessionKey {
    pub workspace: WorkspaceKey,
    pub session: SessionId,
}
#[derive(Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub struct FileKey {
    pub workspace: WorkspaceKey,
    pub file: WorkspaceFileId,
}
#[derive(Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub struct RequestId {
    pub service: ServiceId,
    pub sequence: u64,
}
#[derive(Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub struct EventCursor {
    pub service: ServiceId,
    pub revision: u64,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum ResourceKey {
    Backend(BackendId),
    Workspace(WorkspaceKey),
    Session(SessionKey),
    File(FileKey),
}

/// Exact process generation, distinct from a service revision or opening token.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RuntimeLease {
    pub service: ServiceId,
    pub session: SessionKey,
    pub generation: u64,
}
/// Backend-issued identity. The sequence has meaning only within this lease;
/// it is unrelated to the runtime's transport request identifiers.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct QueueItemId {
    lease: RuntimeLease,
    sequence: std::num::NonZeroU64,
}
impl QueueItemId {
    pub fn new(lease: RuntimeLease, sequence: std::num::NonZeroU64) -> Self {
        Self { lease, sequence }
    }
    pub fn lease(&self) -> &RuntimeLease {
        &self.lease
    }
    pub fn sequence(&self) -> std::num::NonZeroU64 {
        self.sequence
    }
}
/// One Backend-owned blocking dialog incarnation within a service lifetime.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ExtensionRequestVersion(std::num::NonZeroU64);

impl ExtensionRequestVersion {
    pub fn new(sequence: std::num::NonZeroU64) -> Self {
        Self(sequence)
    }

    pub fn get(self) -> u64 {
        self.0.get()
    }
}

/// One accepted editor-text intent within a Backend service lifetime.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct EditorTextVersion(std::num::NonZeroU64);

impl EditorTextVersion {
    pub fn new(sequence: std::num::NonZeroU64) -> Self {
        Self(sequence)
    }

    pub fn get(self) -> u64 {
        self.0.get()
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PreparationToken {
    pub service: ServiceId,
    pub sequence: u64,
    pub revision: u64,
}

impl ServiceId {
    pub fn validate_request(&self, request: &RequestId) -> Result<(), BackendError> {
        self.validate_service(&request.service)
    }
    pub fn validate_workspace(&self, workspace: &WorkspaceKey) -> Result<(), BackendError> {
        if self.backend != workspace.backend {
            return Err(BackendError::new(
                ErrorCode::WrongBackend,
                "resource belongs to another backend",
            ));
        }
        Ok(())
    }
    pub fn validate_service(&self, service: &ServiceId) -> Result<(), BackendError> {
        if self.backend != service.backend {
            return Err(BackendError::new(
                ErrorCode::WrongBackend,
                "request belongs to another backend",
            ));
        }
        if self.epoch != service.epoch {
            return Err(BackendError::new(
                ErrorCode::StaleService,
                "request belongs to an earlier service lifetime",
            ));
        }
        Ok(())
    }
}
impl RuntimeLease {
    /// Revalidate against the current owner before stop and again before acknowledging it.
    pub fn validate_current(&self, current: &Self) -> Result<(), BackendError> {
        current.service.validate_service(&self.service)?;
        current
            .service
            .validate_workspace(&self.session.workspace)?;
        if self.session != current.session || self.generation != current.generation {
            return Err(BackendError::new(
                ErrorCode::StaleGeneration,
                "runtime identity or generation changed",
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, UNIX_EPOCH};

    use super::*;
    use crate::error::ErrorCode;

    #[test]
    fn service_prefix_checks_time_width_zero_and_fixed_boundaries() {
        let fixed = UNIX_EPOCH + Duration::from_nanos(42);
        assert_eq!(checked_service_prefix(fixed, 7).unwrap(), 42 ^ 7);
        assert_eq!(checked_service_prefix(fixed, 7).unwrap(), 42 ^ 7);
        let cases = [
            (
                UNIX_EPOCH - Duration::from_nanos(1),
                7,
                "service epoch clock precedes UNIX epoch",
            ),
            (
                UNIX_EPOCH + Duration::from_nanos(u64::MAX) + Duration::from_nanos(1),
                7,
                "service epoch clock prefix exceeds u64",
            ),
            (
                UNIX_EPOCH + Duration::from_nanos(7),
                7,
                "service epoch clock/process prefix is zero",
            ),
        ];
        for (time, pid, detail) in cases {
            let error = checked_service_prefix(time, pid).unwrap_err();
            assert_eq!(error.code, ErrorCode::Closed);
            assert_eq!(error.detail, detail);
        }
        assert_eq!(
            checked_service_prefix(UNIX_EPOCH + Duration::from_nanos(u64::MAX), 0).unwrap(),
            u64::MAX
        );
        assert_eq!(checked_service_prefix(UNIX_EPOCH, 7).unwrap(), 7);
    }

    #[test]
    fn service_prefix_failure_is_cached_without_spending_or_resetting_sequence() {
        let backend = BackendId::parse("checked-prefix-cache").unwrap();
        let counter = AtomicU64::new(19);
        let cache = OnceLock::new();
        let first = allocate_service_epoch(
            &counter,
            &cache,
            || UNIX_EPOCH - Duration::from_nanos(1),
            7,
            backend.clone(),
        )
        .unwrap_err();
        let second = allocate_service_epoch(
            &counter,
            &cache,
            || panic!("cached failure must not reinitialize time"),
            7,
            backend.clone(),
        )
        .unwrap_err();
        assert_eq!(first.code, ErrorCode::Closed);
        assert_eq!(second.code, first.code);
        assert_eq!(second.detail, first.detail);
        assert_eq!(counter.load(Ordering::SeqCst), 19);
        let success_cache = OnceLock::new();
        let allocated = allocate_service_epoch(
            &counter,
            &success_cache,
            || UNIX_EPOCH + Duration::from_nanos(42),
            7,
            backend.clone(),
        )
        .unwrap();
        let next = allocate_service_epoch(
            &counter,
            &success_cache,
            || panic!("successful prefix must stay fixed"),
            99,
            backend,
        )
        .unwrap();
        assert_eq!(allocated.epoch, (u128::from(42_u64 ^ 7) << 64) | 20);
        assert_eq!(next.epoch, (u128::from(42_u64 ^ 7) << 64) | 21);
        assert_eq!(counter.load(Ordering::SeqCst), 21);
    }

    #[test]
    fn epoch_allocation_is_checked_unique_with_a_frozen_zero_prefix() {
        let counter = AtomicU64::new(0);
        let backend = BackendId::parse("checked-epochs").unwrap();
        let first = allocate_epoch(&counter, 0, backend.clone()).unwrap();
        let second = allocate_epoch(&counter, 0, backend.clone()).unwrap();
        assert_eq!(first.epoch, 1);
        assert_eq!(second.epoch, 2);
        counter.store(u64::MAX, Ordering::SeqCst);
        assert_eq!(
            allocate_epoch(&counter, 0, backend.clone())
                .unwrap_err()
                .code,
            ErrorCode::Closed
        );
        assert_eq!(counter.load(Ordering::SeqCst), u64::MAX);
        assert!(allocate_epoch(&counter, 0, backend).is_err());
    }

    #[test]
    fn epoch_allocation_packs_a_nonzero_prefix_above_the_sequence() {
        let counter = AtomicU64::new(0);
        let backend = BackendId::parse("packed-epochs").unwrap();
        let first = allocate_epoch(&counter, 7, backend.clone()).unwrap();
        let second = allocate_epoch(&counter, 7, backend).unwrap();
        assert_eq!(first.epoch, (7 << 64) | 1);
        assert_eq!(second.epoch, (7 << 64) | 2);
        assert!(first.epoch < second.epoch);
    }
}
