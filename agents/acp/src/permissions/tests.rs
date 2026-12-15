use agent_client_protocol::{
    Channel, Client, RawJsonRpcId, RawJsonRpcMessage, RawJsonRpcResponse, Responder,
    TransportFrame, V1,
};
use futures_lite::StreamExt as _;
use serde_json::json;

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
            cancel_requested: Default::default(),
            configuration: Default::default(),
            wake: Default::default(),
            space_notify: Arc::new(tokio::sync::Notify::new()),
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
            cancel_requested: Default::default(),
            configuration: Default::default(),
            wake: Default::default(),
            space_notify: Arc::new(tokio::sync::Notify::new()),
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
