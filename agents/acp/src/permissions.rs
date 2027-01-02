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

use agent_client_protocol::{
    Error, RequestCancellation, Responder, V1, V2, v1::schema as v1, v2::schema as v2,
};
use morino_agent_protocol::{select_auto_approve_in, select_auto_approve_option};
use morino_domain::{
    self as domain,
    session::permission::{
        PermissionConsumer, PermissionDecision, PermissionOption, PermissionRequest,
    },
};

use crate::{connection::Event, driver::Shared};

pub(crate) const CAPACITY: usize = 16;
pub(crate) const DEADLINE: Duration = Duration::from_secs(300);

enum PermissionResponder {
    V1(Responder<v1::RequestPermissionResponse, V1>),
    V2(Responder<v2::RequestPermissionResponse, V2>),
}

impl PermissionResponder {
    fn cancellation(&self) -> RequestCancellation {
        match self {
            Self::V1(responder) => responder.cancellation(),
            Self::V2(responder) => responder.cancellation(),
        }
    }

    fn respond_cancelled(self) -> Result<(), Error> {
        match self {
            Self::V1(responder) => responder.respond(v1::RequestPermissionResponse::new(
                v1::RequestPermissionOutcome::Cancelled,
            )),
            Self::V2(responder) => responder.respond(v2::RequestPermissionResponse::new(
                v2::RequestPermissionOutcome::Cancelled(v2::CancelledPermissionOutcome::new()),
            )),
        }
    }

    fn respond_selected(self, option: String) -> Result<(), Error> {
        match self {
            Self::V1(responder) => responder.respond(v1::RequestPermissionResponse::new(
                v1::RequestPermissionOutcome::Selected(v1::SelectedPermissionOutcome::new(
                    v1::PermissionOptionId::new(option),
                )),
            )),
            Self::V2(responder) => responder.respond(v2::RequestPermissionResponse::new(
                v2::RequestPermissionOutcome::Selected(v2::SelectedPermissionOutcome::new(
                    v2::PermissionOptionId::new(option),
                )),
            )),
        }
    }
}

struct Pending {
    responder: PermissionResponder,
    request: PermissionRequest,
    deadline: Instant,
    done: async_channel::Sender<()>,
    consumer: PermissionConsumer,
}
pub(crate) struct Registered {
    pub request: PermissionRequest,
    pub cancellation: RequestCancellation,
    pub done: async_channel::Receiver<()>,
    pub deadline: Instant,
}

fn map_option_kind(
    kind: v1::PermissionOptionKind,
) -> Option<domain::session::permission::PermissionOptionKind> {
    match kind {
        v1::PermissionOptionKind::AllowOnce => {
            Some(domain::session::permission::PermissionOptionKind::AllowOnce)
        }
        v1::PermissionOptionKind::AllowAlways => {
            Some(domain::session::permission::PermissionOptionKind::AllowAlways)
        }
        v1::PermissionOptionKind::RejectOnce => {
            Some(domain::session::permission::PermissionOptionKind::RejectOnce)
        }
        v1::PermissionOptionKind::RejectAlways => {
            Some(domain::session::permission::PermissionOptionKind::RejectAlways)
        }
        _ => None,
    }
}

fn map_option_kind_v2(
    kind: &v2::PermissionOptionKind,
) -> Option<domain::session::permission::PermissionOptionKind> {
    match kind {
        v2::PermissionOptionKind::AllowOnce => {
            Some(domain::session::permission::PermissionOptionKind::AllowOnce)
        }
        v2::PermissionOptionKind::AllowAlways => {
            Some(domain::session::permission::PermissionOptionKind::AllowAlways)
        }
        v2::PermissionOptionKind::RejectOnce => {
            Some(domain::session::permission::PermissionOptionKind::RejectOnce)
        }
        v2::PermissionOptionKind::RejectAlways => {
            Some(domain::session::permission::PermissionOptionKind::RejectAlways)
        }
        _ => None,
    }
}

