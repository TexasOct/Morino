//! RFC 7983 single-socket UDP demultiplexer sharing one port between STUN/ICE
//! packets (`first_byte <= 3`) and QUIC packets (`first_byte >= 64`).
use std::{
    collections::VecDeque,
    fmt,
    io::{self, IoSliceMut},
    net::SocketAddr,
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll, Waker},
};

use quinn::{
    AsyncUdpSocket, UdpPoller,
    udp::{RecvMeta, Transmit},
};
use tokio::{
    net::UdpSocket,
    sync::{mpsc, watch},
};

const MAX_UDP_PACKET_BYTES: usize = 65_535;
const QUIC_QUEUE_CAPACITY: usize = 512;
const STUN_CHANNEL_CAPACITY: usize = 256;

/// Inbound STUN/ICE packet demultiplexed from a shared [`DemuxUdpSocket`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DemuxStunPacket {
    pub data: Vec<u8>,
    pub from: SocketAddr,
}

struct StopGuard(watch::Sender<bool>);

impl Drop for StopGuard {
    fn drop(&mut self) {
        self.0.send_replace(true);
    }
}

/// Cloneable send-only handle sharing the underlying UDP socket for STUN/ICE traffic.
#[derive(Clone)]
pub struct StunSocketSender {
    socket: Arc<UdpSocket>,
    local_addr: SocketAddr,
}

impl StunSocketSender {
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    pub async fn send_to(&self, data: &[u8], to: SocketAddr) -> io::Result<usize> {
        self.socket.send_to(data, to).await
    }
}

/// Handle receiving demultiplexed STUN/ICE packets and sending replies on the same UDP port as QUIC.
pub struct StunSocketHandle {
    socket: Arc<UdpSocket>,
    rx: mpsc::Receiver<DemuxStunPacket>,
    local_addr: SocketAddr,
    _stop: Arc<StopGuard>,
}

impl StunSocketHandle {
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    pub async fn send_to(&self, data: &[u8], to: SocketAddr) -> io::Result<usize> {
        self.socket.send_to(data, to).await
    }

    pub async fn recv_from(&mut self) -> Option<DemuxStunPacket> {
        self.rx.recv().await
    }

    pub fn clone_sender(&self) -> StunSocketSender {
        StunSocketSender {
            socket: self.socket.clone(),
            local_addr: self.local_addr,
        }
    }
}

#[derive(Debug)]
struct DemuxUdpPoller(Arc<UdpSocket>);

impl UdpPoller for DemuxUdpPoller {
    fn poll_writable(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.0.poll_send_ready(cx)
    }
}

/// `quinn::AsyncUdpSocket` wrapper forwarding STUN/ICE packets (`first_byte <= 3`)
/// to [`StunSocketHandle`] and QUIC packets (`first_byte > 3`) to Quinn.
pub struct DemuxUdpSocket {
    socket: Arc<UdpSocket>,
    local_addr: SocketAddr,
    quic_queue: Arc<Mutex<VecDeque<(Vec<u8>, SocketAddr)>>>,
    quic_waker: Arc<Mutex<Option<Waker>>>,
    closed: Arc<AtomicBool>,
    _stop: Arc<StopGuard>,
}

impl fmt::Debug for DemuxUdpSocket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DemuxUdpSocket")
            .field("local_addr", &self.local_addr)
            .finish_non_exhaustive()
    }
}

