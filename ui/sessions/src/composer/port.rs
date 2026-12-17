//! The session intents the composer submits to the session worker.
//!
//! The client implements this over its worker mailbox; the composer never sees
//! the transport. Every method only admits an intent: a returned version or
//! `Ok(())` is never application or delivery proof. Outcomes come back through
//! the published `SessionRow`, the worker's processing watermarks and, for
//! edits, `take_applied_edits`.
use octarium_api::SessionKey;
use octarium_domain::session::DraftMode;

use super::edits::EditAck;
use crate::controller::{
    AgentIntent, DecisionIntent, DiscoveryIntent, ExtensionIntent, ImportAttachments, QueueIntent,
    RemoveAttachment, SendIntent, SettingsSubmission, StopIntent,
};

/// One editor’s protection for its adopted draft. Dropping it releases only this owner.
pub struct CompositionPin(pub(crate) Option<Box<dyn FnOnce()>>);

impl Drop for CompositionPin {
    fn drop(&mut self) {
        if let Some(release) = self.0.take() {
            release();
        }
    }
}

pub trait SessionPort {
    /// Admit one captured native edit. The version is admission only.
    fn edit(
        &self,
        key: SessionKey,
        slot: DraftMode,
        binding: u64,
        restoration: u64,
        text: String,
    ) -> Result<u64, String>;

    /// Drain exact application proofs; the only way an edit may retire.
    fn take_applied_edits(&self) -> Vec<EditAck>;

    /// Report one correlated native adoption (Bound) for the exact source.
    fn acknowledge_binding(
        &self,
        request: u64,
        key: SessionKey,
        binding: u64,
        restoration: u64,
    ) -> Result<(), String>;

    /// Protect only the original session while the native editor owns marked text.
    fn pin_composition(&self, _key: &SessionKey) -> Option<CompositionPin> {
        None
    }

    fn send(&self, request: u64, intent: SendIntent) -> Result<(), String>;

    /// Choose the delivery lane for the next draft submission in this session.
    /// Local selection only; Backend still validates every sent mode.
    fn select_queue_mode(
        &self,
        _request: u64,
        _key: SessionKey,
        _mode: DraftMode,
    ) -> Result<(), String> {
        Err("Queue lane selection is unavailable on this session port".into())
    }

    fn change_queue_item(&self, _request: u64, _intent: QueueIntent) -> Result<(), String> {
        Err("Queue item actions are unavailable on this port".into())
    }

    fn stop_work(&self, request: u64, intent: StopIntent) -> Result<(), String>;

    /// Default refusal keeps older/custom ports honest without fabricating import.
    fn import_attachments(&self, _intent: ImportAttachments) -> Result<(), String> {
        Err("Attachment import is unavailable on this session port".into())
    }

    fn remove_attachment(&self, intent: RemoveAttachment) -> Result<(), String>;

    fn discover_commands(&self, request: u64, intent: DiscoveryIntent) -> Result<(), String>;

    fn decide(&self, request: u64, intent: DecisionIntent) -> Result<(), String>;

    fn respond_extension(&self, _request: u64, _intent: ExtensionIntent) -> Result<(), String> {
        Err("Extension responses are unavailable on this session port".into())
    }

    fn new_agent_session(&self, request: u64, intent: AgentIntent) -> Result<(), String>;

    fn session_settings(&self, intent: SettingsSubmission) -> Result<(), String>;
}

impl<T: SessionPort + ?Sized> SessionPort for std::sync::Arc<T> {
    fn edit(
        &self,
        key: SessionKey,
        slot: DraftMode,
        binding: u64,
        restoration: u64,
        text: String,
    ) -> Result<u64, String> {
        (**self).edit(key, slot, binding, restoration, text)
    }

    fn take_applied_edits(&self) -> Vec<EditAck> {
        (**self).take_applied_edits()
    }

    fn acknowledge_binding(
        &self,
        request: u64,
        key: SessionKey,
        binding: u64,
        restoration: u64,
    ) -> Result<(), String> {
        (**self).acknowledge_binding(request, key, binding, restoration)
    }

    fn pin_composition(&self, key: &SessionKey) -> Option<CompositionPin> {
        (**self).pin_composition(key)
    }

    fn send(&self, request: u64, intent: SendIntent) -> Result<(), String> {
        (**self).send(request, intent)
    }

    fn select_queue_mode(
        &self,
        request: u64,
        key: SessionKey,
        mode: DraftMode,
    ) -> Result<(), String> {
        (**self).select_queue_mode(request, key, mode)
    }

    fn change_queue_item(&self, request: u64, intent: QueueIntent) -> Result<(), String> {
        (**self).change_queue_item(request, intent)
    }

    fn stop_work(&self, request: u64, intent: StopIntent) -> Result<(), String> {
        (**self).stop_work(request, intent)
    }

    fn import_attachments(&self, intent: ImportAttachments) -> Result<(), String> {
        (**self).import_attachments(intent)
    }

    fn remove_attachment(&self, intent: RemoveAttachment) -> Result<(), String> {
        (**self).remove_attachment(intent)
    }

    fn discover_commands(&self, request: u64, intent: DiscoveryIntent) -> Result<(), String> {
        (**self).discover_commands(request, intent)
    }

    fn decide(&self, request: u64, intent: DecisionIntent) -> Result<(), String> {
        (**self).decide(request, intent)
    }

    fn respond_extension(&self, request: u64, intent: ExtensionIntent) -> Result<(), String> {
        (**self).respond_extension(request, intent)
    }

    fn new_agent_session(&self, request: u64, intent: AgentIntent) -> Result<(), String> {
        (**self).new_agent_session(request, intent)
    }

    fn session_settings(&self, intent: SettingsSubmission) -> Result<(), String> {
        (**self).session_settings(intent)
    }
}
