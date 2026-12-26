//! SDK responders never escape the driver. Every terminal path removes one
//! exact token before replying, so cancellation and late decisions cannot race
//! into a second answer. Dropping a responder alone does not send cancellation.
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use agent_client_protocol::{Error, RequestCancellation, Responder, V1, v1::schema::*};
use morino_agent_protocol::{select_auto_approve_in, select_auto_approve_option};
use morino_domain::{
    self as domain,
    session::permission::{
        PermissionConsumer, PermissionDecision, PermissionOption, PermissionRequest,
    },
};

use crate::{
    connection::{Event, MAX_UPDATE_BYTES},
    driver::Shared,
};

pub(crate) const CAPACITY: usize = 16;
pub(crate) const DEADLINE: Duration = Duration::from_secs(300);
struct Pending {
    responder: Responder<RequestPermissionResponse, V1>,
    request: PermissionRequest,
    bytes: usize,
    deadline: Instant,
    done: async_channel::Sender<()>,
    consumer: PermissionConsumer,
    epoch: u64,
}
pub(crate) struct Registered {
    pub request: PermissionRequest,
    pub cancellation: RequestCancellation,
    pub done: async_channel::Receiver<()>,
    pub deadline: Instant,
    pub epoch: u64,
}

fn map_option_kind(
    kind: PermissionOptionKind,
) -> Option<domain::session::permission::PermissionOptionKind> {
    match kind {
        PermissionOptionKind::AllowOnce => {
            Some(domain::session::permission::PermissionOptionKind::AllowOnce)
        }
        PermissionOptionKind::AllowAlways => {
            Some(domain::session::permission::PermissionOptionKind::AllowAlways)
        }
        PermissionOptionKind::RejectOnce => {
            Some(domain::session::permission::PermissionOptionKind::RejectOnce)
        }
        PermissionOptionKind::RejectAlways => {
            Some(domain::session::permission::PermissionOptionKind::RejectAlways)
        }
        _ => None,
    }
}

fn is_valid_request(request: &RequestPermissionRequest, bytes: usize) -> bool {
    bytes <= MAX_UPDATE_BYTES
        && !request.options.is_empty()
        && request.options.len() <= 64
        && request.options.iter().all(|option| {
            !option.option_id.0.is_empty()
                && option.option_id.0.len() <= 1024
                && option.name.len() <= 4096
                && map_option_kind(option.kind).is_some()
        })
        && request.options.iter().enumerate().all(|(i, option)| {
            request.options[..i]
                .iter()
                .all(|other| other.option_id != option.option_id)
        })
        && !request.tool_call.tool_call_id.0.is_empty()
        && request.tool_call.tool_call_id.0.len() <= 1024
        && request
            .tool_call
            .fields
            .title
            .as_ref()
            .is_none_or(|title| title.len() <= 8192)
}

#[derive(Clone, Default)]
pub(crate) struct Permissions {
    entries: Arc<Mutex<HashMap<String, Pending>>>,
    sequence: Arc<AtomicU64>,
}
impl Permissions {
    pub(crate) fn auto_approve_option(
        request: &RequestPermissionRequest,
    ) -> Option<PermissionOptionId> {
        let bytes = serde_json::to_vec(request).ok()?.len();
        if !is_valid_request(request, bytes) {
            return None;
        }
        select_auto_approve_in(&request.options, |option| map_option_kind(option.kind))
            .map(|option| option.option_id.clone())
    }