impl DemuxUdpSocket {
    /// Bind a single UDP socket and return its Quinn socket alongside the STUN/ICE handle.
    pub fn bind(addr: SocketAddr) -> io::Result<(Arc<Self>, StunSocketHandle)> {
        let std_socket = std::net::UdpSocket::bind(addr)?;
        std_socket.set_nonblocking(true)?;
        let socket = Arc::new(UdpSocket::from_std(std_socket)?);
        let local_addr = socket.local_addr()?;

        let quic_queue = Arc::new(Mutex::new(VecDeque::new()));
        let quic_waker: Arc<Mutex<Option<Waker>>> = Arc::new(Mutex::new(None));
        let closed = Arc::new(AtomicBool::new(false));
        let (stun_tx, stun_rx) = mpsc::channel(STUN_CHANNEL_CAPACITY);
        let (stop_tx, mut stop_rx) = watch::channel(false);
        let stop_guard = Arc::new(StopGuard(stop_tx));

        let reader_socket = socket.clone();
        let reader_queue = quic_queue.clone();
        let reader_waker = quic_waker.clone();
        let reader_closed = closed.clone();
        tokio::spawn(async move {
            let mut buf = vec![0u8; MAX_UDP_PACKET_BYTES];
            loop {
                tokio::select! {
                    biased;
                    () = async { let _ = stop_rx.wait_for(|stop| *stop).await; } => break,
                    received = reader_socket.recv_from(&mut buf) => match received {
                        Ok((len, from)) if len > 0 => {
                            if buf[0] <= 3 {
                                let _ = stun_tx.try_send(DemuxStunPacket {
                                    data: buf[..len].to_vec(),
                                    from,
                                });
                            } else {
                                if let Ok(mut queue) = reader_queue.lock() {
                                    if queue.len() >= QUIC_QUEUE_CAPACITY {
                                        queue.pop_front();
                                    }
                                    queue.push_back((buf[..len].to_vec(), from));
                                }
                                if let Ok(mut waker) = reader_waker.lock()
                                    && let Some(waker) = waker.take()
                                {
                                    waker.wake();
                                }
                            }
                        }
                        Ok(_) => {}
                        Err(_) => continue,
                    }
                }
            }
            reader_closed.store(true, Ordering::Release);
            if let Ok(mut waker) = reader_waker.lock()
                && let Some(waker) = waker.take()
            {
                waker.wake();
            }
        });

        let demux = Arc::new(Self {
            socket: socket.clone(),
            local_addr,
            quic_queue,
            quic_waker,
            closed,
            _stop: stop_guard.clone(),
        });
        let stun = StunSocketHandle {
            socket,
            rx: stun_rx,
            local_addr,
            _stop: stop_guard,
        };
        Ok((demux, stun))
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }
}

impl AsyncUdpSocket for DemuxUdpSocket {
    fn create_io_poller(self: Arc<Self>) -> Pin<Box<dyn UdpPoller>> {
        Box::pin(DemuxUdpPoller(self.socket.clone()))
    }

    fn try_send(&self, transmit: &Transmit) -> io::Result<()> {
        self.socket
            .try_send_to(transmit.contents, transmit.destination)
            .map(|_| ())
    }

