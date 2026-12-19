use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use anyhow::Result;

use super::{
    CHANNEL_CAPACITY, DEFERRED_EVENT_BYTES, RuntimeEvent, RuntimeEventKind, RuntimeSupervisor,
};
use crate::{
    domain::SessionId,
    pi::protocol::{DecodedRecord, RpcResponse},
};

/// The identity reply the handshake is waiting for, when `event` is exactly it.
///
/// Matching keeps the original session, generation, response ID and optional
/// `get_state` command checks. Only the borrowed event is inspected, so a reply
/// can be recognized even when its charge exceeds the deferred byte allowance.
fn identity_response<'a>(
    event: &'a RuntimeEvent,
    id: &SessionId,
    generation: u64,
    request: &str,
) -> Option<&'a RpcResponse> {
    if event.session_id != *id || event.generation != generation {
        return None;
    }
    let RuntimeEventKind::Record(DecodedRecord::Response(response)) = &event.kind else {
        return None;
    };
    if response.id.as_deref() != Some(request)
        || response
            .command
            .as_deref()
            .is_some_and(|command| command != "get_state")
    {
        return None;
    }
    Some(response)
}

impl RuntimeSupervisor {
    pub(crate) fn confirm_native_start(
        &mut self,
        id: &SessionId,
        generation: u64,
        resume: Option<&Path>,
    ) -> Result<octarium_agent_protocol::NativeSessionIdentity> {
        if let Some(native) = self.native_sessions.get(&(id.clone(), generation)) {
            return Ok(native.clone());
        }
        if self.deferred_events.len() >= CHANNEL_CAPACITY {
            anyhow::bail!("Pi native identity handshake event capacity exceeded");
        }
        // A deferred allowance that is already full cannot park even the
        // smallest unrelated record, so the handshake is refused before the
        // command that would have to wait for it.
        if self.deferred_event_bytes >= DEFERRED_EVENT_BYTES {
            anyhow::bail!("Pi native identity handshake deferred byte capacity exceeded");
        }
        let request = self.send_command(id, serde_json::json!({"type":"get_state"}))?;
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                anyhow::bail!("Pi native identity handshake timed out");
            }
            // Only the matching reply may be taken without byte room: it is
            // consumed here and never parked. Any other head must still fit the
            // deferred allowance, or it stays at the receiver's head with its
            // original charge.
            let remaining_bytes = DEFERRED_EVENT_BYTES - self.deferred_event_bytes;
            let admitted = self
                .event_rx
                .recv_timeout_if(remaining, |event, bytes| {
                    identity_response(event, id, generation, &request).is_some()
                        || bytes <= remaining_bytes
                })
                .map_err(|error| anyhow::anyhow!("Pi identity handshake: {error}"))?
                .ok_or_else(|| {
                    anyhow::anyhow!("Pi native identity handshake deferred byte capacity exceeded")
                })?;
            let (event, bytes) = admitted;
            if let Some(response) = identity_response(&event, id, generation, &request) {
                self.pending.remove(&(id.clone(), request));
                if !response.success {
                    anyhow::bail!("Pi rejected native identity handshake");
                }
                let data = response
                    .data
                    .as_ref()
                    .ok_or_else(|| anyhow::anyhow!("Pi get_state omitted identity"))?;
                let native_id = data["sessionId"]
                    .as_str()
                    .filter(|value| {
                        !value.is_empty()
                            && value.len() <= 512
                            && !value.chars().any(char::is_control)
                    })
                    .ok_or_else(|| anyhow::anyhow!("Pi get_state returned invalid sessionId"))?;
                let path = data["sessionFile"]
                    .as_str()
                    .map(PathBuf::from)
                    .filter(|path| path.is_absolute())
                    .ok_or_else(|| anyhow::anyhow!("Pi get_state returned invalid sessionFile"))?;
                if let Some(resume) = resume {
                    let expected = crate::pi::history::index::session_file_identity(resume)?;
                    if expected.as_ref().map(|id| id.0.as_str()) != Some(native_id)
                        || std::fs::canonicalize(resume)? != std::fs::canonicalize(&path)?
                    {
                        anyhow::bail!("Pi resumed a different native session");
                    }
                }
                let native = octarium_agent_protocol::NativeSessionIdentity::new(
                    SessionId(native_id.into()),
                    octarium_agent_protocol::NativeSessionRef::file(path),
                );
                self.native_sessions.retain(|(session, _), _| session != id);
                self.native_sessions
                    .insert((id.clone(), generation), native.clone());
                if let Some(handle) = self.runtimes.get(id)
                    && let Some(hosted) = &handle.hosted
                {
                    let agent_state = handle
                        .bridge_dir
                        .as_ref()
                        .map(|dir| {
                            serde_json::json!({
                                "bridge_dir": dir.to_string_lossy(),
                            })
                        })
                        .unwrap_or(serde_json::Value::Null);
                    hosted.update_meta(octarium_agent_protocol::process_host::AgentHandoffMeta {
                        schema: octarium_agent_protocol::process_host::AGENT_HANDOFF_SCHEMA,
                        agent_key: crate::agent::KEY.to_owned(),
                        session_id: id.0.clone(),
                        workspace: handle.workspace.clone(),
                        native_session_id: native.session_id.0.clone(),
                        agent_state,
                    });
                }
                return Ok(native);
            }
            let exited = event.session_id == *id
                && event.generation == generation
                && matches!(event.kind, RuntimeEventKind::Exited { .. });
            self.defer_runtime_event(event, bytes);
            if exited {
                anyhow::bail!("Pi exited before native identity confirmation");
            }
            if self.deferred_events.len() >= CHANNEL_CAPACITY {
                anyhow::bail!("Pi native identity handshake event capacity exceeded");
            }
        }
    }
}