    pub(crate) fn insert(
        &self,
        request: RequestPermissionRequest,
        responder: Responder<RequestPermissionResponse, V1>,
        consumer: PermissionConsumer,
        shared: &Shared,
    ) -> Result<Option<Registered>, Error> {
        let Some(epoch) = consumer.current() else {
            responder.respond(RequestPermissionResponse::new(
                RequestPermissionOutcome::Cancelled,
            ))?;
            return Ok(None);
        };
        let bytes = match serde_json::to_vec(&request) {
            Ok(bytes) => bytes.len(),
            Err(error) => {
                responder.respond(RequestPermissionResponse::new(
                    RequestPermissionOutcome::Cancelled,
                ))?;
                return Err(Error::into_internal_error(error));
            }
        };
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let valid = is_valid_request(&request, bytes);
        if !valid
            || entries.len() >= CAPACITY
            || entries
                .values()
                .map(|p| p.bytes)
                .sum::<usize>()
                .saturating_add(bytes)
                > MAX_UPDATE_BYTES
        {
            drop(entries);
            responder.respond(RequestPermissionResponse::new(
                RequestPermissionOutcome::Cancelled,
            ))?;
            return Ok(None);
        }
        if shared
            .permission_slots
            .try_update(Ordering::AcqRel, Ordering::Acquire, |count| {
                (count < CAPACITY).then_some(count + 1)
            })
            .is_err()
        {
            drop(entries);
            responder.respond(RequestPermissionResponse::new(
                RequestPermissionOutcome::Cancelled,
            ))?;
            return Ok(None);
        }
        let sequence = self
            .sequence
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
                value.checked_add(1)
            });
        let Ok(sequence) = sequence else {
            shared.permission_slots.fetch_sub(1, Ordering::AcqRel);
            drop(entries);
            responder.respond(RequestPermissionResponse::new(
                RequestPermissionOutcome::Cancelled,
            ))?;
            return Err(Error::internal_error().data("permission token sequence exhausted"));
        };
        let id = format!("permission-{sequence}");
        let options = request
            .options
            .into_iter()
            .map(|option| {
                let kind = match option.kind {
                    PermissionOptionKind::AllowOnce => {
                        domain::session::permission::PermissionOptionKind::AllowOnce
                    }
                    PermissionOptionKind::AllowAlways => {
                        domain::session::permission::PermissionOptionKind::AllowAlways
                    }
                    PermissionOptionKind::RejectOnce => {
                        domain::session::permission::PermissionOptionKind::RejectOnce
                    }
                    PermissionOptionKind::RejectAlways => {
                        domain::session::permission::PermissionOptionKind::RejectAlways
                    }
                    _ => unreachable!("validated option"),
                };
                PermissionOption::new(option.option_id.0.to_string(), option.name, kind)
            })
            .collect();
        let tool = request.tool_call.tool_call_id.0.to_string();
        let title = request
            .tool_call
            .fields
            .title
            .filter(|title| !title.trim().is_empty())
            .unwrap_or_else(|| format!("Tool action · {tool}"));
        let normalized = PermissionRequest::new(id.clone(), tool, title, options);
        let cancellation = responder.cancellation();
        let (done, finished) = async_channel::bounded(1);
        let deadline = Instant::now() + DEADLINE;
        entries.insert(
            id,
            Pending {
                responder,
                request: normalized.clone(),
                bytes,
                deadline,
                done,
                consumer,
                epoch,
            },
        );
        Ok(Some(Registered {
            request: normalized,
            cancellation,
            done: finished,
            deadline,
            epoch,
        }))
    }
    pub(crate) fn settle(
        &self,
        id: &str,
        decision: PermissionDecision,
        shared: &Shared,
    ) -> Result<bool, Error> {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let Some(pending) = entries.get(id) else {
            return Ok(false);
        };
        if !pending.request.accepts(&decision) {
            return Ok(false);
        }
        let expired = Instant::now() >= pending.deadline;
        let pending = entries.remove(id).expect("matched permission");
        drop(entries);
        let _ = pending.done.try_send(());
        let live = !expired && !pending.responder.cancellation().is_cancelled();
        let cancelling = matches!(decision, PermissionDecision::Cancel);
        let mut responder = Some(pending.responder);
        let selected = match decision {
            PermissionDecision::Select(option) if live => {
                pending.consumer.with_current(pending.epoch, || {
                    responder.take().expect("owned responder").respond(
                        RequestPermissionResponse::new(RequestPermissionOutcome::Selected(
                            SelectedPermissionOutcome::new(PermissionOptionId::new(option)),
                        )),
                    )
                })
            }
            _ => None,
        };
        let accepted = live && (selected.is_some() || cancelling);
        let result =
            selected.unwrap_or_else(|| {
                responder.take().expect("unselected responder").respond(
                    RequestPermissionResponse::new(RequestPermissionOutcome::Cancelled),
                )
            });
        // Terminal evidence is independent of an outgoing queue error. A failed
        // enqueue still removes this responder and must never allow replay.
        shared.emit(
            Event::PermissionSettled {
                request: id.to_owned(),
                timed_out: expired,
            },
            0,
        )?;
        result.map(|_| accepted)
    }
    pub(crate) fn approve_all_pending(&self, shared: &Shared) {
        let approvals: Vec<(String, String)> = self
            .entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter_map(|(id, pending)| {
                select_auto_approve_option(&pending.request)
                    .map(|option| (id.clone(), option.id.clone()))
            })
            .collect();
        for (id, option) in approvals {
            let _ = self.settle(&id, PermissionDecision::Select(option), shared);
        }
    }

    pub(crate) fn cancel_all(&self, shared: &Shared) {
        let ids: Vec<_> = self
            .entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .cloned()
            .collect();
        for id in ids {
            let _ = self.settle(&id, PermissionDecision::Cancel, shared);
        }
    }
}

