use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use agent_client_protocol::{Channel, Client, RawJsonRpcMessage, TransportFrame};
use futures_lite::StreamExt as _;
use serde_json::json;

use super::*;

#[test]
fn v2_initialize_falls_back_to_v1_on_one_transport_with_one_initialize_frame() {
    struct TestV1Client(Arc<AtomicUsize>);
    impl ConnectTo<agent_client_protocol::Agent> for TestV1Client {
        async fn connect_to(self, agent: impl ConnectTo<Client>) -> Result<(), Error> {
            Client
                .v1()
                .name("morino")
                .connect_with(agent, async move |cx| {
                    let resp = cx
                        .send_request(client_initialize_v1("morino"))
                        .block_task()
                        .await?;
                    assert_eq!(resp.protocol_version, ProtocolVersion::V1);
                    self.0.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                })
                .await
        }
    }
    struct TestV2Client(Arc<AtomicUsize>);
    impl ConnectTo<agent_client_protocol::Agent> for TestV2Client {
        async fn connect_to(self, agent: impl ConnectTo<Client>) -> Result<(), Error> {
            Client
                .v2()
                .name("morino")
                .connect_with(agent, async move |cx| {
                    let _ = cx
                        .send_initialize(client_initialize_v2("morino"))
                        .block_task()
                        .await?;
                    self.0.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                })
                .await
        }
    }

    futures_lite::future::block_on(async {
        let (transport, mut peer) = Channel::duplex();
        let transport_calls = Arc::new(AtomicUsize::new(0));
        let transport_calls_peer = Arc::clone(&transport_calls);
        let v1_selected = Arc::new(AtomicUsize::new(0));
        let v1_selected_clone = Arc::clone(&v1_selected);
        let v2_selected = Arc::new(AtomicUsize::new(0));
        let v2_selected_clone = Arc::clone(&v2_selected);

        let once = OnceTransport::new(transport);
        let connector_task = async move {
            Client
                .protocol_connector()
                .with_v1(move || TestV1Client(Arc::clone(&v1_selected_clone)))
                .with_v2(move || TestV2Client(Arc::clone(&v2_selected_clone)))
                .connect_to(move || {
                    transport_calls_peer.fetch_add(1, Ordering::SeqCst);
                    once.clone()
                })
                .await
        };
        let peer_task = async move {
            let mut init_count = 0usize;
            while let Some(frame) = peer.rx.next().await {
                if let TransportFrame::Single(RawJsonRpcMessage::Request(req)) = frame
                    && req.method.as_ref() == "initialize"
                {
                    init_count += 1;
                    peer.tx
                        .unbounded_send(TransportFrame::Single(RawJsonRpcMessage::response(
                            req.id,
                            Ok(json!({
                                "protocolVersion": 1,
                                "agentCapabilities": {},
                                "agentInfo": { "name": "v1-peer", "version": "1.0" }
                            })),
                        )))
                        .unwrap();
                    break;
                }
            }
            Ok::<_, Error>(init_count)
        };
        let (client_res, peer_res) = futures_lite::future::zip(connector_task, peer_task).await;
        client_res.expect("single-connection v1 fallback succeeds");
        assert_eq!(peer_res.unwrap(), 1, "peer must see exactly one initialize");
        assert_eq!(
            transport_calls.load(Ordering::SeqCst),
            1,
            "must reuse one transport"
        );
        assert_eq!(v1_selected.load(Ordering::SeqCst), 1);
        assert_eq!(v2_selected.load(Ordering::SeqCst), 0);
    });
}
