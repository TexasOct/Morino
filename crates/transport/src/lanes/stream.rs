//! Shared framed-stream mechanics for OS socket lanes (Unix domain and TCP).
use std::{
    fmt::{Debug, Formatter},
    io::{self, Read, Write},
    net::{Shutdown, TcpStream},
    os::{fd::AsRawFd, unix::net::UnixStream},
    time::{Duration, Instant},
};

use octarium_protocol::{FrameHeader, HEADER_BYTES, Limits, OUTPUT_PAYLOAD_BYTES};

use crate::{
    lane::{DuplexTransport, FrameLane},
    transport::{Transport, TransportError},
};

const READ_CHUNK_BYTES: usize = 8192;
const RETAINED_READ_CAPACITY: usize = 256 * 1024;

/// OS socket stream capable of blocking handshakes and nonblocking readiness splitting.
pub trait StreamSocket: Read + Write + AsRawFd + Send + Sized + 'static {
    fn set_nonblocking(&self, nonblocking: bool) -> io::Result<()>;
    fn try_clone(&self) -> io::Result<Self>;
    fn shutdown_both(&self) -> io::Result<()>;
    fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()>;
    fn debug_label() -> &'static str;
}

impl StreamSocket for UnixStream {
    fn set_nonblocking(&self, nonblocking: bool) -> io::Result<()> {
        UnixStream::set_nonblocking(self, nonblocking)
    }

    fn try_clone(&self) -> io::Result<Self> {
        UnixStream::try_clone(self)
    }

    fn shutdown_both(&self) -> io::Result<()> {
        UnixStream::shutdown(self, Shutdown::Both)
    }

    fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        UnixStream::set_write_timeout(self, timeout)
    }

    fn debug_label() -> &'static str {
        "UnixTransport"
    }
}

impl StreamSocket for TcpStream {
    fn set_nonblocking(&self, nonblocking: bool) -> io::Result<()> {
        TcpStream::set_nonblocking(self, nonblocking)
    }

    fn try_clone(&self) -> io::Result<Self> {
        TcpStream::try_clone(self)
    }

    fn shutdown_both(&self) -> io::Result<()> {
        TcpStream::shutdown(self, Shutdown::Both)
    }

    fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        TcpStream::set_write_timeout(self, timeout)
    }

    fn debug_label() -> &'static str {
        "TcpTransport"
    }
}

/// A connected framed lane backed by a blocking/nonblocking OS stream socket.
pub struct StreamTransport<S: StreamSocket> {
    pub(super) stream: S,
    read_buffer: Vec<u8>,
    split: bool,
    write_timeout: Option<Duration>,
}

impl<S: StreamSocket> StreamTransport<S> {
    /// Wrap a stream that already completed its connection setup.
    pub fn from_stream(stream: S) -> Self {
        Self {
            stream,
            read_buffer: Vec::new(),
            split: false,
            write_timeout: None,
        }
    }
}

impl<S: StreamSocket> DuplexTransport for StreamTransport<S> {
    fn into_lane(mut self, write_timeout: Duration) -> Result<FrameLane, TransportError> {
        // Only the reader retains buffered input, including bytes received with
        // the handshake. O_NONBLOCK is shared by the duplicated descriptors.
        // Darwin may wait after accepting a partial send with MSG_DONTWAIT
        // alone, so set the socket mode and let both halves poll explicitly.
        self.stream.set_nonblocking(true)?;
        self.split = true;
        let mut writer = Self::from_stream(self.stream.try_clone()?);
        writer.split = true;
        writer.write_timeout = Some(write_timeout);
        let cancel = Self::from_stream(self.stream.try_clone()?);
        Ok(FrameLane {
            reader: Box::new(self),
            writer: Box::new(writer),
            cancel: Box::new(cancel),
        })
    }
}

impl<S: StreamSocket> Debug for StreamTransport<S> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct(S::debug_label())
            .finish_non_exhaustive()
    }
}

impl<S: StreamSocket> Transport for StreamTransport<S> {
    fn send(&mut self, frame: &[u8]) -> Result<(), TransportError> {
        if self.split {
            let timeout = self.write_timeout.unwrap_or(Duration::MAX);
            return crate::send_frame(self, frame, timeout);
        }
        self.stream.write_all(frame)?;
        self.stream.flush()?;
        Ok(())
    }

    fn send_from(&mut self, frame: &[u8], offset: usize) -> Result<usize, TransportError> {
        if offset > frame.len() {
            return Err(TransportError::Io(io::Error::new(
                io::ErrorKind::InvalidInput,
                "write offset beyond the frame",
            )));
        }
        if offset == frame.len() {
            return Ok(0);
        }
        loop {
            // SAFETY: the descriptor is owned by `self.stream`; the pointer and
            // length describe the still-unwritten suffix of `frame`.
            let written = unsafe {
                libc::send(
                    self.stream.as_raw_fd(),
                    frame[offset..].as_ptr().cast(),
                    frame.len() - offset,
                    libc::MSG_DONTWAIT | libc::MSG_NOSIGNAL,
                )
            };
            if written > 0 {
                return Ok(written as usize);
            }
            if written == 0 {
                return Err(TransportError::Closed);
            }
            let error = io::Error::last_os_error();
            match error.kind() {
                io::ErrorKind::Interrupted => continue,
                io::ErrorKind::WouldBlock => return Err(TransportError::Backpressure),
                io::ErrorKind::BrokenPipe
                | io::ErrorKind::ConnectionReset
                | io::ErrorKind::ConnectionAborted
                | io::ErrorKind::NotConnected => return Err(TransportError::Closed),
                _ => return Err(TransportError::Io(error)),
            }
        }
    }