#[cfg(test)]
mod tests {
    use agent_client_protocol::{
        Channel, Client, RawJsonRpcId, RawJsonRpcMessage, RawJsonRpcResponse, Responder,
        TransportFrame, V1,
    };
    use futures_lite::StreamExt as _;
    use serde_json::json;
    use tokio::sync::Notify;

    use super::*;

    #[test]
    fn expired_deadline_cancels_a_valid_selection_even_with_a_live_consumer() {
        cancelled_selection(true);
    }

    #[test]
    fn a_new_responding_epoch_cannot_approve_the_old_request() {
        cancelled_selection(false);
    }

    fn cancelled_selection(expired: bool) {
        futures_lite::future::block_on(async {
            let (events, _events_rx) = async_channel::bounded(1);
            let (fatal, _fatal_rx) = async_channel::bounded(1);
            let shared = Shared {
                events,
                fatal,
                bytes: Default::default(),
                pending: Default::default(),
                in_flight_prompts: Default::default(),
                cancel_requested: Default::default(),
                configuration: Default::default(),
                wake: Default::default(),
                space_notify: Arc::new(Notify::new()),
                failed: Default::default(),
                backpressure_exceeded: Default::default(),
                auto_approve: Default::default(),
                physical_exit: Default::default(),
                permission_terminal: Default::default(),
                permission_slots: Default::default(),
                order: Default::default(),
                event_lock: Default::default(),
            };
            let registry = Permissions::default();
            let consumer = PermissionConsumer::default();
            let guard = Mutex::new(Some(consumer.acquire()));
            let (transport, mut peer) = Channel::duplex();
            Client.v1().on_receive_request(
                async move |request: RequestPermissionRequest, responder: Responder<RequestPermissionResponse, V1>, _cx| {
                    let Registered { request, cancellation, done, .. } = registry.insert(request, responder, consumer.clone(), &shared)?.unwrap();
                    assert!(!cancellation.is_cancelled());
                    assert!(consumer.current().is_some());
                    let _replacement = if expired {
                        registry.entries.lock().unwrap().get_mut(&request.id).unwrap().deadline = Instant::now() - Duration::from_secs(1);
                        None
                    } else {
                        drop(guard.lock().unwrap().take());
                        Some(consumer.acquire())
                    };
                    assert!(!registry.settle(&request.id, PermissionDecision::Select("allow".into()), &shared)?);
                    assert!(registry.entries.lock().unwrap().is_empty());
                    assert_eq!(done.try_recv(), Ok(()));
                    assert!(!registry.settle(&request.id, PermissionDecision::Cancel, &shared)?);
                    let terminal = shared.permission_terminal.lock().unwrap();
                    assert_eq!(terminal.len(), 1);
                    assert!(matches!(&terminal[0].event, Event::PermissionSettled { request: id, timed_out } if id == &request.id && *timed_out == expired));
                    Ok(())
                }, agent_client_protocol::on_receive_request!(),
            ).connect_with(transport, async move |_cx| {
                peer.tx.unbounded_send(TransportFrame::Single(RawJsonRpcMessage::request(
                    "session/request_permission".into(), json!({
                        "sessionId": "session", "toolCall": {"toolCallId": "tool"},
                        "options": [{"optionId": "allow", "name": "Allow once", "kind": "allow_once"}],
                    }), RawJsonRpcId::Number(1),
                )?)).unwrap();
                let Some(TransportFrame::Single(RawJsonRpcMessage::Response(RawJsonRpcResponse::Result { id, result }))) = peer.rx.next().await else { panic!("expected permission response") };
                assert_eq!(id, RawJsonRpcId::Number(1));
                assert_eq!(result, json!({"outcome": {"outcome": "cancelled"}}));
                Ok(())
            }).await.unwrap();
        });
    }

