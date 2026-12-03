//! Daemon-only readiness adapter for the existing Unix frame codec. Each
//! registered descriptor keeps its native owner and its partial-frame state.
use std::{
    io,
    os::fd::{AsRawFd, RawFd},
    time::Duration,
};

use octarium_transport::{Transport, TransportError};
use tokio::{io::unix::AsyncFd, time};

struct Descriptor(Box<dyn Transport>);

impl AsRawFd for Descriptor {
    fn as_raw_fd(&self) -> RawFd {
        self.0.raw_fd().expect("nonblocking Unix lane half")
    }
}

pub(crate) struct UnixHalf(AsyncFd<Descriptor>);

impl UnixHalf {
    pub(crate) fn new(transport: Box<dyn Transport>) -> io::Result<Self> {
        if transport.raw_fd().is_none() {
            return Err(io::Error::other("expected a nonblocking Unix lane half"));
        }
        // SAFETY: `Descriptor` owns the fd, which stays valid for the AsyncFd lifetime.
        unsafe { AsyncFd::register(Descriptor(transport)) }
            .map(Self)
            .map_err(io::Error::from)
    }

    /// Cancel-safe: `try_receive` persists an incomplete frame on the native
    /// reader, including bytes read ahead of the first frame.
    pub(crate) async fn receive(&mut self) -> Result<Vec<u8>, TransportError> {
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

    /// The caller must close the lane if this returns an error or if the
    /// future is dropped: the peer may already have the frame prefix.
    pub(crate) async fn send(
        &mut self,
        frame: &[u8],
        timeout: Duration,
    ) -> Result<(), TransportError> {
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

#[cfg(test)]
mod tests;
