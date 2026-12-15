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
mod tests {
    use std::{os::unix::net::UnixStream, time::Duration};

    use octarium_protocol::{ChannelId, FrameKind, Limits, encode_payload};
    use octarium_transport::{DuplexTransport, TransportError, UnixTransport};

    use super::UnixHalf;

    fn ping(payload: &[u8]) -> Vec<u8> {
        encode_payload(
            FrameKind::Ping,
            ChannelId::CONTROL,
            payload,
            &Limits::default(),
        )
        .unwrap()
    }

    #[tokio::test]
    async fn cancelled_read_preserves_partial_bytes_and_pipelined_frames() {
        use std::io::Write as _;

        let (server, mut peer) = UnixStream::pair().unwrap();
        let lane = UnixTransport::from_stream(server)
            .into_lane(Duration::from_secs(1))
            .unwrap();
        let mut read = UnixHalf::new(lane.reader).unwrap();
        let (first, second) = (ping(b"hello"), ping(b"next"));
        peer.write_all(&first[..first.len() - 1]).unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(20), read.receive())
                .await
                .is_err()
        );
        peer.write_all(&[&first[first.len() - 1..], &second].concat())
            .unwrap();
        assert_eq!(read.receive().await.unwrap(), first);
        assert_eq!(read.receive().await.unwrap(), second);
        peer.write_all(&first[..first.len() - 1]).unwrap();
        drop(peer);
        assert!(
            matches!(read.receive().await, Err(TransportError::Io(error)) if error.kind() == std::io::ErrorKind::InvalidData)
        );
    }

    #[tokio::test]
    async fn stalled_socket_write_times_out_after_partial_progress_without_stalling_another_lane() {
        use std::{io::Write as _, os::fd::AsRawFd};

        let (server, _stalled) = UnixStream::pair().unwrap();
        let size: libc::c_int = 4096;
        // SAFETY: live socket; the option value and size describe a c_int.
        assert_eq!(
            unsafe {
                libc::setsockopt(
                    server.as_raw_fd(),
                    libc::SOL_SOCKET,
                    libc::SO_SNDBUF,
                    (&raw const size).cast(),
                    std::mem::size_of_val(&size) as libc::socklen_t,
                )
            },
            0
        );
        let lane = UnixTransport::from_stream(server)
            .into_lane(Duration::from_secs(1))
            .unwrap();
        let mut write = UnixHalf::new(lane.writer).unwrap();
        let stalled_frame = encode_payload(
            FrameKind::Result,
            ChannelId::CONTROL,
            &vec![b'x'; 512 * 1024],
            &Limits::default(),
        )
        .unwrap();
        let blocked = tokio::spawn(async move {
            let result = write.send(&stalled_frame, Duration::from_millis(500)).await;
            (result, stalled_frame.len())
        });

        let (server, mut peer) = UnixStream::pair().unwrap();
        let lane = UnixTransport::from_stream(server)
            .into_lane(Duration::from_secs(1))
            .unwrap();
        let mut read = UnixHalf::new(lane.reader).unwrap();
        let frame = ping(b"other lane");
        tokio::task::yield_now().await;
        peer.write_all(&frame).unwrap();
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(1), read.receive())
                .await
                .unwrap()
                .unwrap(),
            frame
        );
        assert!(
            !blocked.is_finished(),
            "independent lane progressed before stalled write expired"
        );
        let (result, expected) = blocked.await.unwrap();
        assert!(
            matches!(result, Err(TransportError::WriteTimeout { written, total }) if total == expected && written > 0 && written < total)
        );
    }
}
