//! Client-side `observe.notifications` stream and non-replayed `notifications.command` sender.

use std::{sync::Arc, thread, time::Duration};

use morino_api::{
    ServiceId,
    notifications::{
        NotificationBaseline, NotificationCommand, NotificationCommandOutcome, NotificationDelta,
    },
    observe::{Baseline, Interest, Status},
};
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
    notifications::{
        FEATURE_NOTIFICATIONS, FEATURE_NOTIFICATIONS_PUSH, OPERATION_NOTIFICATIONS_COMMAND,
        OPERATION_OBSERVE_NOTIFICATIONS, WireNotificationCommand, WireNotificationCommandReply,
        WireNotificationCommandRequest,
    },
    observe::{Receiver, WireChange, WireDelivery},
};

/// Whether a connected daemon advertises `notifications.v1`.
pub(crate) fn daemon_supports_notifications(bootstrap: &WireBootstrap) -> bool {
    bootstrap
        .capabilities
        .features
        .iter()
        .any(|feature| feature == FEATURE_NOTIFICATIONS)
}

/// Whether a connected daemon advertises `notifications.push.v1`.
pub(crate) fn daemon_supports_notifications_push(bootstrap: &WireBootstrap) -> bool {
    bootstrap
        .capabilities
        .features
        .iter()
        .any(|feature| feature == FEATURE_NOTIFICATIONS_PUSH)
}

pub(crate) enum NotificationStreamUpdate {
    Unchanged,
    Unavailable,
    Events {
        snapshot: NotificationBaseline,
        deltas: Vec<NotificationDelta>,
    },
}

/// Cursor-validated observer for one daemon's `observe.notifications` stream.
pub(crate) struct NotificationsStream {
    stream: BoundSubscription,
    receiver: Receiver,
    pending: Option<OpenAck>,
    baseline_deadline: Option<AwakeDeadline>,
    _owner: Arc<dyn Send + Sync>,
}

impl NotificationsStream {
    pub(crate) fn open(
        requests: Arc<Requests>,
        service: &ServiceId,
        owner: Arc<dyn Send + Sync>,
    ) -> Result<Self, RequestError> {
        if requests.server().backend_id != service.backend.as_str()
            || requests.server().epoch.0 != service.epoch
        {
            return Err(RequestError::Closed(
                "notification observation requires the original daemon service".into(),
            ));
        }
        let open = PreparedOpen::new(
            &requests,
            service,
            Interest::Notifications {
                backend: service.backend.clone(),
            },
            OPERATION_OBSERVE_NOTIFICATIONS,
        )?;
        let stream = BoundSubscription::register(requests.clone(), open.subscription(), None);
        let (receiver, pending) = open.send(Some(thread::current()))?;
        stream.queue().wake_current_thread();
        Ok(Self {
            stream,
            receiver,
            pending: Some(pending),
            baseline_deadline: None,
            _owner: owner,
        })
    }

    #[allow(clippy::result_unit_err)]
    pub(crate) fn poll(&mut self) -> Result<NotificationStreamUpdate, ()> {
        if let Some(receipt) = &self.pending {
            match receipt.try_ack(self.stream.requests()).map_err(|_| ())? {
                None => return Ok(NotificationStreamUpdate::Unchanged),
                Some(()) => {
                    self.pending = None;
                    self.baseline_deadline = Some(AwakeDeadline::after(Duration::from_secs(5)));
                }
            }
        }
        let mut changed = false;
        let mut deltas = Vec::new();
        for _ in 0..MAX_SUBSCRIPTION_EVENTS {
            let Some(frame) = self.stream.queue().pop() else {
                break;
            };
            let SubscriptionFrame::Event(event) = frame else {
                return Err(());
            };
            let WireSubscriptionEventBody::NotificationObservation { observation } = event.event
            else {
                return Err(());
            };
            let raw_delta = match &observation.delivery {
                WireDelivery::Change { value, .. } => match value.as_ref() {
                    WireChange::Notifications(delta) => Some(delta.clone().into_api()),
                    _ => None,
                },
                _ => None,
            };
            self.receiver.receive(*observation).map_err(|_| ())?;
            changed = true;
            if let Some(delta) = raw_delta {
                deltas.push(delta);
            }
        }
        if !changed {
            return if self
                .baseline_deadline
                .is_some_and(|deadline| deadline.is_expired())
            {
                Err(())
            } else {
                Ok(NotificationStreamUpdate::Unchanged)
            };
        }
        match (self.receiver.state().status(), self.receiver.value()) {
            (Status::Observing(_), Some(Baseline::Notifications(snapshot))) => {
                self.baseline_deadline = None;
                Ok(NotificationStreamUpdate::Events {
                    snapshot: snapshot.clone(),
                    deltas,
                })
            }
            _ => Err(()),
        }
    }
}

/// Sends one backend-scoped `notifications.command` without reconnecting or replaying.
pub(crate) async fn send_notification_command(
    requests: &Arc<Requests>,
    service: &ServiceId,
    command: &NotificationCommand,
) -> Result<NotificationCommandOutcome, RequestError> {
    let payload = WireNotificationCommandRequest {
        schema: WIRE_SCHEMA_VERSION,
        service: service.into(),
        command: WireNotificationCommand::from(command),
    };
    let arguments = serde_json::to_value(payload)?;
    let reply: WireNotificationCommandReply = requests
        .call_async(OPERATION_NOTIFICATIONS_COMMAND, arguments)
        .await?;
    Ok(NotificationCommandOutcome {
        changed: reply.changed,
    })
}
