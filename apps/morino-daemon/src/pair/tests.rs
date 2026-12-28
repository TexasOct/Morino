//! End-to-end pairing integration test over a real Unix socket and TLS 1.3.
use std::{fs, os::unix::fs::PermissionsExt, path::Path, sync::Arc, time::Duration};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use morino_host::RuntimeDependencies;
use morino_pi::agent::catalog::PiCatalog;
use morino_protocol::ServerIdentity;
use morino_transport::{
    UnixAcceptor,
    remote_tls::{ClientKeyPair, connect_pairing, parse_pin_hex},
};
use morino_wire::pairing::{PairWireRequest, PairWireResponse};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    runtime::Builder,
    sync::watch,
};

use super::{client::PairClient, qr};
use crate::{
    Connections,
    backend::state::tests::fixture_with_dependencies,
    ipc::{auth, control::tasks::IpcTasks},
    remote_tls,
};

fn spawn_test_daemon(
    dir: &Path,
) -> (
    std::path::PathBuf,
    watch::Sender<bool>,
    std::thread::JoinHandle<()>,
) {
    let project = dir.join("project");
    fs::create_dir(&project).unwrap();
    let remote_tls_dir = dir.join("remote-tls");
    fs::create_dir(&remote_tls_dir).unwrap();
    let socket_path = dir.join("daemon.sock");
    let token = auth::load_or_create(&socket_path).unwrap();
    let policy = auth::AdmissionPolicy::LocalToken(token.into());

    let deps = RuntimeDependencies::from_catalog(
        || panic!("pairing test must not construct a runtime"),
        Arc::new(PiCatalog::with_model_reader(Arc::new(|_| {
            panic!("pairing test must not read the SDK")
        }))),
    );
    let data_dir = tempfile::tempdir().unwrap();
    let (_data_guard, mut state, _key) = fixture_with_dependencies(data_dir, project, deps);
    let (control, mut remote_listener) = remote_tls::Service::new(
        remote_tls_dir,
        state.info().backend_id.clone(),
        Arc::new(|| "fedora-test".into()),
    );
    state.remote_tls = Some(control);
    let state = Arc::new(state);
    let identity = ServerIdentity {
        backend_id: state.info().backend_id.clone(),
        epoch: state.info().epoch,
        hostname: Some("fedora-test".into()),
        app_version: Some(env!("CARGO_PKG_VERSION").to_owned()),
    };

    let acceptor = UnixAcceptor::bind(&socket_path).unwrap();
    fs::set_permissions(&socket_path, fs::Permissions::from_mode(0o600)).unwrap();
    let (stop_tx, mut stop_rx) = watch::channel(false);

    let handle = std::thread::Builder::new()
        .name("pair-test-daemon".into())
        .spawn(move || {
            let _keep_data = _data_guard;
            let runtime = Builder::new_multi_thread()
                .worker_threads(1)
                .enable_io()
                .enable_time()
                .build()
                .unwrap();
            let tasks = IpcTasks::new(runtime.handle().clone());
            let context = Connections {
                state,
                identity,
                tasks,
            };
            let accept_handle = std::thread::spawn({
                let handle = runtime.handle().clone();
                let context = context.clone();
                let stop_rx = stop_rx.clone();
                move || {
                    while let Ok(stream) = acceptor.accept() {
                        if *stop_rx.borrow() {
                            break;
                        }
                        let context = context.clone();
                        let policy = policy.clone();
                        let stop = stop_rx.clone();
                        handle.spawn(async move {
                            context.serve(stream, policy, stop).await;
                        });
                    }
                }
            });
            runtime.block_on(async move {
                tokio::select! {
                    _ = stop_rx.wait_for(|stop| *stop) => {}
                    _ = async {
                        loop {
                            if let Some(peer) = remote_listener.next().await {
                                tokio::spawn(async move {
                                    if let Some((_stream, mut stop, _guard, _device_id)) =
                                        peer.handshake().await
                                    {
                                        let _ = stop.wait_for(|stopped| *stopped).await;
                                    }
                                });
                            }
                        }
                    } => {}
                }
            });
            drop(accept_handle);
        })
        .unwrap();

    (socket_path, stop_tx, handle)
}

