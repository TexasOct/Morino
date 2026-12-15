//! Bounded in-process frames with native cancellation for tests and loopback.
use std::{
    collections::VecDeque,
    sync::{Arc, Condvar, Mutex},
    time::Duration,
};

use crate::{
    lane::{DuplexTransport, FrameLane},
    transport::{Transport, TransportError},
};

#[derive(Debug, Default)]
struct QueueState {
    frames: VecDeque<Vec<u8>>,
    closed: bool,
}

#[derive(Debug)]
struct Queue {
    state: Mutex<QueueState>,
    ready: Condvar,
    bound: usize,
}

impl Queue {
    fn new(bound: usize) -> Self {
        Self {
            state: Mutex::default(),
            ready: Condvar::new(),
            bound,
        }
    }

    fn close(&self, discard: bool) {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        state.closed = true;
        if discard {
            state.frames.clear();
        }
        self.ready.notify_all();
    }

    fn receive(&self, timeout: Option<Duration>) -> Result<Vec<u8>, TransportError> {
        let state = self.state.lock().map_err(|_| TransportError::Closed)?;
        let ready = |state: &mut QueueState| state.frames.is_empty() && !state.closed;
        let mut state = match timeout {
            Some(timeout) => {
                self.ready
                    .wait_timeout_while(state, timeout, ready)
                    .map_err(|_| TransportError::Closed)?
                    .0
            }
            None => self
                .ready
                .wait_while(state, ready)
                .map_err(|_| TransportError::Closed)?,
        };
        if let Some(frame) = state.frames.pop_front() {
            Ok(frame)
        } else if state.closed {
            Err(TransportError::Closed)
        } else {
            Err(TransportError::Timeout)
        }
    }
}

#[derive(Debug)]
struct Endpoint {
    outbox: Arc<Queue>,
    inbox: Arc<Queue>,
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        // Normal EOF drains frames already sent, as the channel-based adapter
        // did. Explicit shutdown below instead revokes buffered observation.
        self.outbox.close(false);
        self.inbox.close(false);
    }
}

/// Two connected ends with `bound` frames of capacity in each direction.
///
/// # Panics
/// Panics when `bound` is zero: a lane without capacity cannot make progress.
pub fn duplex(bound: usize) -> (MemoryTransport, MemoryTransport) {
    assert!(bound > 0, "a duplex lane needs capacity");
    let left = Arc::new(Queue::new(bound));
    let right = Arc::new(Queue::new(bound));
    (
        MemoryTransport {
            endpoint: Arc::new(Endpoint {
                outbox: left.clone(),
                inbox: right.clone(),
            }),
        },
        MemoryTransport {
            endpoint: Arc::new(Endpoint {
                outbox: right,
                inbox: left,
            }),
        },
    )
}

/// One end of an in-process duplex. Clones share one endpoint lifetime.
#[derive(Debug, Clone)]
pub struct MemoryTransport {
    endpoint: Arc<Endpoint>,
}

impl Transport for MemoryTransport {
    fn send(&mut self, frame: &[u8]) -> Result<(), TransportError> {
        let mut state = self
            .endpoint
            .outbox
            .state
            .lock()
            .map_err(|_| TransportError::Closed)?;
        if state.closed {
            return Err(TransportError::Closed);
        }
        if state.frames.len() == self.endpoint.outbox.bound {
            return Err(TransportError::Backpressure);
        }
        state.frames.push_back(frame.to_vec());
        self.endpoint.outbox.ready.notify_one();
        Ok(())
    }

    fn receive(&mut self) -> Result<Vec<u8>, TransportError> {
        self.endpoint.inbox.receive(None)
    }

    fn receive_timeout(&mut self, timeout: Duration) -> Result<Vec<u8>, TransportError> {
        self.endpoint.inbox.receive(Some(timeout))
    }

    fn shutdown(&mut self) -> Result<(), TransportError> {
        self.endpoint.inbox.close(true);
        self.endpoint.outbox.close(true);
        Ok(())
    }
}

impl DuplexTransport for MemoryTransport {
    fn into_lane(self, _write_timeout: Duration) -> Result<FrameLane, TransportError> {
        // Sends are already nonblocking and bounded by queue capacity.
        Ok(FrameLane {
            writer: Box::new(self.clone()),
            cancel: Box::new(self.clone()),
            reader: Box::new(self),
        })
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::duplex;
    use crate::{
        lane::DuplexTransport,
        transport::{Transport, TransportError},
    };

    #[test]
    fn frames_cross_in_both_directions() {
        let (mut client, mut server) = duplex(2);

        client.send(b"one").expect("client sends");
        server.send(b"two").expect("server sends");

        assert_eq!(server.receive().expect("server receives"), b"one");
        assert_eq!(client.receive().expect("client receives"), b"two");
    }

    #[test]
    fn a_full_lane_reports_backpressure_instead_of_blocking() {
        let (mut client, mut server) = duplex(1);

        client.send(b"1").expect("first frame fits");
        assert!(matches!(
            client.send(b"2"),
            Err(TransportError::Backpressure)
        ));

        server.receive().expect("drain");
        client.send(b"2").expect("room again");
    }

    #[test]
    fn a_dropped_peer_reports_closed() {
        let (mut client, server) = duplex(1);
        drop(server);

        assert!(matches!(client.send(b"x"), Err(TransportError::Closed)));
        assert!(matches!(client.receive(), Err(TransportError::Closed)));
    }

    #[test]
    #[should_panic(expected = "needs capacity")]
    fn zero_capacity_is_refused() {
        let _ = duplex(0);
    }

    #[test]
    fn shutdown_wakes_a_blocked_reader_through_an_independent_handle() {
        let (client, mut peer) = duplex(1);
        let mut lane = client.into_lane(Duration::from_secs(1)).unwrap();
        let (started, ready) = std::sync::mpsc::channel();
        let (done, result) = std::sync::mpsc::channel();
        let reader = std::thread::spawn(move || {
            started.send(()).unwrap();
            done.send(lane.reader.receive()).unwrap();
        });
        ready.recv_timeout(Duration::from_secs(1)).unwrap();
        lane.cancel.shutdown().unwrap();
        assert!(matches!(
            result.recv_timeout(Duration::from_secs(1)).unwrap(),
            Err(TransportError::Closed)
        ));
        assert!(matches!(peer.send(b"late"), Err(TransportError::Closed)));
        reader.join().unwrap();
    }

    #[test]
    fn dropping_the_last_peer_preserves_already_delivered_frames() {
        let (mut client, mut server) = duplex(2);
        server.send(b"tail").unwrap();
        drop(server);
        assert_eq!(client.receive().unwrap(), b"tail");
        assert!(matches!(client.receive(), Err(TransportError::Closed)));
    }

    #[test]
    fn dropping_one_native_handle_does_not_close_the_lane() {
        let (client, mut server) = duplex(1);
        let mut lane = client.into_lane(Duration::from_secs(1)).unwrap();
        drop(lane.cancel);
        lane.writer.send(b"still open").unwrap();
        assert_eq!(server.receive().unwrap(), b"still open");
    }

    #[test]
    fn a_memory_lane_reports_a_read_timeout() {
        let (mut client, _server) = duplex(1);
        let timed_out = client.receive_timeout(std::time::Duration::from_millis(10));
        assert!(matches!(timed_out, Err(TransportError::Timeout)));
    }
}
