//! Transport-agnostic binary output stream port consumed by UI features.

use std::{fmt, io, sync::Arc, time::Duration};

use octarium_protocol::OutputGrant;
use octarium_transport::{
    FRAME_WRITE_TIMEOUT, OutputConnector, OutputLane, Transport, TransportError,
};

use crate::ipc::UnixHalf;

pub const OUTPUT_WRITE_TIMEOUT: Duration = FRAME_WRITE_TIMEOUT;

#[derive(Debug)]
pub struct OutputStreamError(TransportError);

impl OutputStreamError {
    pub fn is_closed(&self) -> bool {
        matches!(self.0, TransportError::Closed)
    }
}

impl fmt::Display for OutputStreamError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

impl std::error::Error for OutputStreamError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.0)
    }
}

impl From<TransportError> for OutputStreamError {
    fn from(error: TransportError) -> Self {
        Self(error)
    }
}

impl From<io::Error> for OutputStreamError {
    fn from(error: io::Error) -> Self {
        Self(error.into())
    }
}

pub struct OutputCancel(Option<Box<dyn Transport>>);

impl OutputCancel {
    pub fn inert() -> Self {
        Self(None)
    }

    pub fn shutdown(&mut self) -> Result<(), OutputStreamError> {
        if let Some(transport) = &mut self.0 {
            transport.shutdown()?;
        }
        Ok(())
    }
}

pub struct OutputHalf(UnixHalf);

impl OutputHalf {
    pub fn from_unix_half(half: UnixHalf) -> Self {
        Self(half)
    }

    pub async fn receive(&mut self) -> Result<Vec<u8>, OutputStreamError> {
        Ok(self.0.receive().await?)
    }

    pub async fn send(&mut self, frame: &[u8], timeout: Duration) -> Result<(), OutputStreamError> {
        Ok(self.0.send(frame, timeout).await?)
    }
}

pub struct PendingOutputStream(OutputLane);

impl PendingOutputStream {
    pub fn from_lane(lane: OutputLane) -> Self {
        Self(lane)
    }

    pub fn receive_ready(&mut self, timeout: Duration) -> Result<Vec<u8>, OutputStreamError> {
        Ok(self.0.reader.receive_timeout(timeout)?)
    }

    pub fn into_async_halves(
        mut self,
    ) -> Result<(OutputHalf, OutputHalf, OutputCancel), OutputStreamError> {
        let reader = match UnixHalf::new(self.0.reader) {
            Ok(reader) => reader,
            Err(error) => {
                let _ = self.0.cancel.shutdown();
                return Err(error.into());
            }
        };
        let writer = match UnixHalf::new(self.0.writer) {
            Ok(writer) => writer,
            Err(error) => {
                let _ = self.0.cancel.shutdown();
                return Err(error.into());
            }
        };
        Ok((
            OutputHalf(reader),
            OutputHalf(writer),
            OutputCancel(Some(self.0.cancel)),
        ))
    }

    pub fn shutdown(&mut self) {
        let _ = self.0.cancel.shutdown();
    }
}

pub trait OutputStreamConnector: Send + Sync {
    fn connect(&self, grant: OutputGrant) -> Result<PendingOutputStream, OutputStreamError>;
}

struct TransportConnectorAdapter(Arc<dyn OutputConnector>);

impl OutputStreamConnector for TransportConnectorAdapter {
    fn connect(&self, grant: OutputGrant) -> Result<PendingOutputStream, OutputStreamError> {
        self.0
            .connect(grant)
            .map(PendingOutputStream::from_lane)
            .map_err(OutputStreamError::from)
    }
}

pub fn wrap_output_connector(
    connector: Arc<dyn OutputConnector>,
) -> Arc<dyn OutputStreamConnector> {
    Arc::new(TransportConnectorAdapter(connector))
}
