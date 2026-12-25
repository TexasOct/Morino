//! Request uploads: chunk reassembly, reassembly deadlines and cancellation.
//!
//! A chunk stream is only a transport detail. Once a request upload completes,
//! routing and admission see exactly the same `OperationRequest` as a single
//! frame request.
use std::time::Instant;

use anyhow::{Context, Result, anyhow};
use morino_protocol::{
    CancelRequest, ChunkAssembler, ChunkError, ChunkTarget, Limits, OperationRequest, RequestId,
    deserialize,
};
use morino_wire::{
    error::{WireBackendError, WireErrorCode},
    lifecycle::{OPERATION_REQUEST_CANCEL, WireRequestCancelRequest},
};

use super::writer::Writer;

pub(super) fn expire_uploads(chunks: &mut ChunkAssembler, writer: &Writer) {
    for target in chunks.expire(Instant::now()) {
        fail_abandoned_upload(
            &target,
            "request upload exceeded its reassembly deadline",
            writer,
        );
    }
}

pub(super) fn handle_chunk(
    payload: &[u8],
    chunks: &mut ChunkAssembler,
    limits: &Limits,
    writer: &Writer,
) -> Result<Option<OperationRequest>> {
    let chunk = morino_protocol::decode_chunk(payload, limits)?;
    let target = chunk.target.clone();
    match chunks.push(chunk, Instant::now()) {
        Ok(Some(done)) => match done.target {
            ChunkTarget::Request(id) => {
                let request: OperationRequest = deserialize(&done.bytes)?;
                if request.id != id {
                    writer.send_failed(
                        id,
                        WireBackendError::new(
                            WireErrorCode::InvalidInput,
                            "the uploaded request id does not match its target",
                        ),
                    );
                    return Ok(None);
                }
                Ok(Some(request))
            }
            ChunkTarget::Result(id) => {
                writer.send_failed(
                    id,
                    WireBackendError::new(
                        WireErrorCode::InvalidInput,
                        "a request upload used a result chunk target",
                    ),
                );
                Ok(None)
            }
            ChunkTarget::Event(_) => Err(anyhow!(
                "a client request upload used an event chunk target"
            )),
        },
        Ok(None) => Ok(None),
        Err(error) => match &target {
            ChunkTarget::Request(id) => {
                writer.send_failed(id.clone(), chunk_failure(&error));
                Ok(None)
            }
            ChunkTarget::Result(_) | ChunkTarget::Event(_) => {
                Err(error).context("invalid client chunk target")
            }
        },
    }
}

/// A cancel may name an upload that is still incomplete; discarding the
/// reassembly is enough because an uploaded request is never admitted before
/// its final chunk arrives.
pub(super) fn handle_cancel(payload: &[u8], chunks: &mut ChunkAssembler) -> Result<()> {
    let cancel: CancelRequest = deserialize(payload)?;
    chunks.discard_target(&ChunkTarget::Request(cancel.id));
    Ok(())
}

pub(super) fn discard_cancelled_upload(request: &OperationRequest, chunks: &mut ChunkAssembler) {
    if request.name.as_str() != OPERATION_REQUEST_CANCEL {
        return;
    }
    let Ok(payload) = serde_json::from_value::<WireRequestCancelRequest>(request.arguments.clone())
    else {
        return;
    };
    if !morino_wire::schema_is_supported(payload.schema) {
        return;
    }
    chunks.discard_target(&ChunkTarget::Request(RequestId::new(
        request.id.backend.clone(),
        request.id.epoch,
        payload.sequence,
    )));
}

fn chunk_failure(error: &ChunkError) -> WireBackendError {
    match error {
        ChunkError::Oversized { total_bytes, limit } => WireBackendError::new(
            WireErrorCode::Oversized,
            format!("the {total_bytes}-byte request exceeds the {limit}-byte chunk ceiling"),
        ),
        ChunkError::Backlog | ChunkError::Memory => WireBackendError::new(
            WireErrorCode::Backpressure,
            "too many partial request uploads; finish one before starting another",
        ),
        ChunkError::TimedOut => WireBackendError::new(
            WireErrorCode::DeadlineExceeded,
            "the request upload exceeded its reassembly deadline",
        ),
        other => WireBackendError::new(
            WireErrorCode::InvalidInput,
            format!("the request upload was malformed: {other}"),
        ),
    }
}

fn fail_abandoned_upload(target: &ChunkTarget, detail: &str, writer: &Writer) {
    if let ChunkTarget::Request(id) = target {
        writer.send_failed(
            id.clone(),
            WireBackendError::new(WireErrorCode::DeadlineExceeded, detail),
        );
    }
}