fn is_valid_request(request: &v1::RequestPermissionRequest) -> bool {
    !request.options.is_empty()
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

fn is_valid_request_v2(request: &v2::RequestPermissionRequest) -> bool {
    !request.options.is_empty()
        && request.options.len() <= 64
        && request.options.iter().all(|option| {
            !option.option_id.0.is_empty()
                && option.option_id.0.len() <= 1024
                && option.name.len() <= 4096
                && map_option_kind_v2(&option.kind).is_some()
        })
        && request.options.iter().enumerate().all(|(i, option)| {
            request.options[..i]
                .iter()
                .all(|other| other.option_id != option.option_id)
        })
        && request.title.len() <= 8192
}

#[derive(Clone, Default)]
pub(crate) struct Permissions {
    entries: Arc<Mutex<HashMap<String, Pending>>>,
    sequence: Arc<AtomicU64>,
}
impl Permissions {
    pub(crate) fn auto_approve_option(
        request: &v1::RequestPermissionRequest,
    ) -> Option<v1::PermissionOptionId> {
        if !is_valid_request(request) {
            return None;
        }
        select_auto_approve_in(&request.options, |option| map_option_kind(option.kind))
            .map(|option| option.option_id.clone())
    }

    pub(crate) fn auto_approve_option_v2(
        request: &v2::RequestPermissionRequest,
    ) -> Option<v2::PermissionOptionId> {
        if !is_valid_request_v2(request) {
            return None;
        }
        select_auto_approve_in(&request.options, |option| map_option_kind_v2(&option.kind))
            .map(|option| option.option_id.clone())
    }

    fn insert_inner(
        &self,
        responder: PermissionResponder,
        valid: bool,
        tool: String,
        title: String,
        options: Vec<PermissionOption>,
        consumer: PermissionConsumer,
        shared: &Shared,
    ) -> Result<Option<Registered>, Error> {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        if !valid || entries.len() >= CAPACITY {
            drop(entries);
            responder.respond_cancelled()?;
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
            responder.respond_cancelled()?;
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
            responder.respond_cancelled()?;
            return Err(Error::internal_error().data("permission token sequence exhausted"));
        };
        let id = format!("permission-{sequence}");
        let normalized = PermissionRequest::new(id.clone(), tool, title, options);
        let cancellation = responder.cancellation();
        let (done, finished) = async_channel::bounded(1);
        let deadline = Instant::now() + DEADLINE;
        entries.insert(
            id,
            Pending {
                responder,
                request: normalized.clone(),
                deadline,
                done,
                consumer,
            },
        );
        Ok(Some(Registered {
            request: normalized,
            cancellation,
            done: finished,
            deadline,
        }))
    }

    pub(crate) fn insert(
        &self,
        request: v1::RequestPermissionRequest,
        responder: Responder<v1::RequestPermissionResponse, V1>,
        consumer: PermissionConsumer,
        shared: &Shared,
    ) -> Result<Option<Registered>, Error> {
        let responder = PermissionResponder::V1(responder);
        let valid = is_valid_request(&request);
        let options = if valid {
            request
                .options
                .into_iter()
                .map(|option| {
                    let kind = map_option_kind(option.kind).expect("validated option");
                    PermissionOption::new(option.option_id.0.to_string(), option.name, kind)
                })
                .collect()
        } else {
            Vec::new()
        };
        let tool = request.tool_call.tool_call_id.0.to_string();
        let title = request
            .tool_call
            .fields
            .title
            .filter(|title| !title.trim().is_empty())
            .unwrap_or_else(|| format!("Tool action · {tool}"));
        self.insert_inner(responder, valid, tool, title, options, consumer, shared)
    }

    pub(crate) fn insert_v2(
        &self,
        request: v2::RequestPermissionRequest,
        responder: Responder<v2::RequestPermissionResponse, V2>,
        consumer: PermissionConsumer,
        shared: &Shared,
    ) -> Result<Option<Registered>, Error> {
        let responder = PermissionResponder::V2(responder);
        let valid = is_valid_request_v2(&request);
        let options = if valid {
            request
                .options
                .into_iter()
                .map(|option| {
                    let kind = map_option_kind_v2(&option.kind).expect("validated option");
                    PermissionOption::new(option.option_id.0.to_string(), option.name, kind)
                })
                .collect()
        } else {
            Vec::new()
        };
        let tool = match &request.subject {
            Some(v2::RequestPermissionSubject::ToolCall(subject)) => {
                subject.tool_call.tool_call_id.0.to_string()
            }
            Some(v2::RequestPermissionSubject::Command(subject)) => subject
                .tool_call_id
                .as_ref()
                .map(|id| id.0.to_string())
                .unwrap_or_else(|| "command".into()),
            _ => "permission".into(),
        };
        let title = if request.title.trim().is_empty() {
            format!("Tool action · {tool}")
        } else {
            request.title
        };
        self.insert_inner(responder, valid, tool, title, options, consumer, shared)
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
        let live_epoch = if !expired && matches!(&decision, PermissionDecision::Select(_)) {
            let Some(epoch) = pending.consumer.current() else {
                return Ok(false);
            };
            Some(epoch)
        } else {
            None
        };
        let pending = entries.remove(id).expect("matched permission");
        drop(entries);
        let _ = pending.done.try_send(());
        let live = !expired && !pending.responder.cancellation().is_cancelled();
        let cancelling = matches!(decision, PermissionDecision::Cancel);
        let mut responder = Some(pending.responder);
        let selected = match (decision, live_epoch) {
            (PermissionDecision::Select(option), Some(epoch)) if live => {
                pending.consumer.with_current(epoch, || {
                    responder
                        .take()
                        .expect("owned responder")
                        .respond_selected(option)
                })
            }
            _ => None,
        };
        let accepted = live && (selected.is_some() || cancelling);
        let result = selected.unwrap_or_else(|| {
            responder
                .take()
                .expect("unselected responder")
                .respond_cancelled()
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

    fn test_shared() -> Shared {
        let (events, _events_rx) = async_channel::bounded(1);
        let (fatal, _fatal_rx) = async_channel::bounded(1);
        Shared {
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
            subagents: Default::default(),
            subagents_notified: Default::default(),
            order: Default::default(),
            event_lock: Default::default(),
        }
    }

    #[test]
    fn expired_deadline_cancels_a_valid_selection_even_with_a_live_consumer() {
        futures_lite::future::block_on(async {
            let shared = test_shared();
            let registry = Permissions::default();
            let consumer = PermissionConsumer::default();
            let _guard = consumer.acquire();
            let (transport, mut peer) = Channel::duplex();
            Client.v1().on_receive_request(
                async move |request: v1::RequestPermissionRequest, responder: Responder<v1::RequestPermissionResponse, V1>, _cx| {
                    let Registered { request, cancellation, done, .. } = registry.insert(request, responder, consumer.clone(), &shared)?.unwrap();
                    assert!(!cancellation.is_cancelled());
                    assert!(consumer.current().is_some());
                    registry.entries.lock().unwrap().get_mut(&request.id).unwrap().deadline = Instant::now() - Duration::from_secs(1);
                    assert!(!registry.settle(&request.id, PermissionDecision::Select("allow".into()), &shared)?);
                    assert!(registry.entries.lock().unwrap().is_empty());
                    assert_eq!(done.try_recv(), Ok(()));
                    assert!(!registry.settle(&request.id, PermissionDecision::Cancel, &shared)?);
                    let terminal = shared.permission_terminal.lock().unwrap();
                    assert_eq!(terminal.len(), 1);
                    assert!(matches!(&terminal[0].event, Event::PermissionSettled { request: id, timed_out } if id == &request.id && *timed_out));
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
    fn approval_waits_without_consumer_and_accepts_first_decision_after_reattach() {
        futures_lite::future::block_on(async {
            let shared = test_shared();
            let registry = Permissions::default();
            let consumer = PermissionConsumer::default();
            let (transport, mut peer) = Channel::duplex();
            Client.v1().on_receive_request(
                async move |request: v1::RequestPermissionRequest, responder: Responder<v1::RequestPermissionResponse, V1>, _cx| {
                    let Registered { request, cancellation, done, .. } = registry.insert(request, responder, consumer.clone(), &shared)?.unwrap();
                    assert!(!cancellation.is_cancelled());
                    assert_eq!(consumer.current(), None);
                    // No consumer attached: decision is refused without dropping the pending approval.
                    assert!(!registry.settle(&request.id, PermissionDecision::Select("allow".into()), &shared)?);
                    assert!(registry.entries.lock().unwrap().contains_key(&request.id));
                    assert!(done.try_recv().is_err());
                    // Once a consumer attaches (even a fresh epoch), exactly one decision wins.
                    let _guard = consumer.acquire();
                    assert!(registry.settle(&request.id, PermissionDecision::Select("allow".into()), &shared)?);
                    assert!(registry.entries.lock().unwrap().is_empty());
                    assert_eq!(done.try_recv(), Ok(()));
                    assert!(!registry.settle(&request.id, PermissionDecision::Cancel, &shared)?);
                    let terminal = shared.permission_terminal.lock().unwrap();
                    assert_eq!(terminal.len(), 1);
                    assert!(matches!(&terminal[0].event, Event::PermissionSettled { request: id, timed_out } if id == &request.id && !*timed_out));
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
                assert_eq!(result, json!({"outcome": {"outcome": "selected", "optionId": "allow"}}));
                Ok(())
            }).await.unwrap();
        });
    }

    #[test]
    fn auto_approve_selects_allow_once_and_settles_pending_entries() {
        let allow_both: v1::RequestPermissionRequest = serde_json::from_value(json!({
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

        let reject_only: v1::RequestPermissionRequest = serde_json::from_value(json!({
            "sessionId": "session",
            "toolCall": {"toolCallId": "tool-2"},
            "options": [
                {"optionId": "deny", "name": "Deny", "kind": "reject_once"}
            ]
        }))
        .unwrap();
        assert!(Permissions::auto_approve_option(&reject_only).is_none());

        futures_lite::future::block_on(async {
            let shared = test_shared();
            let registry = Permissions::default();
            let consumer = PermissionConsumer::default();
            let _guard = consumer.acquire();
            let (transport, mut peer) = Channel::duplex();
            Client
                .v1()
                .on_receive_request(
                    async move |request: v1::RequestPermissionRequest,
                                responder: Responder<v1::RequestPermissionResponse, V1>,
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

    #[test]
    fn v2_auto_approve_and_permission_selection_work() {
        let req_v2: v2::RequestPermissionRequest = serde_json::from_value(json!({
            "sessionId": "session",
            "title": "Allow command?",
            "options": [
                {"optionId": "once", "name": "Allow once", "kind": "allow_once"},
                {"optionId": "deny", "name": "Deny", "kind": "reject_once"}
            ]
        }))
        .unwrap();
        assert_eq!(
            Permissions::auto_approve_option_v2(&req_v2)
                .as_ref()
                .map(|id| id.0.as_ref()),
            Some("once")
        );
    }

    #[test]
    fn large_diff_permission_request_is_accepted_by_auto_approve_and_insert() {
        let old_text = "a".repeat(540 * 1024);
        let new_text = "b".repeat(540 * 1024);
        let request: v1::RequestPermissionRequest = serde_json::from_value(json!({
            "sessionId": "session",
            "toolCall": {
                "toolCallId": "edit-mount",
                "title": "Edit mount.rs",
                "content": [{
                    "type": "diff",
                    "path": "/tmp/mount.rs",
                    "oldText": old_text,
                    "newText": new_text
                }]
            },
            "options": [
                {"optionId": "once", "name": "Allow once", "kind": "allow_once"},
                {"optionId": "deny", "name": "Deny", "kind": "reject_once"}
            ]
        }))
        .unwrap();
        assert_eq!(
            Permissions::auto_approve_option(&request)
                .as_ref()
                .map(|id| id.0.as_ref()),
            Some("once")
        );

        let payload = serde_json::to_value(&request).unwrap();
        futures_lite::future::block_on(async {
            let shared = test_shared();
            let registry = Permissions::default();
            let consumer = PermissionConsumer::default();
            let _guard = consumer.acquire();
            let (transport, mut peer) = Channel::duplex();
            Client
                .v1()
                .on_receive_request(
                    async move |req: v1::RequestPermissionRequest,
                                responder: Responder<v1::RequestPermissionResponse, V1>,
                                _cx| {
                        let registered = registry
                            .insert(req, responder, consumer.clone(), &shared)?
                            .expect("large diff permission request must be admitted");
                        assert!(registry.settle(
                            &registered.request.id,
                            PermissionDecision::Select("once".into()),
                            &shared,
                        )?);
                        Ok(())
                    },
                    agent_client_protocol::on_receive_request!(),
                )
                .connect_with(transport, async move |_cx| {
                    peer.tx
                        .unbounded_send(TransportFrame::Single(RawJsonRpcMessage::request(
                            "session/request_permission".into(),
                            payload,
                            RawJsonRpcId::Number(3),
                        )?))
                        .unwrap();
                    let Some(TransportFrame::Single(RawJsonRpcMessage::Response(
                        RawJsonRpcResponse::Result { id, result },
                    ))) = peer.rx.next().await
                    else {
                        panic!("expected permission response")
                    };
                    assert_eq!(id, RawJsonRpcId::Number(3));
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