    #[test]
    fn auto_approve_selects_allow_once_and_settles_pending_entries() {
        let allow_both: RequestPermissionRequest = serde_json::from_value(json!({
            "sessionId": "session",
            "toolCall": {"toolCallId": "tool-1"},
            "options": [
                {"optionId": "always", "name": "Allow always", "kind": "allow_always"},
                {"optionId": "once", "name": "Allow once", "kind": "allow_once"},
                {"optionId": "deny", "name": "Deny", "kind": "reject_once"}
            ]
        }))
        .unwrap();
        assert_eq!(
            Permissions::auto_approve_option(&allow_both)
                .as_ref()
                .map(|id| id.0.as_ref()),
            Some("once")
        );

        let reject_only: RequestPermissionRequest = serde_json::from_value(json!({
            "sessionId": "session",
            "toolCall": {"toolCallId": "tool-2"},
            "options": [
                {"optionId": "deny", "name": "Deny", "kind": "reject_once"}
            ]
        }))
        .unwrap();
        assert!(Permissions::auto_approve_option(&reject_only).is_none());

        futures_lite::future::block_on(async {
            let (events, _events_rx) = async_channel::bounded(1);
            let (fatal, _fatal_rx) = async_channel::bounded(1);
            let shared = Shared {
                events,
                fatal,
                bytes: Default::default(),
                pending: Default::default(),
                in_flight_prompts: Default::default(),
                cancel_requested: Default::default(),
                configuration: Default::default(),
                wake: Default::default(),
                space_notify: Arc::new(Notify::new()),
                failed: Default::default(),
                backpressure_exceeded: Default::default(),
                auto_approve: Default::default(),
                physical_exit: Default::default(),
                permission_terminal: Default::default(),
                permission_slots: Default::default(),
                order: Default::default(),
                event_lock: Default::default(),
            };
            let registry = Permissions::default();
            let consumer = PermissionConsumer::default();
            let _guard = consumer.acquire();
            let (transport, mut peer) = Channel::duplex();
            Client
                .v1()
                .on_receive_request(
                    async move |request: RequestPermissionRequest,
                                responder: Responder<RequestPermissionResponse, V1>,
                                _cx| {
                        let registered = registry
                            .insert(request, responder, consumer.clone(), &shared)?
                            .unwrap();
                        registry.approve_all_pending(&shared);
                        assert!(registry.entries.lock().unwrap().is_empty());
                        assert_eq!(registered.done.try_recv(), Ok(()));
                        Ok(())
                    },
                    agent_client_protocol::on_receive_request!(),
                )
                .connect_with(transport, async move |_cx| {
                    peer.tx
                        .unbounded_send(TransportFrame::Single(RawJsonRpcMessage::request(
                            "session/request_permission".into(),
                            json!({
                                "sessionId": "session",
                                "toolCall": {"toolCallId": "tool"},
                                "options": [
                                    {"optionId": "once", "name": "Allow once", "kind": "allow_once"},
                                    {"optionId": "always", "name": "Allow always", "kind": "allow_always"}
                                ]
                            }),
                            RawJsonRpcId::Number(2),
                        )?))
                        .unwrap();
                    let Some(TransportFrame::Single(RawJsonRpcMessage::Response(
                        RawJsonRpcResponse::Result { id, result },
                    ))) = peer.rx.next().await
                    else {
                        panic!("expected permission response")
                    };
                    assert_eq!(id, RawJsonRpcId::Number(2));
                    assert_eq!(
                        result,
                        json!({"outcome": {"outcome": "selected", "optionId": "once"}})
                    );
                    Ok(())
                })
                .await
                .unwrap();
        });
    }
}
