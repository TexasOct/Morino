//! Explicit I/O ownership for one framed lane, not a multiplexing protocol.
use std::time::Duration;

use crate::transport::{Transport, TransportError};

/// Independently owned handles supplied by the native adapter.
///
/// Exactly one reader and writer drive the lane. `cancel.shutdown()` must wake
/// both, without acquiring the writer's lock. Adapters own splitting, bounded
/// writes and cancellation; a driver never requires a cloneable socket.
pub struct FrameLane {
    pub reader: Box<dyn Transport>,
    pub writer: Box<dyn Transport>,
    pub cancel: Box<dyn Transport>,
}

impl Transport for FrameLane {
    fn send(&mut self, frame: &[u8]) -> Result<(), TransportError> {
        self.writer.send(frame)
    }

    fn send_from(&mut self, frame: &[u8], offset: usize) -> Result<usize, TransportError> {
        self.writer.send_from(frame, offset)
    }

    fn wait_writable(&mut self, timeout: Duration) -> Result<(), TransportError> {
        self.writer.wait_writable(timeout)
    }

    fn receive(&mut self) -> Result<Vec<u8>, TransportError> {
        self.reader.receive()
    }

    fn receive_timeout(&mut self, timeout: Duration) -> Result<Vec<u8>, TransportError> {
        self.reader.receive_timeout(timeout)
    }

    fn shutdown(&mut self) -> Result<(), TransportError> {
        self.cancel.shutdown()
    }

    #[cfg(unix)]
    fn raw_fd(&self) -> Option<std::os::fd::RawFd> {
        self.reader.raw_fd()
    }

    fn try_receive(&mut self) -> Result<Option<Vec<u8>>, TransportError> {
        self.reader.try_receive()
    }

    fn set_write_timeout(&mut self, timeout: Option<Duration>) -> Result<(), TransportError> {
        self.writer.set_write_timeout(timeout)
    }
}

/// A native adapter that can provide concurrent I/O and honest cancellation.
/// Mere `Transport` implementations need not support these capabilities.
pub trait DuplexTransport: Transport + Sized + 'static {
    fn into_lane(self, write_timeout: Duration) -> Result<FrameLane, TransportError>;
}
