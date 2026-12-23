pub(crate) mod codec;
mod command;
mod content;
mod coverage;
mod decode;
mod delta;
mod event;
mod extension;
mod liveness;
mod message;
mod notice;
mod response;
mod rpc;
mod settings;
pub mod subagents;
pub use command::{CommandKind, PiCommand, PiPromptImage, PiRequest, StreamingBehavior};
pub use content::ContentBlockWire;
pub(crate) use content::normalize_block;
pub(crate) use decode::context_tokens_from_usage;
pub use decode::{decode_record, normalize_compaction_result, normalize_message};
pub use delta::MessageDeltaWire;
pub(crate) use event::unknown_session_event;
pub use event::{EventWire, KnownEventWire, PiEvent};
pub use extension::{
    ExtensionFieldsWire, ExtensionUiRequestWire, ExtensionUiResponse, ExtensionUiResponseKind,
    ExtensionUiResponsePayload, KnownExtensionMethodWire,
};
pub use message::{KnownMessageRoleWire, MessageContentWire, MessageRoleWire, MessageWire};
use octarium_domain::session::event::SessionEvent;
pub use response::{ClearedQueue, RpcResponseWire, decode_cleared_queue};
pub(crate) use rpc::MAX_IMAGE_RPC_RECORD_BYTES;
pub use rpc::{DecodedRecord, FrameResult, JsonlDecoder, MAX_RPC_RECORD_BYTES, RpcResponse};
pub use settings::{
    AvailableModel, ModelCatalog, ModelIdentity, SelectionSnapshot, ThinkingLevel, ThinkingLevels,
    decode_levels, decode_model, decode_models, decode_payload, decode_selection,
};

impl From<PiEvent> for SessionEvent {
    fn from(event: PiEvent) -> Self {
        event::into_session_event(event)
    }
}

#[cfg(test)]
mod tests;
