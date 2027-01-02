//! Bounded cross-connection idempotency ledger keyed by `client_intent_id`.
//!
//! Unlike the connection-scoped `(origin, RequestId)` ledger, entries here
//! survive the originating connection closing so a reconnected client holding
//! the same authenticated principal can query `request.intent_outcome` or
//! deduplicate retries without blindly replaying side effects.

use std::{
    collections::{HashMap, VecDeque},
    sync::Mutex,
    time::{Duration, Instant},
};

use morino_api::WorkspaceKey;
use morino_protocol::Outcome;
use morino_sync::PoisonExt;
use morino_wire::{
    error::{WireBackendError, WireErrorCode},
    lifecycle::{WireIntentOperationKind, WireIntentOutcomeReply},
};
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::sync::oneshot;

pub const INTENT_LEDGER_CAPACITY: usize = 2048;
pub const INTENT_RETENTION_TTL: Duration = Duration::from_secs(600);
pub const MAX_INTENT_WAITERS: usize = 16;

/// Authenticated caller identity isolating intents across tenants/devices.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub(crate) enum IntentPrincipal {
    Local,
    PairedDevice(String),
    Unauthenticated,
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub(crate) struct IntentKey {
    pub(crate) principal: IntentPrincipal,
    pub(crate) workspace: WorkspaceKey,
    pub(crate) kind: WireIntentOperationKind,
    pub(crate) intent_id: String,
}

/// Result of presenting a `(principal, workspace, kind, client_intent_id)` key.
pub(crate) enum IntentAdmission {
    /// Never seen (or previously expired/abandoned): execute once.
    Fresh,
    /// Same intent and fingerprint is already executing; wait for its outcome.
    Attached(oneshot::Receiver<Value>),
    /// Same intent and fingerprint already reached a terminal outcome.
    Completed(Outcome),
    /// Same intent id reused with a different argument fingerprint.
    Conflict,
    /// Capacity or per-intent waiter cap reached; never evicts live entries.
    Full,
}

enum Entry {
    Pending {
        fingerprint: [u8; 32],
        waiters: Vec<oneshot::Sender<Value>>,
    },
    Completed {
        fingerprint: [u8; 32],
        outcome: Outcome,
        completed_at: Instant,
    },
}

#[derive(Default)]
struct Inner {
    entries: HashMap<IntentKey, Entry>,
    order: VecDeque<IntentKey>,
}

impl Inner {
    fn evict_expired(&mut self, now: Instant) {
        let expired: Vec<IntentKey> = self
            .entries
            .iter()
            .filter_map(|(key, entry)| match entry {
                Entry::Completed { completed_at, .. }
                    if now.saturating_duration_since(*completed_at) >= INTENT_RETENTION_TTL =>
                {
                    Some(key.clone())
                }
                _ => None,
            })
            .collect();
        if expired.is_empty() {
            return;
        }
        for key in &expired {
            self.entries.remove(key);
        }
        self.order.retain(|key| self.entries.contains_key(key));
    }

    fn evict_oldest_completed(&mut self) -> bool {
        let victim = self
            .order
            .iter()
            .find(|key| matches!(self.entries.get(*key), Some(Entry::Completed { .. })))
            .cloned();
        match victim {
            Some(key) => {
                self.entries.remove(&key);
                self.order.retain(|entry| entry != &key);
                true
            }
            None => false,
        }
    }
}

#[derive(Default)]
pub(crate) struct IntentLedger {
    inner: Mutex<Inner>,
}

/// Deterministic SHA-256 fingerprint over a canonical JSON payload.
pub(crate) fn sha256_fingerprint(payload: &impl Serialize) -> Result<[u8; 32], WireBackendError> {
    let bytes = serde_json::to_vec(payload).map_err(|error| {
        WireBackendError::invalid(format!("could not fingerprint request payload: {error}"))
    })?;
    let digest = Sha256::digest(&bytes);
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    Ok(out)
}

