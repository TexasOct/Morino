//! Client-recorded slash commands for user-message display.
//!
//! Pi expands a prompt-template command before it persists the user message, so
//! the command itself never enters session data. A prompt this client submits
//! therefore records its `/name` display form and pairs it with the first user
//! message Pi publishes afterwards. The label becomes ordinary message text in
//! the transcript; provider content, `raw` and source Copy stay untouched.
//!
//! Only names Pi reported with source `prompt` are labelled. Extension commands
//! execute without a user message and unknown commands pass through literally,
//! so neither can borrow a stale label.
use morino_agent_protocol::response::CommandInventory;
use morino_domain::session::{
    conversation::{HistoryApplyMode, HistoryEffect},
    history::{HistoryBatch, SessionEntry, SessionEntryKind},
    message::{ContentBlock, MessageRole, MessageVisibility, NormalizedMessage},
};

use super::SessionResource;

/// Bounded submissions a stalled producer may owe a message for.
const MAX_PENDING_COMMANDS: usize = 32;
/// Bounded cache of entry_id -> client_message_id mappings retained for replays.
const MAX_CLIENT_MESSAGE_IDS: usize = 256;

impl SessionResource {
    pub fn command_inventory(&self) -> Option<&CommandInventory> {
        self.runtime_generation()
            .and(self.command_inventory.as_ref())
    }

    pub fn command_inventory_version(&self) -> u64 {
        self.command_inventory_version
    }

    pub(crate) fn clear_command_inventory(&mut self) {
        self.command_inventory = None;
        self.command_inventory_version = self.command_inventory_version.saturating_add(1);
    }

    /// Atomically adopt a bounded full observation. Equal revisions are legal
    /// only for a matching read of exactly the same inventory, never a live event.
    pub fn adopt_command_inventory(&mut self, inventory: CommandInventory, live: bool) -> bool {
        if self.runtime_generation().is_none() || (live && inventory.revision.is_none()) {
            return false;
        }
        let Ok(inventory) = inventory.normalized() else {
            return false;
        };
        if let Some(current) = &self.command_inventory {
            if !live && *current == inventory {
                return true;
            }
            match (current.revision, inventory.revision) {
                (Some(before), Some(after)) if after < before => return false,
                (Some(before), Some(after)) if after == before => {
                    return !live && *current == inventory;
                }
                (Some(_), None) => return false,
                _ => {}
            }
        }
        self.command_inventory = Some(inventory);
        self.command_inventory_version = self.command_inventory_version.saturating_add(1);
        true
    }

    /// Remember the display form of the prompt this submission will expand.
    /// `version` identifies the exact unsent slot so a refusal can withdraw it.
    pub fn note_command_submission(&mut self, version: u64, name: &str) {
        if !self.command_inventory().is_some_and(|inventory| {
            inventory
                .commands
                .iter()
                .any(|command| command.name == name && command.source == "prompt")
        }) {
            return;
        }
        self.pending_commands
            .push_back((version, format!("/{name}")));
        if self.pending_commands.len() > MAX_PENDING_COMMANDS {
            self.pending_commands.pop_front();
        }
    }

    /// This exact submission produced no user message; withdraw its label
    /// without disturbing commands that still await their own message.
    pub fn withdraw_command_submission(&mut self, version: u64) {
        self.pending_commands
            .retain(|(pending, _)| *pending != version);
    }

    /// Attach the display command to the user message Pi just published. Only a
    /// visible user prompt consumes an owed submission, and a literal command Pi
    /// passed through already shows itself as ordinary text.
    pub(super) fn label_live_user_message(&mut self, message: &mut NormalizedMessage) {
        let Some(key) = user_text_key(message) else {
            return;
        };
        if let Some(label) = self.command_labels.get(&key) {
            message.command = Some(label.clone());
            return;
        }
        let Some((_, label)) = self.pending_commands.pop_front() else {
            return;
        };
        if key.starts_with(&label) {
            return;
        }
        message.command = Some(label.clone());
        self.command_labels.insert(key, label);
    }

    /// Remember the client correlation ID owed to this prompt version.
    pub fn note_client_message_id(&mut self, version: u64, client_message_id: String) {
        if client_message_id.trim().is_empty() {
            return;
        }
        if self
            .pending_client_message_ids
            .iter()
            .any(|(pending, _)| *pending == version)
        {
            return;
        }
        self.pending_client_message_ids
            .push_back((version, client_message_id));
        if self.pending_client_message_ids.len() > MAX_PENDING_COMMANDS {
            self.pending_client_message_ids.pop_front();
        }
    }