    fn wait_writable(&mut self, timeout: Duration) -> Result<(), TransportError> {
        let ready = self.poll(libc::POLLOUT, Some(timeout))?;
        if ready & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0 {
            return Err(TransportError::Closed);
        }
        Ok(())
    }

    fn shutdown(&mut self) -> Result<(), TransportError> {
        self.stream.shutdown_both()?;
        Ok(())
    }

    fn set_write_timeout(&mut self, timeout: Option<Duration>) -> Result<(), TransportError> {
        if self.split {
            self.write_timeout = timeout;
        } else {
            self.stream.set_write_timeout(timeout)?;
        }
        Ok(())
    }

    fn receive_timeout(&mut self, timeout: Duration) -> Result<Vec<u8>, TransportError> {
        self.next_frame(Some(Instant::now() + timeout))
    }

    fn receive(&mut self) -> Result<Vec<u8>, TransportError> {
        self.next_frame(None)
    }

    #[cfg(unix)]
    fn raw_fd(&self) -> Option<std::os::fd::RawFd> {
        self.split.then_some(self.stream.as_raw_fd())
    }

    fn try_receive(&mut self) -> Result<Option<Vec<u8>>, TransportError> {
        self.try_next_frame()
    }
}

impl<S: StreamSocket> StreamTransport<S> {
    fn take_frame(&mut self, length: usize) -> Vec<u8> {
        if self.read_buffer.capacity() > RETAINED_READ_CAPACITY {
            let mut frame = std::mem::take(&mut self.read_buffer);
            self.read_buffer = frame.split_off(length);
            frame
        } else {
            self.read_buffer.drain(..length).collect()
        }
    }

    fn try_next_frame(&mut self) -> Result<Option<Vec<u8>>, TransportError> {
        loop {
            if let Some(expected) = self.buffered_frame_len()?
                && self.read_buffer.len() >= expected
            {
                return Ok(Some(self.take_frame(expected)));
            }
            let mut chunk = [0_u8; READ_CHUNK_BYTES];
            match self.stream.read(&mut chunk) {
                Ok(0) if self.read_buffer.is_empty() => return Err(TransportError::Closed),
                Ok(0) => {
                    return Err(TransportError::Io(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "the peer closed in the middle of a frame",
                    )));
                }
                Ok(count) => self.read_buffer.extend_from_slice(&chunk[..count]),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) if self.split && error.kind() == io::ErrorKind::WouldBlock => {
                    return Ok(None);
                }
                Err(error) => return Err(TransportError::Io(error)),
            }
        }
    }

    fn poll(
        &self,
        events: libc::c_short,
        timeout: Option<Duration>,
    ) -> Result<libc::c_short, TransportError> {
        let milliseconds = timeout.map_or(-1, |timeout| {
            timeout.as_nanos().div_ceil(1_000_000).min(i32::MAX as u128) as i32
        });
        let mut descriptor = libc::pollfd {
            fd: self.stream.as_raw_fd(),
            events,
            revents: 0,
        };
        // SAFETY: one valid pollfd and a bounded millisecond value.
        match unsafe { libc::poll(&mut descriptor, 1, milliseconds) } {
            0 => Err(TransportError::Timeout),
            -1 => {
                let error = io::Error::last_os_error();
                if error.kind() == io::ErrorKind::Interrupted {
                    return Ok(0);
                }
                Err(error.into())
            }
            _ => Ok(descriptor.revents),
        }
    }

    fn next_frame(&mut self, deadline: Option<Instant>) -> Result<Vec<u8>, TransportError> {
        loop {
            if let Some(expected) = self.buffered_frame_len()?
                && self.read_buffer.len() >= expected
            {
                return Ok(self.take_frame(expected));
            }
            if self.split || deadline.is_some() {
                let remaining =
                    deadline.map(|deadline| deadline.saturating_duration_since(Instant::now()));
                if remaining == Some(Duration::ZERO) {
                    return Err(TransportError::Timeout);
                }
                if self.poll(libc::POLLIN, remaining)? == 0 {
                    continue;
                }
            }
            let mut chunk = [0_u8; READ_CHUNK_BYTES];
            match self.stream.read(&mut chunk) {
                Ok(0) if self.read_buffer.is_empty() => return Err(TransportError::Closed),
                Ok(0) => {
                    return Err(TransportError::Io(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "the peer closed in the middle of a frame",
                    )));
                }
                Ok(count) => self.read_buffer.extend_from_slice(&chunk[..count]),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) if self.split && error.kind() == io::ErrorKind::WouldBlock => continue,
                Err(error) => return Err(TransportError::Io(error)),
            }
        }
    }

    fn buffered_frame_len(&self) -> Result<Option<usize>, TransportError> {
        if self.read_buffer.len() < HEADER_BYTES {
            return Ok(None);
        }
        let mut header = [0_u8; HEADER_BYTES];
        header.copy_from_slice(&self.read_buffer[..HEADER_BYTES]);
        let decoded = FrameHeader::decode(&header).map_err(|error| {
            TransportError::Io(io::Error::new(
                io::ErrorKind::InvalidData,
                error.to_string(),
            ))
        })?;
        let ceiling = if decoded.kind.is_output() {
            OUTPUT_PAYLOAD_BYTES
        } else if decoded.channel.is_control() {
            Limits::CEILING.max_control_frame
        } else {
            Limits::CEILING.max_bulk_frame
        };
        if decoded.length > ceiling {
            return Err(TransportError::Io(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "the peer declared a {}-byte payload above the {ceiling}-byte ceiling",
                    decoded.length
                ),
            )));
        }
        Ok(Some(HEADER_BYTES + decoded.length as usize))
    }
}
