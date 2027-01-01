//! Batch admission, frame encoding and advisory heartbeat for an authenticated lane.
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use morino_protocol::{
    ChannelId, ChunkError, ChunkTarget, CodecError, FrameKind, Limits, OperationRequest, encode,
    serialize, split_borrowed,
};
use morino_sync::PoisonExt;
use morino_transport::{FRAME_WRITE_TIMEOUT, Transport, TransportError, send_frame};
use tokio::sync::Notify;

mod heartbeat;
pub use heartbeat::{HeartbeatEvents, LinkHealth, LinkHealthSnapshot};

use crate::ipc::{
    control_lane::ControlLane,
    inbound::{Invalidation, InvalidationReason},
};

#[derive(Debug)]
pub enum WriteError {
    Closed(String),
    Protocol(CodecError),
    Transport(TransportError),
    Oversized { limit: u64 },
    Unsupported(String),
}

/// Encoded against the limits of the lane that will send it.
pub struct PreparedRequest(Vec<Vec<u8>>);

pub struct Outbound {
    writer: Mutex<Box<dyn Transport>>,
    limits: Limits,
    wire_schema: u32,
    lane: Arc<ControlLane>,
    heartbeat: HeartbeatEvents,
    probe_wake: Arc<Notify>,
}

impl Outbound {
    pub fn new(writer: Box<dyn Transport>, limits: Limits, lane: Arc<ControlLane>) -> Self {
        Self::new_with_wire_schema(writer, limits, lane, morino_wire::WIRE_SCHEMA_VERSION)
    }

    pub fn new_with_wire_schema(
        writer: Box<dyn Transport>,
        limits: Limits,
        lane: Arc<ControlLane>,
        wire_schema: u32,
    ) -> Self {
        Self {
            writer: Mutex::new(writer),
            limits,
            wire_schema,
            lane,
            heartbeat: HeartbeatEvents::new(),
            probe_wake: Arc::new(Notify::new()),
        }
    }

    pub fn probe_wake_now(&self) {
        self.heartbeat.request_wake_probe();
        self.probe_wake.notify_one();
    }

    pub fn probe_latency_now(&self) {
        self.heartbeat.request_latency_probe();
        self.probe_wake.notify_one();
    }

    pub(crate) fn lane(&self) -> &Arc<ControlLane> {
        &self.lane
    }

    pub fn heartbeat_events(&self) -> HeartbeatEvents {
        self.heartbeat.clone()
    }

    pub fn link_health(&self) -> LinkHealthSnapshot {
        let mut snapshot = self.heartbeat.snapshot();
        if self.lane.closed_reason().is_some() {
            snapshot.health = LinkHealth::Closed;
        }
        snapshot
    }

    /// Validate negotiated frame and object limits before registering a reply waiter.
    pub fn prepare(&self, request: &OperationRequest) -> Result<PreparedRequest, WriteError> {
        let current = u64::from(morino_wire::WIRE_SCHEMA_VERSION);
        if self.wire_schema != morino_wire::WIRE_SCHEMA_VERSION
            && let Some(obj) = request.arguments.as_object()
            && obj.get("schema").and_then(|value| value.as_u64()) == Some(current)
        {
            let mut downgraded = request.clone();
            if let Some(obj) = downgraded.arguments.as_object_mut() {
                obj.insert("schema".to_owned(), serde_json::json!(self.wire_schema));
            }
            return request_frames(&downgraded, &self.limits).map(PreparedRequest);
        }
        request_frames(request, &self.limits).map(PreparedRequest)
    }

    /// Retain the writer across a whole batch. Only a pending Ping can use
    /// a complete-frame boundary. Once the last frame is sent, the reply can
    /// settle even if a following EOF has fenced the lane.
    pub fn send(&self, PreparedRequest(frames): PreparedRequest) -> Result<(), WriteError> {
        let mut writer = self.writer.lock_or_recover();
        for frame in frames {
            self.check_fence()?;
            let sent = match self.heartbeat.send_probe(writer.as_mut(), &self.limits) {
                Ok(()) => {
                    // Ping I/O can race the reader's terminal transition.
                    self.check_fence()?;
                    send_frame(writer.as_mut(), &frame, FRAME_WRITE_TIMEOUT)
                }
                Err(error) => Err(error),
            };
            if let Err(error) = sent {
                let failure = write_failure();
                self.lane.record_first_failure(failure.clone());
                drop(writer);
                self.lane.close(failure);
                return Err(WriteError::Transport(error));
            }
        }
        Ok(())
    }