fn kind_label(kind: WireIntentOperationKind) -> &'static str {
    match kind {
        WireIntentOperationKind::Command => "command",
        WireIntentOperationKind::Git => "git",
        WireIntentOperationKind::FileAccess => "file_access",
    }
}

fn reply_outcome_label(reply: &WireIntentOutcomeReply) -> &'static str {
    match reply {
        WireIntentOutcomeReply::Pending => "pending",
        WireIntentOutcomeReply::Completed { .. } => "completed",
        WireIntentOutcomeReply::Failed { .. } => "failed",
        WireIntentOutcomeReply::Cancelled => "cancelled",
        WireIntentOutcomeReply::Unknown { .. } => "unknown",
        WireIntentOutcomeReply::Expired => "expired",
    }
}

impl IntentLedger {
    pub(crate) fn begin(&self, key: IntentKey, fingerprint: [u8; 32]) -> IntentAdmission {
        let kind = kind_label(key.kind);
        let (admission, len) = self.begin_at_counted(key, fingerprint, Instant::now());
        let outcome = match &admission {
            IntentAdmission::Fresh => "fresh",
            IntentAdmission::Attached(_) => "dedup_attached",
            IntentAdmission::Completed(_) => "dedup_replayed",
            IntentAdmission::Conflict => "conflict",
            IntentAdmission::Full => "full",
        };
        morino_telemetry::sync::record_intent_outcome(
            morino_telemetry::sync::process_sync_counters(),
            crate::logging::logger(),
            kind,
            "admit",
            outcome,
        );
        if matches!(admission, IntentAdmission::Full) || (len > 0 && len % 256 == 0) {
            morino_telemetry::sync::record_backlog_sampled(
                morino_telemetry::sync::process_sync_counters(),
                crate::logging::logger(),
                "intent_ledger",
                "global",
                len as u64,
                0,
                len as u64,
            );
        }
        admission
    }

    pub(crate) fn begin_at(
        &self,
        key: IntentKey,
        fingerprint: [u8; 32],
        now: Instant,
    ) -> IntentAdmission {
        self.begin_at_counted(key, fingerprint, now).0
    }

    fn begin_at_counted(
        &self,
        key: IntentKey,
        fingerprint: [u8; 32],
        now: Instant,
    ) -> (IntentAdmission, usize) {
        let mut inner = self.inner.lock_or_recover();
        inner.evict_expired(now);
        match inner.entries.get_mut(&key) {
            Some(Entry::Completed {
                fingerprint: existing,
                outcome,
                ..
            }) => {
                if *existing != fingerprint {
                    return (IntentAdmission::Conflict, inner.entries.len());
                }
                return (
                    IntentAdmission::Completed(outcome.clone()),
                    inner.entries.len(),
                );
            }
            Some(Entry::Pending {
                fingerprint: existing,
                waiters,
            }) => {
                if *existing != fingerprint {
                    return (IntentAdmission::Conflict, inner.entries.len());
                }
                if waiters.len() >= MAX_INTENT_WAITERS {
                    return (IntentAdmission::Full, inner.entries.len());
                }
                let (tx, rx) = oneshot::channel();
                waiters.push(tx);
                return (IntentAdmission::Attached(rx), inner.entries.len());
            }
            None => {}
        }
        if inner.entries.len() >= INTENT_LEDGER_CAPACITY && !inner.evict_oldest_completed() {
            return (IntentAdmission::Full, inner.entries.len());
        }
        inner.entries.insert(
            key.clone(),
            Entry::Pending {
                fingerprint,
                waiters: Vec::new(),
            },
        );
        inner.order.push_back(key);
        (IntentAdmission::Fresh, inner.entries.len())
    }

    pub(crate) fn finish(&self, key: &IntentKey, outcome: &Outcome) {
        self.finish_at(key, outcome, Instant::now());
    }

