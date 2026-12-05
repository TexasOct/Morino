//! Origin-bound, one-redemption output grants. Never retain a grant in a result
//! ledger. Workspace authority -> result ledger -> this registry is the lock order.
use std::{
    collections::HashMap,
    io::Read,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use octarium_api::{BackendHandle, ServiceId, WorkspaceKey};
use octarium_protocol::{OutputErrorCode, OutputGrant};
use octarium_sync::PoisonExt;
use octarium_wire::{
    WIRE_SCHEMA_VERSION,
    error::{WireBackendError, WireErrorCode},
    pty::WirePtyOutputGrant,
};
use tokio::sync::Notify;

// Preserve the existing >64-terminal navigation workload while bounding
// outstanding byte credit to 128 * 256 KiB = 32 MiB process-wide.
const MAX_STREAMS: usize = 128;
const PER_ORIGIN: usize = 96;
const TTL: Duration = Duration::from_secs(10);

pub(crate) struct OutputLease {
    pub workspace: WorkspaceKey,
    pub service: ServiceId,
    pub terminal: u64,
    pub cursor: u64,
    pub program_status: bool,
    pub backend: BackendHandle,
    pub signal: Arc<Notify>,
    revoked: AtomicBool,
    revocation: Notify,
}
impl OutputLease {
    pub fn revoked(&self) -> bool {
        self.revoked.load(Ordering::Acquire)
    }
    /// Separate from producer wakes: a blocked write must not consume a
    /// publication that the pump still needs to observe after sending.
    pub async fn wait_for_revocation(&self) {
        if !self.revoked() {
            self.revocation.notified().await;
        }
    }

    fn revoke(&self) {
        self.revoked.store(true, Ordering::Release);
        self.signal.notify_one();
        self.revocation.notify_one();
    }
}
struct Grant {
    secret: OutputGrant,
    until: Instant,
    lease: Arc<OutputLease>,
}
#[derive(Default)]
struct Origin {
    highwater: u64,
    request_highwater: u64,
    grants: Vec<Grant>,
    streams: Vec<Weak<OutputLease>>,
}
#[derive(Default)]
struct Inner {
    stopping: bool,
    origins: HashMap<u64, Origin>,
    live: Vec<Weak<OutputLease>>,
}
#[derive(Default)]
pub(crate) struct OutputRegistry {
    inner: Mutex<Inner>,
}

impl OutputRegistry {
    pub fn register(&self, origin: u64) {
        let mut inner = self.inner.lock_or_recover();
        if !inner.stopping {
            inner.origins.entry(origin).or_default();
        }
    }
    pub fn issue(
        &self,
        origin: u64,
        (seq, request_seq): (u64, u64),
        workspace: WorkspaceKey,
        backend: BackendHandle,
        terminal: u64,
        (cursor, program_status): (u64, bool),
    ) -> Result<WirePtyOutputGrant, WireBackendError> {
        // Keep entropy I/O outside the lock shared by asynchronous output
        // admission, input and revocation.
        let mut secret = [0; 32];
        std::fs::File::open("/dev/urandom")
            .and_then(|mut f| f.read_exact(&mut secret))
            .map_err(|_| error(WireErrorCode::WorkerFailed))?;
        let mut inner = self.inner.lock_or_recover();
        if inner.stopping {
            return Err(error(WireErrorCode::Stopping));
        }
        let now = Instant::now();
        for origin in inner.origins.values_mut() {
            origin
                .grants
                .retain(|g| g.until > now && !g.lease.revoked());
            origin.streams.retain(|s| s.strong_count() > 0);
        }
        // Revocation removes authority immediately, not resource ownership:
        // count leases until the lane and both its directions actually finish.
        // This survives removing an origin and concurrent re-acquisition.
        inner.live.retain(|lease| lease.strong_count() > 0);
        let count = inner.live.len();
        let owner = inner
            .origins
            .get_mut(&origin)
            .ok_or_else(|| error(WireErrorCode::Closed))?;
        if seq == 0
            || seq <= owner.highwater
            || request_seq == 0
            || request_seq <= owner.request_highwater
        {
            return Err(error(WireErrorCode::ResultNotRetained));
        }
        if count >= MAX_STREAMS || owner.grants.len() + owner.streams.len() >= PER_ORIGIN {
            return Err(error(WireErrorCode::QueueFull));
        }
        let lease = Arc::new(OutputLease {
            workspace,
            service: backend.identity(),
            backend,
            terminal,
            cursor,
            program_status,
            signal: Arc::default(),
            revoked: AtomicBool::new(false),
            revocation: Notify::new(),
        });
        owner.highwater = seq;
        owner.request_highwater = request_seq;
        owner.grants.push(Grant {
            secret: OutputGrant(secret),
            until: now + TTL,
            lease: lease.clone(),
        });
        inner.live.push(Arc::downgrade(&lease));
        Ok(WirePtyOutputGrant {
            schema: WIRE_SCHEMA_VERSION,
            grant: secret,
            binary_input: true,
        })
    }
    pub fn redeem(&self, secret: &OutputGrant) -> Result<Arc<OutputLease>, OutputErrorCode> {
        let mut inner = self.inner.lock_or_recover();
        if inner.stopping {
            return Err(OutputErrorCode::Stopping);
        }
        for owner in inner.origins.values_mut() {
            if let Some(index) = owner
                .grants
                .iter()
                .position(|g| equal(&g.secret.0, &secret.0))
            {
                let grant = owner.grants.swap_remove(index);
                if grant.until <= Instant::now() {
                    return Err(OutputErrorCode::Expired);
                }
                if grant.lease.revoked() {
                    return Err(OutputErrorCode::Revoked);
                }
                owner.streams.push(Arc::downgrade(&grant.lease));
                return Ok(grant.lease);
            }
        }
        Err(OutputErrorCode::Unauthorized)
    }
    /// Linearize admission with authority revocation. This callback may only
    /// try-enqueue locally; never wait for PTY I/O or a network write here.
    pub(crate) fn admit_input(&self, lease: &OutputLease, admit: impl FnOnce()) -> bool {
        let inner = self.inner.lock_or_recover();
        if inner.stopping || lease.revoked() {
            return false;
        }
        admit();
        true
    }
    pub fn release_scope(&self, origin: u64, workspace: &WorkspaceKey) {
        let mut inner = self.inner.lock_or_recover();
        if let Some(owner) = inner.origins.get_mut(&origin) {
            owner.revoke(Some(workspace));
        }
    }
    pub fn retire(&self, workspace: &WorkspaceKey) {
        for owner in self.inner.lock_or_recover().origins.values_mut() {
            owner.revoke(Some(workspace));
        }
    }
    pub fn release_origin(&self, origin: u64) {
        if let Some(mut owner) = self.inner.lock_or_recover().origins.remove(&origin) {
            owner.revoke(None);
        }
    }
    pub fn shutdown(&self) {
        let mut inner = self.inner.lock_or_recover();
        inner.stopping = true;
        for (_, mut owner) in inner.origins.drain() {
            owner.revoke(None);
        }
    }
}
impl Origin {
    fn revoke(&mut self, workspace: Option<&WorkspaceKey>) {
        let matches = |lease: &OutputLease| workspace.is_none_or(|w| &lease.workspace == w);
        self.grants.retain(|g| {
            if matches(&g.lease) {
                g.lease.revoke();
                false
            } else {
                true
            }
        });
        self.streams.retain(|s| match s.upgrade() {
            Some(s) if matches(&s) => {
                s.revoke();
                true
            }
            Some(_) => true,
            None => false,
        });
    }
}
#[cfg(test)]
mod tests;

fn equal(a: &[u8; 32], b: &[u8; 32]) -> bool {
    a.iter().zip(b).fold(0, |v, (a, b)| v | (a ^ b)) == 0
}
fn error(code: WireErrorCode) -> WireBackendError {
    WireBackendError::new(
        code,
        "PTY output authorization unavailable; acquire a new observation",
    )
}