    fn check_fence(&self) -> Result<(), WriteError> {
        match self.lane.closed_reason() {
            Some(reason) => Err(WriteError::Closed(reason)),
            None => Ok(()),
        }
    }

    pub fn start_monitor(self: &Arc<Self>, report: impl Fn(LinkHealthSnapshot) + Send + 'static) {
        let weak = Arc::downgrade(self);
        crate::ipc::async_runtime::spawn(async move {
            let mut reported = LinkHealth::Unverified;
            loop {
                let notified = {
                    let Some(outbound) = weak.upgrade() else {
                        return;
                    };
                    outbound.probe_wake.clone()
                };
                tokio::select! {
                    _ = tokio::time::sleep(heartbeat::TICK) => {}
                    _ = notified.notified() => {}
                }
                let Some(outbound) = weak.upgrade() else {
                    return;
                };
                let snapshot = outbound.link_health();
                if snapshot.health == LinkHealth::Closed {
                    return;
                }
                if snapshot.health != reported {
                    report(snapshot);
                    reported = snapshot.health;
                }
                if let Some(nonce) = outbound.heartbeat.tick(Instant::now())
                    && outbound.send_when_admitted(nonce).await.is_err()
                {
                    return;
                }
            }
        });
    }

    /// Congestion has a deadline. A business batch can send the probe on our
    /// behalf, in which case its separate response deadline is already active.
    async fn send_when_admitted(&self, nonce: [u8; 16]) -> Result<(), WriteError> {
        let deadline = Instant::now() + heartbeat::ADMISSION;
        loop {
            self.check_fence()?;
            if !self.heartbeat.waiting_to_send(&nonce) {
                return Ok(());
            }
            if let Ok(mut writer) = self.writer.try_lock() {
                self.check_fence()?;
                if let Err(error) = self.heartbeat.send_probe(writer.as_mut(), &self.limits) {
                    let failure = write_failure();
                    self.lane.record_first_failure(failure.clone());
                    drop(writer);
                    self.lane.close(failure);
                    return Err(WriteError::Transport(error));
                }
                return Ok(());
            }
            if Instant::now() >= deadline {
                self.heartbeat.expire_admission(&nonce);
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
}

fn write_failure() -> Invalidation {
    Invalidation {
        reason: InvalidationReason::Transport,
        error_code: None,
        detail: "request frame write failed".into(),
    }
}

fn request_frames(request: &OperationRequest, limits: &Limits) -> Result<Vec<Vec<u8>>, WriteError> {
    match encode(FrameKind::Request, ChannelId::CONTROL, request, limits) {
        Ok(frame) => Ok(vec![frame]),
        Err(CodecError::FrameTooLarge { .. }) => {
            let bytes = serialize(request).map_err(WriteError::Protocol)?;
            if bytes.len() as u64 > u64::from(limits.max_chunked_bytes) {
                return Err(WriteError::Oversized {
                    limit: u64::from(limits.max_chunked_bytes),
                });
            }
            let target = ChunkTarget::Request(request.id.clone());
            let chunks =
                split_borrowed(&target, request.id.sequence, &bytes).map_err(
                    |error| match error {
                        ChunkError::Oversized { limit, .. } => WriteError::Oversized { limit },
                        other => WriteError::Unsupported(format!(
                            "the request could not be chunked: {other}"
                        )),
                    },
                )?;
            chunks
                .into_iter()
                .map(|chunk| {
                    morino_protocol::encode_chunk(&chunk, limits).map_err(WriteError::Protocol)
                })
                .collect()
        }
        Err(error) => Err(WriteError::Protocol(error)),
    }
}

#[cfg(test)]
mod tests;
