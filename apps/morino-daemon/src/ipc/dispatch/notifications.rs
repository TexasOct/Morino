//! Backend-scoped `notifications.command` dispatcher.

use morino_api::notifications::{NotificationCommand, NotificationError};
use morino_protocol::{OperationRequest, Outcome};
use morino_wire::{
    check_schema,
    error::{WireBackendError, WireErrorCode},
    notifications::{WireNotificationCommandReply, WireNotificationCommandRequest},
};

use crate::{
    backend::state::DaemonState,
    ipc::outcome::{completed, failed},
};

pub(super) fn command(state: &DaemonState, origin: u64, request: &OperationRequest) -> Outcome {
    let payload: WireNotificationCommandRequest =
        match serde_json::from_value(request.arguments.clone()) {
            Ok(payload) => payload,
            Err(err) => {
                return failed(WireBackendError::invalid(format!(
                    "invalid notifications command payload: {err}"
                )));
            }
        };
    if let Err(err) = check_schema(payload.schema) {
        return failed(err);
    }
    if payload.service.backend.value != state.info().backend_id
        || payload.service.epoch != state.info().epoch.0
    {
        return failed(WireBackendError::new(
            WireErrorCode::WrongBackend,
            "notifications command names a different backend or service epoch",
        ));
    }
    let result = match payload.command.into_api() {
        NotificationCommand::MarkRead { id, read } => state.notifications.mark_read(&id, read),
        NotificationCommand::MarkAllRead => Ok(state.notifications.mark_all_read()),
        NotificationCommand::ClearRecent => Ok(state.notifications.clear_recent()),
        NotificationCommand::RegisterPush {
            platform,
            gateway_url,
            send_token,
        } => {
            let Some(device_id) = state.paired_device_id(origin) else {
                return failed(WireBackendError::new(
                    WireErrorCode::Rejected,
                    "push registration requires a paired device connection",
                ));
            };
            state
                .notifications
                .register_push(device_id, platform, gateway_url, send_token)
        }
        NotificationCommand::UnregisterPush => {
            let Some(device_id) = state.paired_device_id(origin) else {
                return failed(WireBackendError::new(
                    WireErrorCode::Rejected,
                    "push unregistration requires a paired device connection",
                ));
            };
            Ok(state.notifications.unregister_push(&device_id))
        }
        NotificationCommand::ReportPresence { activity } => {
            if let Some(device_id) = state.paired_device_id(origin) {
                state
                    .notifications
                    .set_origin_presence(origin, device_id, activity);
                Ok(morino_api::notifications::NotificationCommandOutcome { changed: 1 })
            } else {
                Ok(morino_api::notifications::NotificationCommandOutcome { changed: 0 })
            }
        }
    };
    match result {
        Ok(outcome) => completed(&WireNotificationCommandReply::from(outcome)),
        Err(NotificationError::NotFound) => failed(WireBackendError::new(
            WireErrorCode::NotFound,
            "notification record not found",
        )),
        Err(err) => failed(WireBackendError::new(
            WireErrorCode::Rejected,
            err.to_string(),
        )),
    }
}