#[test]
fn pair_client_completes_begin_approve_revoke_and_disconnect_cleanup() {
    let dir = tempfile::tempdir().unwrap();
    let (socket_path, stop_tx, _handle) = spawn_test_daemon(dir.path());

    let mut client = PairClient::connect(&socket_path).expect("connect pair client");
    assert_eq!(client.host_name(), "fedora-test");

    // 1. Begin session and verify QR renders.
    let session = client.begin().expect("begin pairing session");
    assert_eq!(session.code.len(), 6);
    assert!(session.pair_uri.starts_with("morino-pair://v1?"));
    assert!(qr::render_qr(&session.pair_uri).is_ok());

    // 2. Real TLS pairing peer submits request using the 6-digit code.
    let rt = Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()
        .unwrap();
    let pin = parse_pin_hex(&session.pin).unwrap();
    let code = session.code.clone();
    let port = session.port;
    let peer_task = std::thread::spawn(move || {
        rt.block_on(async move {
            let (_key, csr) = ClientKeyPair::generate().unwrap();
            let req = PairWireRequest {
                token: None,
                code: Some(code),
                device_name: "Headless Test Mac".into(),
                csr_der_b64: STANDARD.encode(&csr),
            };
            let mut stream = connect_pairing(&["127.0.0.1".into()], port, pin)
                .await
                .unwrap();
            let body = serde_json::to_vec(&req).unwrap();
            stream
                .write_all(&(body.len() as u32).to_be_bytes())
                .await
                .unwrap();
            stream.write_all(&body).await.unwrap();
            stream.flush().await.unwrap();

            let mut len_buf = [0u8; 4];
            stream.read_exact(&mut len_buf).await.unwrap();
            let mut resp_buf = vec![0u8; u32::from_be_bytes(len_buf) as usize];
            stream.read_exact(&mut resp_buf).await.unwrap();
            serde_json::from_slice::<PairWireResponse>(&resp_buf).unwrap()
        })
    });

    // 3. Poll status until pending request appears.
    let pending = {
        let mut found = None;
        for _ in 0..100 {
            let status = client.status().expect("poll status");
            if let Some(item) = status.pending {
                found = Some(item);
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        found.expect("pending request did not appear")
    };
    assert_eq!(pending.device_name, "Headless Test Mac");
    assert_eq!(pending.verification_code, session.code);

    // 4. Approve and verify both sides observe the newly paired device.
    let ack = client
        .decide(pending.request_id, true)
        .expect("approve request");
    assert!(ack.ok);

    let approved = peer_task.join().unwrap();
    let PairWireResponse::Approved { device_id, .. } = approved else {
        panic!("expected Approved response, got {approved:?}");
    };

    let after = client.status().expect("status after approval");
    assert!(after.active.is_none());
    assert!(
        after.devices.iter().any(
            |device| device.device_id == device_id && device.device_name == "Headless Test Mac"
        )
    );

    // 5. Revoke device.
    let revoked = client.revoke(device_id.clone()).expect("revoke device");
    assert!(revoked.revoked);
    assert!(client.status().unwrap().devices.is_empty());

    // 6. Disconnect cleanup: dropping the client expires an active pairing session.
    let second = client.begin().expect("begin second session");
    assert_eq!(second.code.len(), 6);
    drop(client);

    let mut observer = PairClient::connect(&socket_path).expect("reconnect observer client");
    let mut expired = false;
    for _ in 0..100 {
        if observer.status().expect("observer status").active.is_none() {
            expired = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        expired,
        "disconnecting pair client must expire active session"
    );

    stop_tx.send_replace(true);
}
