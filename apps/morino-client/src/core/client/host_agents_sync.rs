//! Projects daemon-pushed `host.agents_observe` snapshots into `HostAgentsCache`,
//! with a legacy one-shot `host_agents_get` fallback for daemons that do not
//! advertise `host.agents_sync.v1`.

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    rc::Rc,
    sync::Arc,
    time::Duration,
};

use morino_api::ServiceId;
use morino_ui_surface::plugin::HostAgentsCache;
use morino_ui_workspace::snapshot::Snapshot;
use morino_wire::host_agents::WireHostAgentsSnapshot;
use nsh_core::prelude::*;

use super::ClientLink;
use crate::{core::surface::SurfaceCore, runtime::WorkspaceHandle};

const HOST_AGENTS_FETCH_TIMEOUT: Duration = Duration::from_secs(10);
const HOST_AGENTS_RETRY_DELAY: Duration = Duration::from_secs(3);
const HOST_AGENTS_MAX_RETRIES: u8 = 3;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct BackendSyncState {
    synced_epoch: Option<u128>,
    in_flight_epoch: Option<u128>,
    retry_count: u8,
}

#[derive(Debug, Default)]
struct HostAgentsSyncTracker {
    backends: HashMap<String, BackendSyncState>,
}

impl HostAgentsSyncTracker {
    fn reconcile(
        &mut self,
        connected: &[ServiceId],
        known_backends: &HashSet<String>,
    ) -> (Vec<ServiceId>, Vec<String>) {
        let mut removed = Vec::new();
        self.backends.retain(|backend, _| {
            let keep = known_backends.contains(backend);
            if !keep {
                removed.push(backend.clone());
            }
            keep
        });

        let connected_backends: HashSet<&str> = connected
            .iter()
            .map(|service| service.backend.as_str())
            .collect();
        for (backend, state) in &mut self.backends {
            if !connected_backends.contains(backend.as_str()) {
                // Keep cached snapshot while offline, but force a fresh fetch
                // when a legacy daemon reconnects even if its epoch is unchanged.
                state.synced_epoch = None;
                state.retry_count = 0;
            }
        }

        let mut to_fetch = Vec::new();
        for service in connected {
            let state = self
                .backends
                .entry(service.backend.as_str().to_owned())
                .or_default();
            if state.synced_epoch != Some(service.epoch)
                && state.in_flight_epoch != Some(service.epoch)
                && state.retry_count < HOST_AGENTS_MAX_RETRIES
            {
                state.in_flight_epoch = Some(service.epoch);
                to_fetch.push(service.clone());
            }
        }
        (to_fetch, removed)
    }

    fn mark_succeeded(&mut self, service: &ServiceId) -> bool {
        let state = self
            .backends
            .entry(service.backend.as_str().to_owned())
            .or_default();
        let accepted = match state.in_flight_epoch {
            Some(expected) => service.epoch == expected,
            None => state
                .synced_epoch
                .is_none_or(|epoch| service.epoch >= epoch),
        };
        if accepted {
            state.synced_epoch = Some(service.epoch);
            state.in_flight_epoch = None;
            state.retry_count = 0;
        }
        accepted
    }

    fn mark_failed(&mut self, service: &ServiceId) -> bool {
        let Some(state) = self.backends.get_mut(service.backend.as_str()) else {
            return false;
        };
        if state.in_flight_epoch == Some(service.epoch) {
            state.in_flight_epoch = None;
            state.retry_count = state.retry_count.saturating_add(1);
            return state.retry_count < HOST_AGENTS_MAX_RETRIES;
        }
        false
    }

    fn clear_in_flight(&mut self, service: &ServiceId) {
        if let Some(state) = self.backends.get_mut(service.backend.as_str())
            && state.in_flight_epoch == Some(service.epoch)
        {
            state.in_flight_epoch = None;
        }
    }
}

