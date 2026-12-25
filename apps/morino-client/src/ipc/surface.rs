//! Client-side `observe.surface` stream and FIFO `surface.mutate.v1` sender.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};

use morino_api::{BackendId, ServiceId, observe::Interest};
use morino_domain::workspace::ClientFormFactor;
use morino_sync::PoisonExt;
use morino_ui_core::{
    ipc::{
        inbound::{MAX_SUBSCRIPTION_EVENTS, SubscriptionFrame},
        observe::{OpenAck, PreparedOpen},
        request::{RequestError, Requests},
        subscription::BoundSubscription,
    },
    runtime::clock::AwakeDeadline,
};
use morino_wire::{
    WIRE_SCHEMA_VERSION,
    catalog::WireBootstrap,
    lifecycle::WireSubscriptionEventBody,
    surface::{
        FEATURE_WORKSPACE_SURFACE_SYNC, OPERATION_OBSERVE_SURFACE, OPERATION_SURFACE_MUTATE,
        WireSurfaceMutateReply, WireSurfaceMutateRequest, WireSurfaceMutation, WireSurfaceSnapshot,
    },
};
use tokio::sync::mpsc;

/// Compile-time form factor used to isolate layout and sidebar ordering buckets.
///
/// Always derived from the target OS, never from transient viewport width.
pub(crate) const fn client_form_factor() -> ClientFormFactor {
    #[cfg(any(target_os = "ios", target_os = "android"))]
    {
        ClientFormFactor::Mobile
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        ClientFormFactor::Desktop
    }
}

/// Whether a connected daemon advertises `workspace.surface_sync.v1`.
pub(crate) fn daemon_supports_surface_sync(bootstrap: &WireBootstrap) -> bool {
    bootstrap
        .capabilities
        .features
        .iter()
        .any(|feature| feature == FEATURE_WORKSPACE_SURFACE_SYNC)
}

/// Latest-Wins read-only observer for one daemon's `observe.surface` stream.
pub(crate) struct SurfaceStream {
    stream: BoundSubscription,
    pending: Option<OpenAck>,
    baseline_deadline: Option<AwakeDeadline>,
    _owner: Arc<dyn Send + Sync>,
}

impl SurfaceStream {
    pub(crate) fn open(
        requests: Arc<Requests>,
        service: &ServiceId,
        form_factor: ClientFormFactor,
        owner: Arc<dyn Send + Sync>,
    ) -> Result<Self, RequestError> {
        if requests.server().backend_id != service.backend.as_str()
            || requests.server().epoch.0 != service.epoch
        {
            return Err(RequestError::Closed(
                "surface observation requires the original daemon service".into(),
            ));
        }
        let open = PreparedOpen::new(
            &requests,
            service,
            Interest::SurfaceState {
                backend: service.backend.clone(),
                form_factor,
            },
            OPERATION_OBSERVE_SURFACE,
        )?;
        let stream = BoundSubscription::register(requests.clone(), open.subscription(), None);
        let (_receiver, pending) = open.send(Some(thread::current()))?;
        stream.queue().wake_current_thread();
        Ok(Self {
            stream,
            pending: Some(pending),
            baseline_deadline: None,
            _owner: owner,
        })
    }

    #[allow(clippy::result_unit_err)]
    pub(crate) fn poll(&mut self) -> Result<Option<WireSurfaceSnapshot>, ()> {
        if let Some(receipt) = &self.pending {
            match receipt.try_ack(self.stream.requests()).map_err(|_| ())? {
                None => return Ok(None),
                Some(()) => {
                    self.pending = None;
                    self.baseline_deadline = Some(AwakeDeadline::after(Duration::from_secs(5)));
                }
            }
        }
        let mut latest = None;
        for _ in 0..MAX_SUBSCRIPTION_EVENTS {
            let Some(frame) = self.stream.queue().pop() else {
                break;
            };
            let SubscriptionFrame::Event(event) = frame else {
                return Err(());
            };
            let WireSubscriptionEventBody::SurfaceSnapshot(snapshot) = event.event else {
                return Err(());
            };
            latest = Some(snapshot);
        }
        if latest.is_some() {
            self.baseline_deadline = None;
            return Ok(latest);
        }
        if self
            .baseline_deadline
            .is_some_and(|deadline| deadline.is_expired())
        {
            return Err(());
        }
        Ok(None)
    }
}

/// Send one `surface.mutate.v1` request on the backend's control lane.
pub(crate) async fn mutate_surface(
    requests: &Arc<Requests>,
    mutation: WireSurfaceMutation,
) -> Result<WireSurfaceMutateReply, RequestError> {
    let request = WireSurfaceMutateRequest {
        schema: WIRE_SCHEMA_VERSION,
        mutation,
    };
    let arguments = serde_json::to_value(request)?;
    requests
        .call_async(OPERATION_SURFACE_MUTATE, arguments)
        .await
}

type BackendSender = (Arc<Requests>, mpsc::UnboundedSender<WireSurfaceMutation>);

/// Non-blocking per-backend FIFO queue that dispatches `surface.mutate.v1`
/// mutations sequentially in emission order.
#[derive(Default)]
pub(crate) struct SurfaceMutationSender {
    backends: Mutex<HashMap<BackendId, BackendSender>>,
}

impl SurfaceMutationSender {
    pub(crate) fn sync_backends(&self, active: Vec<(BackendId, Arc<Requests>)>) {
        let mut guard = self.backends.lock_or_recover();
        guard.retain(|backend, (existing_requests, _)| {
            active
                .iter()
                .any(|(candidate_backend, candidate_requests)| {
                    candidate_backend == backend
                        && Arc::ptr_eq(existing_requests, candidate_requests)
                })
        });
        for (backend, requests) in active {
            if guard.contains_key(&backend) {
                continue;
            }
            let (tx, mut rx) = mpsc::unbounded_channel();
            let drain_requests = requests.clone();
            let _task = crate::async_runtime::spawn(async move {
                while let Some(mutation) = rx.recv().await {
                    if drain_requests.lane().first_failure().is_some() {
                        break;
                    }
                    if mutate_surface(&drain_requests, mutation).await.is_err()
                        && drain_requests.lane().first_failure().is_some()
                    {
                        break;
                    }
                }
            });
            guard.insert(backend, (requests, tx));
        }
    }

    #[allow(dead_code)]
    pub(crate) fn send(&self, backend: &BackendId, mutation: WireSurfaceMutation) -> bool {
        let sender = {
            let guard = self.backends.lock_or_recover();
            guard
                .get(backend)
                .filter(|(requests, _)| requests.lane().first_failure().is_none())
                .map(|(_, tx)| tx.clone())
        };
        sender.is_some_and(|tx| tx.send(mutation).is_ok())
    }
}
