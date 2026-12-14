//! Issue one grant on the control lane and redeem it on the chosen output carrier.
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use octarium_api::{BackendError, ErrorCode};
use octarium_protocol::OutputGrant;
use octarium_sync::PoisonExt;
use octarium_ui_core::ipc::output::{OutputStreamConnector, PendingOutputStream};
use octarium_wire::{pty::WirePtyOutputAttach, schema_is_supported};

use super::{Decoder, OutputEvent};
use crate::daemon::exchange as pty;
use octarium_ui_core::ipc::request::{RequestError, Requests};

pub struct Attachments {
    requests: Arc<Requests>,
    sequence: Mutex<u64>,
}

#[derive(Debug)]
pub enum AttachError {
    Request(RequestError),
    Output(BackendError),
}

pub struct Attached {
    pub lane: PendingOutputStream,
    pub decoder: Decoder,
    pub ready: OutputEvent,
    pub binary_input: bool,
}

impl Attachments {
    pub fn new(requests: Arc<Requests>) -> Self {
        Self {
            requests,
            sequence: Mutex::new(0),
        }
    }

    pub fn open(
        &self,
        connector: &dyn OutputStreamConnector,
        mut request: WirePtyOutputAttach,
    ) -> Result<Attached, AttachError> {
        // QUIC has no ordering between streams. Hold the sequence lock until
        // the original attach reply settles, then dial at most once.
        let grant = {
            let mut sequence = self.sequence.lock_or_recover();
            *sequence = sequence.checked_add(1).ok_or_else(|| {
                AttachError::Output(BackendError::new(
                    ErrorCode::Closed,
                    "PTY attach sequence exhausted",
                ))
            })?;
            request.attach_seq = *sequence;
            pty::attach_output(&self.requests, request).map_err(AttachError::Request)?
        };
        if !schema_is_supported(grant.schema) {
            return Err(AttachError::Output(BackendError::new(
                ErrorCode::Unsupported,
                "PTY output schema mismatch",
            )));
        }

        let mut lane = connector.connect(OutputGrant(grant.grant)).map_err(|_| {
            AttachError::Output(BackendError::new(
                ErrorCode::Closed,
                "PTY output connect failed",
            ))
        })?;
        match read_ready(&mut lane) {
            Ok((decoder, ready)) => Ok(Attached {
                lane,
                decoder,
                ready,
                binary_input: grant.binary_input,
            }),
            Err(error) => {
                lane.shutdown();
                Err(AttachError::Output(error))
            }
        }
    }
}

fn read_ready(stream: &mut PendingOutputStream) -> Result<(Decoder, OutputEvent), BackendError> {
    let ready = stream
        .receive_ready(Duration::from_secs(5))
        .map_err(|_| BackendError::new(ErrorCode::Closed, "PTY output Ready timed out"))?;
    Decoder::ready(&ready)
}