struct InFlightGuard {
    tracker: Rc<RefCell<HostAgentsSyncTracker>>,
    service: ServiceId,
    settled: bool,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        if !self.settled {
            self.tracker.borrow_mut().clear_in_flight(&self.service);
        }
    }
}

fn connected_host_agents_services(snapshot: &Snapshot) -> (Vec<ServiceId>, HashSet<String>) {
    let mut known_backends = HashSet::new();
    let mut connected = Vec::new();
    let mut seen_connected = HashSet::new();

    for daemon in &snapshot.daemons {
        if let Some(service) = &daemon.service {
            known_backends.insert(service.backend.as_str().to_owned());
        }
        if let Some(backend) = &daemon.verified_backend {
            known_backends.insert(backend.as_str().to_owned());
        }
        if daemon.connected
            && daemon.endpoint.supports_host_pairing()
            && let Some(service) = &daemon.service
            && seen_connected.insert(service.clone())
        {
            connected.push(service.clone());
        }
    }

    if let Some(service) = &snapshot.registry_service {
        known_backends.insert(service.backend.as_str().to_owned());
    }
    if let Some(service) = &snapshot.service {
        known_backends.insert(service.backend.as_str().to_owned());
    }

    if snapshot.daemons.is_empty() && snapshot.connected {
        let fallback = snapshot
            .registry_service
            .as_ref()
            .or(snapshot.service.as_ref());
        if let Some(service) = fallback
            && seen_connected.insert(service.clone())
        {
            connected.push(service.clone());
        }
    }

    (connected, known_backends)
}

fn legacy_host_agents_services(snapshot: &Snapshot) -> (Vec<ServiceId>, HashSet<String>) {
    let (connected, known_backends) = connected_host_agents_services(snapshot);
    let legacy = connected
        .into_iter()
        .filter(|service| {
            !snapshot
                .host_agents_sync_backends
                .contains(&service.backend)
        })
        .collect();
    (legacy, known_backends)
}

fn schedule_retry(sync_owner: Owner, retry_tick: Signal<u64>, cancelled: Rc<Cell<bool>>) {
    sync_owner.run(|| {
        spawn(async move {
            nsh_core::element::timer(HOST_AGENTS_RETRY_DELAY).await;
            if !cancelled.get() {
                retry_tick.update(|tick| *tick = tick.wrapping_add(1));
            }
        });
    });
}

