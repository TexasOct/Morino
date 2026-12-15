//! An explicitly injected output endpoint, independent of the business writer.
use std::{
    path::PathBuf,
    sync::{Arc, Condvar, Mutex},
    time::{Duration, Instant},
};

use octarium_protocol::{OutputGrant, OutputMessage};

use crate::{
    lane::{DuplexTransport, FrameLane as OutputLane},
    lanes::{connect_tcp, connect_unix},
    transport::{Transport, TransportError},
};

/// Coalescing readiness with registration-before-check semantics. Notifications
/// remain pending until a waiter consumes them, including before `wait` starts.
#[derive(Default)]
pub struct OutputSignal {
    pending: Mutex<bool>,
    changed: Condvar,
}
impl OutputSignal {
    pub fn notify(&self) {
        *self.pending.lock().unwrap_or_else(|e| e.into_inner()) = true;
        self.changed.notify_all();
    }
    pub fn wait(&self, deadline: Option<Instant>) {
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        while !*pending {
            pending = match deadline {
                Some(deadline) => {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        return;
                    }
                    let (guard, timeout) = self
                        .changed
                        .wait_timeout(pending, remaining)
                        .unwrap_or_else(|e| e.into_inner());
                    if timeout.timed_out() {
                        return;
                    }
                    guard
                }
                None => self
                    .changed
                    .wait(pending)
                    .unwrap_or_else(|e| e.into_inner()),
            };
        }
        *pending = false;
    }
}

/// Captures the endpoint and its authenticated local credential at connect
/// time; UI and PTY code never infer a socket from a business transport.
pub trait OutputConnector: Send + Sync {
    fn connect(&self, grant: OutputGrant) -> Result<OutputLane, TransportError>;
}

pub struct UnixOutputConnector {
    path: PathBuf,
    credential: Arc<str>,
}

impl UnixOutputConnector {
    pub fn new(path: PathBuf, credential: String) -> Self {
        Self {
            path,
            credential: credential.into(),
        }
    }
}

impl OutputConnector for UnixOutputConnector {
    fn connect(&self, grant: OutputGrant) -> Result<OutputLane, TransportError> {
        let frame = OutputMessage::Bind {
            grant,
            credential: self.credential.as_bytes().to_vec(),
        }
        .encode()
        .map_err(|_| TransportError::Closed)?;
        let lane = connect_unix(&self.path)?.into_lane(Duration::from_secs(2))?;
        send_bind(lane, &frame)
    }
}

/// Remote TCP PTY output connector (no-op auth stub until remote pairing lands).
pub struct TcpOutputConnector {
    host: String,
    port: u16,
}

impl TcpOutputConnector {
    pub fn new(host: String, port: u16) -> Self {
        Self { host, port }
    }
}

impl OutputConnector for TcpOutputConnector {
    fn connect(&self, grant: OutputGrant) -> Result<OutputLane, TransportError> {
        let frame = OutputMessage::Bind {
            grant,
            credential: Vec::new(),
        }
        .encode()
        .map_err(|_| TransportError::Closed)?;
        let lane = connect_tcp(&self.host, self.port)?.into_lane(Duration::from_secs(2))?;
        send_bind(lane, &frame)
    }
}

fn send_bind(mut lane: OutputLane, frame: &[u8]) -> Result<OutputLane, TransportError> {
    if let Err(error) = lane.send(frame) {
        // A prefix may already have reached the peer. Cancel the original lane;
        // never retry a one-redemption grant or wait for its writer to close.
        let _ = lane.shutdown();
        return Err(error);
    }
    Ok(lane)
}

#[cfg(test)]
mod tests {
    use std::{
        path::PathBuf,
        sync::{
            Arc,
            atomic::{AtomicU32, Ordering},
        },
        time::{Duration, SystemTime, UNIX_EPOCH},
    };

    use octarium_protocol::{OUTPUT_WINDOW_BYTES, OutputGrant, OutputMessage};

