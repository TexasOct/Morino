//! One QUIC bidirectional stream exposed as a synchronous framed lane.
use std::{
    fmt,
    io::{Error, ErrorKind},
    sync::Arc,
    time::Duration,
};

use octarium_protocol::{HEADER_BYTES, Limits};
use octarium_transport::{Transport, TransportError};
use quinn::{RecvStream, SendStream};
use tokio::runtime::Runtime;

/// A single framed lane over a QUIC bidirectional stream.
///
/// This is the initial single-stream adapter used to prove the protocol handshake
/// and frame contract over QUIC. The multi-stream session driver will use the async
/// quinn API directly instead of this blocking adapter.
pub struct QuicStream {
    send: SendStream,
    recv: RecvStream,
    runtime: Arc<Runtime>,
    read_buffer: Vec<u8>,
    write_timeout: Option<Duration>,
}

impl QuicStream {
    pub(crate) fn new(send: SendStream, recv: RecvStream, runtime: Arc<Runtime>) -> Self {
        Self {
            send,
            recv,
            runtime,
            read_buffer: Vec::new(),
            write_timeout: None,
        }
    }

    /// The QUIC stream identifier, for diagnostics only.
    pub fn id(&self) -> u64 {
        self.send.id().into()
    }
}

impl fmt::Debug for QuicStream {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("QuicStream")
            .field("id", &self.id())
            .finish_non_exhaustive()
    }
}

impl Transport for QuicStream {
    fn send(&mut self, frame: &[u8]) -> Result<(), TransportError> {
        let runtime = self.runtime.clone();
        let write = async { self.send.write_all(frame).await };
        let result = match self.write_timeout {
            Some(timeout) => runtime.block_on(async { tokio::time::timeout(timeout, write).await }),
            None => Ok(runtime.block_on(write)),
        };
        match result {
            Ok(Ok(())) => Ok(()),
            Ok(Err(error)) => Err(TransportError::Io(Error::other(error.to_string()))),
            Err(_) => Err(TransportError::Timeout),
        }
    }

    fn receive(&mut self) -> Result<Vec<u8>, TransportError> {
        let runtime = self.runtime.clone();
        runtime.block_on(read_frame(&mut self.recv, &mut self.read_buffer))
    }

    fn receive_timeout(&mut self, timeout: Duration) -> Result<Vec<u8>, TransportError> {
        let runtime = self.runtime.clone();
        match runtime.block_on(async {
            tokio::time::timeout(timeout, read_frame(&mut self.recv, &mut self.read_buffer)).await
        }) {
            Ok(result) => result,
            Err(_) => Err(TransportError::Timeout),
        }
    }

    fn shutdown(&mut self) -> Result<(), TransportError> {
        let _ = self.send.finish();
        Ok(())
    }

    fn set_write_timeout(&mut self, timeout: Option<Duration>) -> Result<(), TransportError> {
        self.write_timeout = timeout;
        Ok(())
    }
}

async fn read_frame(
    recv: &mut RecvStream,
    buffer: &mut Vec<u8>,
) -> Result<Vec<u8>, TransportError> {
    fill_to(recv, buffer, HEADER_BYTES).await?;
    let length = u32::from_be_bytes(
        buffer[8..12]
            .try_into()
            .expect("the header is exactly four bytes at this offset"),
    ) as usize;
    let total = HEADER_BYTES.saturating_add(length);
    if total > HEADER_BYTES + Limits::default().max_bulk_frame as usize {
        return Err(TransportError::Io(Error::new(
            ErrorKind::InvalidData,
            format!("QUIC frame declares {length} payload bytes above the transport ceiling"),
        )));
    }
    fill_to(recv, buffer, total).await?;
    Ok(buffer.drain(..total).collect())
}

async fn fill_to(
    recv: &mut RecvStream,
    buffer: &mut Vec<u8>,
    wanted: usize,
) -> Result<(), TransportError> {
    while buffer.len() < wanted {
        let mut chunk = [0u8; 4096];
        match recv.read(&mut chunk).await {
            Ok(Some(read)) if read > 0 => buffer.extend_from_slice(&chunk[..read]),
            Ok(Some(_)) | Ok(None) => {
                return Err(if buffer.is_empty() {
                    TransportError::Closed
                } else {
                    TransportError::Io(Error::new(
                        ErrorKind::UnexpectedEof,
                        "the QUIC stream ended in the middle of a frame",
                    ))
                });
            }
            Err(error) => {
                return Err(TransportError::Io(Error::other(error.to_string())));
            }
        }
    }
    Ok(())
}
