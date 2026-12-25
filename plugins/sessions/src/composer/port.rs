#![allow(clippy::type_complexity)]
//! The session intents the composer submits to the session worker.
//!
//! The client implements this over its worker mailbox; the composer never sees
//! the transport. Every method only admits an intent: a returned version or
//! `Ok(())` is never application or delivery proof. Outcomes come back through
//! the published `SessionRow`, the worker's processing watermarks and, for
//! edits, `take_applied_edits`.
use std::sync::{Arc, Mutex};

use morino_api::{SessionKey, WorkspaceKey, files::WorkspaceFileMatch};
use morino_domain::session::DraftMode;
use morino_sync::PoisonExt;

use super::edits::EditAck;
use crate::controller::{
    AgentIntent, ClearIntent, DecisionIntent, DiscoveryIntent, ExtensionIntent, ImportAttachments,
    QueueIntent, RemoveAttachment, SendIntent, SettingsSubmission, StopIntent,
};

/// Pollable result slot for one daemon-side workspace file search query.
#[derive(Clone, Default)]
pub struct FileSearchTicket(Arc<Mutex<Option<Result<Vec<WorkspaceFileMatch>, String>>>>);

impl FileSearchTicket {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn resolved(result: Result<Vec<WorkspaceFileMatch>, String>) -> Self {
        Self(Arc::new(Mutex::new(Some(result))))
    }

    pub fn resolve(&self, result: Result<Vec<WorkspaceFileMatch>, String>) {
        let mut slot = self.0.lock_or_recover();
        if slot.is_none() {
            *slot = Some(result);
        }
    }

    pub fn poll(&self) -> Option<Result<Vec<WorkspaceFileMatch>, String>> {
        self.0.lock_or_recover().clone()
    }
}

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

    fn clear_queue(&self, _request: u64, _intent: ClearIntent) -> Result<(), String> {
        Err("Clear queue is unavailable on this port".into())
    }

    fn stop_work(&self, request: u64, intent: StopIntent) -> Result<(), String>;

    /// Default refusal keeps older/custom ports honest without fabricating import.
    fn import_attachments(&self, _intent: ImportAttachments) -> Result<(), String> {
        Err("Attachment import is unavailable on this session port".into())
    }

    fn remove_attachment(&self, intent: RemoveAttachment) -> Result<(), String>;

    fn discover_commands(&self, request: u64, intent: DiscoveryIntent) -> Result<(), String>;

    /// Search files in the current workspace via the daemon without waking any
    /// agent runtime. Default refusal keeps fixture ports honest.
    fn search_workspace_files(
        &self,
        _request: u64,
        _workspace: WorkspaceKey,
        _query: String,
        _limit: u16,
    ) -> Result<FileSearchTicket, String> {
        Err("Workspace file search is unavailable on this session port".into())
    }

    fn decide(&self, request: u64, intent: DecisionIntent) -> Result<(), String>;

    fn respond_extension(&self, _request: u64, _intent: ExtensionIntent) -> Result<(), String> {
        Err("Extension responses are unavailable on this session port".into())
    }

    fn new_agent_session(&self, request: u64, intent: AgentIntent) -> Result<(), String>;

    fn session_settings(&self, intent: SettingsSubmission) -> Result<(), String>;
}

impl<T: SessionPort + ?Sized> SessionPort for Arc<T> {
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

    fn clear_queue(&self, request: u64, intent: ClearIntent) -> Result<(), String> {
        (**self).clear_queue(request, intent)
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

    fn search_workspace_files(
        &self,
        request: u64,
        workspace: WorkspaceKey,
        query: String,
        limit: u16,
    ) -> Result<FileSearchTicket, String> {
        (**self).search_workspace_files(request, workspace, query, limit)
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
