//! The Sessions feature's immutable read model for one observed session.
//!
//! The worker projects one `SessionRow` per observed snapshot and fills each
//! feature view from the owner that holds its originals; views and the app only
//! read it. It carries no handle, request or execution authority.
use std::{
    ops::{Deref, DerefMut},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use crate::message::rows::TranscriptRow;
use morino_api::{BackendError, SessionKey, snapshots::SessionSnapshot};
use morino_domain::RuntimeState;
use morino_plugin_sdk::i18n::message::UiText;

use crate::{
    controller::{
        AgentView, CompletionView, ComposerView, ExtensionView, PendingLocalQueueItem,
        PermissionView, QueueView, SettingsView, StopView,
    },
    subagents::view_model::SubagentsView,
};

/// One observed session's read model.
///
/// The row is an `Arc` handle so publication shares unchanged rows: cloning a
/// row, a model, or a mailbox frame only clones the pointer. Mutating a view
/// uses [`Arc::make_mut`], which copies the record only while an older
/// publication still holds it.
#[derive(Clone)]
pub struct SessionRow {
    record: Arc<RowRecord>,
    publication: u64,
}

static NEXT_PUBLICATION: AtomicU64 = AtomicU64::new(1);

/// The fields behind a [`SessionRow`] handle.
#[derive(Clone, PartialEq)]
pub struct RowRecord {
    pub key: SessionKey,
    pub title: String,
    pub state: RuntimeState,
    pub revision: u64,
    pub generation: Option<u64>,
    pub incarnation: Option<u64>,
    pub transcript: Arc<Vec<TranscriptRow>>,
    /// Display namespace owned by the message-window owner and published with
    /// the transcript. It exists from the first publication, even while empty.
    pub reading_namespace: u64,
    pub composer: ComposerView,
    pub completion: CompletionView,
    pub agent: AgentView,
    /// Immutable composer settings shared across unrelated row publications.
    pub session_settings: Arc<SettingsView>,
    pub subagents: SubagentsView,
    pub stop: StopView,
    pub queue: QueueView,
    pub pending_local_queue: Vec<PendingLocalQueueItem>,
    pub recovery_status: String,
    pub permissions: Vec<PermissionView>,
    pub extension: Option<ExtensionView>,
    pub permission_timeout: Option<String>,
    /// Typed opening failure; only SourceMissing proves exact native absence.
    pub history_error: Option<BackendError>,
}

impl SessionRow {
    pub fn from_record(record: RowRecord) -> Self {
        Self {
            record: Arc::new(record),
            publication: NEXT_PUBLICATION.fetch_add(1, Ordering::Relaxed),
        }
    }

    /// Monotonic identity of this row's latest publication. Unchanged rows
    /// retain it; every rebuilt row and every local view mutation advances it.
    pub fn publication(&self) -> u64 {
        self.publication
    }

    pub fn same_record(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.record, &other.record)
    }

    /// Returns a shallow copy with an empty transcript while preserving `publication`,
    /// so composer hosts never retain historical transcript rows or image bytes.
    pub fn without_transcript(&self) -> Self {
        let mut record = (*self.record).clone();
        record.transcript = Arc::default();
        Self {
            record: Arc::new(record),
            publication: self.publication,
        }
    }

    /// Observed facts only. Feature views start empty and are filled by the
    /// owner of their originals; a fresh row never implies an editable draft.
    pub fn from_snapshot(
        snapshot: &SessionSnapshot,
        transcript: Arc<Vec<TranscriptRow>>,
        reading_namespace: u64,
    ) -> Self {
        Self::from_record(RowRecord {
            key: snapshot.key.clone(),
            title: snapshot
                .summary
                .display_name_or("Untitled session")
                .to_owned(),
            state: snapshot.runtime.clone(),
            revision: snapshot.revision,
            generation: snapshot.generation,
            incarnation: snapshot.opening.as_ref().map(|opening| opening.incarnation),
            transcript,
            reading_namespace,
            history_error: snapshot
                .opening
                .as_ref()
                .and_then(|opening| opening.history_error.clone()),
            composer: ComposerView::default(),
            completion: CompletionView::default(),
            agent: AgentView::default(),
            session_settings: Default::default(),
            subagents: SubagentsView::default(),
            stop: StopView::default(),
            queue: crate::controller::queue_view_from_snapshot(snapshot),
            pending_local_queue: Vec::new(),
            recovery_status: String::new(),
            permissions: Vec::new(),
            extension: None,
            permission_timeout: snapshot.permission_timeout.as_ref().map(
                |(generation, request)| {
                    format!("Permission request {request} expired in generation {generation}.")
                },
            ),
        })
    }

    /// The responding observation was withdrawn: the row stays readable, but
    /// nothing on it may act until a fresh observation projects it again.
    pub fn withdraw(&mut self) {
        let row = Arc::make_mut(&mut self.record);
        self.publication = NEXT_PUBLICATION.fetch_add(1, Ordering::Relaxed);
        row.composer.context_usage = None;
        row.composer.send_context_ready = false;
        row.composer.sendable = false;
        row.stop.enabled = false;
        row.queue.target = None;
        for card in &mut row.queue.cards {
            card.mutable = false;
            card.resume = false;
            card.priority = false;
            card.send_now = false;
        }
        row.completion = Default::default();
        row.subagents = Default::default();
        row.subagents.inspection.enabled = false;
        row.agent = Default::default();
        row.session_settings = Default::default();
        for permission in &mut row.permissions {
            permission.enabled = false;
            permission.status =
                "Responding connection was withdrawn. Reconnect or select the workspace again."
                    .into();
        }
        if let Some(extension) = &mut row.extension {
            extension.enabled = false;
            extension.status =
                UiText::from_ref(crate::i18n::SessionsMessage::SessionExtensionDisconnected);
        }
    }

    /// Physical link or observation was lost: keep cached transcript, drafts,
    /// attachments, queue cards, subagents and selector values visible, while
    /// revoking all live write and control authority until re-attached.
    pub fn mark_disconnected(&mut self) {
        let row = Arc::make_mut(&mut self.record);
        self.publication = NEXT_PUBLICATION.fetch_add(1, Ordering::Relaxed);
        row.composer.send_context_ready = false;
        row.composer.sendable = false;
        row.composer.editable = false;
        row.composer.removable = false;
        row.composer.status =
            if !row.composer.text.trim().is_empty() || !row.composer.attachments.is_empty() {
                UiText::from_ref(crate::i18n::SessionsMessage::ComposerDisconnectedSaved)
            } else {
                UiText::verbatim("")
            };
        row.stop.enabled = false;
        row.queue.target = None;
        for card in &mut row.queue.cards {
            card.mutable = false;
            card.resume = false;
            card.priority = false;
            card.send_now = false;
        }
        row.completion = Default::default();
        row.subagents.connected = false;
        row.subagents.inspection.enabled = false;
        row.subagents.inspection.in_flight = false;
        for inspection in &mut row.subagents.inspections {
            inspection.enabled = false;
            inspection.in_flight = false;
        }
        let settings = Arc::make_mut(&mut row.session_settings);
        settings.enabled = false;
        settings.connect = None;
        for permission in &mut row.permissions {
            permission.enabled = false;
            permission.status =
                "Responding connection was withdrawn. Reconnect or select the workspace again."
                    .into();
        }
        if let Some(extension) = &mut row.extension {
            extension.enabled = false;
            extension.status =
                UiText::from_ref(crate::i18n::SessionsMessage::SessionExtensionDisconnected);
        }
    }
}

impl Deref for SessionRow {
    type Target = RowRecord;

    fn deref(&self) -> &Self::Target {
        &self.record
    }
}

impl DerefMut for SessionRow {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.publication = NEXT_PUBLICATION.fetch_add(1, Ordering::Relaxed);
        Arc::make_mut(&mut self.record)
    }
}

/// Publication identity: unchanged rows share one record, so pointer equality
/// is the signal's cheap "did this row change" test. Rows with equal field
/// values but separate records are distinct publications.
impl PartialEq for SessionRow {
    fn eq(&self, other: &Self) -> bool {
        self.publication == other.publication && Arc::ptr_eq(&self.record, &other.record)
    }
}