    pub(crate) fn finish_at(&self, key: &IntentKey, outcome: &Outcome, now: Instant) {
        let waiters = {
            let mut inner = self.inner.lock_or_recover();
            let Some(entry) = inner.entries.get_mut(key) else {
                return;
            };
            let (fingerprint, waiters) = match entry {
                Entry::Pending {
                    fingerprint,
                    waiters,
                } => (*fingerprint, std::mem::take(waiters)),
                Entry::Completed { .. } => return,
            };
            *entry = Entry::Completed {
                fingerprint,
                outcome: outcome.clone(),
                completed_at: now,
            };
            waiters
        };
        if !waiters.is_empty() {
            let encoded = serde_json::to_value(outcome).unwrap_or(Value::Null);
            for waiter in waiters {
                let _ = waiter.send(encoded.clone());
            }
        }
    }

    /// Release an entry ONLY when execution failed strictly before admission.
    pub(crate) fn abandon(&self, key: &IntentKey) {
        let mut inner = self.inner.lock_or_recover();
        if matches!(inner.entries.get(key), Some(Entry::Pending { .. })) {
            inner.entries.remove(key);
            inner.order.retain(|entry| entry != key);
        }
    }

    pub(crate) fn lookup(&self, key: &IntentKey) -> WireIntentOutcomeReply {
        let reply = self.lookup_at(key, Instant::now());
        morino_telemetry::sync::record_intent_outcome(
            morino_telemetry::sync::process_sync_counters(),
            crate::logging::logger(),
            kind_label(key.kind),
            "lookup",
            reply_outcome_label(&reply),
        );
        reply
    }

    pub(crate) fn lookup_at(&self, key: &IntentKey, now: Instant) -> WireIntentOutcomeReply {
        let mut inner = self.inner.lock_or_recover();
        inner.evict_expired(now);
        match inner.entries.get(key) {
            None => WireIntentOutcomeReply::Expired,
            Some(Entry::Pending { .. }) => WireIntentOutcomeReply::Pending,
            Some(Entry::Completed { outcome, .. }) => outcome_to_reply(outcome),
        }
    }
}

pub(crate) fn outcome_to_reply(outcome: &Outcome) -> WireIntentOutcomeReply {
    match outcome {
        Outcome::Completed { body } => WireIntentOutcomeReply::Completed { body: body.clone() },
        Outcome::Failed { error } => {
            let code = WireErrorCode::from_name(&error.code).unwrap_or(WireErrorCode::Rejected);
            WireIntentOutcomeReply::Failed {
                error: WireBackendError::new(code, error.message.clone()),
            }
        }
        Outcome::Cancelled => WireIntentOutcomeReply::Cancelled,
        Outcome::Unknown { reason } => WireIntentOutcomeReply::Unknown {
            reason: reason.clone(),
        },
    }
}

#[cfg(test)]
mod tests {
    use morino_api::BackendId;
    use morino_domain::workspace::WorkspaceId;

    use super::*;

    fn key(principal: IntentPrincipal, id: &str) -> IntentKey {
        IntentKey {
            principal,
            workspace: WorkspaceKey {
                backend: BackendId::parse("intent-test").unwrap(),
                workspace: WorkspaceId::parse("ws-1").unwrap(),
            },
            kind: WireIntentOperationKind::Command,
            intent_id: id.into(),
        }
    }