/// Projects connection-level `host.agents_observe` snapshots into
/// `HostAgentsCache` and falls back to one-shot `host_agents_get` only for
/// legacy daemons that do not advertise `host.agents_sync.v1`.
pub(super) fn install_host_agents_sync(link: &ClientLink, surface: &Rc<SurfaceCore>) {
    let Some(connection) = link.connection.clone() else {
        return;
    };
    let Some(handle) = connection.feature::<WorkspaceHandle>().cloned() else {
        return;
    };
    let cache = {
        let Ok(frame) = surface.frame.try_borrow() else {
            return;
        };
        frame
            .state()
            .services()
            .services
            .service::<HostAgentsCache>()
    };
    let Some(cache) = cache else {
        return;
    };

    // Capture the long-lived owner outside the effect so subsequent `model`
    // updates do not dispose and cancel in-flight or deferred sync tasks.
    let sync_owner = Owner::current();
    let tracker = Rc::new(RefCell::new(HostAgentsSyncTracker::default()));
    let projected: Rc<RefCell<HashMap<String, Arc<WireHostAgentsSnapshot>>>> = Rc::default();
    let retry_tick = signal(0u64);
    let cancelled = Rc::new(Cell::new(false));
    let cleanup_cancelled = cancelled.clone();
    cleanup(move || cleanup_cancelled.set(true));

    let model = link.model;
    let surface = surface.clone();
    effect(move || {
        let _ = retry_tick.get();
        let (pushed_snapshots, legacy_connected, known_backends) = model.with(|snapshot| {
            let (legacy, known) = legacy_host_agents_services(snapshot);
            (snapshot.host_agents_snapshots.clone(), legacy, known)
        });

        let mut updates: Vec<(String, serde_json::Value)> = Vec::new();
        {
            let mut prev = projected.borrow_mut();
            for (backend, snapshot) in pushed_snapshots.iter() {
                let key = backend.as_str();
                let same = prev.get(key).is_some_and(|existing| {
                    Arc::ptr_eq(existing, snapshot) || existing == snapshot
                });
                if same {
                    continue;
                }
                if let Ok(value) = serde_json::to_value(snapshot.as_ref()) {
                    prev.insert(key.to_owned(), snapshot.clone());
                    updates.push((key.to_owned(), value));
                }
            }
        }

        let (to_fetch, removed_backends) = tracker
            .borrow_mut()
            .reconcile(&legacy_connected, &known_backends);

        let mut evicted = Vec::new();
        {
            let mut prev = projected.borrow_mut();
            for backend in &removed_backends {
                prev.remove(backend);
            }
            evicted.extend(removed_backends);
            prev.retain(|backend, _| known_backends.contains(backend));
        }

        if !updates.is_empty() || !evicted.is_empty() {
            let cache = cache.clone();
            let surface = surface.clone();
            let cancelled = cancelled.clone();
            sync_owner.run(|| {
                spawn(async move {
                    if cancelled.get() {
                        return;
                    }
                    batch(|| {
                        for backend in evicted {
                            cache.remove(&backend);
                        }
                        for (backend, value) in updates {
                            cache.set(backend, value);
                        }
                        surface.notify_mutation();
                        crate::bridge::notify_host_agents_revision();
                    });
                });
            });
        }

        for service in to_fetch {
            let receiver = match handle.host_agents_get(service.clone()) {
                Ok(rx) => rx,
                Err(_) => {
                    if tracker.borrow_mut().mark_failed(&service) {
                        schedule_retry(sync_owner, retry_tick, cancelled.clone());
                    }
                    continue;
                }
            };
            connection.wake_worker();

            let cache = cache.clone();
            let surface = surface.clone();
            let tracker = tracker.clone();
            let cancelled = cancelled.clone();
            sync_owner.run(|| {
                spawn(async move {
                    let mut in_flight = InFlightGuard {
                        tracker: tracker.clone(),
                        service: service.clone(),
                        settled: false,
                    };
                    let reply = nsh_core::element::blocking(move || {
                        receiver.recv_timeout(HOST_AGENTS_FETCH_TIMEOUT)
                    })
                    .await;
                    if cancelled.get() {
                        return;
                    }
                    match reply {
                        Ok(Ok(Ok(snapshot))) => {
                            in_flight.settled = true;
                            if tracker.borrow_mut().mark_succeeded(&service)
                                && let Ok(value) = serde_json::to_value(&snapshot)
                            {
                                batch(|| {
                                    cache.set(service.backend.as_str(), value);
                                    surface.notify_mutation();
                                    crate::bridge::notify_host_agents_revision();
                                });
                            }
                        }
                        _ => {
                            in_flight.settled = true;
                            if tracker.borrow_mut().mark_failed(&service) {
                                schedule_retry(sync_owner, retry_tick, cancelled);
                            }
                        }
                    }
                });
            });
        }
    });
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use morino_api::BackendId;
    use morino_ui_core::runtime::reconnect::ReconnectSnapshot;
    use morino_ui_workspace::snapshot::{DaemonEndpointSummary, DaemonRow, MemberFeedState};

    use super::*;

    fn service(backend: &str, epoch: u128) -> ServiceId {
        ServiceId {
            backend: BackendId::parse(backend).unwrap(),
            epoch,
        }
    }

    fn daemon_row(
        key: &str,
        service: ServiceId,
        endpoint: DaemonEndpointSummary,
        connected: bool,
    ) -> DaemonRow {
        DaemonRow {
            id: None,
            key: key.to_owned(),
            label: key.to_owned(),
            primary: key == ":primary",
            endpoint,
            verified_backend: Some(service.backend.clone()),
            service: Some(service),
            hostname: None,
            connecting: false,
            connected,
            connect_supported: true,
            can_manage_host: true,
            can_manage_pairing: true,
            member_feed: MemberFeedState::Live,
            link_health: None,
            reconnect: ReconnectSnapshot::default(),
            error: None,
            color: None,
            app_version: None,
            install_mode: None,
            can_upgrade: false,
            update_channel: None,
            upstream_auth_endpoint_id: None,
            upstream_auth_label: None,
            upstream_auth_url: None,
            registry_version: None,
            projects: Vec::new(),
            workspaces: Vec::new(),
        }
    }

    #[test]
    fn collects_local_and_paired_tls_daemons_and_skips_plain_remote() {
        let mut snap = Snapshot::connecting(1);
        let local = service("local-backend", 1);
        let paired = service("paired-backend", 2);
        let plain = service("plain-backend", 3);
        snap.daemons = vec![
            daemon_row(
                ":primary",
                local.clone(),
                DaemonEndpointSummary::Unix {
                    socket: PathBuf::from("/tmp/morino.sock"),
                },
                true,
            ),
            daemon_row(
                "paired",
                paired.clone(),
                DaemonEndpointSummary::PairedTls {
                    host: "127.0.0.1".into(),
                    port: 9001,
                    device_id: "dev-1".into(),
                },
                true,
            ),
            daemon_row(
                "plain",
                plain,
                DaemonEndpointSummary::Remote {
                    host: "127.0.0.1".into(),
                    port: 9002,
                },
                true,
            ),
        ];

        let (connected, known) = connected_host_agents_services(&snap);
        assert_eq!(connected, vec![local, paired]);
        assert!(known.contains("local-backend"));
        assert!(known.contains("paired-backend"));
        assert!(known.contains("plain-backend"));
    }

    #[test]
    fn legacy_services_skip_backends_with_push_sync_stream() {
        let mut snap = Snapshot::connecting(1);
        let streaming = service("stream-backend", 1);
        let legacy = service("legacy-backend", 2);
        snap.daemons = vec![
            daemon_row(
                ":primary",
                streaming.clone(),
                DaemonEndpointSummary::Unix {
                    socket: PathBuf::from("/tmp/morino.sock"),
                },
                true,
            ),
            daemon_row(
                "legacy",
                legacy.clone(),
                DaemonEndpointSummary::PairedTls {
                    host: "127.0.0.1".into(),
                    port: 9001,
                    device_id: "dev-1".into(),
                },
                true,
            ),
        ];
        snap.host_agents_sync_backends = Arc::new([streaming.backend].into_iter().collect());

        let (to_fetch, known) = legacy_host_agents_services(&snap);
        assert_eq!(to_fetch, vec![legacy]);
        assert!(known.contains("stream-backend"));
        assert!(known.contains("legacy-backend"));
    }

    #[test]
    fn falls_back_to_primary_service_when_daemons_list_is_empty() {
        let mut snap = Snapshot::connecting(1);
        let primary = service("solo-backend", 5);
        snap.connected = true;
        snap.registry_service = Some(primary.clone());

        let (connected, known) = connected_host_agents_services(&snap);
        assert_eq!(connected, vec![primary]);
        assert!(known.contains("solo-backend"));
    }

    #[test]
    fn tracker_dedupes_refetches_on_reconnect_restart_and_ignores_stale_replies() {
        let mut tracker = HostAgentsSyncTracker::default();
        let s1 = service("b1", 1);
        let s1_next = service("b1", 2);
        let known: HashSet<String> = ["b1".to_owned()].into_iter().collect();

        // Initial connect schedules one fetch.
        let (to_fetch, removed) = tracker.reconcile(&[s1.clone()], &known);
        assert_eq!(to_fetch, vec![s1.clone()]);
        assert!(removed.is_empty());

        // Steady-state reconcile while in-flight does not duplicate.
        let (to_fetch, _) = tracker.reconcile(&[s1.clone()], &known);
        assert!(to_fetch.is_empty());

        // Completing the fetch marks it synced.
        assert!(tracker.mark_succeeded(&s1));
        let (to_fetch, _) = tracker.reconcile(&[s1.clone()], &known);
        assert!(to_fetch.is_empty());

        // Disconnect clears synced_epoch without removing backend state.
        let (to_fetch, removed) = tracker.reconcile(&[], &known);
        assert!(to_fetch.is_empty());
        assert!(removed.is_empty());

        // Reconnect at the same epoch fetches again.
        let (to_fetch, _) = tracker.reconcile(&[s1.clone()], &known);
        assert_eq!(to_fetch, vec![s1.clone()]);
        assert!(tracker.mark_succeeded(&s1));

        // Restart with newer epoch fetches again and rejects stale epoch reply.
        let (to_fetch, _) = tracker.reconcile(&[s1_next.clone()], &known);
        assert_eq!(to_fetch, vec![s1_next.clone()]);
        assert!(!tracker.mark_succeeded(&s1));
        assert!(tracker.mark_succeeded(&s1_next));

        // Removal drops backend and reports it for cache eviction.
        let (to_fetch, removed) = tracker.reconcile(&[], &HashSet::new());
        assert!(to_fetch.is_empty());
        assert_eq!(removed, vec!["b1".to_owned()]);
    }

    #[test]
    fn tracker_retries_up_to_limit_then_stops_until_reconnect() {
        let mut tracker = HostAgentsSyncTracker::default();
        let s1 = service("b1", 1);
        let known: HashSet<String> = ["b1".to_owned()].into_iter().collect();

        for expected_retriable in [true, true, false] {
            let (to_fetch, _) = tracker.reconcile(&[s1.clone()], &known);
            assert_eq!(to_fetch, vec![s1.clone()]);
            assert_eq!(tracker.mark_failed(&s1), expected_retriable);
        }

        // Exhausted retries stop fetching at the same connection.
        let (to_fetch, _) = tracker.reconcile(&[s1.clone()], &known);
        assert!(to_fetch.is_empty());

        // Reconnecting resets retry budget.
        let _ = tracker.reconcile(&[], &known);
        let (to_fetch, _) = tracker.reconcile(&[s1.clone()], &known);
        assert_eq!(to_fetch, vec![s1]);
    }

    #[test]
    fn clear_in_flight_unwedges_cancelled_fetch() {
        let mut tracker = HostAgentsSyncTracker::default();
        let s1 = service("b1", 1);
        let s2 = service("b1", 2);
        let known: HashSet<String> = ["b1".to_owned()].into_iter().collect();

        let (to_fetch, _) = tracker.reconcile(&[s1.clone()], &known);
        assert_eq!(to_fetch, vec![s1.clone()]);
        // While in-flight, another reconcile does not duplicate the request.
        assert!(tracker.reconcile(&[s1.clone()], &known).0.is_empty());

        // Simulating a cancelled task drops its guard and clears the matching epoch.
        tracker.clear_in_flight(&s1);
        let (to_fetch, _) = tracker.reconcile(&[s1.clone()], &known);
        assert_eq!(to_fetch, vec![s1.clone()]);

        // A stale clear_in_flight must not disturb a newer in-flight epoch.
        let (to_fetch, _) = tracker.reconcile(&[s2.clone()], &known);
        assert_eq!(to_fetch, vec![s2.clone()]);
        tracker.clear_in_flight(&s1);
        assert!(tracker.reconcile(&[s2], &known).0.is_empty());
    }

    #[test]
    fn sync_owner_preserves_spawned_task_across_effect_reruns() {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };
        use std::task::Poll;

        struct GateState {
            open: bool,
            wakers: Vec<std::task::Waker>,
        }

        struct Gate(Arc<std::sync::Mutex<GateState>>);

        impl std::future::Future for Gate {
            type Output = ();

            fn poll(self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> Poll<()> {
                let mut state = self.0.lock().unwrap();
                if state.open {
                    Poll::Ready(())
                } else {
                    state.wakers.push(cx.waker().clone());
                    Poll::Pending
                }
            }
        }

        struct DropFlag(Arc<AtomicBool>);
        impl Drop for DropFlag {
            fn drop(&mut self) {
                self.0.store(true, Ordering::SeqCst);
            }
        }

        thread_local! {
            static STATE: RefCell<Option<(
                Signal<u64>,
                Arc<std::sync::Mutex<GateState>>,
                Arc<AtomicBool>,
                Arc<AtomicBool>,
                Arc<AtomicBool>,
                Arc<AtomicBool>,
            )>> = const { RefCell::new(None) };
        }

        #[component]
        fn Probe() -> impl IntoElement {
            let sync_owner = Owner::current();
            let tick = signal(0u64);
            let gate_state = Arc::new(std::sync::Mutex::new(GateState {
                open: false,
                wakers: Vec::new(),
            }));
            let owned_dropped = Arc::new(AtomicBool::new(false));
            let owned_done = Arc::new(AtomicBool::new(false));
            let effect_dropped = Arc::new(AtomicBool::new(false));
            let effect_done = Arc::new(AtomicBool::new(false));
            let spawned_once = Rc::new(Cell::new(false));

            let gate_for_effect = gate_state.clone();
            let owned_dropped_for_effect = owned_dropped.clone();
            let owned_done_for_effect = owned_done.clone();
            let effect_dropped_for_effect = effect_dropped.clone();
            let effect_done_for_effect = effect_done.clone();
            effect(move || {
                let _ = tick.get();
                if spawned_once.replace(true) {
                    return;
                }
                let g1 = gate_for_effect.clone();
                let d1 = owned_dropped_for_effect.clone();
                let done1 = owned_done_for_effect.clone();
                sync_owner.run(|| {
                    spawn(async move {
                        let _drop = DropFlag(d1);
                        Gate(g1).await;
                        done1.store(true, Ordering::SeqCst);
                    });
                });

                let g2 = gate_for_effect.clone();
                let d2 = effect_dropped_for_effect.clone();
                let done2 = effect_done_for_effect.clone();
                spawn(async move {
                    let _drop = DropFlag(d2);
                    Gate(g2).await;
                    done2.store(true, Ordering::SeqCst);
                });
            });

            STATE.with(|slot| {
                *slot.borrow_mut() = Some((
                    tick,
                    gate_state,
                    owned_dropped,
                    owned_done,
                    effect_dropped,
                    effect_done,
                ));
            });
            view().child(
                morino_ui_kit::style::action()
                    .label("bump")
                    .on_press(move || tick.update(|v| *v += 1)),
            )
        }

        let mut app = crate::harness::Harness::new(
            &nsh_core::element::Root::new::<Probe>(|| ()),
            200.0,
            100.0,
        );
        app.settle();
        let (_tick, gate, owned_dropped, owned_done, effect_dropped, effect_done) =
            STATE.with(|slot| slot.borrow().clone().unwrap());
        assert!(!owned_dropped.load(Ordering::SeqCst));
        assert!(!effect_dropped.load(Ordering::SeqCst));

        // Re-running the effect disposes the previous effect-run owner, cancelling
        // tasks spawned directly inside `effect`, while `sync_owner` survives.
        app.press("bump");
        app.settle();
        assert!(
            effect_dropped.load(Ordering::SeqCst),
            "task bound to effect owner must cancel on rerun"
        );
        assert!(
            !owned_dropped.load(Ordering::SeqCst),
            "task bound to sync_owner must survive effect rerun"
        );

        // Opening the gate completes the `sync_owner` task.
        {
            let mut state = gate.lock().unwrap();
            state.open = true;
            for waker in state.wakers.drain(..) {
                waker.wake();
            }
        }
        app.settle();
        assert!(owned_done.load(Ordering::SeqCst));
        assert!(!effect_done.load(Ordering::SeqCst));
        STATE.with(|slot| *slot.borrow_mut() = None);
    }
}