    fn poll_recv(
        &self,
        cx: &mut Context<'_>,
        bufs: &mut [IoSliceMut<'_>],
        meta: &mut [RecvMeta],
    ) -> Poll<io::Result<usize>> {
        let max_packets = bufs.len().min(meta.len());
        if max_packets == 0 {
            return Poll::Ready(Ok(0));
        }
        let mut count = 0;
        {
            let Ok(mut queue) = self.quic_queue.lock() else {
                return Poll::Ready(Err(io::Error::other("demux queue poisoned")));
            };
            while count < max_packets {
                let Some((packet, from)) = queue.pop_front() else {
                    break;
                };
                let dst = &mut bufs[count];
                let copy_len = packet.len().min(dst.len());
                dst[..copy_len].copy_from_slice(&packet[..copy_len]);
                meta[count] = RecvMeta {
                    addr: from,
                    len: copy_len,
                    stride: copy_len,
                    ecn: None,
                    dst_ip: None,
                };
                count += 1;
            }
            if count > 0 {
                return Poll::Ready(Ok(count));
            }
            if self.closed.load(Ordering::Acquire) {
                return Poll::Ready(Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "demux UDP socket closed",
                )));
            }
            if let Ok(mut waker) = self.quic_waker.lock() {
                *waker = Some(cx.waker().clone());
            }
            // Re-check under queue lock to avoid losing a wakeup between pop and register.
            if !queue.is_empty() {
                cx.waker().wake_by_ref();
            }
        }
        Poll::Pending
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        Ok(self.local_addr)
    }

    fn max_transmit_segments(&self) -> usize {
        1
    }

    fn max_receive_segments(&self) -> usize {
        1
    }

    fn may_fragment(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use std::{
        io::IoSliceMut,
        net::SocketAddr,
        task::{Context, Poll, Waker},
        time::Duration,
    };

    use morino_protocol::{ChannelId, FrameKind, Limits, decode_payload, encode_payload};
    use morino_transport::{DuplexTransport, Transport, loopback_tls};
    use quinn::{AsyncUdpSocket, udp::RecvMeta};
    use rcgen::{
        BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer,
        KeyPair, KeyUsagePurpose,
    };
    use tokio::net::UdpSocket;

    use super::DemuxUdpSocket;
    use crate::paired::{PairedQuicClient, PairedQuicListener};

    #[tokio::test]
    async fn demux_separates_stun_and_quic_packets_on_same_socket() {
        let addr: SocketAddr = "127.0.0.1:0".parse().unwrap();
        let (demux, mut stun) = DemuxUdpSocket::bind(addr).unwrap();
        let target = demux.local_addr();

        let peer = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let peer_addr = peer.local_addr().unwrap();
        let stun_pkt = [0x00u8, 0x01, 0x00, 0x00, 0x21, 0x12, 0xA4, 0x42];
        let quic_pkt = [0xC0u8, 0x00, 0x00, 0x00, 0x01, 0xDE, 0xAD, 0xBE];

        peer.send_to(&stun_pkt, target).await.unwrap();
        peer.send_to(&quic_pkt, target).await.unwrap();

        let got_stun = tokio::time::timeout(Duration::from_secs(2), stun.recv_from())
            .await
            .expect("stun timeout")
            .expect("stun packet");
        assert_eq!(got_stun.from, peer_addr);
        assert_eq!(got_stun.data, stun_pkt);

        let got_quic = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let mut storage = [0u8; 64];
                let mut slices = [IoSliceMut::new(&mut storage)];
                let mut meta = [RecvMeta::default()];
                let waker = Waker::noop();
                let mut cx = Context::from_waker(waker);
                match demux.poll_recv(&mut cx, &mut slices, &mut meta) {
                    Poll::Ready(Ok(n)) => {
                        assert_eq!(n, 1);
                        return (meta[0].addr, slices[0][..meta[0].len].to_vec());
                    }
                    Poll::Ready(Err(err)) => panic!("unexpected poll_recv error: {err}"),
                    Poll::Pending => tokio::time::sleep(Duration::from_millis(5)).await,
                }
            }
        })
        .await
        .expect("quic timeout");
        assert_eq!(got_quic.0, peer_addr);
        assert_eq!(got_quic.1, quic_pkt);
    }

    #[tokio::test]
    async fn p2p_quic_and_stun_coexist_on_shared_demux_sockets() {
        // Generate CA + server + client certificates for paired mTLS.
        let ca_key = KeyPair::generate().unwrap();
        let mut ca_params = CertificateParams::default();
        ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        ca_params
            .distinguished_name
            .push(DnType::CommonName, "morino-test-ca");
        let ca_cert = ca_params.self_signed(&ca_key).unwrap();
        let ca_issuer = Issuer::from_params(&ca_params, &ca_key);

        let srv_key = KeyPair::generate().unwrap();
        let mut srv_params = CertificateParams::new(vec!["morino".into()]).unwrap();
        srv_params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        let srv_cert = srv_params.signed_by(&srv_key, &ca_issuer).unwrap();
        let srv_pin = morino_transport::remote_tls::spki_sha256(srv_cert.der().as_ref()).unwrap();

        let cli_key = KeyPair::generate().unwrap();
        let mut cli_params = CertificateParams::default();
        cli_params
            .distinguished_name
            .push(DnType::CommonName, "morino-device:dev-p2p");
        cli_params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        cli_params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ClientAuth];
        let cli_cert = cli_params.signed_by(&cli_key, &ca_issuer).unwrap();

        let (server_demux, mut server_stun) =
            DemuxUdpSocket::bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let server_addr = server_demux.local_addr();
        let (client_demux, client_stun) =
            DemuxUdpSocket::bind("127.0.0.1:0".parse().unwrap()).unwrap();

        let listener = PairedQuicListener::bind_abstract_socket(
            server_demux,
            srv_cert.der().as_ref(),
            srv_key.serialize_der().as_slice(),
            ca_cert.der().as_ref(),
        )
        .unwrap();

        let client = PairedQuicClient::new_p2p(
            srv_pin,
            cli_cert.der().as_ref().to_vec(),
            cli_key.serialize_der(),
        )
        .unwrap();

        // Send a STUN packet across the exact same sockets before QUIC handshakes.
        let stun_probe = [0x00u8, 0x01, 0x00, 0x00, 0x21, 0x12, 0xA4, 0x42];
        client_stun.send_to(&stun_probe, server_addr).await.unwrap();
        let got_stun = tokio::time::timeout(Duration::from_secs(2), server_stun.recv_from())
            .await
            .expect("stun timeout")
            .expect("stun packet");
        assert_eq!(got_stun.data, stun_probe);

        let accept_task = tokio::spawn(async move {
            let incoming = listener.accept().await.expect("incoming peer");
            let conn = incoming.handshake().await.expect("mTLS handshake");
            for idx in 0..2_u8 {
                let bidi = conn.accept_bi().await.expect("accept bidi stream");
                let (socket, relay) = loopback_tls::bridge(bidi).unwrap();
                let mut lane = socket.into_lane(Duration::from_secs(2)).unwrap();
                let bridge = tokio::spawn(relay);
                let lane = tokio::task::spawn_blocking(move || {
                    let frame = lane.receive_timeout(Duration::from_secs(2)).unwrap();
                    let (_, payload) = decode_payload(&frame, &Limits::default()).unwrap();
                    assert_eq!(payload, vec![idx + 1]);
                    let reply = encode_payload(
                        FrameKind::Event,
                        ChannelId::new(1),
                        &[idx + 10],
                        &Limits::default(),
                    )
                    .unwrap();
                    lane.send(&reply).unwrap();
                    lane
                })
                .await
                .unwrap();
                drop(lane);
                let _ = bridge.await;
            }
            conn
        });

        let mut biz_lane = client
            .connect_over_socket(client_demux, server_addr, Duration::from_secs(2))
            .await
            .expect("connect_over_socket");
        let req0 = encode_payload(
            FrameKind::Ping,
            ChannelId::CONTROL,
            &[1],
            &Limits::default(),
        )
        .unwrap();
        let resp0 = tokio::task::spawn_blocking(move || {
            biz_lane.send(&req0).unwrap();
            let resp = biz_lane.receive_timeout(Duration::from_secs(2)).unwrap();
            (biz_lane, resp)
        })
        .await
        .unwrap()
        .1;
        assert_eq!(
            decode_payload(&resp0, &Limits::default()).unwrap().1,
            vec![10]
        );

        // Send a second STUN packet while QUIC is live to prove demux coexistence.
        let stun_keepalive = [0x00u8, 0x01, 0x00, 0x00, 0x21, 0x12, 0xA4, 0x42];
        client_stun
            .send_to(&stun_keepalive, server_addr)
            .await
            .unwrap();
        let got_stun2 = tokio::time::timeout(Duration::from_secs(2), server_stun.recv_from())
            .await
            .expect("stun keepalive timeout")
            .expect("stun keepalive packet");
        assert_eq!(got_stun2.data, stun_keepalive);

        let mut out_lane = client
            .open_output_lane(Duration::from_secs(2))
            .await
            .expect("open_output_lane over P2P QUIC");
        let req1 = encode_payload(
            FrameKind::Ping,
            ChannelId::CONTROL,
            &[2],
            &Limits::default(),
        )
        .unwrap();
        let resp1 = tokio::task::spawn_blocking(move || {
            out_lane.send(&req1).unwrap();
            let resp = out_lane.receive_timeout(Duration::from_secs(2)).unwrap();
            (out_lane, resp)
        })
        .await
        .unwrap()
        .1;
        assert_eq!(
            decode_payload(&resp1, &Limits::default()).unwrap().1,
            vec![11]
        );

        let _conn = tokio::time::timeout(Duration::from_secs(2), accept_task)
            .await
            .expect("accept timeout")
            .expect("accept task");
    }
}