    #[test]
    fn cross_connection_dedup_conflict_and_principal_isolation() {
        let ledger = IntentLedger::default();
        let t0 = Instant::now();
        let fp_a = sha256_fingerprint(&serde_json::json!({"text": "hello"})).unwrap();
        let fp_b = sha256_fingerprint(&serde_json::json!({"text": "different"})).unwrap();
        let k_local = key(IntentPrincipal::Local, "intent-1");
        let k_dev_a = key(IntentPrincipal::PairedDevice("dev-a".into()), "intent-1");
        let k_dev_b = key(IntentPrincipal::PairedDevice("dev-b".into()), "intent-1");

        assert!(matches!(
            ledger.begin_at(k_local.clone(), fp_a, t0),
            IntentAdmission::Fresh
        ));
        assert!(matches!(
            ledger.lookup_at(&k_local, t0),
            WireIntentOutcomeReply::Pending
        ));
        // Same principal, different args -> Conflict.
        assert!(matches!(
            ledger.begin_at(k_local.clone(), fp_b, t0),
            IntentAdmission::Conflict
        ));
        // Different principals do not collide or see each other's outcomes.
        assert!(matches!(
            ledger.lookup_at(&k_dev_a, t0),
            WireIntentOutcomeReply::Expired
        ));
        assert!(matches!(
            ledger.begin_at(k_dev_a.clone(), fp_b, t0),
            IntentAdmission::Fresh
        ));
        assert!(matches!(
            ledger.begin_at(k_dev_b, fp_a, t0),
            IntentAdmission::Fresh
        ));

        // Mid-flight waiter attaches and receives terminal outcome even after origin closes.
        let mut rx = match ledger.begin_at(k_local.clone(), fp_a, t0) {
            IntentAdmission::Attached(rx) => rx,
            _ => panic!("expected Attached"),
        };
        let done = Outcome::completed(serde_json::json!({"ok": true}));
        ledger.finish_at(&k_local, &done, t0 + Duration::from_secs(1));
        assert!(rx.try_recv().is_ok());
        assert!(matches!(
            ledger.begin_at(k_local.clone(), fp_a, t0 + Duration::from_secs(2)),
            IntentAdmission::Completed(_)
        ));
        assert_eq!(
            ledger.lookup_at(&k_local, t0 + Duration::from_secs(2)),
            WireIntentOutcomeReply::Completed {
                body: serde_json::json!({"ok": true}),
            }
        );

        // TTL expiry clears completed entry deterministically without sleep.
        let after_ttl = t0 + Duration::from_secs(1) + INTENT_RETENTION_TTL;
        assert_eq!(
            ledger.lookup_at(&k_local, after_ttl),
            WireIntentOutcomeReply::Expired
        );
        assert!(matches!(
            ledger.begin_at(k_local, fp_b, after_ttl),
            IntentAdmission::Fresh
        ));
        // Waiter for dev-a stays pending (unrelated principal).
        assert_eq!(
            ledger.lookup_at(&k_dev_a, after_ttl),
            WireIntentOutcomeReply::Pending
        );
    }

    #[test]
    fn capacity_evicts_oldest_completed_and_refuses_when_all_pending() {
        let ledger = IntentLedger::default();
        let t0 = Instant::now();
        let fp = sha256_fingerprint(&serde_json::json!({"op": 1})).unwrap();
        let done = Outcome::completed(serde_json::json!({"ok": true}));

        let first = key(IntentPrincipal::Local, "c-0");
        assert!(matches!(
            ledger.begin_at(first.clone(), fp, t0),
            IntentAdmission::Fresh
        ));
        ledger.finish_at(&first, &done, t0);

        for idx in 1..INTENT_LEDGER_CAPACITY {
            let k = key(IntentPrincipal::Local, &format!("p-{idx}"));
            assert!(matches!(ledger.begin_at(k, fp, t0), IntentAdmission::Fresh));
        }

        // Next admission evicts `c-0` (oldest completed), keeping all pending entries.
        let overflow_ok = key(IntentPrincipal::Local, "p-last");
        assert!(matches!(
            ledger.begin_at(overflow_ok, fp, t0),
            IntentAdmission::Fresh
        ));
        assert_eq!(
            ledger.lookup_at(&first, t0),
            WireIntentOutcomeReply::Expired
        );

        // Now all INTENT_LEDGER_CAPACITY slots are Pending -> Full.
        let refused = key(IntentPrincipal::Local, "p-refused");
        assert!(matches!(
            ledger.begin_at(refused, fp, t0),
            IntentAdmission::Full
        ));
    }
}
