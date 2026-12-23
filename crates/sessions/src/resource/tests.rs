use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use octarium_agent_protocol::AgentObservation;
use octarium_domain::{
    RuntimeState, SessionId, SessionSummary,
    session::message::{ContentBlock, MessageRole, NormalizedMessage},
    workspace::WorkspaceId,
};
use octarium_pi::{
    process::{RuntimeEvent, RuntimeEventKind},
    protocol::{DecodedRecord, PiEvent, RpcResponse},
};
use serde_json::json;

use super::{
    ClosePhase, CloseRequest, CloseStateError, ComposerMode, DEFAULT_STOP_GRACE, EventRejection,
    RoutedEvent, RuntimeAttachError, SessionResource, StopDirective, WorkspaceSwitchCommit,
    WorkspaceSwitchError, WorkspaceSwitchPrepare,
};

fn summary(id: &str) -> SessionSummary {
    SessionSummary {
        id: SessionId::new(id),
        session_file: None,
        workspace_root: PathBuf::from("/workspace"),
        name: None,
        first_message: None,
        name_display: None,
        last_activity: 0,
        runtime_state: RuntimeState::Idle,
        unread_activity: false,
    }
}

fn resource(id: &str) -> SessionResource {
    SessionResource::new(summary(id))
}

fn event(session: &str, generation: u64, kind: RuntimeEventKind) -> RuntimeEvent {
    RuntimeEvent {
        observation: AgentObservation::synthetic(),
        session_id: SessionId::new(session),
        generation,
        kind,
    }
}

fn pi_event(session: &str, generation: u64, pi_event: PiEvent) -> RuntimeEvent {
    event(
        session,
        generation,
        RuntimeEventKind::Record(DecodedRecord::Event(Box::new(pi_event))),
    )
}

fn message_end(text: &str) -> PiEvent {
    PiEvent::MessageEnd {
        message: NormalizedMessage::new(
            MessageRole::Assistant,
            vec![ContentBlock::Text(text.to_owned())],
            json!({ "role": "assistant" }),
        ),
    }
}

fn queue_update(steering: &[&str]) -> PiEvent {
    PiEvent::QueueUpdate {
        steering: steering.iter().map(|item| (*item).to_owned()).collect(),
        follow_up: Vec::new(),
    }
}

mod commands;
mod history;
mod lifecycle;
mod liveness;
mod routing;
mod state;
mod work_time;
mod workspace;

mod tool_timing;