    use super::{OutputConnector, UnixOutputConnector, send_bind};
    use crate::{
        lane::{FrameLane, FrameLane as OutputLane},
        lanes::UnixAcceptor,
        transport::{Transport, TransportError},
    };

    static COUNTER: AtomicU32 = AtomicU32::new(0);

    fn socket_path() -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let count = COUNTER.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "octarium-output-{}-{stamp}-{count}.sock",
            std::process::id()
        ))
    }

    #[test]
    fn unix_output_authenticates_and_exchanges_frames_on_the_shared_lane() {
        let path = socket_path();
        let listener = UnixAcceptor::bind(&path).unwrap();
        let connector = UnixOutputConnector::new(path, "test-credential".into());
        let grant = OutputGrant([7; 32]);
        // OutputLane is the same ownership contract, not a wrapper with its own I/O.
        let mut lane: FrameLane = connector.connect(grant.clone()).unwrap();
        let mut peer = listener.accept().unwrap();
        let bind = peer.receive_timeout(Duration::from_secs(1)).unwrap();
        assert_eq!(
            OutputMessage::decode(&bind).unwrap(),
            OutputMessage::Bind {
                grant,
                credential: b"test-credential".to_vec(),
            }
        );
        let ready = OutputMessage::Ready {
            stream: 9,
            generation: 1,
            first: 4,
            next: 8,
            cursor: 4,
            window: OUTPUT_WINDOW_BYTES,
            prelude: Vec::new(),
        };
        peer.send(&ready.encode().unwrap()).unwrap();
        assert_eq!(
            OutputMessage::decode(&lane.reader.receive_timeout(Duration::from_secs(1)).unwrap())
                .unwrap(),
            ready
        );
        let credit = OutputMessage::Consumed {
            generation: 1,
            next: 8,
        };
        lane.writer.send(&credit.encode().unwrap()).unwrap();
        assert_eq!(
            OutputMessage::decode(&peer.receive_timeout(Duration::from_secs(1)).unwrap()).unwrap(),
            credit
        );
        // Cancellation belongs to the same native endpoint as the other handles.
        lane.cancel.shutdown().unwrap();
        assert!(matches!(
            peer.receive_timeout(Duration::from_secs(1)),
            Err(TransportError::Closed)
        ));
    }

    struct FailingWrite;
    impl Transport for FailingWrite {
        fn send(&mut self, _: &[u8]) -> Result<(), TransportError> {
            Err(TransportError::Io(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "injected Bind write failure",
            )))
        }
        fn receive(&mut self) -> Result<Vec<u8>, TransportError> {
            panic!("Bind must not read or retry")
        }
    }
    struct Cancel(Arc<AtomicU32>);
    impl Transport for Cancel {
        fn send(&mut self, _: &[u8]) -> Result<(), TransportError> {
            panic!("cancellation must not use the writer")
        }
        fn receive(&mut self) -> Result<Vec<u8>, TransportError> {
            panic!("cancellation must not use the reader")
        }
        fn shutdown(&mut self) -> Result<(), TransportError> {
            self.0.fetch_add(1, Ordering::Relaxed);
            // Cleanup failure must not replace the original write error.
            Err(TransportError::Closed)
        }
    }

    #[test]
    fn a_failed_bind_cancels_the_original_lane_and_preserves_the_write_error() {
        let cancellations = Arc::new(AtomicU32::new(0));
        let lane = OutputLane {
            reader: Box::new(FailingWrite),
            writer: Box::new(FailingWrite),
            cancel: Box::new(Cancel(cancellations.clone())),
        };
        assert!(matches!(
            send_bind(lane, b"a partial Bind"),
            Err(TransportError::Io(error)) if error.kind() == std::io::ErrorKind::BrokenPipe
        ));
        assert_eq!(cancellations.load(Ordering::Relaxed), 1);
    }
}