    /// Withdraw a client correlation ID when its prompt version is superseded or refused.
    pub fn withdraw_client_message_id(&mut self, version: u64) {
        self.pending_client_message_ids
            .retain(|(pending, _)| *pending != version);
    }

    fn cache_client_message_id(&mut self, entry_id: &str, client_message_id: &str) {
        if entry_id.trim().is_empty() || client_message_id.trim().is_empty() {
            return;
        }
        if self.client_message_ids_by_entry.len() >= MAX_CLIENT_MESSAGE_IDS
            && !self.client_message_ids_by_entry.contains_key(entry_id)
            && let Some(oldest) = self.client_message_ids_by_entry.keys().next().cloned()
        {
            self.client_message_ids_by_entry.remove(&oldest);
        }
        self.client_message_ids_by_entry
            .insert(entry_id.to_owned(), client_message_id.to_owned());
    }

    /// Tag an echoed visible user message with the oldest pending client correlation ID,
    /// avoiding double-pop when a live `MessageEnd` is followed by `EntryAppended`.
    pub(super) fn tag_live_user_client_message_id(&mut self, message: &mut NormalizedMessage) {
        if message.role != MessageRole::User || message.visibility != MessageVisibility::Visible {
            return;
        }
        if let Some(existing) = message.client_message_id.clone() {
            if let Some(entry_id) = message.source_entry_id.clone() {
                self.cache_client_message_id(&entry_id, &existing);
            }
            return;
        }
        if let Some(entry_id) = message.source_entry_id.as_deref()
            && let Some(cached) = self.client_message_ids_by_entry.get(entry_id).cloned()
        {
            message.client_message_id = Some(cached);
            return;
        }
        // Anti-double-pop guard: if a live message in the timeline already matches
        // this incoming user message and carries a client_message_id, inherit it
        // rather than popping the next pending submission.
        let matched_live = self.conversation.timeline.iter().find_map(|item| {
            let morino_domain::TimelineItem::Message(existing) = item else {
                return None;
            };
            if existing.role != MessageRole::User {
                return None;
            }
            let cid = existing.client_message_id.as_deref()?;
            let same_producer = message.producer_message_id.is_some()
                && message.producer_message_id == existing.producer_message_id;
            let same_content = !same_producer
                && existing.blocks == message.blocks
                && existing.visibility == message.visibility;
            (same_producer || same_content).then(|| cid.to_owned())
        });
        if let Some(cid) = matched_live {
            message.client_message_id = Some(cid.clone());
            if let Some(entry_id) = message.source_entry_id.clone() {
                self.cache_client_message_id(&entry_id, &cid);
            }
            return;
        }
        let Some((_, cid)) = self.pending_client_message_ids.pop_front() else {
            return;
        };
        message.client_message_id = Some(cid.clone());
        if let Some(entry_id) = message.source_entry_id.clone() {
            self.cache_client_message_id(&entry_id, &cid);
        }
    }

