//! Readiness adapter for nonblocking framed Unix lane halves.
use std::{
    io,
    os::fd::{AsRawFd, RawFd},
    time::Duration,
};

use octarium_transport::{Transport, TransportError};
use tokio::{io::unix::AsyncFd, time};

struct Descriptor(Box<dyn Transport>, RawFd);

impl AsRawFd for Descriptor {
    fn as_raw_fd(&self) -> RawFd {
        self.1
    }
}

pub struct UnixHalf(AsyncFd<Descriptor>);

impl UnixHalf {
    pub fn new(transport: Box<dyn Transport>) -> io::Result<Self> {
        let fd = transport
            .raw_fd()
            .ok_or_else(|| io::Error::other("expected a nonblocking Unix lane half"))?;
        let _runtime = crate::ipc::async_runtime::io_runtime().enter();
        // SAFETY: `Descriptor` owns the fd, which stays valid for the AsyncFd lifetime.
        unsafe { AsyncFd::register(Descriptor(transport, fd)) }
            .map(Self)
            .map_err(io::Error::from)
    }

    pub async fn receive(&mut self) -> Result<Vec<u8>, TransportError> {
        // The reader owns partial frames and any bytes read ahead of the handshake.
        if let Some(buffered) = self.0.get_mut().0.try_receive()? {
            return Ok(buffered);
        }
        loop {
            let mut ready = self.0.readable_mut().await?;
            if let Ok(result) = ready.try_io(|fd| match fd.get_mut().0.try_receive() {
                Ok(None) => Err(io::ErrorKind::WouldBlock.into()),
                Ok(Some(frame)) => Ok(Ok(frame)),
                Err(error) => Ok(Err(error)),
            }) {
                return result?;
            }
        }
    }

    /// On failure the owner must close the lane: the peer may have a frame prefix.
    pub async fn send(&mut self, frame: &[u8], timeout: Duration) -> Result<(), TransportError> {
        let mut offset = 0;
        let result = time::timeout(timeout, async {
            while offset < frame.len() {
                let mut ready = self.0.writable_mut().await?;
                let Ok(result) = ready.try_io(|fd| match fd.get_mut().0.send_from(frame, offset) {
                    Err(TransportError::Backpressure) => Err(io::ErrorKind::WouldBlock.into()),
                    result => Ok(result),
                }) else {
                    continue;
                };
                match result?? {
                    0 => return Err(TransportError::Closed),
                    written => offset += written,
                }
            }
            Ok(())
        })
        .await;
        result.unwrap_or(Err(TransportError::WriteTimeout {
            written: offset,
            total: frame.len(),
        }))
    }
}