    /// Project a history batch with the labels this client already paired.
    pub fn apply_labeled_history_batch(
        &mut self,
        mut batch: HistoryBatch,
        mode: HistoryApplyMode,
    ) -> Vec<HistoryEffect> {
        self.label_known_user_messages(&mut batch);
        // Bootstrap may confirm that an untouched, empty history is still
        // empty after the first prompt captured its source. That confirmation
        // is not a source mutation. Keep reducing it (settings/cursor semantics
        // still belong to Domain), without retiring the unchanged source fence.
        // Domain retains these live observation rows across Full replay. Their
        // provenance, rather than the mere presence of timeline rows, matters.
        // Messages, history-derived Unknown rows and non-live hooks still fence
        // replacement; entry metadata below also catches hidden/appended facts.
        let empty_confirmation = batch.entries.is_empty()
            && batch.leaf_id.is_none()
            && batch.usage.is_none()
            && self.conversation.timeline.iter().all(|item| {
                use morino_domain::session::conversation::{TimelineItem, TimelineSource};
                match item {
                    TimelineItem::Diagnostic { .. } | TimelineItem::Notification { .. } => true,
                    TimelineItem::Unknown(item) => item.source == TimelineSource::Live,
                    TimelineItem::Hook(hook) => hook.live,
                    TimelineItem::HookRetention(retained) => retained.live,
                    _ => false,
                }
            })
            && self.conversation.history_entries.is_empty()
            && self.conversation.hidden_history_entries.is_empty()
            && self.conversation.last_entry_id.is_none()
            && self.conversation.leaf_id.is_none()
            && self.conversation.current_provider.is_none()
            && self.conversation.current_model.is_none()
            && self.conversation.current_thinking_level.is_none()
            && self.conversation.context_tokens.is_none()
            && self.conversation.usage.is_none()
            && self.conversation.plan.is_none()
            && self.conversation.streaming.is_none()
            && !self.conversation.streaming_hidden
            && self.conversation.hidden_live_messages.is_empty()
            && self.conversation.activities.is_empty();
        // Appended observations always register history metadata first, so
        // empty history_entries above also excludes pending appended evidence.
        if empty_confirmation {
            self.conversation.apply_history_batch(batch, mode)
        } else if mode == HistoryApplyMode::Full {
            // A full replay replaces source authority even when its visible
            // rows happen to match. Empty replay may clear hidden history too.
            self.conversation_mut().apply_history_batch(batch, mode)
        } else {
            self.transcript_revision.invalidate();
            self.prompt_history_revision += 1;
            // Ordinary appended messages (including persisted live rows) do not
            // supersede queued input. Context/compaction entries still do.
            if batch.entries.iter().any(|entry| match &entry.kind {
                SessionEntryKind::Compaction(_)
                | SessionEntryKind::CompactionMarker
                | SessionEntryKind::ContextMetadata
                | SessionEntryKind::BranchSummary(_) => true,
                SessionEntryKind::Message(message) | SessionEntryKind::CustomMessage(message) => {
                    message.role == MessageRole::CompactionSummary
                }
                _ => false,
            }) {
                self.queue_source_revision += 1;
            }
            self.conversation.apply_history_batch(batch, mode)
        }
    }

    /// An exact message replacement retains its original row and cursor, even
    /// when its final observation is immediately followed by runtime exit.
    pub(crate) fn apply_labeled_history_entry_update(&mut self, mut entry: SessionEntry) -> bool {
        if let SessionEntryKind::Message(message) = &mut entry.kind {
            if let Some(key) = user_text_key(message)
                && let Some(label) = self.command_labels.get(&key)
            {
                message.command = Some(label.clone());
            }
            if message.client_message_id.is_none()
                && let Some(entry_id) = entry.meta.id.as_deref()
                && let Some(cid) = self.client_message_ids_by_entry.get(entry_id)
            {
                message.client_message_id = Some(cid.clone());
            }
        }
        if !self.conversation.apply_history_entry_update(entry) {
            return false;
        }
        self.transcript_revision.invalidate();
        self.prompt_history_revision += 1;
        self.queue_source_revision += 1;
        true
    }

    /// Replayed history only restores labels this client already paired. A
    /// replay must never consume a submission that still awaits its message.
    fn label_known_user_messages(&mut self, batch: &mut HistoryBatch) {
        for entry in &mut batch.entries {
            if let SessionEntryKind::Message(message) = &mut entry.kind {
                if let Some(key) = user_text_key(message)
                    && let Some(label) = self.command_labels.get(&key)
                {
                    message.command = Some(label.clone());
                }
                if message.client_message_id.is_none()
                    && let Some(entry_id) = entry.meta.id.as_deref()
                    && let Some(cid) = self.client_message_ids_by_entry.get(entry_id)
                {
                    message.client_message_id = Some(cid.clone());
                }
            }
        }
    }
}

/// The command name a submitted prompt starts with, e.g. `trellis-start`.
/// Paths and other first tokens containing `/` are not commands.
pub fn command_name(text: &str) -> Option<&str> {
    let token = text.split_whitespace().next()?;
    let name = token.strip_prefix('/')?;
    (!name.is_empty()
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b':') || c >= 0x80))
    .then_some(name)
}

/// The persisted user text Pi produced for this message. Assistant, tool and
/// hidden messages have no command display.
fn user_text_key(message: &NormalizedMessage) -> Option<String> {
    if message.role != MessageRole::User || message.visibility != MessageVisibility::Visible {
        return None;
    }
    let mut text = String::new();
    for block in message.content_blocks() {
        if let ContentBlock::Text(part) = block {
            text.push_str(part);
        }
    }
    (!text.trim().is_empty()).then_some(text)
}
