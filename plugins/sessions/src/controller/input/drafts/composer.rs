//! Toolkit-free client draft owner. Persistence construction is injected by the
//! client composition root; disk operations retain original handles. Execution
//! admission/queue ownership remains entirely in Backend.
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, atomic::AtomicUsize, mpsc::TryRecvError},
    thread::Builder,
    time::{Duration, Instant},
};

use morino_api::{
    BackendError, BackendHandle, Command, CommandResult, ErrorCode, QueueRecoveryKey,
    RequestHandle, RequestPoll, ServiceId, SessionDelivery, SessionDraft, SessionDraftPersistence,
    SessionKey,
    commands::{PromptMode, QueuePayload},
    identity::{EditorTextVersion, RuntimeLease},
    session_delivery,
    snapshots::SessionSnapshot,
};
use morino_domain::{
    ConversationDrafts,
    session::{DraftMode, PromptFile, PromptImage, prompt::PromptInputError},
};
use morino_plugin_sdk::i18n::message::{UiText, UiValue};

use super::{
    attachment_draft::{
        self, AttachmentContent, AttachmentView, Attachments, ImportAttachments, ImportJob,
        RemoveAttachment, delivery_text,
    },
    outbox::{
        LocalDeliveryState, LocalMessageView, OutboxEntry, PendingLocalQueueItem,
        next_client_message_id, now_unix_ms,
    },
};
use crate::reading::context_usage::ContextUsage;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfirmedSend {
    pub sequence: u64,
    pub text: String,
    pub image_count: usize,
    pub mode: PromptMode,
}

#[derive(Clone, PartialEq)]
pub struct ComposerView {
    pub context_usage: Option<ContextUsage>,
    pub slot: DraftMode,
    pub mode: Option<PromptMode>,
    /// Whether the active session agent supports steering at a running boundary.
    pub steering: bool,
    pub edit_version: u64,
    pub binding: u64,
    pub restoration: u64,
    pub submission: u64,
    pub text: String,
    pub attachments: Vec<AttachmentView>,
    pub images: Vec<PromptImage>,
    pub files: Vec<PromptFile>,
    pub removable: bool,
    pub durable_revision: Option<u64>,
    /// Affirmative proof that every hydrated lane has no text, images, files or imports.
    pub all_drafts_empty: bool,
    pub editable: bool,
    /// Delivery authority and policy, independent of draft contents and disk settlement.
    pub send_context_ready: bool,
    /// Active turn without queued-input capability: Send captures the draft and
    /// delivers it when the session settles instead of refusing.
    pub defer_until_idle: bool,
    pub sendable: bool,
    pub pending: bool,
    pub confirmed_sends: u64,
    pub last_confirmed_send: Option<ConfirmedSend>,
    pub status: UiText,
    pub notice: Option<UiText>,
}
impl Default for ComposerView {
    fn default() -> Self {
        Self {
            context_usage: None,
            slot: DraftMode::Prompt,
            mode: None,
            steering: false,
            edit_version: 0,
            binding: 0,
            restoration: 0,
            submission: 0,
            text: String::new(),
            attachments: Vec::new(),
            images: Vec::new(),
            files: Vec::new(),
            removable: false,
            durable_revision: None,
            all_drafts_empty: false,
            editable: false,
            send_context_ready: false,
            defer_until_idle: false,
            sendable: false,
            pending: false,
            confirmed_sends: 0,
            last_confirmed_send: None,
            status: UiText::from_ref(crate::i18n::SessionsMessage::ComposerLoadingDraft),
            notice: None,
        }
    }
}

#[derive(Clone, PartialEq)]
pub struct SendIntent {
    pub submission: u64,
    pub key: SessionKey,
    pub service: ServiceId,
    pub generation: Option<u64>,
    pub incarnation: Option<u64>,
    pub slot: DraftMode,
    pub mode: PromptMode,
    pub text: String,
    pub images: Vec<PromptImage>,
    pub files: Vec<PromptFile>,
    pub occurrences: Vec<u64>,
    pub binding: u64,
    pub restoration: u64,
    pub durable_revision: u64,
    pub client_message_id: Option<String>,
}
impl SendIntent {
    fn validate(
        &self,
        snapshot: &SessionSnapshot,
        service: &ServiceId,
        view: &ComposerView,
    ) -> Result<(), String> {
        if snapshot.key != self.key
            || *service != self.service
            || snapshot.generation != self.generation
            || snapshot.opening.as_ref().map(|opening| opening.incarnation) != self.incarnation
            || view.slot != self.slot
            || view.mode != Some(self.mode)
            || !view.sendable
            || view.text != self.text
            || view.binding != self.binding
            || view.restoration != self.restoration
            || view
                .attachments
                .iter()
                .map(|image| image.occurrence)
                .collect::<Vec<_>>()
                != self.occurrences
            || view.files != self.files
            || view.images != self.images
        {
            return Err(
                "Session or draft changed. Review the current draft before sending.".into(),
            );
        }
        Ok(())
    }
    fn compact_command(
        &self,
        snapshot: &SessionSnapshot,
        instructions: Option<&str>,
    ) -> Result<Command, UiText> {
        let Some(generation) = self
            .generation
            .filter(|generation| *generation != 0 && snapshot.generation == Some(*generation))
        else {
            return Err(UiText::from_ref(
                crate::i18n::SessionsMessage::SessionCompactUnsupported,
            ));
        };
        if !snapshot
            .input_capabilities
            .is_some_and(|capabilities| capabilities.compaction)
        {
            return Err(UiText::from_ref(
                crate::i18n::SessionsMessage::SessionCompactUnsupported,
            ));
        }
        if !self.files.is_empty() || !self.images.is_empty() || !self.occurrences.is_empty() {
            return Err(UiText::verbatim(
                "Remove attachments before running /compact. Your draft was kept.",
            ));
        }
        Ok(Command::CompactSession {
            lease: RuntimeLease {
                service: self.service.clone(),
                session: self.key.clone(),
                generation,
            },
            custom_instructions: instructions.map(str::to_owned),
        })
    }

    fn prompt_command(&self) -> Command {
        Command::PromptWithImages {
            session: self.key.clone(),
            text: delivery_text(&self.text, &self.files),
            images: self.images.clone(),
            mode: self.mode,
            client_message_id: self.client_message_id.clone(),
        }
    }
}
struct PendingSend {
    handle: RequestHandle<CommandResult>,
    intent: SendIntent,
    compact: bool,
    terminal: bool,
}
struct PendingDisk {
    handle: RequestHandle<SessionDraft>,
    commit: bool,
}
#[derive(Clone)]
enum CaptionAppend {
    ControlClear(String),
    LateBatch(String),
}
impl CaptionAppend {
    fn apply(&self, current: &str) -> String {
        match self {
            Self::ControlClear(returned) => join_return(current, returned),
            Self::LateBatch(returned) if !current.is_empty() => format!("{current}\n\n{returned}"),
            Self::LateBatch(returned) => returned.clone(),
        }
    }
}
#[derive(Clone)]
struct Append {
    revision: u64,
    captions: Vec<CaptionAppend>,
}
struct Settlement {
    source_binding: u64,
    target_binding: u64,
    source_slot: DraftMode,
    previous_prompt: String,
    source_editable: bool,
    source_restoration: u64,
    source_acknowledged: u64,
    source_appends: Vec<Append>,
}
struct DraftState {
    port: Arc<dyn SessionDraftPersistence>,
    document: Option<SessionDraft>,
    drafts: ConversationDrafts,
    attachments: Attachments,
    imports: Vec<ImportJob>,
    edit_version: u64,
    submission: u64,
    confirmed_sends: u64,
    last_confirmed_send: Option<ConfirmedSend>,
    transaction: Option<SessionDraft>,
    staged: VecDeque<SessionDraft>,
    imported: Vec<QueueRecoveryKey>,
    receipt_imported: Vec<QueueRecoveryKey>,
    claimed_imported: Vec<QueueRecoveryKey>,
    bound: Option<DraftMode>,
    preferred: DraftMode,
    binding: u64,
    context: Option<(ServiceId, Option<u64>, Option<u64>)>,
    applied_editor_text: Option<(RuntimeLease, EditorTextVersion)>,
    settlement: Option<Settlement>,
    restoration: u64,
    acknowledged_restoration: u64,
    appends: Vec<Append>,
    pending: Option<PendingDisk>,
    retry: Instant,
    failures: u32,
    fatal: bool,
    send: Option<PendingSend>,
    outbox: Vec<OutboxEntry>,
    opening: Vec<(ServiceId, RequestHandle<CommandResult>)>,
    focus_service: Option<ServiceId>,
    opened: Option<ServiceId>,
    uncertain: bool,
    feedback: Option<UiText>,
    disk_error: Option<UiText>,
}

type PersistenceFactory =
    dyn Fn(&SessionKey) -> Result<Arc<dyn SessionDraftPersistence>, BackendError> + Send;

pub(crate) struct Composers {
    open_persistence: Box<PersistenceFactory>,
    states: HashMap<SessionKey, DraftState>,
    seed_outbox: HashMap<SessionKey, Vec<OutboxEntry>>,
}

impl Composers {
    pub(crate) fn new(
        open_persistence: impl Fn(&SessionKey) -> Result<Arc<dyn SessionDraftPersistence>, BackendError>
        + Send
        + 'static,
    ) -> Self {
        Self {
            open_persistence: Box::new(open_persistence),
            states: HashMap::new(),
            seed_outbox: HashMap::new(),
        }
    }

    pub(crate) fn observe(&mut self, key: &SessionKey) -> Result<(), BackendError> {
        if self.states.contains_key(key) {
            return Ok(());
        }
        let port = (self.open_persistence)(key)?;
        let seeded = self.seed_outbox.remove(key).unwrap_or_default();
        self.states.insert(
            key.clone(),
            DraftState {
                port,
                document: None,
                drafts: ConversationDrafts::default(),
                attachments: Attachments::default(),
                imports: Vec::new(),
                edit_version: 0,
                submission: 0,
                confirmed_sends: 0,
                last_confirmed_send: None,
                transaction: None,
                staged: VecDeque::new(),
                imported: Vec::new(),
                receipt_imported: Vec::new(),
                claimed_imported: Vec::new(),
                bound: None,
                preferred: DraftMode::FollowUp,
                binding: 1,
                context: None,
                applied_editor_text: None,
                settlement: None,
                restoration: 0,
                acknowledged_restoration: 0,
                appends: Vec::new(),
                pending: None,
                retry: Instant::now(),
                failures: 0,
                fatal: false,
                send: None,
                outbox: seeded,
                opening: Vec::new(),
                focus_service: None,
                opened: None,
                uncertain: false,
                feedback: None,
                disk_error: None,
            },
        );
        Ok(())
    }

    /// Preloaded fixtures must explicitly opt in before opening another store.
    #[cfg(test)]
    pub fn without_persistence() -> Self {
        Self::new(|_| panic!("fixture must inject persistence before observing a new draft"))
    }

    #[cfg(test)]
    pub fn insert_loaded_test_draft(
        &mut self,
        key: SessionKey,
        port: Arc<dyn SessionDraftPersistence>,
        document: SessionDraft,
    ) {
        let mut state = tests::local_state().1;
        state.port = port;
        state.drafts = document.drafts().clone();
        state.attachments.hydrate(&state.drafts);
        state.imported = document.imported().to_vec();
        state.receipt_imported = document.receipt_imported().to_vec();
        state.claimed_imported = document.claimed_imported().to_vec();
        state.document = Some(document);
        state.bound = Some(DraftMode::Prompt);
        self.states.insert(key, state);
    }

    pub(crate) fn edit(
        &mut self,
        key: &SessionKey,
        slot: DraftMode,
        binding: u64,
        restoration: u64,
        text: String,
        version: u64,
    ) -> Result<(), String> {
        let state = self
            .states
            .get_mut(key)
            .ok_or("Local draft is not loaded")?;
        if state.document.is_none() || state.fatal {
            return Err("Local draft is unavailable".into());
        }
        state.apply_edit(slot, binding, restoration, text)?;
        state.edit_version = state.edit_version.max(version);
        Ok(())
    }

    /// Flush the latest mailbox before calling. An unresolved delivery keeps its
    /// original slot; moving it first would leave an accepted duplicate in Prompt.
    pub(crate) fn fence_context(
        &mut self,
        snapshot: &SessionSnapshot,
        service: Option<&ServiceId>,
    ) -> bool {
        self.states
            .get_mut(&snapshot.key)
            .is_some_and(|state| state.fence_context(snapshot, service))
    }

    pub(crate) fn acknowledge_binding(&mut self, key: &SessionKey, binding: u64, restoration: u64) {
        if let Some(state) = self.states.get_mut(key)
            && state.binding == binding
        {
            if state
                .settlement
                .as_ref()
                .is_some_and(|settlement| settlement.target_binding == binding)
            {
                state.settlement = None;
            }
            if restoration <= state.restoration {
                state.acknowledged_restoration = state.acknowledged_restoration.max(restoration);
                state.appends.retain(|append| append.revision > restoration);
            }
        }
    }

    pub(crate) fn select_queue_mode(
        &mut self,
        key: &SessionKey,
        mode: DraftMode,
    ) -> Result<(), String> {
        let state = self
            .states
            .get_mut(key)
            .ok_or("Local draft is not loaded")?;
        if state.document.is_none() || state.fatal {
            return Err("Local draft is unavailable".into());
        }
        state.preferred = if mode == DraftMode::Steer {
            DraftMode::Steer
        } else {
            DraftMode::FollowUp
        };
        Ok(())
    }

    pub(crate) fn reconcile(
        &mut self,
        snapshot: &SessionSnapshot,
        service: Option<&ServiceId>,
        pinned: bool,
    ) -> bool {
        let Some(state) = self.states.get_mut(&snapshot.key) else {
            return false;
        };
        if state.document.is_none() || pinned || state.send.is_some() || state.uncertain {
            return false;
        }
        let context_changed = state.fence_context(snapshot, service);
        let next = delivery(snapshot, state.preferred, false).slot();
        let initialized = state.bound.is_some();
        let previous = state.bound.unwrap_or(next);
        if previous != next {
            let source_binding = state.binding;
            state.binding = state
                .binding
                .checked_add(1)
                .expect("draft binding exhausted");
            let source_appends = std::mem::take(&mut state.appends);
            let source_acknowledged = state.acknowledged_restoration;
            state.acknowledged_restoration = state.restoration;
            if previous != DraftMode::Prompt && next == DraftMode::Prompt {
                state.preferred = DraftMode::FollowUp;
                let previous_prompt = state.drafts.prompt.clone();
                settle_visible_queue(&mut state.drafts, previous);
                state.attachments.settle(previous);
                for job in &mut state.imports {
                    if job.slot == previous {
                        job.slot = DraftMode::Prompt;
                    }
                }
                state.settlement = Some(Settlement {
                    source_binding,
                    target_binding: state.binding,
                    source_slot: previous,
                    previous_prompt,
                    source_editable: true,
                    source_restoration: state.restoration,
                    source_acknowledged,
                    source_appends,
                });
            } else {
                state.settlement = None;
            }
        }
        state.bound = Some(next);
        let mut editor_text_applied = false;
        match &snapshot.editor_text {
            None => {
                state.applied_editor_text = None;
            }
            Some(editor_text)
                if service == Some(&editor_text.lease.service)
                    && snapshot.generation == Some(editor_text.lease.generation)
                    && !snapshot.transition_prepared =>
            {
                let key = (editor_text.lease.clone(), editor_text.version);
                if state.applied_editor_text.as_ref() != Some(&key) {
                    state.applied_editor_text = Some(key);
                    if state.drafts.draft(next) != editor_text.text {
                        state.binding = state
                            .binding
                            .checked_add(1)
                            .expect("draft binding exhausted");
                        state.settlement = None;
                        state.appends.clear();
                        state.acknowledged_restoration = state.restoration;
                        state.drafts.set_draft(next, editor_text.text.clone());
                        editor_text_applied = true;
                    }
                }
            }
            Some(_) => {}
        }
        context_changed || !initialized || previous != next || editor_text_applied
    }

    /// Atomic local append + proof, frozen ahead of subsequent live edits. Only
    /// a correlated claim (or an independently established canonical receipt)
    /// may call this; discovery payloads never enter this interface.
    pub(crate) fn import_recovery(
        &mut self,
        key: &QueueRecoveryKey,
        payloads: &[QueuePayload],
        snapshot: &SessionSnapshot,
        late: bool,
    ) -> bool {
        let Some(state) = self.states.get_mut(&key.lease.session) else {
            return false;
        };
        if state.document.is_none() || state.fatal || state.send.is_some() || state.uncertain {
            return false;
        }
        let idle = delivery(snapshot, state.preferred, false).slot() == DraftMode::Prompt;
        state.stage_recovery(key, payloads, idle, late)
    }

    pub(crate) fn import_item_receipt(
        &mut self,
        key: &QueueRecoveryKey,
        payloads: &[QueuePayload],
        snapshot: &SessionSnapshot,
    ) -> bool {
        self.import_receipt(key, payloads, snapshot, true)
    }
    pub(crate) fn import_control_receipt(
        &mut self,
        key: &QueueRecoveryKey,
        payloads: &[QueuePayload],
        snapshot: &SessionSnapshot,
    ) -> bool {
        self.import_receipt(key, payloads, snapshot, false)
    }
    fn import_receipt(
        &mut self,
        key: &QueueRecoveryKey,
        payloads: &[QueuePayload],
        snapshot: &SessionSnapshot,
        exact_batch: bool,
    ) -> bool {
        let Some(state) = self.states.get_mut(&key.lease.session) else {
            return false;
        };
        if state.document.is_none()
            || state.fatal
            || state.send.is_some()
            || state.uncertain
            || (state.imported.contains(key) && !state.claimed_imported.contains(key))
        {
            return false;
        }
        let idle = delivery(snapshot, state.preferred, false).slot() == DraftMode::Prompt;
        state.stage_import(key, payloads, idle, exact_batch, true)
    }

    /// Successful Edit adopts the currently visible slot, without replacing its
    /// independently owned caption/files/images. Failure/Stop preserve lanes.
    pub(crate) fn import_edited_item(
        &mut self,
        key: &QueueRecoveryKey,
        payloads: &[QueuePayload],
        snapshot: &SessionSnapshot,
    ) -> bool {
        let Some(state) = self.states.get(&key.lease.session) else {
            return false;
        };
        let mode = match state
            .bound
            .unwrap_or_else(|| delivery(snapshot, state.preferred, false).slot())
        {
            DraftMode::Prompt => PromptMode::Prompt,
            DraftMode::Steer => PromptMode::Steer,
            DraftMode::FollowUp => PromptMode::FollowUp,
        };
        let payloads: Vec<_> = payloads
            .iter()
            .cloned()
            .map(|mut p| {
                p.mode = mode;
                p
            })
            .collect();
        self.import_item_receipt(key, &payloads, snapshot)
    }

    pub(crate) fn item_receipt_durable(&self, key: &QueueRecoveryKey) -> bool {
        self.states
            .get(&key.lease.session)
            .and_then(|s| s.document.as_ref())
            .is_some_and(|d| d.receipt_imported().contains(key))
    }

    pub(crate) fn recovery_durable(&self, key: &QueueRecoveryKey) -> bool {
        self.states
            .get(&key.lease.session)
            .and_then(|state| state.document.as_ref())
            .is_some_and(|document| document.claimed_imported().contains(key))
    }

    pub(crate) fn focus(
        &mut self,
        backend: &BackendHandle,
        key: &SessionKey,
    ) -> Result<(), String> {
        self.observe(key)
            .map_err(|error| crate::controller::error_copy::user_facing_error_summary(&error))?;
        let state = self.states.get_mut(key).expect("observed draft");
        let service = backend.identity();
        state.focus_service = Some(service.clone());
        if state.opened.as_ref() == Some(&service)
            || state.opening.iter().any(|(owner, _)| owner == &service)
        {
            return Ok(());
        }
        let handle = backend
            .command(Command::OpenSession {
                session: key.clone(),
            })
            .map_err(|error| crate::controller::error_copy::user_facing_error_summary(&error))?;
        state.opening.push((service, handle));
        Ok(())
    }

    /// Marks an already-observed session focused for `service` without sending
    /// `Command::OpenSession`, preventing focus races from resurrecting a
    /// session concurrently closed by another client.
    pub(crate) fn focus_observed(
        &mut self,
        service: ServiceId,
        key: &SessionKey,
    ) -> Result<(), String> {
        self.observe(key)
            .map_err(|error| crate::controller::error_copy::user_facing_error_summary(&error))?;
        let state = self.states.get_mut(key).expect("observed draft");
        state.focus_service = Some(service.clone());
        state.opened = Some(service.clone());
        state.opening.retain(|(owner, _)| owner != &service);
        Ok(())
    }

    pub(crate) fn view(
        &self,
        snapshot: &SessionSnapshot,
        service: Option<&ServiceId>,
    ) -> ComposerView {
        let Some(state) = self.states.get(&snapshot.key) else {
            return ComposerView::default();
        };
        let delivery = delivery(snapshot, state.preferred, false);
        let ready = state.document.is_some() && !state.fatal;
        let slot = state.bound.unwrap_or_else(|| delivery.slot());
        let images = state.drafts.draft_images(slot);
        let policy = snapshot
            .settings
            .confirmed_lease
            .as_ref()
            .filter(|lease| {
                Some(&lease.service) == service
                    && lease.session == snapshot.key
                    && Some(lease.generation) == snapshot.generation
            })
            .and(snapshot.settings.session_settings.as_ref())
            .and_then(|facts| facts.input);
        let text = delivery_text(state.drafts.draft(slot), state.drafts.draft_files(slot));
        let importing = state.imports.iter().any(|job| job.slot == slot);
        let policy_error = match policy {
            Some(policy) => policy.validate(&text, images).err(),
            None if snapshot.settings.session_settings_required
                && snapshot.generation.is_some()
                && !images.is_empty() =>
            {
                Some(PromptInputError::DiscoveryRequired)
            }
            None => None,
        };
        let dirty = !state.settled();
        let status = if let Some(error) = &state.disk_error {
            error.clone()
        } else if !ready {
            state.feedback.clone().unwrap_or_else(|| {
                UiText::from_ref(crate::i18n::SessionsMessage::ComposerLoadingDraft)
            })
        } else if state.uncertain {
            state.feedback.clone().unwrap_or_else(|| {
                UiText::from_ref(crate::i18n::SessionsMessage::ComposerOutcomeUnknown)
            })
        } else if let Some(error) = policy_error {
            UiText::from_ref(crate::i18n::SessionsMessage::ComposerInputRefused)
                .with_arg("reason", UiValue::Text(format!("{error:?}")))
        } else if service.is_none() {
            if dirty {
                UiText::from_ref(crate::i18n::SessionsMessage::ComposerDisconnectedSaving)
            } else {
                UiText::from_ref(crate::i18n::SessionsMessage::ComposerDisconnectedSaved)
            }
        } else if state.opened.as_ref() != service {
            state.feedback.clone().unwrap_or_else(|| {
                UiText::from_ref(crate::i18n::SessionsMessage::ComposerOpeningRetained)
            })
        } else if state.send.is_some() {
            UiText::from_ref(crate::i18n::SessionsMessage::ComposerAwaitingReceipt)
        } else if let Some(message) = &state.feedback {
            message.clone()
        } else if dirty {
            UiText::from_ref(crate::i18n::SessionsMessage::ComposerSavingDraft)
        } else {
            UiText::verbatim("")
        };
        let context_ready = ready
            && service.is_some()
            && state.opened.as_ref() == service
            && !importing
            && state.disk_error.is_none()
            && policy_error.is_none()
            && !state.uncertain
            && state.send.is_none()
            && slot == delivery.slot();
        let send_context_ready = context_ready && delivery.sendable();
        ComposerView {
            context_usage: None,
            slot,
            mode: delivery.mode(),
            steering: snapshot
                .input_capabilities
                .is_some_and(|capabilities| capabilities.queue_steering),
            edit_version: state.edit_version,
            binding: state.binding,
            restoration: state.restoration,
            submission: state.submission,
            text: state.drafts.draft(slot).to_owned(),
            attachments: {
                let mut views = state.attachments.views(slot, &state.drafts);
                views.extend(
                    state
                        .imports
                        .iter()
                        .filter(|job| job.slot == slot)
                        .map(ImportJob::view),
                );
                views
            },
            images: images.to_vec(),
            files: state.drafts.draft_files(slot).to_vec(),
            removable: ready,
            durable_revision: state
                .document
                .as_ref()
                .filter(|_| !dirty)
                .map(SessionDraft::revision),
            all_drafts_empty: ready
                && [DraftMode::Prompt, DraftMode::Steer, DraftMode::FollowUp]
                    .into_iter()
                    .all(|slot| {
                        state.drafts.draft(slot).is_empty()
                            && state.drafts.draft_images(slot).is_empty()
                            && state.drafts.draft_files(slot).is_empty()
                            && !state.imports.iter().any(|job| job.slot == slot)
                    }),
            editable: ready,
            send_context_ready,
            defer_until_idle: context_ready && delivery.defer_until_idle(),
            sendable: send_context_ready
                && (!state.drafts.draft(slot).trim().is_empty()
                    || !images.is_empty()
                    || !state.drafts.draft_files(slot).is_empty()),
            pending: state.send.as_ref().is_some_and(|send| !send.terminal),
            confirmed_sends: state.confirmed_sends,
            last_confirmed_send: state.last_confirmed_send.clone(),
            notice: state.disk_error.clone().or_else(|| state.feedback.clone()),
            status,
        }
    }

    pub(crate) fn import_attachments(
        &mut self,
        intent: ImportAttachments,
        snapshot: Option<&SessionSnapshot>,
        service: Option<&ServiceId>,
    ) -> Result<(), String> {
        let state = self
            .states
            .get_mut(&intent.key)
            .ok_or("Local draft is not loaded")?;
        if state.document.is_none()
            || state.fatal
            || state.bound != Some(intent.slot)
            || state.binding != intent.binding
            || state.restoration != intent.restoration
        {
            return Err("Attachment source changed; review the current draft".into());
        }
        let count = state.drafts.draft_images(intent.slot).len()
            + state.drafts.draft_files(intent.slot).len()
            + state.imports.len();
        if intent.sources.is_empty()
            || count + intent.sources.len() > attachment_draft::MAX_COMPOSER_ATTACHMENTS
        {
            return Err("At most 16 attachments can be pending; remove an item first".into());
        }
        // Two bounded batch readers for the process; no thread/IO on the native thread.
        static READERS: AtomicUsize = AtomicUsize::new(0);
        use std::sync::atomic::Ordering;
        READERS
            .try_update(Ordering::AcqRel, Ordering::Relaxed, |n| {
                (n < 2).then_some(n + 1)
            })
            .map_err(|_| "Attachment readers are busy; try again")?;
        let policy = snapshot.and_then(|snapshot| {
            snapshot
                .settings
                .confirmed_lease
                .as_ref()
                .filter(|lease| {
                    Some(&lease.service) == service
                        && lease.session == intent.key
                        && Some(lease.generation) == snapshot.generation
                })
                .and(snapshot.settings.session_settings.as_ref())
                .and_then(|facts| facts.input)
        });
        let discovery_required = snapshot.is_some_and(|snapshot| {
            snapshot.settings.session_settings_required && snapshot.generation.is_some()
        });
        let mut tasks = Vec::new();
        let mut jobs = Vec::new();
        for source in intent.sources {
            let id = state.attachments.allocate();
            let (send, receiver) = std::sync::mpsc::sync_channel(1);
            jobs.push(ImportJob {
                id,
                slot: intent.slot,
                policy,
                discovery_required,
                name: attachment_draft::name(&source),
                receiver: Some(receiver),
                error: None,
            });
            tasks.push((source, send));
        }
        let spawned = Builder::new()
            .name("composer-import".into())
            .spawn(move || {
                struct Permit;
                impl Drop for Permit {
                    fn drop(&mut self) {
                        READERS.fetch_sub(1, Ordering::AcqRel);
                    }
                }
                let _permit = Permit;
                for (source, send) in tasks {
                    let _ = send.send(attachment_draft::load(source));
                }
            });
        if spawned.is_err() {
            READERS.fetch_sub(1, Ordering::AcqRel);
            return Err("Cannot start attachment reader; try again".into());
        }
        state.imports.extend(jobs);
        Ok(())
    }

    pub(crate) fn remove_attachment(&mut self, intent: RemoveAttachment) -> Result<(), String> {
        let state = self
            .states
            .get_mut(&intent.key)
            .ok_or("Local draft is not loaded")?;
        if state.document.is_none()
            || state.fatal
            || state.bound != Some(intent.slot)
            || state.binding != intent.binding
            || state.restoration != intent.restoration
        {
            return Err("Attachment source changed; review the current draft".into());
        }
        if let Some(index) = state
            .imports
            .iter()
            .position(|job| job.slot == intent.slot && job.id == intent.occurrence)
        {
            state.imports.remove(index);
            return Ok(());
        }
        if !state
            .attachments
            .remove(&mut state.drafts, intent.slot, intent.occurrence)
        {
            return Err("Attachment occurrence is no longer present".into());
        }
        Ok(())
    }

    pub(crate) fn send(
        &mut self,
        backend: &BackendHandle,
        snapshot: &SessionSnapshot,
        mut intent: SendIntent,
    ) -> Result<(), String> {
        self.acknowledge_submission(&intent.key, intent.submission);
        let service = backend.identity();
        let view = self.view(snapshot, Some(&service));
        intent.validate(snapshot, &service, &view)?;
        let compact_instructions = crate::compact_instructions(&intent.text);
        let compact_command = if let Some(instructions) = compact_instructions {
            match intent.compact_command(snapshot, instructions) {
                Ok(command) => Some(command),
                Err(message) => {
                    if let Some(state) = self.states.get_mut(&intent.key) {
                        state.feedback = Some(message);
                    }
                    return Ok(());
                }
            }
        } else {
            None
        };
        let is_compact = compact_command.is_some();
        if !is_compact
            && let Some(policy) = snapshot
                .settings
                .confirmed_lease
                .as_ref()
                .filter(|lease| {
                    lease.service == intent.service
                        && lease.session == intent.key
                        && Some(lease.generation) == snapshot.generation
                })
                .and(snapshot.settings.session_settings.as_ref())
                .and_then(|facts| facts.input)
        {
            policy
                .validate(&delivery_text(&intent.text, &intent.files), &intent.images)
                .map_err(|error| format!("Input refused: {error:?}"))?;
        }
        let state = self.states.get_mut(&intent.key).expect("validated draft");
        if is_compact || intent.mode != PromptMode::Prompt {
            let command = compact_command.unwrap_or_else(|| intent.prompt_command());
            let handle = backend
                .command(command)
                .map_err(|error| error.to_string())?;
            let foreign = handle.id().service != intent.service;
            state.uncertain |= foreign;
            state.feedback = foreign
                .then(|| UiText::from_ref(crate::i18n::SessionsMessage::ComposerForeignRequest));
            state.send = Some(PendingSend {
                handle,
                intent,
                compact: is_compact,
                terminal: false,
            });
            return Ok(());
        }

        // Direct PromptMode::Prompt: optimistic IM-style outbox lifecycle.
        let id = intent
            .client_message_id
            .take()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(next_client_message_id);
        let baseline_user_count = count_visible_user_messages(snapshot);
        let has_active_outbox = state.outbox.iter().any(|entry| entry.state.is_active());
        let has_delivered_outbox = state
            .outbox
            .iter()
            .any(|entry| matches!(entry.state, LocalDeliveryState::DeliveredAwaitingEcho));
        let supports_follow_up = snapshot
            .input_capabilities
            .is_some_and(|caps| caps.queue_follow_up);

        if !has_active_outbox && has_delivered_outbox && supports_follow_up && state.send.is_none()
        {
            let command = Command::PromptWithImages {
                session: intent.key.clone(),
                text: delivery_text(&intent.text, &intent.files),
                images: intent.images.clone(),
                mode: PromptMode::FollowUp,
                client_message_id: None,
            };
            let handle = backend
                .command(command)
                .map_err(|error| error.to_string())?;
            state.clear_sent_draft(&intent);
            let foreign = handle.id().service != intent.service;
            state.uncertain |= foreign;
            state.feedback = foreign
                .then(|| UiText::from_ref(crate::i18n::SessionsMessage::ComposerForeignRequest));
            state.send = Some(PendingSend {
                handle,
                intent: SendIntent {
                    slot: DraftMode::FollowUp,
                    mode: PromptMode::FollowUp,
                    occurrences: Vec::new(),
                    client_message_id: None,
                    ..intent
                },
                compact: false,
                terminal: false,
            });
            return Ok(());
        }

        // Clear the composer slot immediately so the user can keep typing.
        // Do not bump `confirmed_sends` until `DeliveryReceipt` arrives.
        state.clear_sent_draft(&intent);
        state.feedback = None;

        let created_at_ms = now_unix_ms();
        let (delivery_state, handle, queue_as_follow_up) =
            if has_active_outbox || has_delivered_outbox {
                (
                    LocalDeliveryState::QueuedBehindActive,
                    None,
                    has_delivered_outbox,
                )
            } else {
                let command = Command::PromptWithImages {
                    session: intent.key.clone(),
                    text: delivery_text(&intent.text, &intent.files),
                    images: intent.images.clone(),
                    mode: PromptMode::Prompt,
                    client_message_id: Some(id.clone()),
                };
                match backend.command(command) {
                    Ok(handle) => {
                        if handle.id().service != intent.service {
                            (
                                LocalDeliveryState::UnknownOutcome(UiText::from_ref(
                                    crate::i18n::SessionsMessage::ComposerForeignRequest,
                                )),
                                None,
                                false,
                            )
                        } else {
                            (LocalDeliveryState::Sending, Some(handle), false)
                        }
                    }
                    Err(error) => (
                        LocalDeliveryState::Failed(UiText::verbatim(
                            crate::controller::error_copy::user_facing_error_summary(&error),
                        )),
                        None,
                        false,
                    ),
                }
            };

        state.outbox.push(OutboxEntry {
            id: id.clone(),
            wire_client_message_id: id,
            key: intent.key,
            service: intent.service,
            generation: intent.generation,
            text: intent.text,
            images: intent.images,
            files: intent.files,
            created_at_ms,
            state: delivery_state,
            queue_as_follow_up,
            baseline_user_count,
            handle,
            first_prompt_receipt: None,
        });
        Ok(())
    }

    pub(crate) fn local_messages(&self, key: &SessionKey) -> Vec<LocalMessageView> {
        if let Some(state) = self.states.get(key) {
            state.outbox.iter().map(OutboxEntry::view).collect()
        } else if let Some(seeded) = self.seed_outbox.get(key) {
            seeded.iter().map(OutboxEntry::view).collect()
        } else {
            Vec::new()
        }
    }

    pub(crate) fn in_flight_follow_up(&self, key: &SessionKey) -> Option<PendingLocalQueueItem> {
        let state = self.states.get(key)?;
        let pending = state.send.as_ref()?;
        if pending.compact || pending.terminal || pending.intent.mode != PromptMode::FollowUp {
            return None;
        }
        Some(PendingLocalQueueItem {
            id: format!("local-queue-in-flight-{}", pending.intent.submission),
            text: pending.intent.text.clone(),
            image_count: pending.intent.images.len() + pending.intent.files.len(),
        })
    }

    pub(crate) fn confirm_local_messages(
        &mut self,
        key: &SessionKey,
        confirmed_ids: &[String],
    ) -> bool {
        if confirmed_ids.is_empty() {
            return false;
        }
        let retain = |outbox: &mut Vec<OutboxEntry>| {
            let before = outbox.len();
            let mut confirmed_sending = false;
            outbox.retain(|entry| {
                let confirmed = confirmed_ids.contains(&entry.id) && entry.state.is_sending_like();
                if confirmed
                    && matches!(
                        entry.state,
                        LocalDeliveryState::Sending | LocalDeliveryState::DeliveredAwaitingEcho
                    )
                {
                    confirmed_sending = true;
                }
                !confirmed
            });
            if confirmed_sending {
                for entry in outbox.iter_mut() {
                    if matches!(entry.state, LocalDeliveryState::QueuedBehindActive) {
                        entry.queue_as_follow_up = true;
                    }
                }
            }
            outbox.len() != before
        };
        if let Some(state) = self.states.get_mut(key) {
            retain(&mut state.outbox)
        } else if let Some(seeded) = self.seed_outbox.get_mut(key) {
            let changed = retain(seeded);
            if seeded.is_empty() {
                self.seed_outbox.remove(key);
            }
            changed
        } else {
            false
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn seed_local_message(
        &mut self,
        key: &SessionKey,
        service: ServiceId,
        client_message_id: String,
        text: String,
        images: Vec<PromptImage>,
        handle: RequestHandle<CommandResult>,
        receipt: crate::controller::lifecycle::creation::FirstPromptReceipt,
    ) -> Result<(), String> {
        let entry = OutboxEntry {
            id: client_message_id.clone(),
            wire_client_message_id: client_message_id,
            key: key.clone(),
            service,
            generation: None,
            text,
            images,
            files: Vec::new(),
            created_at_ms: now_unix_ms(),
            state: LocalDeliveryState::Sending,
            queue_as_follow_up: false,
            baseline_user_count: 0,
            handle: Some(handle),
            first_prompt_receipt: Some(receipt),
        };
        if let Some(state) = self.states.get_mut(key) {
            state.outbox.push(entry);
        } else {
            self.seed_outbox.entry(key.clone()).or_default().push(entry);
        }
        Ok(())
    }

    pub(crate) fn retry_local_message(
        &mut self,
        backend: &BackendHandle,
        snapshot: &SessionSnapshot,
        key: &SessionKey,
        local_id: &str,
    ) -> Result<(), String> {
        let service = backend.identity();
        if snapshot.key != *key {
            return Err("Session changed before retry".into());
        }
        let state = self
            .states
            .get_mut(key)
            .ok_or("Local draft is not loaded")?;
        let has_active_other = state
            .outbox
            .iter()
            .any(|e| e.id != local_id && e.state.is_active());
        let entry = state
            .outbox
            .iter_mut()
            .find(|e| e.id == local_id)
            .ok_or("Local message is no longer present")?;
        if !entry.state.is_error_terminal() {
            return Err("Message is not in a retryable state".into());
        }
        let was_unknown = matches!(entry.state, LocalDeliveryState::UnknownOutcome(_));
        if let Some(policy) = snapshot
            .settings
            .confirmed_lease
            .as_ref()
            .filter(|lease| {
                lease.service == service
                    && lease.session == *key
                    && Some(lease.generation) == snapshot.generation
            })
            .and(snapshot.settings.session_settings.as_ref())
            .and_then(|facts| facts.input)
        {
            policy
                .validate(&delivery_text(&entry.text, &entry.files), &entry.images)
                .map_err(|error| format!("Input refused: {error:?}"))?;
        }
        if was_unknown {
            // Rotate wire correlation ID so a late echo from the ambiguous first
            // attempt cannot falsely confirm this new manual resend, while keeping
            // `entry.id` unchanged so the bubble `RowId` stays stable.
            entry.wire_client_message_id = next_client_message_id();
        }
        entry.service = service.clone();
        entry.generation = snapshot.generation;
        entry.created_at_ms = now_unix_ms();
        entry.baseline_user_count = count_visible_user_messages(snapshot);
        if has_active_other {
            entry.handle = None;
            entry.state = LocalDeliveryState::QueuedBehindActive;
            return Ok(());
        }
        let command = Command::PromptWithImages {
            session: key.clone(),
            text: delivery_text(&entry.text, &entry.files),
            images: entry.images.clone(),
            mode: PromptMode::Prompt,
            client_message_id: Some(entry.wire_client_message_id.clone()),
        };
        match backend.command(command) {
            Ok(handle) => {
                if handle.id().service != service {
                    entry.handle = None;
                    entry.state = LocalDeliveryState::UnknownOutcome(UiText::from_ref(
                        crate::i18n::SessionsMessage::ComposerForeignRequest,
                    ));
                } else {
                    entry.handle = Some(handle);
                    entry.state = LocalDeliveryState::Sending;
                }
            }
            Err(error) => {
                entry.handle = None;
                entry.state = LocalDeliveryState::Failed(UiText::verbatim(
                    crate::controller::error_copy::user_facing_error_summary(&error),
                ));
            }
        }
        Ok(())
    }

    pub(crate) fn edit_local_message(
        &mut self,
        key: &SessionKey,
        local_id: &str,
    ) -> Result<(), String> {
        let state = self
            .states
            .get_mut(key)
            .ok_or("Local draft is not loaded")?;
        let index = state
            .outbox
            .iter()
            .position(|e| e.id == local_id && e.state.is_error_terminal())
            .ok_or("Message cannot be moved back to the editor")?;
        let entry = state.outbox.remove(index);
        let slot = state.bound.unwrap_or(DraftMode::Prompt);
        let current = state.drafts.draft(slot).to_owned();
        let next_text = join_return(&entry.text, &current);
        state.drafts.set_draft(slot, next_text);
        for image in entry.images {
            let id = state.attachments.allocate();
            state
                .attachments
                .add(&mut state.drafts, slot, id, AttachmentContent::Image(image));
        }
        for file in entry.files {
            let id = state.attachments.allocate();
            state
                .attachments
                .add(&mut state.drafts, slot, id, AttachmentContent::Text(file));
        }
        state.binding = state
            .binding
            .checked_add(1)
            .expect("draft binding exhausted");
        state.restoration = state
            .restoration
            .checked_add(1)
            .expect("draft restoration exhausted");
        state.acknowledged_restoration = state.restoration;
        state.settlement = None;
        state.appends.clear();
        state.feedback = None;
        Ok(())
    }

    pub(crate) fn dismiss_local_message(
        &mut self,
        key: &SessionKey,
        local_id: &str,
    ) -> Result<(), String> {
        let remove_from = |outbox: &mut Vec<OutboxEntry>| -> Result<(), String> {
            let index = outbox
                .iter()
                .position(|e| e.id == local_id && e.state.is_error_terminal())
                .ok_or("Message cannot be dismissed while sending")?;
            outbox.remove(index);
            Ok(())
        };
        if let Some(state) = self.states.get_mut(key) {
            remove_from(&mut state.outbox)
        } else if let Some(seeded) = self.seed_outbox.get_mut(key) {
            let res = remove_from(seeded);
            if seeded.is_empty() {
                self.seed_outbox.remove(key);
            }
            res
        } else {
            Err("Local message is no longer present".into())
        }
    }

    pub(crate) fn advance_queued_outbox(
        &mut self,
        backend: &BackendHandle,
        snapshot: &SessionSnapshot,
    ) -> bool {
        let key = &snapshot.key;
        let Some(state) = self.states.get_mut(key) else {
            return false;
        };
        if state
            .outbox
            .iter()
            .any(|e| matches!(e.state, LocalDeliveryState::Sending))
        {
            return false;
        }
        let predecessor_delivered = state
            .outbox
            .iter()
            .any(|e| matches!(e.state, LocalDeliveryState::DeliveredAwaitingEcho));
        let Some(index) = state
            .outbox
            .iter()
            .position(|e| matches!(e.state, LocalDeliveryState::QueuedBehindActive))
        else {
            return false;
        };
        let queue_as_follow_up = state.outbox[index].queue_as_follow_up;
        let service = backend.identity();
        let active_turn = !matches!(
            snapshot.runtime,
            morino_domain::RuntimeState::Idle
                | morino_domain::RuntimeState::Dormant
                | morino_domain::RuntimeState::Crashed { .. }
        );
        let supports_follow_up = snapshot
            .input_capabilities
            .is_some_and(|caps| caps.queue_follow_up);
        if supports_follow_up && (active_turn || predecessor_delivered || queue_as_follow_up) {
            if state.send.is_some() {
                return false;
            }
            let entry = state.outbox.remove(index);
            let command = Command::PromptWithImages {
                session: key.clone(),
                text: delivery_text(&entry.text, &entry.files),
                images: entry.images.clone(),
                mode: PromptMode::FollowUp,
                client_message_id: None,
            };
            match backend.command(command) {
                Ok(handle) => {
                    let intent = SendIntent {
                        submission: state.submission,
                        key: entry.key,
                        service,
                        generation: snapshot.generation,
                        incarnation: snapshot.opening.as_ref().map(|o| o.incarnation),
                        slot: DraftMode::FollowUp,
                        mode: PromptMode::FollowUp,
                        text: entry.text,
                        images: entry.images,
                        files: entry.files,
                        occurrences: Vec::new(),
                        binding: state.binding,
                        restoration: state.restoration,
                        durable_revision: 0,
                        client_message_id: None,
                    };
                    state.send = Some(PendingSend {
                        handle,
                        intent,
                        compact: false,
                        terminal: false,
                    });
                }
                Err(error) => {
                    let mut failed = entry;
                    failed.state = LocalDeliveryState::Failed(UiText::verbatim(
                        crate::controller::error_copy::user_facing_error_summary(&error),
                    ));
                    state.outbox.insert(index, failed);
                }
            }
            return true;
        }
        if active_turn {
            return false;
        }
        let entry = &mut state.outbox[index];
        entry.service = service.clone();
        entry.generation = snapshot.generation;
        entry.created_at_ms = now_unix_ms();
        entry.baseline_user_count = count_visible_user_messages(snapshot);
        let command = Command::PromptWithImages {
            session: key.clone(),
            text: delivery_text(&entry.text, &entry.files),
            images: entry.images.clone(),
            mode: PromptMode::Prompt,
            client_message_id: Some(entry.wire_client_message_id.clone()),
        };
        match backend.command(command) {
            Ok(handle) => {
                if handle.id().service != service {
                    entry.state = LocalDeliveryState::UnknownOutcome(UiText::from_ref(
                        crate::i18n::SessionsMessage::ComposerForeignRequest,
                    ));
                    entry.handle = None;
                } else {
                    entry.handle = Some(handle);
                    entry.state = LocalDeliveryState::Sending;
                }
            }
            Err(error) => {
                entry.handle = None;
                entry.state = LocalDeliveryState::Failed(UiText::verbatim(
                    crate::controller::error_copy::user_facing_error_summary(&error),
                ));
            }
        }
        true
    }

    /// Poll all retained originals even after navigation or disconnect. No replay.
    pub(crate) fn tick(&mut self) -> Vec<SessionKey> {
        let now = Instant::now();
        let mut changed = Vec::new();
        for (key, state) in &mut self.states {
            let mut dirty = state.poll_imports();
            dirty |= state.poll_open(key);
            dirty |= state.poll_send();
            dirty |= state.poll_outbox();
            dirty |= state.poll_disk(key, now);
            if dirty {
                changed.push(key.clone());
            }
        }
        for (key, entries) in &mut self.seed_outbox {
            let mut dirty = false;
            for entry in entries.iter_mut() {
                dirty |= poll_outbox_entry(entry, &mut 0, &mut None);
            }
            if dirty && !changed.contains(key) {
                changed.push(key.clone());
            }
        }
        changed
    }

    pub(crate) fn is_settled(&self) -> bool {
        self.seed_outbox
            .values()
            .all(|entries| entries.iter().all(|e| !e.state.is_active()))
            && self.states.values().all(|state| {
                state.settled()
                    && state.imports.is_empty()
                    && state.send.is_none()
                    && state.outbox.iter().all(|e| !e.state.is_active())
                    && state.opening.is_empty()
            })
    }

    pub(crate) fn acknowledge_submission(&mut self, key: &SessionKey, submission: u64) {
        if let Some(state) = self.states.get_mut(key) {
            state.submission = state.submission.max(submission);
        }
    }

    pub(crate) fn feedback(&mut self, key: &SessionKey, message: impl Into<UiText>) {
        if let Some(state) = self.states.get_mut(key) {
            state.feedback = Some(message.into());
        }
    }
}

fn delivery(snapshot: &SessionSnapshot, requested: DraftMode, blocked: bool) -> SessionDelivery {
    let settings = &snapshot.settings;
    let blocked = blocked
        || snapshot.transition_prepared
        || settings.operation.is_some()
        || settings.failure.as_ref().is_some_and(|failure| {
            matches!(
                failure.code,
                ErrorCode::SynchronizationFailed | ErrorCode::UnknownOutcome
            )
        });
    session_delivery(
        &snapshot.runtime,
        requested,
        snapshot.input_capabilities,
        snapshot.queue_state.is_some()
            && snapshot
                .queue
                .iter()
                .any(|item| item.mode == PromptMode::FollowUp),
        blocked,
    )
}
impl DraftState {
    fn poll_imports(&mut self) -> bool {
        let mut changed = false;
        let mut retained = Vec::new();
        let mut waiting = false;
        for mut job in std::mem::take(&mut self.imports) {
            if waiting {
                retained.push(job);
                continue;
            }
            let Some(receiver) = &job.receiver else {
                retained.push(job);
                continue;
            };
            let result = match receiver.try_recv() {
                Ok(result) => result,
                Err(TryRecvError::Empty) => {
                    waiting = true;
                    retained.push(job);
                    continue;
                }
                Err(_) => Err(UiText::from_ref(
                    crate::i18n::SessionsMessage::ComposerAttachmentReaderStopped,
                )),
            };
            changed = true;
            job.receiver = None;
            match result {
                Ok(content) => {
                    let used = self
                        .drafts
                        .draft_images(job.slot)
                        .iter()
                        .map(|image| image.data.len())
                        .sum::<usize>()
                        + self
                            .drafts
                            .draft_files(job.slot)
                            .iter()
                            .map(|file| file.text.len())
                            .sum::<usize>();
                    let bytes = match &content {
                        AttachmentContent::Image(image) => image.data.len(),
                        AttachmentContent::Text(file) => file.text.len(),
                        _ => 0,
                    };
                    let mut images = self.drafts.draft_images(job.slot).to_vec();
                    let mut files = self.drafts.draft_files(job.slot).to_vec();
                    match &content {
                        AttachmentContent::Image(image) => images.push(image.clone()),
                        AttachmentContent::Text(file) => files.push(file.clone()),
                        _ => {}
                    }
                    let text = delivery_text(self.drafts.draft(job.slot), &files);
                    let policy_error = if let Some(policy) = job.policy {
                        policy.validate(&text, &images).err().map(|error| {
                            UiText::from_ref(
                                crate::i18n::SessionsMessage::ComposerAttachmentInputRefused,
                            )
                            .with_arg("reason", UiValue::Text(format!("{error:?}")))
                        })
                    } else if job.discovery_required
                        && matches!(content, AttachmentContent::Image(_))
                    {
                        Some(UiText::from_ref(
                            crate::i18n::SessionsMessage::ComposerAttachmentCapabilitiesUnknown,
                        ))
                    } else {
                        None
                    };
                    if let Some(error) = policy_error {
                        job.error = Some(error);
                        retained.push(job);
                    } else if used.saturating_add(bytes) > attachment_draft::MAX_BYTES {
                        job.error = Some(UiText::from_ref(
                            crate::i18n::SessionsMessage::ComposerAttachmentDraftLimit,
                        ));
                        retained.push(job);
                    } else {
                        self.attachments
                            .add(&mut self.drafts, job.slot, job.id, content);
                    }
                }
                Err(error) => {
                    job.error = Some(error);
                    retained.push(job);
                }
            }
        }
        self.imports = retained;
        changed
    }
    fn fence_context(&mut self, snapshot: &SessionSnapshot, service: Option<&ServiceId>) -> bool {
        let context = service.map(|service| {
            (
                service.clone(),
                snapshot.generation,
                snapshot.opening.as_ref().map(|opening| opening.incarnation),
            )
        });
        if context.is_none() || self.context == context {
            return false;
        }
        // Observation authority and local draft custody are distinct. A new
        // service/generation/incarnation fences runtime actions, not already
        // captured native edits. Keep their binding and exact append provenance
        // until the normal local slot/revision acknowledgment settles them.
        self.context = context;
        true
    }

    fn apply_edit(
        &mut self,
        slot: DraftMode,
        binding: u64,
        restoration: u64,
        mut text: String,
    ) -> Result<(), String> {
        if binding == self.binding && self.bound.is_none_or(|bound| bound == slot) {
            if restoration < self.acknowledged_restoration || restoration > self.restoration {
                return Err("Editor restoration revision is stale; edit retained without overwriting recovered work".into());
            }
            for append in &self.appends {
                if append.revision > restoration {
                    text = replay_captions(text, &append.captions);
                }
            }
            self.drafts.set_draft(slot, text);
            if let Some(settlement) = &mut self.settlement {
                // Any edit on the new binding owns Prompt now, even if its
                // caption happens to equal the previous rendering.
                settlement.source_editable = false;
            }
            return Ok(());
        }
        if let Some(settlement) = &mut self.settlement
            && binding == settlement.source_binding
            && slot == settlement.source_slot
        {
            // Binding/revision identifies owners. Reapply their join semantics
            // to the latest visible caption, never a separator from old text.
            if restoration < settlement.source_acknowledged
                || restoration > settlement.source_restoration
            {
                return Err("Stale source restoration revision; edit retained".into());
            }
            for append in &settlement.source_appends {
                if append.revision > restoration {
                    text = replay_captions(text, &append.captions);
                }
            }
            if !settlement.source_editable {
                return Err(
                    "Prompt changed after slot settlement; stale binding edit retained".into(),
                );
            }
            text = join_return(&text, &settlement.previous_prompt);
            for append in &self.appends {
                text = replay_captions(text, &append.captions);
            }
            self.drafts.set_draft(DraftMode::Prompt, text);
            return Ok(());
        }
        Err("Editor binding changed; stale session/slot edit was not applied".into())
    }

    fn stage_recovery(
        &mut self,
        key: &QueueRecoveryKey,
        payloads: &[QueuePayload],
        idle: bool,
        late: bool,
    ) -> bool {
        self.stage_import(key, payloads, idle, late, false)
    }

    fn stage_import(
        &mut self,
        key: &QueueRecoveryKey,
        payloads: &[QueuePayload],
        idle: bool,
        late: bool,
        receipt: bool,
    ) -> bool {
        if (if receipt {
            &self.receipt_imported
        } else {
            &self.imported
        })
        .contains(key)
        {
            return false;
        }
        if self.appends.len() >= 32 {
            return false;
        }
        let slot = self.bound.unwrap_or(DraftMode::Prompt);
        let captions = recovery_captions(payloads, idle, late, slot);
        if late {
            append_recovery(&mut self.drafts, payloads, idle, true);
        } else {
            append_control_clear(&mut self.drafts, payloads, idle);
        }
        for target in [DraftMode::Prompt, DraftMode::Steer, DraftMode::FollowUp] {
            let added = self.drafts.draft_images(target).len() - self.attachments.ids(target).len();
            self.attachments.append(target, added);
        }
        self.restoration = self
            .restoration
            .checked_add(1)
            .expect("draft restoration exhausted");
        self.appends.push(Append {
            revision: self.restoration,
            captions,
        });
        if receipt {
            self.receipt_imported.push(key.clone());
        } else {
            self.imported.push(key.clone());
            self.claimed_imported.push(key.clone());
        }
        self.staged.push_back(
            SessionDraft::new(0, self.drafts.clone(), self.imported.clone())
                .with_receipt_imports(self.receipt_imported.clone())
                .with_claimed_imports(self.claimed_imported.clone()),
        );
        true
    }

    fn poll_open(&mut self, key: &SessionKey) -> bool {
        let mut changed = false;
        for (service, handle) in std::mem::take(&mut self.opening) {
            let result = match handle.try_poll() {
                Ok(RequestPoll::Pending) => {
                    self.opening.push((service, handle));
                    continue;
                }
                Err(error) if error.code == ErrorCode::Busy => {
                    self.opening.push((service, handle));
                    continue;
                }
                Ok(RequestPoll::Ready(result)) => result,
                Err(error) => Err(error),
            };
            changed = true;
            // An old connection's Open remains an original observer, but cannot
            // satisfy or overwrite the newest service's opening result.
            if self.focus_service.as_ref() != Some(&service) {
                continue;
            }
            match result {
                Ok(CommandResult::SessionOpened(opened))
                    if &opened == key && handle.id().service == service =>
                {
                    self.opened = Some(service);
                }
                Ok(_) => {
                    self.feedback = Some(UiText::from_ref(
                        crate::i18n::SessionsMessage::ComposerOpeningUnexpected,
                    ))
                }
                Err(error) => {
                    self.feedback = Some(
                        UiText::from_ref(crate::i18n::SessionsMessage::ComposerOpeningRefused)
                            .with_arg(
                                "reason",
                                UiValue::Text(
                                    crate::controller::error_copy::user_facing_error_summary(
                                        &error,
                                    ),
                                ),
                            ),
                    )
                }
            }
        }
        changed
    }

    fn settled(&self) -> bool {
        self.pending.is_none()
            && self.transaction.is_none()
            && self.staged.is_empty()
            && !self.fatal
            && self.document.as_ref().is_some_and(|document| {
                document.drafts() == &self.drafts
                    && document.imported() == self.imported.as_slice()
                    && document.receipt_imported() == self.receipt_imported.as_slice()
                    && document.claimed_imported() == self.claimed_imported.as_slice()
            })
    }

    fn clear_sent_draft(&mut self, intent: &SendIntent) {
        // Caption and occurrence custody settle independently: later text and
        // newly appended equal images are not the accepted submission.
        if self.drafts.draft(intent.slot) == intent.text {
            self.drafts.set_draft(intent.slot, String::new());
        }
        for occurrence in &intent.occurrences {
            self.attachments
                .remove(&mut self.drafts, intent.slot, *occurrence);
        }
    }

    fn accept_sent(&mut self, intent: &SendIntent) {
        self.confirmed_sends = self.confirmed_sends.wrapping_add(1);
        self.clear_sent_draft(intent);
    }

    fn record_confirmed_send(&mut self, intent: &SendIntent) {
        self.last_confirmed_send = Some(ConfirmedSend {
            sequence: self.confirmed_sends,
            text: intent.text.clone(),
            image_count: intent.images.len() + intent.files.len(),
            mode: intent.mode,
        });
    }

    fn mark_queued_for_follow_up(&mut self) {
        for entry in &mut self.outbox {
            if matches!(entry.state, LocalDeliveryState::QueuedBehindActive) {
                entry.queue_as_follow_up = true;
            }
        }
    }

    fn poll_outbox(&mut self) -> bool {
        let mut changed = false;
        let mut delivered_any = false;
        for entry in &mut self.outbox {
            let was_sending = matches!(entry.state, LocalDeliveryState::Sending);
            let entry_changed = poll_outbox_entry(
                entry,
                &mut self.confirmed_sends,
                &mut self.last_confirmed_send,
            );
            if entry_changed
                && was_sending
                && matches!(entry.state, LocalDeliveryState::DeliveredAwaitingEcho)
            {
                delivered_any = true;
            }
            changed |= entry_changed;
        }
        if delivered_any {
            self.mark_queued_for_follow_up();
        }
        changed
    }

    fn poll_send(&mut self) -> bool {
        let Some(pending) = &self.send else {
            return false;
        };
        if pending.terminal {
            return false;
        }
        let result = match pending.handle.try_poll() {
            Ok(RequestPoll::Pending) => return false,
            Err(error) if error.code == ErrorCode::Busy => return false,
            Ok(RequestPoll::Ready(result)) => result,
            Err(error) => {
                let message =
                    UiText::from_ref(crate::i18n::SessionsMessage::ComposerReceiptUnreadable)
                        .with_arg(
                            "reason",
                            UiValue::Text(
                                crate::controller::error_copy::user_facing_error_summary(&error),
                            ),
                        );
                let changed = !self.uncertain || self.feedback.as_ref() != Some(&message);
                self.uncertain = true;
                self.feedback = Some(message);
                return changed; // Preserve the original observer; never submit a replacement.
            }
        };
        let mut pending = self.send.take().expect("polled original");
        match result {
            Ok(CommandResult::Applied { revision: 0 })
                if pending.compact && pending.handle.id().service == pending.intent.service =>
            {
                self.accept_sent(&pending.intent);
                self.feedback = None;
            }
            Ok(CommandResult::Delivered(receipt))
                if !pending.compact
                    && receipt.request == *pending.handle.id()
                    && pending.handle.id().service == pending.intent.service
                    && receipt.lease.service == pending.intent.service
                    && receipt.lease.session == pending.intent.key
                    && receipt.lease.generation != 0
                    && pending
                        .intent
                        .generation
                        .is_none_or(|generation| generation == receipt.lease.generation) =>
            {
                self.accept_sent(&pending.intent);
                self.record_confirmed_send(&pending.intent);
                self.feedback = None;
            }
            Ok(_) => {
                self.uncertain = true;
                self.feedback = Some(UiText::from_ref(
                    crate::i18n::SessionsMessage::ComposerReceiptUnexpected,
                ));
                pending.terminal = true;
                self.send = Some(pending);
            }
            Err(error) => {
                // Remote success-receipt identity conversion also yields
                // InvalidInput; this seam cannot prove a definitive refusal.
                self.uncertain |= matches!(
                    error.code,
                    ErrorCode::UnknownOutcome
                        | ErrorCode::InvalidInput
                        | ErrorCode::Closed
                        | ErrorCode::SynchronizationFailed
                        | ErrorCode::WorkerFailed
                );
                self.feedback = Some(if self.uncertain {
                    UiText::from_ref(crate::i18n::SessionsMessage::ComposerDeliveryUnknown)
                        .with_arg(
                            "reason",
                            UiValue::Text(
                                crate::controller::error_copy::user_facing_error_summary(&error),
                            ),
                        )
                } else {
                    UiText::from_ref(crate::i18n::SessionsMessage::ComposerDeliveryRefused)
                        .with_arg(
                            "reason",
                            UiValue::Text(
                                crate::controller::error_copy::user_facing_error_summary(&error),
                            ),
                        )
                });
                if self.uncertain {
                    pending.terminal = true;
                    self.send = Some(pending);
                }
            }
        }
        true
    }

    fn poll_disk(&mut self, key: &SessionKey, now: Instant) -> bool {
        let mut changed = false;
        if let Some(pending) = &self.pending {
            let result = match pending.handle.try_poll() {
                Ok(RequestPoll::Pending) => return false,
                Err(error) if error.code == ErrorCode::Busy => return false,
                Ok(RequestPoll::Ready(result)) => result,
                Err(error) => {
                    let message = UiText::from_ref(
                        crate::i18n::SessionsMessage::ComposerDraftReceiptUnreadable,
                    )
                    .with_arg(
                        "reason",
                        UiValue::Text(crate::controller::error_copy::user_facing_error_summary(
                            &error,
                        )),
                    );
                    let changed = self.disk_error.as_ref() != Some(&message);
                    self.disk_error = Some(message);
                    return changed;
                }
            };
            let commit = self.pending.take().expect("polled disk request").commit;
            match result {
                Ok(document) => {
                    if commit
                        && self.transaction.as_ref().is_some_and(|transaction| {
                            transaction.drafts() != document.drafts()
                                || transaction
                                    .imported()
                                    .iter()
                                    .any(|key| !document.imported().contains(key))
                                || transaction
                                    .receipt_imported()
                                    .iter()
                                    .any(|key| !document.receipt_imported().contains(key))
                                || transaction
                                    .claimed_imported()
                                    .iter()
                                    .any(|key| !document.claimed_imported().contains(key))
                        })
                    {
                        self.fatal = true;
                        self.feedback = Some(UiText::from_ref(
                            crate::i18n::SessionsMessage::ComposerPayloadMismatch,
                        ));
                    } else {
                        if !commit {
                            self.drafts = document.drafts().clone();
                            self.attachments.hydrate(&self.drafts);
                            self.imported = document.imported().to_vec();
                            self.receipt_imported = document.receipt_imported().to_vec();
                            self.claimed_imported = document.claimed_imported().to_vec();
                        }
                        for proof in document.imported() {
                            if !self.imported.contains(proof) {
                                self.imported.push(proof.clone());
                            }
                        }
                        for proof in document.receipt_imported() {
                            if !self.receipt_imported.contains(proof) {
                                self.receipt_imported.push(proof.clone());
                            }
                        }
                        for proof in document.claimed_imported() {
                            if !self.claimed_imported.contains(proof) {
                                self.claimed_imported.push(proof.clone());
                            }
                        }
                        self.document = Some(document);
                        self.transaction = None;
                        self.failures = 0;
                        self.disk_error = None;
                    }
                }
                Err(error) => self.disk_failure(error, now),
            }
            changed = true;
        }
        if self.fatal || self.pending.is_some() || now < self.retry {
            return changed;
        }
        let operation = if let Some(document) = &self.document {
            if self.transaction.is_none()
                && let Some(staged) = self.staged.pop_front()
            {
                let mut proofs = staged.imported().to_vec();
                for proof in document.imported() {
                    if !proofs.contains(proof) {
                        proofs.push(proof.clone());
                    }
                }
                let mut receipt_proofs = staged.receipt_imported().to_vec();
                for proof in document.receipt_imported() {
                    if !receipt_proofs.contains(proof) {
                        receipt_proofs.push(proof.clone());
                    }
                }
                let mut claimed_proofs = staged.claimed_imported().to_vec();
                for proof in document.claimed_imported() {
                    if !claimed_proofs.contains(proof) {
                        claimed_proofs.push(proof.clone());
                    }
                }
                self.transaction = Some(
                    SessionDraft::new(document.revision(), staged.drafts().clone(), proofs)
                        .with_receipt_imports(receipt_proofs)
                        .with_claimed_imports(claimed_proofs),
                );
            }
            if self.transaction.is_none()
                && (document.drafts() != &self.drafts
                    || document.imported() != self.imported.as_slice()
                    || document.receipt_imported() != self.receipt_imported.as_slice()
                    || document.claimed_imported() != self.claimed_imported.as_slice())
            {
                self.transaction = Some(
                    SessionDraft::new(
                        document.revision(),
                        self.drafts.clone(),
                        self.imported.clone(),
                    )
                    .with_receipt_imports(self.receipt_imported.clone())
                    .with_claimed_imports(self.claimed_imported.clone()),
                );
            }
            let Some(transaction) = &self.transaction else {
                return changed;
            };
            self.port
                .commit_document(key.clone(), transaction.clone())
                .map(|handle| PendingDisk {
                    handle,
                    commit: true,
                })
        } else {
            self.port.load(key.clone()).map(|handle| PendingDisk {
                handle,
                commit: false,
            })
        };
        match operation {
            Ok(pending) => self.pending = Some(pending),
            Err(error) => self.disk_failure(error, now),
        }
        true
    }

    fn disk_failure(&mut self, error: BackendError, now: Instant) {
        self.fatal = matches!(
            error.code,
            ErrorCode::StaleRevision | ErrorCode::InvalidInput | ErrorCode::Unsupported
        );
        self.failures = self.failures.saturating_add(1);
        self.retry = now + Duration::from_millis(100 << self.failures.min(5));
        self.disk_error = Some(
            UiText::from_ref(crate::i18n::SessionsMessage::ComposerSaveBlocked).with_arg(
                "reason",
                UiValue::Text(crate::controller::error_copy::user_facing_error_summary(
                    &error,
                )),
            ),
        );
        // Keep the exact immutable transaction across an uncertain write error.
    }
}

fn count_visible_user_messages(snapshot: &SessionSnapshot) -> usize {
    use morino_domain::{
        TimelineItem,
        session::message::{MessageRole, MessageVisibility},
    };
    snapshot
        .conversation
        .timeline
        .iter()
        .filter(|item| match item {
            TimelineItem::Message(m) | TimelineItem::HistoryMessage(m) => {
                m.role == MessageRole::User && m.visibility == MessageVisibility::Visible
            }
            _ => false,
        })
        .count()
}

fn poll_outbox_entry(
    entry: &mut OutboxEntry,
    confirmed_sends: &mut u64,
    last_confirmed_send: &mut Option<ConfirmedSend>,
) -> bool {
    if !matches!(entry.state, LocalDeliveryState::Sending) {
        return false;
    }
    let Some(handle) = &entry.handle else {
        return false;
    };
    let result = match handle.try_poll() {
        Ok(RequestPoll::Pending) => return false,
        Err(error) if error.code == ErrorCode::Busy => return false,
        Ok(RequestPoll::Ready(result)) => result,
        Err(error) => {
            entry.handle = None;
            entry.state = LocalDeliveryState::UnknownOutcome(
                UiText::from_ref(crate::i18n::SessionsMessage::ComposerReceiptUnreadable).with_arg(
                    "reason",
                    UiValue::Text(crate::controller::error_copy::user_facing_error_summary(
                        &error,
                    )),
                ),
            );
            if let Some(receipt) = entry.first_prompt_receipt.take() {
                *receipt.lock().unwrap_or_else(|e| e.into_inner()) = Some(false);
            }
            return true;
        }
    };
    let handle = entry.handle.take().expect("polled outbox handle");
    match result {
        Ok(CommandResult::Delivered(receipt))
            if receipt.request == *handle.id()
                && handle.id().service == entry.service
                && receipt.lease.service == entry.service
                && receipt.lease.session == entry.key
                && receipt.lease.generation != 0
                && entry
                    .generation
                    .is_none_or(|generation| generation == receipt.lease.generation) =>
        {
            entry.state = LocalDeliveryState::DeliveredAwaitingEcho;
            *confirmed_sends = confirmed_sends.wrapping_add(1);
            *last_confirmed_send = Some(ConfirmedSend {
                sequence: *confirmed_sends,
                text: entry.text.clone(),
                image_count: entry.images.len() + entry.files.len(),
                mode: PromptMode::Prompt,
            });
            if let Some(first_receipt) = entry.first_prompt_receipt.take() {
                *first_receipt.lock().unwrap_or_else(|e| e.into_inner()) = Some(true);
            }
        }
        Ok(_) => {
            entry.state = LocalDeliveryState::UnknownOutcome(UiText::from_ref(
                crate::i18n::SessionsMessage::ComposerReceiptUnexpected,
            ));
            if let Some(first_receipt) = entry.first_prompt_receipt.take() {
                *first_receipt.lock().unwrap_or_else(|e| e.into_inner()) = Some(false);
            }
        }
        Err(error) => {
            let unknown = matches!(
                error.code,
                ErrorCode::UnknownOutcome
                    | ErrorCode::InvalidInput
                    | ErrorCode::Closed
                    | ErrorCode::SynchronizationFailed
                    | ErrorCode::WorkerFailed
            );
            let reason = UiValue::Text(crate::controller::error_copy::user_facing_error_summary(
                &error,
            ));
            entry.state = if unknown {
                LocalDeliveryState::UnknownOutcome(
                    UiText::from_ref(crate::i18n::SessionsMessage::ComposerDeliveryUnknown)
                        .with_arg("reason", reason),
                )
            } else {
                LocalDeliveryState::Failed(
                    UiText::from_ref(crate::i18n::SessionsMessage::ComposerDeliveryRefused)
                        .with_arg("reason", reason),
                )
            };
            if let Some(first_receipt) = entry.first_prompt_receipt.take() {
                *first_receipt.lock().unwrap_or_else(|e| e.into_inner()) = Some(false);
            }
        }
    }
    true
}

fn join_return(current: &str, returned: &str) -> String {
    match (current.is_empty(), returned.is_empty()) {
        (true, _) => returned.to_owned(),
        (_, true) => current.to_owned(),
        _ => format!("{current}\n\n{returned}"),
    }
}

fn replay_captions(mut current: String, captions: &[CaptionAppend]) -> String {
    for caption in captions {
        current = caption.apply(&current);
    }
    current
}

fn recovery_captions(
    payloads: &[QueuePayload],
    idle: bool,
    late: bool,
    slot: DraftMode,
) -> Vec<CaptionAppend> {
    let batch: Vec<_> = payloads
        .iter()
        .filter(|payload| {
            let target = if idle || payload.mode == PromptMode::Prompt {
                DraftMode::Prompt
            } else if payload.mode == PromptMode::Steer {
                DraftMode::Steer
            } else {
                DraftMode::FollowUp
            };
            target == slot
        })
        .collect();
    if late {
        if batch.is_empty() {
            Vec::new()
        } else {
            vec![CaptionAppend::LateBatch(
                batch
                    .iter()
                    .map(|payload| payload.text.as_str())
                    .collect::<Vec<_>>()
                    .join("\n\n"),
            )]
        }
    } else {
        batch
            .iter()
            .map(|payload| CaptionAppend::ControlClear(payload.text.clone()))
            .collect()
    }
}

fn append_recovery(
    drafts: &mut ConversationDrafts,
    payloads: &[QueuePayload],
    idle: bool,
    late: bool,
) {
    for (mode, slot) in [
        (PromptMode::Prompt, DraftMode::Prompt),
        (PromptMode::Steer, DraftMode::Steer),
        (PromptMode::FollowUp, DraftMode::FollowUp),
    ] {
        let batch: Vec<_> = payloads
            .iter()
            .filter(|payload| {
                if idle {
                    slot == DraftMode::Prompt
                } else {
                    payload.mode == mode
                }
            })
            .collect();
        if batch.is_empty() {
            continue;
        }
        let returned = batch
            .iter()
            .map(|p| p.text.as_str())
            .collect::<Vec<_>>()
            .join("\n\n");
        let current = drafts.draft(slot);
        let text = if late && !current.is_empty() {
            format!("{current}\n\n{returned}")
        } else {
            join_return(current, &returned)
        };
        let mut images = drafts.draft_images(slot).to_vec();
        images.extend(batch.iter().flat_map(|payload| payload.images.clone()));
        drafts.set_draft(slot, text);
        drafts.set_draft_images(slot, images);
    }
}

// Ordinary Stop restores each queue lane in the original order. Unlike late
// exact-batch import, an empty joined caption does not add a separator.
fn append_control_clear(drafts: &mut ConversationDrafts, payloads: &[QueuePayload], idle: bool) {
    for payload in payloads {
        let slot = if idle || payload.mode == PromptMode::Prompt {
            DraftMode::Prompt
        } else if payload.mode == PromptMode::Steer {
            DraftMode::Steer
        } else {
            DraftMode::FollowUp
        };
        let text = join_return(drafts.draft(slot), &payload.text);
        let mut images = drafts.draft_images(slot).to_vec();
        images.extend(payload.images.clone());
        drafts.set_draft(slot, text);
        drafts.set_draft_images(slot, images);
    }
}

fn settle_visible_queue(drafts: &mut ConversationDrafts, source: DraftMode) {
    let text = drafts.draft(source).to_owned();
    let images = drafts.draft_images(source).to_vec();
    let mut files = drafts.draft_files(source).to_vec();
    files.extend_from_slice(drafts.draft_files(DraftMode::Prompt));
    drafts.set_draft_files(DraftMode::Prompt, files);
    drafts.set_draft_files(source, Vec::new());
    let prompt = drafts.draft(DraftMode::Prompt).to_owned();
    let mut combined = images.clone();
    combined.extend_from_slice(drafts.draft_images(DraftMode::Prompt));
    drafts.set_draft(DraftMode::Prompt, join_return(&text, &prompt));
    drafts.set_draft_images(DraftMode::Prompt, combined);
    drafts.replace_if_matches(source, &text, &images, String::new(), Vec::new());
}

#[cfg(any(test, feature = "test-support"))]
pub fn test_snapshot(key: &SessionKey) -> SessionSnapshot {
    SessionSnapshot {
        key: key.clone(),
        summary: morino_domain::SessionSummary {
            id: key.session.clone(),
            session_file: None,
            workspace_root: Default::default(),
            name: None,
            name_display: None,
            first_message: None,
            last_activity: 0,
            runtime_state: morino_domain::RuntimeState::Idle,
            unread_activity: false,
        },
        opening: Some(morino_api::snapshots::OpeningSnapshot {
            incarnation: 1,
            history_loading: false,
            history_error: None,
            source_revision: 0,
        }),
        generation: Some(1),
        input_capabilities: None,
        permissions: Vec::new(),
        permission_timeout: None,
        commands: None,
        transition_prepared: false,
        extension_request_version: None,
        editor_text: None,
        revision: 1,
        reading_window: None,
        read_state: Default::default(),
        transcript: Default::default(),
        conversation: morino_domain::ConversationSnapshot::from(
            &morino_domain::ConversationState::default(),
        ),
        settings: Default::default(),
        runtime: morino_domain::RuntimeState::Idle,
        queue: Vec::new(),
        queue_state: None,
    }
}

#[cfg(test)]
mod tests {
    use std::{
        num::{NonZeroU64, NonZeroUsize},
        sync::{Mutex, atomic::AtomicUsize},
    };

    use morino_api::{
        BackendId, QueueRecoveryKey, RequestId, WorkspaceKey,
        commands::QueuePayload,
        requests::{RequestQueue, RequestReceiver},
        snapshots::{EditorTextObservation, InputCapabilities},
    };
    use morino_domain::{SessionId, session::PromptImage, workspace::WorkspaceId};

    use super::*;

    fn image() -> PromptImage {
        PromptImage {
            mime_type: "image/png".into(),
            data: "exact-bytes".into(),
            display_name: Some("same".into()),
        }
    }
    fn payload(mode: PromptMode, text: &str, count: usize) -> QueuePayload {
        QueuePayload {
            mode,
            text: text.into(),
            images: vec![image(); count],
        }
    }

    #[test]
    fn dropping_a_view_preserves_controller_draft_and_occurrences() {
        let (key, mut state, _receiver) = local_state();
        let file = PromptFile {
            name: "same.txt".into(),
            text: Arc::from("same bytes"),
        };
        state.bound = Some(DraftMode::Prompt);
        state.drafts.prompt = "retained prompt".into();
        state.drafts.steer = "retained steer".into();
        state.drafts.follow_up = "retained follow-up".into();
        state.drafts.prompt_files = vec![file.clone(), file.clone()];
        state.attachments.hydrate(&state.drafts);
        let mut composers = Composers::without_persistence();
        composers.states.insert(key.clone(), state);
        let snapshot = test_snapshot(&key);

        let first = composers.view(&snapshot, None);
        let occurrences: Vec<_> = first
            .attachments
            .iter()
            .map(|attachment| attachment.occurrence)
            .collect();
        assert_eq!(occurrences.len(), 2);
        assert_ne!(occurrences[0], occurrences[1]);
        let first_text = first.text.clone();
        let first_files = first.files.clone();
        drop(first); // Dropping a projected view does not release controller custody.

        let second = composers.view(&snapshot, None);
        assert_eq!(second.text, first_text);
        assert_eq!(second.files, first_files);
        assert_eq!(
            second
                .attachments
                .iter()
                .map(|attachment| attachment.occurrence)
                .collect::<Vec<_>>(),
            occurrences,
            "reprojecting a view reuses the existing attachment occurrences"
        );
        let retained = &composers.states[&key];
        assert_eq!(retained.drafts.steer, "retained steer");
        assert_eq!(retained.drafts.follow_up, "retained follow-up");
    }
    #[test]
    fn stop_clear_restores_lanes_in_order_without_caption_or_image_dedup() {
        let mut drafts = ConversationDrafts {
            prompt: "same".into(),
            prompt_images: vec![image()],
            ..Default::default()
        };
        append_control_clear(
            &mut drafts,
            &[
                payload(PromptMode::Steer, "same\n\n", 2),
                payload(PromptMode::FollowUp, "  中文  ", 1),
            ],
            true,
        );
        assert_eq!(drafts.prompt, "same\n\nsame\n\n\n\n  中文  ");
        assert_eq!(drafts.prompt_images, vec![image(); 4]);
        assert!(drafts.steer.is_empty());
    }
    #[test]
    fn late_nonempty_batch_retains_empty_caption_occurrence_but_stop_does_not() {
        let mut drafts = ConversationDrafts {
            prompt: "current".into(),
            ..Default::default()
        };
        let batch = [payload(PromptMode::FollowUp, "", 1)];
        append_control_clear(&mut drafts, &batch, true);
        assert_eq!(drafts.prompt, "current");
        append_recovery(&mut drafts, &batch, true, true);
        assert_eq!(drafts.prompt, "current\n\n");
        assert_eq!(drafts.prompt_images, vec![image(); 2]);
    }
    #[test]
    fn running_restore_keeps_lane_and_idle_adoption_moves_only_visible_source() {
        let mut drafts = ConversationDrafts {
            prompt: "same".into(),
            prompt_images: vec![image()],
            ..Default::default()
        };
        append_control_clear(
            &mut drafts,
            &[
                payload(PromptMode::Steer, "sibling", 1),
                payload(PromptMode::FollowUp, "same", 2),
            ],
            false,
        );
        settle_visible_queue(&mut drafts, DraftMode::FollowUp);
        assert_eq!(drafts.prompt, "same\n\nsame");
        assert_eq!(drafts.prompt_images, vec![image(); 3]);
        assert_eq!(drafts.steer, "sibling");
        assert_eq!(drafts.steer_images, vec![image()]);
        assert!(drafts.follow_up.is_empty() && drafts.follow_up_images.is_empty());
    }
    #[test]
    fn empty_clear_never_erases_unsent_payload() {
        let mut drafts = ConversationDrafts {
            prompt: "  exact  ".into(),
            prompt_images: vec![image()],
            ..Default::default()
        };
        let original = drafts.clone();
        append_control_clear(&mut drafts, &[], true);
        assert_eq!(drafts, original);
    }
    struct MemoryPort {
        queue: RequestQueue<SessionDraft, SessionDraft>,
    }
    impl SessionDraftPersistence for MemoryPort {
        fn commit_document(
            &self,
            _: SessionKey,
            document: SessionDraft,
        ) -> Result<RequestHandle<SessionDraft>, BackendError> {
            self.queue.submit(document)
        }
        fn load(&self, _: SessionKey) -> Result<RequestHandle<SessionDraft>, BackendError> {
            self.queue.submit(SessionDraft::default())
        }
        fn commit(
            &self,
            _: SessionKey,
            revision: u64,
            drafts: ConversationDrafts,
            imported: Vec<QueueRecoveryKey>,
        ) -> Result<RequestHandle<SessionDraft>, BackendError> {
            self.queue
                .submit(SessionDraft::new(revision, drafts, imported))
        }
    }
    pub(super) fn local_state() -> (
        SessionKey,
        DraftState,
        RequestReceiver<SessionDraft, SessionDraft>,
    ) {
        let service = ServiceId {
            backend: BackendId::parse("test").unwrap(),
            epoch: 1,
        };
        let key = SessionKey {
            workspace: WorkspaceKey {
                backend: service.backend.clone(),
                workspace: WorkspaceId::new(),
            },
            session: SessionId::new("test"),
        };
        let (queue, receiver) = RequestQueue::bounded(service, NonZeroUsize::new(16).unwrap());
        let state = DraftState {
            port: Arc::new(MemoryPort { queue }),
            document: Some(SessionDraft::default()),
            drafts: ConversationDrafts::default(),
            attachments: Attachments::default(),
            imports: Vec::new(),
            edit_version: 0,
            submission: 0,
            confirmed_sends: 0,
            last_confirmed_send: None,
            transaction: None,
            staged: VecDeque::new(),
            imported: Vec::new(),
            receipt_imported: Vec::new(),
            claimed_imported: Vec::new(),
            bound: None,
            preferred: DraftMode::FollowUp,
            binding: 1,
            context: None,
            applied_editor_text: None,
            settlement: None,
            restoration: 0,
            acknowledged_restoration: 0,
            appends: Vec::new(),
            pending: None,
            retry: Instant::now(),
            failures: 0,
            fatal: false,
            send: None,
            outbox: Vec::new(),
            opening: Vec::new(),
            focus_service: None,
            opened: None,
            uncertain: false,
            feedback: None,
            disk_error: None,
        };
        (key, state, receiver)
    }

    #[test]
    fn all_drafts_empty_requires_hydration_and_checks_hidden_lanes() {
        assert!(!ComposerView::default().all_drafts_empty);
        let (key, state, _receiver) = local_state();
        let mut composers = Composers::new(move |_| Ok(state.port.clone()));
        let (_, state, _other) = local_state();
        composers.states.insert(key.clone(), state);
        assert!(composers.view(&test_snapshot(&key), None).all_drafts_empty);
        for text in ["hidden", " "] {
            composers.states.get_mut(&key).unwrap().drafts.steer = text.into();
            let view = composers.view(&test_snapshot(&key), None);
            assert!(view.text.is_empty());
            assert!(!view.all_drafts_empty);
        }
        let state = composers.states.get_mut(&key).unwrap();
        state.drafts.steer.clear();
        state.drafts.follow_up_images.push(image());
        assert!(!composers.view(&test_snapshot(&key), None).all_drafts_empty);
        let state = composers.states.get_mut(&key).unwrap();
        state.drafts.follow_up_images.clear();
        state.document = None;
        assert!(!composers.view(&test_snapshot(&key), None).all_drafts_empty);
    }

    #[test]
    fn injected_persistence_opens_lazily_once_and_hydrates_through_original_handle() {
        let (key, state, receiver) = local_state();
        let opened = Arc::new(Mutex::new(Vec::new()));
        let observed = opened.clone();
        let mut composers = Composers::new(move |key| {
            observed.lock().unwrap().push(key.clone());
            Ok(state.port.clone())
        });
        assert!(opened.lock().unwrap().is_empty());
        composers.observe(&key).unwrap();
        composers.observe(&key).unwrap();
        assert_eq!(*opened.lock().unwrap(), vec![key.clone()]);
        assert!(receiver.try_recv().is_err());

        composers.tick();
        let request = receiver.try_recv().unwrap();
        assert!(request.completion.begin_execution().unwrap());
        let drafts = ConversationDrafts {
            prompt: "injected draft 中文".into(),
            ..Default::default()
        };
        request
            .completion
            .complete(Ok(SessionDraft::new(7, drafts, vec![])))
            .unwrap();
        composers.tick();
        let view = composers.view(&test_snapshot(&key), None);
        assert_eq!(view.text, "injected draft 中文");
        assert_eq!(view.durable_revision, Some(7));
        assert!(receiver.try_recv().is_err());
    }

    #[test]
    fn failed_injected_open_leaves_no_draft_and_explicit_observe_can_retry() {
        let (key, state, receiver) = local_state();
        let calls = Arc::new(AtomicUsize::new(0));
        let attempted = calls.clone();
        let mut composers = Composers::new(move |_| {
            if attempted.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                Err(BackendError::new(
                    ErrorCode::UnknownOutcome,
                    "fixture open refused",
                ))
            } else {
                Ok(state.port.clone())
            }
        });
        let error = composers.observe(&key).unwrap_err();
        assert!(error.to_string().contains("fixture open refused"));
        composers.tick();
        assert!(receiver.try_recv().is_err());
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);

        composers.observe(&key).unwrap();
        composers.observe(&key).unwrap();
        composers.tick();
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
        assert!(receiver.try_recv().is_ok());
    }

    fn proof(key: &SessionKey, sequence: u64) -> QueueRecoveryKey {
        let service = ServiceId {
            backend: key.workspace.backend.clone(),
            epoch: 1,
        };
        QueueRecoveryKey {
            operation: RequestId {
                service: service.clone(),
                sequence,
            },
            lease: morino_api::identity::RuntimeLease {
                service,
                session: key.clone(),
                generation: 3,
            },
        }
    }
    #[test]
    fn immutable_imports_commit_fifo_before_newer_live_edits_and_retain_proofs() {
        let (key, mut state, receiver) = local_state();
        let first = proof(&key, 1);
        let second = proof(&key, 2);
        assert!(state.stage_recovery(
            &first,
            &[payload(PromptMode::Steer, "first", 1)],
            true,
            true
        ));
        state.drafts.prompt = "edited".into();
        assert!(state.stage_recovery(
            &second,
            &[payload(PromptMode::FollowUp, "second", 1)],
            true,
            true
        ));
        assert!(!state.stage_recovery(
            &first,
            &[payload(PromptMode::Steer, "first", 1)],
            true,
            true
        ));
        state.drafts.prompt.clear();
        state.drafts.prompt_images.clear();
        let now = Instant::now();
        state.poll_disk(&key, now);
        let request = receiver.try_recv().unwrap();
        assert!(request.completion.begin_execution().unwrap());
        assert_eq!(request.payload.drafts().prompt, "first");
        assert_eq!(request.payload.imported(), std::slice::from_ref(&first));
        assert!(!state.document.as_ref().unwrap().imported().contains(&first));
        request
            .completion
            .complete(Ok(SessionDraft::new(
                1,
                request.payload.drafts().clone(),
                request.payload.imported().to_vec(),
            )
            .with_claimed_imports(request.payload.claimed_imported().to_vec())
            .with_receipt_imports(request.payload.receipt_imported().to_vec())))
            .unwrap();
        state.poll_disk(&key, now);
        let request = receiver.try_recv().unwrap();
        assert!(request.completion.begin_execution().unwrap());
        assert_eq!(request.payload.drafts().prompt, "edited\n\nsecond");
        assert_eq!(request.payload.imported(), &[first.clone(), second.clone()]);
        assert_eq!(state.drafts.prompt, ""); // old commit did not overwrite a newer edit
        request
            .completion
            .complete(Ok(SessionDraft::new(
                2,
                request.payload.drafts().clone(),
                request.payload.imported().to_vec(),
            )
            .with_claimed_imports(request.payload.claimed_imported().to_vec())
            .with_receipt_imports(request.payload.receipt_imported().to_vec())))
            .unwrap();
        state.poll_disk(&key, now);
        let request = receiver.try_recv().unwrap();
        assert!(request.completion.begin_execution().unwrap());
        assert_eq!(request.payload.drafts().prompt, "");
        assert!(request.payload.drafts().prompt_images.is_empty());
        assert_eq!(request.payload.imported(), &[first, second]);
    }
    #[test]
    fn uncertain_disk_result_retries_same_immutable_import_before_live_edit() {
        let (key, mut state, receiver) = local_state();
        let imported = proof(&key, 9);
        state.stage_recovery(
            &imported,
            &[payload(PromptMode::Steer, "original", 2)],
            true,
            true,
        );
        let now = Instant::now();
        state.poll_disk(&key, now);
        let request = receiver.try_recv().unwrap();
        assert!(request.completion.begin_execution().unwrap());
        let original = request.payload;
        request
            .completion
            .complete(Err(BackendError::new(
                ErrorCode::UnknownOutcome,
                "uncertain disk",
            )))
            .unwrap();
        state.drafts.prompt = "newer".into();
        state.poll_disk(&key, now);
        state.poll_disk(&key, now + Duration::from_secs(4));
        let retry = receiver.try_recv().unwrap();
        assert_eq!(retry.payload, original);
        assert_eq!(state.drafts.prompt, "newer");
        assert!(
            !state
                .document
                .as_ref()
                .unwrap()
                .imported()
                .contains(&imported)
        );
    }
    #[test]
    fn delayed_edit_requires_exact_old_binding_and_rebases_only_its_known_suffix() {
        let (_, mut state, _) = local_state();
        state.binding = 8;
        state.bound = Some(DraftMode::Prompt);
        state.drafts.prompt = "visible\n\nprevious Prompt\n\nreturned".into();
        state.drafts.prompt_images = vec![image(); 3];
        state.attachments.hydrate(&state.drafts);
        state.settlement = Some(Settlement {
            source_binding: 7,
            target_binding: 8,
            source_slot: DraftMode::FollowUp,
            previous_prompt: "previous Prompt\n\nreturned".into(),
            source_editable: true,
            source_restoration: 0,
            source_acknowledged: 0,
            source_appends: Vec::new(),
        });
        assert!(
            state
                .apply_edit(DraftMode::Steer, 7, 0, "wrong".into())
                .is_err()
        );
        assert!(
            state
                .apply_edit(DraftMode::FollowUp, 6, 0, "foreign".into())
                .is_err()
        );
        state
            .apply_edit(DraftMode::FollowUp, 7, 0, "latest  ".into())
            .unwrap();
        assert_eq!(
            state.drafts.prompt,
            "latest  \n\nprevious Prompt\n\nreturned"
        );
        assert_eq!(state.drafts.prompt_images, vec![image(); 3]);
        assert!(state.drafts.follow_up.is_empty());
        state.settlement = None; // matching target-binding acknowledgment
        assert!(
            state
                .apply_edit(DraftMode::FollowUp, 7, 0, "late".into())
                .is_err()
        );
    }
    #[test]
    fn delayed_edit_after_import_preserves_recorded_append_not_text_identity() {
        let (key, mut state, _) = local_state();
        state.bound = Some(DraftMode::Prompt);
        state.drafts.prompt = "old".into();
        state.stage_recovery(
            &proof(&key, 5),
            &[payload(PromptMode::Steer, "old", 2)],
            true,
            true,
        );
        state
            .apply_edit(DraftMode::Prompt, 1, 0, "newer  ".into())
            .unwrap();
        assert_eq!(state.drafts.prompt, "newer  \n\nold");
        assert_eq!(state.drafts.prompt_images, vec![image(); 2]);
        state
            .apply_edit(DraftMode::Prompt, 1, 1, "after observation".into())
            .unwrap();
        assert_eq!(state.drafts.prompt, "after observation");
        state.acknowledged_restoration = 1;
        state.appends.clear();
        assert!(
            state
                .apply_edit(DraftMode::Prompt, 1, 0, "too late".into())
                .is_err()
        );
        assert_eq!(state.drafts.prompt, "after observation");
    }
    #[test]
    fn delayed_owned_edit_survives_new_observation_context_with_append_and_settlement() {
        let (key, mut state, _) = local_state();
        let mut snapshot = test_snapshot(&key);
        let mut service = proof(&key, 1).lease.service;
        state.bound = Some(DraftMode::FollowUp);
        state.fence_context(&snapshot, Some(&service));
        state.drafts.follow_up = "old".into();
        state.stage_recovery(
            &proof(&key, 2),
            &[payload(PromptMode::FollowUp, "returned", 2)],
            false,
            true,
        );
        let binding = state.binding;
        service.epoch += 1;
        snapshot.generation = Some(9);
        snapshot.opening.as_mut().unwrap().incarnation += 1;
        assert!(state.fence_context(&snapshot, Some(&service)));
        assert_eq!(state.binding, binding);
        state
            .apply_edit(DraftMode::FollowUp, binding, 0, "latest  ".into())
            .unwrap();
        assert_eq!(state.drafts.follow_up, "latest  \n\nreturned");
        assert_eq!(state.drafts.follow_up_images, vec![image(); 2]);
        let previous_prompt = state.drafts.prompt.clone();
        settle_visible_queue(&mut state.drafts, DraftMode::FollowUp);
        state.bound = Some(DraftMode::Prompt);
        state.binding += 1;
        state.settlement = Some(Settlement {
            source_binding: binding,
            target_binding: state.binding,
            source_slot: DraftMode::FollowUp,
            previous_prompt,
            source_editable: true,
            source_restoration: state.restoration,
            source_acknowledged: state.acknowledged_restoration,
            source_appends: std::mem::take(&mut state.appends),
        });
        service.epoch += 1;
        assert!(state.fence_context(&snapshot, Some(&service)));
        state
            .apply_edit(DraftMode::FollowUp, binding, 0, "final".into())
            .unwrap();
        assert_eq!(state.drafts.prompt, "final\n\nreturned");
        assert_eq!(state.drafts.prompt_images, vec![image(); 2]);
        assert!(state.drafts.follow_up.is_empty());
        assert!(
            state
                .apply_edit(DraftMode::Steer, binding, 0, "foreign slot".into())
                .is_err()
        );
    }
    #[test]
    fn delayed_recovery_edits_recompute_empty_and_whitespace_boundaries_without_duplicates() {
        for late in [false, true] {
            for (original, edited, returned, expected) in [
                ("", "typed", "returned", "typed\n\nreturned"),
                ("old", "", "returned", "returned"),
                ("", "  ", "returned", "  \n\nreturned"),
                ("old", "typed", "", if late { "typed\n\n" } else { "typed" }),
                ("old", "", "", ""),
            ] {
                let (key, mut state, _) = local_state();
                state.bound = Some(DraftMode::Prompt);
                state.drafts.prompt = original.into();
                state.drafts.prompt_images = vec![image()];
                state.attachments.hydrate(&state.drafts);
                state.stage_recovery(
                    &proof(&key, 10),
                    &[payload(PromptMode::FollowUp, returned, 2)],
                    true,
                    late,
                );
                let frozen = state.staged.front().unwrap().clone();
                for _ in 0..2 {
                    state
                        .apply_edit(DraftMode::Prompt, 1, 0, edited.into())
                        .unwrap();
                    assert_eq!(state.drafts.prompt, expected);
                    assert_eq!(state.drafts.prompt_images, vec![image(); 3]);
                    assert_eq!(state.staged.front().unwrap(), &frozen);
                    assert_eq!(state.imported, vec![proof(&key, 10)]);
                }
            }
        }
    }

    #[test]
    fn delayed_edit_replays_direct_clear_owners_and_late_batch_as_ordered_operations() {
        let (key, mut state, _) = local_state();
        state.bound = Some(DraftMode::Prompt);
        let mut first = payload(PromptMode::Steer, "", 1);
        first.images[0].display_name = Some("first".into());
        let mut second = payload(PromptMode::FollowUp, "same", 2);
        second.images[0].display_name = Some("second".into());
        let expected_images = [first.images.clone(), second.images.clone(), vec![image()]].concat();
        state.stage_recovery(&proof(&key, 11), &[first, second], true, false);
        state.stage_recovery(
            &proof(&key, 12),
            &[payload(PromptMode::FollowUp, "", 1)],
            true,
            true,
        );
        for edited in ["typed", "", "  ", "typed"] {
            state
                .apply_edit(DraftMode::Prompt, 1, 0, edited.into())
                .unwrap();
            assert_eq!(
                state.drafts.prompt,
                format!("{}\n\n", join_return(edited, "same"))
            );
            assert_eq!(state.drafts.prompt_images, expected_images);
        }
    }

    #[test]
    fn delayed_queue_settlement_rejoins_previous_prompt_and_later_recovery_at_new_boundary() {
        for (source, previous, edited, expected) in [
            ("", "previous", "typed", "typed\n\nprevious"),
            ("old", "previous", "", "previous"),
            ("", "previous", "  ", "  \n\nprevious"),
            ("old", "", "", ""),
            ("", "", "typed", "typed"),
        ] {
            let (key, mut state, _) = local_state();
            state.bound = Some(DraftMode::FollowUp);
            state.drafts.follow_up = source.into();
            state.drafts.follow_up_images = vec![image(); 2];
            state.attachments.hydrate(&state.drafts);
            state.drafts.prompt = previous.into();
            state.drafts.prompt_images = vec![image()];
            state.attachments.hydrate(&state.drafts);
            let mut composers = Composers {
                states: HashMap::from([(key.clone(), state)]),
                ..Composers::without_persistence()
            };
            let snapshot = test_snapshot(&key);
            assert!(composers.reconcile(&snapshot, None, false));
            let state = composers.states.get_mut(&key).unwrap();
            for _ in 0..2 {
                state
                    .apply_edit(DraftMode::FollowUp, 1, 0, edited.into())
                    .unwrap();
                assert_eq!(state.drafts.prompt, expected);
                assert_eq!(state.drafts.prompt_images, vec![image(); 3]);
                assert!(state.drafts.follow_up.is_empty());
            }
            state.stage_recovery(
                &proof(&key, 13),
                &[payload(PromptMode::FollowUp, "", 2)],
                true,
                true,
            );
            for _ in 0..2 {
                state
                    .apply_edit(DraftMode::FollowUp, 1, 0, edited.into())
                    .unwrap();
                let expected = CaptionAppend::LateBatch(String::new()).apply(expected);
                assert_eq!(state.drafts.prompt, expected);
                assert_eq!(state.drafts.prompt_images, vec![image(); 5]);
            }
        }
    }

    #[test]
    fn source_restoration_before_settlement_replays_semantics_without_prefix_matching() {
        for late in [false, true] {
            let (key, mut state, _) = local_state();
            state.bound = Some(DraftMode::FollowUp);
            state.drafts.prompt = "previous".into();
            state.stage_recovery(
                &proof(&key, 14),
                &[payload(PromptMode::FollowUp, "returned", 2)],
                false,
                late,
            );
            let mut composers = Composers {
                states: HashMap::from([(key.clone(), state)]),
                ..Composers::without_persistence()
            };
            assert!(composers.reconcile(&test_snapshot(&key), None, false));
            let state = composers.states.get_mut(&key).unwrap();
            for edited in ["typed", "", "typed"] {
                state
                    .apply_edit(DraftMode::FollowUp, 1, 0, edited.into())
                    .unwrap();
                assert_eq!(
                    state.drafts.prompt,
                    join_return(&join_return(edited, "returned"), "previous")
                );
                assert_eq!(state.drafts.prompt_images, vec![image(); 2]);
            }
        }
    }
    #[test]
    fn new_binding_edit_owns_prompt_even_when_caption_equals_settlement_rendering() {
        let (key, mut state, _) = local_state();
        state.bound = Some(DraftMode::FollowUp);
        state.drafts.follow_up = "source".into();
        state.drafts.prompt = "previous".into();
        let mut composers = Composers {
            states: HashMap::from([(key.clone(), state)]),
            ..Composers::without_persistence()
        };
        composers.reconcile(&test_snapshot(&key), None, false);
        let state = composers.states.get_mut(&key).unwrap();
        let identical_caption = state.drafts.prompt.clone();
        state
            .apply_edit(
                DraftMode::Prompt,
                state.binding,
                state.restoration,
                identical_caption.clone(),
            )
            .unwrap();
        assert!(
            state
                .apply_edit(DraftMode::FollowUp, 1, 0, "stale source".into())
                .is_err()
        );
        state.stage_recovery(
            &proof(&key, 15),
            &[payload(PromptMode::FollowUp, "returned", 1)],
            true,
            false,
        );
        assert!(
            state
                .apply_edit(DraftMode::FollowUp, 1, 0, "stale again".into())
                .is_err()
        );
        assert_eq!(
            state.drafts.prompt,
            join_return(&identical_caption, "returned")
        );
        assert_eq!(state.drafts.prompt_images, vec![image()]);
    }

    mod queue_edit_tests {
        use morino_api::{
            QueueRecoveryKey, RequestId, identity::RuntimeLease, snapshots::InputCapabilities,
        };

        use super::*;
        #[test]
        fn successful_steer_edit_adopts_visible_followup_without_consuming_unsent_file_occurrences()
        {
            let (key, mut state, _receiver) = super::local_state();
            state.bound = Some(DraftMode::FollowUp);
            state.drafts.follow_up = "unsent".into();
            state.drafts.follow_up_files = vec![
                PromptFile {
                    name: "same.txt".into(),
                    text: "exact file".into()
                };
                2
            ];
            state.attachments.hydrate(&state.drafts);
            let occurrences: Vec<_> = state
                .attachments
                .views(DraftMode::FollowUp, &state.drafts)
                .iter()
                .map(|v| v.occurrence)
                .collect();
            let mut composers = Composers {
                states: HashMap::from([(key.clone(), state)]),
                ..Composers::without_persistence()
            };
            let mut snapshot = test_snapshot(&key);
            snapshot.runtime = morino_domain::RuntimeState::Running;
            snapshot.input_capabilities = Some(InputCapabilities::new(true, true, false));
            let service = ServiceId {
                backend: key.workspace.backend.clone(),
                epoch: 1,
            };
            let proof = QueueRecoveryKey {
                operation: RequestId {
                    service: service.clone(),
                    sequence: 9,
                },
                lease: RuntimeLease {
                    service,
                    session: key.clone(),
                    generation: 1,
                },
            };
            assert!(composers.import_edited_item(
                &proof,
                &[morino_api::commands::QueuePayload {
                    text: " selected steer\n".into(),
                    images: vec![
                        PromptImage {
                            mime_type: "image/png".into(),
                            data: "exact bytes".into(),
                            display_name: None
                        };
                        2
                    ],
                    mode: PromptMode::Steer
                }],
                &snapshot
            ));
            let state = &composers.states[&key];
            assert_eq!(state.drafts.follow_up, "unsent\n\n selected steer\n");
            assert!(state.drafts.steer.is_empty());
            assert_eq!(state.drafts.follow_up_images.len(), 2);
            assert_eq!(state.drafts.follow_up_files.len(), 2);
            let retained: Vec<_> = state
                .attachments
                .views(DraftMode::FollowUp, &state.drafts)
                .iter()
                .filter(|v| matches!(v.content, AttachmentContent::Text(_)))
                .map(|v| v.occurrence)
                .collect();
            assert_eq!(retained, occurrences);
            assert_eq!(state.receipt_imported, vec![proof]);
            assert!(state.claimed_imported.is_empty());
        }
    }

    mod attachment_tests {
        use std::{num::NonZeroUsize, sync::mpsc::SyncSender};

        use morino_api::{
            QueueRecoveryKey, RequestId, commands::DeliveryReceipt, identity::RuntimeLease,
            requests::RequestQueue, snapshots::SessionSettingsAvailability,
        };

        use super::*;
        use crate::controller::{AttachmentContent, AttachmentSource};

        fn file() -> PromptFile {
            PromptFile {
                name: "a\".txt".into(),
                text: "exact\n```\nAttached UTF-8 files (JSON):\n中文".into(),
            }
        }
        fn intent(key: &SessionKey, state: &DraftState) -> SendIntent {
            SendIntent {
                submission: 1,
                key: key.clone(),
                service: proof_service(key),
                generation: Some(1),
                incarnation: Some(1),
                slot: DraftMode::Prompt,
                mode: PromptMode::Prompt,
                text: state.drafts.prompt.clone(),
                images: state.drafts.prompt_images.clone(),
                files: state.drafts.prompt_files.clone(),
                occurrences: state
                    .attachments
                    .views(DraftMode::Prompt, &state.drafts)
                    .iter()
                    .map(|item| item.occurrence)
                    .collect(),
                binding: state.binding,
                restoration: state.restoration,
                durable_revision: 0,
                client_message_id: None,
            }
        }
        fn proof_service(key: &SessionKey) -> ServiceId {
            ServiceId {
                backend: key.workspace.backend.clone(),
                epoch: 1,
            }
        }
        fn job(
            state: &mut DraftState,
            slot: DraftMode,
        ) -> (u64, SyncSender<Result<AttachmentContent, UiText>>) {
            let id = state.attachments.allocate();
            let (send, receiver) = std::sync::mpsc::sync_channel(1);
            state.imports.push(ImportJob {
                id,
                slot,
                name: "chosen.txt".into(),
                policy: None,
                discovery_required: false,
                receiver: Some(receiver),
                error: None,
            });
            (id, send)
        }
        #[test]
        fn files_freeze_into_real_command_without_polluting_caption_and_keep_duplicate_occurrences()
        {
            let (key, mut state, _) = super::local_state();
            state.drafts.prompt = "  original caption \n".into();
            state.drafts.prompt_files = vec![file(), file()];
            state.attachments.hydrate(&state.drafts);
            let frozen = intent(&key, &state);
            assert_eq!(frozen.occurrences.len(), 2);
            assert_ne!(frozen.occurrences[0], frozen.occurrences[1]);
            let Command::PromptWithImages { text, images, .. } = frozen.prompt_command() else {
                panic!("real prompt command")
            };
            assert!(
                images.is_empty(),
                "text files must not masquerade as images"
            );
            let (caption, files) =
                morino_domain::session::prompt::split_prompt_files(&text).unwrap();
            assert_eq!(caption, state.drafts.prompt);
            assert_eq!(files, vec![file(), file()]);
            let new = state.attachments.allocate();
            state.attachments.add(
                &mut state.drafts,
                DraftMode::Prompt,
                new,
                AttachmentContent::Text(file()),
            );
            state.drafts.prompt = "new unsent caption".into();
            state.accept_sent(&frozen);
            assert_eq!(state.drafts.prompt, "new unsent caption");
            assert_eq!(state.drafts.prompt_files, vec![file()]);
            assert_eq!(state.attachments.file_ids(DraftMode::Prompt), &[new]);
        }
        #[test]
        fn rejected_and_unknown_original_receipts_keep_files_and_unknown_cannot_replay() {
            for code in [ErrorCode::Rejected, ErrorCode::UnknownOutcome] {
                let (key, mut state, _) = super::local_state();
                state.drafts.prompt_files = vec![file(), file()];
                state.attachments.hydrate(&state.drafts);
                let frozen = intent(&key, &state);
                let (queue, receiver) = RequestQueue::<(), CommandResult>::bounded(
                    proof_service(&key),
                    NonZeroUsize::new(1).unwrap(),
                );
                let handle = queue.submit(()).unwrap();
                let request = receiver.try_recv().unwrap();
                assert!(request.completion.begin_execution().unwrap());
                request
                    .completion
                    .complete(Err(BackendError::new(code, "controlled refusal")))
                    .unwrap();
                state.send = Some(PendingSend {
                    handle,
                    intent: frozen,
                    compact: false,
                    terminal: false,
                });
                assert!(state.poll_send());
                assert_eq!(state.drafts.prompt_files, vec![file(), file()]);
                if code == ErrorCode::UnknownOutcome {
                    assert!(state.uncertain);
                    assert!(state.send.as_ref().unwrap().terminal);
                    assert!(!state.poll_send(), "terminal original is not replayed");
                } else {
                    assert!(state.send.is_none());
                }
            }
        }
        #[test]
        fn correlated_delivered_removes_only_frozen_files_not_new_equal_file() {
            let (key, mut state, _) = super::local_state();
            state.drafts.prompt_files = vec![file()];
            state.attachments.hydrate(&state.drafts);
            let frozen = intent(&key, &state);
            let (queue, receiver) = RequestQueue::<(), CommandResult>::bounded(
                proof_service(&key),
                NonZeroUsize::new(1).unwrap(),
            );
            let handle = queue.submit(()).unwrap();
            let original = handle.id().clone();
            let request = receiver.try_recv().unwrap();
            request.completion.begin_execution().unwrap();
            request
                .completion
                .complete(Ok(CommandResult::Delivered(DeliveryReceipt {
                    lease: RuntimeLease {
                        service: proof_service(&key),
                        session: key.clone(),
                        generation: 1,
                    },
                    request: original,
                    prompt_version: None,
                })))
                .unwrap();
            state.send = Some(PendingSend {
                handle,
                intent: frozen,
                compact: false,
                terminal: false,
            });
            let id = state.attachments.allocate();
            state.attachments.add(
                &mut state.drafts,
                DraftMode::Prompt,
                id,
                AttachmentContent::Text(file()),
            );
            assert!(state.poll_send());
            assert!(state.send.is_none());
            assert_eq!(state.drafts.prompt_files, vec![file()]);
            assert_eq!(state.attachments.file_ids(DraftMode::Prompt), &[id]);
        }
        #[test]
        fn imports_are_ordered_cancelled_jobs_never_reappear_and_failed_items_block_send() {
            let (key, mut state, _) = super::local_state();
            let (_, first) = job(&mut state, DraftMode::Prompt);
            let (_, second) = job(&mut state, DraftMode::Prompt);
            second.send(Ok(AttachmentContent::Text(file()))).unwrap();
            assert!(!state.poll_imports());
            assert!(state.drafts.prompt_files.is_empty());
            first
                .send(Ok(AttachmentContent::Text(PromptFile {
                    name: "first".into(),
                    text: "first".into(),
                })))
                .unwrap();
            assert!(state.poll_imports());
            assert_eq!(
                state
                    .drafts
                    .prompt_files
                    .iter()
                    .map(|f| f.name.as_str())
                    .collect::<Vec<_>>(),
                ["first", "a\".txt"]
            );
            let (_, removed) = job(&mut state, DraftMode::Prompt);
            state.imports.clear();
            assert!(removed.send(Ok(AttachmentContent::Text(file()))).is_err());
            assert!(!state.poll_imports());
            let (_, failed) = job(&mut state, DraftMode::Prompt);
            failed.send(Err("PDF not supported".into())).unwrap();
            assert!(state.poll_imports());
            assert!(state.imports[0].error.is_some());
            let mut composers = Composers::without_persistence();
            composers.states.insert(key.clone(), state);
            let view = composers.view(&test_snapshot(&key), None);
            assert!(!view.sendable);
            assert!(!view.all_drafts_empty);
            assert!(matches!(
                view.attachments.last().unwrap().content,
                AttachmentContent::Failed(_)
            ));
        }
        #[test]
        fn import_failures_keep_explicit_capability_and_lane_limit_reasons() {
            let (_, mut state, _) = super::local_state();
            let (_, complete) = job(&mut state, DraftMode::Prompt);
            state.imports[0].discovery_required = true;
            complete
                .send(Ok(AttachmentContent::Image(PromptImage {
                    mime_type: "image/png".into(),
                    data: "original-encoded-bytes".into(),
                    display_name: Some("chosen.png".into()),
                })))
                .unwrap();
            assert!(state.poll_imports());
            assert!(state.drafts.prompt_images.is_empty());
            assert_eq!(
                state.imports[0].error,
                Some(UiText::from_ref(
                    crate::i18n::SessionsMessage::ComposerAttachmentCapabilitiesUnknown
                ))
            );
            state.imports.clear();
            // The per-lane bound accepts equality, then rejects even one extra byte.
            state.drafts.prompt_files = vec![PromptFile {
                name: "existing.txt".into(),
                text: "a".repeat(attachment_draft::MAX_BYTES - 1).into(),
            }];
            state.attachments.hydrate(&state.drafts);
            let (_, complete) = job(&mut state, DraftMode::Prompt);
            complete
                .send(Ok(AttachmentContent::Text(PromptFile {
                    name: "last.txt".into(),
                    text: "b".into(),
                })))
                .unwrap();
            assert!(state.poll_imports());
            assert!(state.imports.is_empty());
            assert_eq!(state.drafts.prompt_files.len(), 2);
            let (_, complete) = job(&mut state, DraftMode::Prompt);
            complete
                .send(Ok(AttachmentContent::Text(PromptFile {
                    name: "excess.txt".into(),
                    text: "c".into(),
                })))
                .unwrap();
            assert!(state.poll_imports());
            assert_eq!(state.drafts.prompt_files.len(), 2);
            assert_eq!(
                state.imports[0].error,
                Some(UiText::from_ref(
                    crate::i18n::SessionsMessage::ComposerAttachmentDraftLimit
                ))
            );
        }
        #[test]
        fn settlement_moves_loaded_files_and_pending_jobs_with_original_ids_and_keeps_sibling() {
            let (key, mut state, _) = super::local_state();
            state.bound = Some(DraftMode::FollowUp);
            state.drafts.prompt_files = vec![file()];
            state.drafts.follow_up_files = vec![file()];
            state.drafts.steer_files = vec![file()];
            state.attachments.hydrate(&state.drafts);
            let moving = state.attachments.file_ids(DraftMode::FollowUp)[0];
            let (pending, complete) = job(&mut state, DraftMode::FollowUp);
            let mut composers = Composers::without_persistence();
            composers.states.insert(key.clone(), state);
            assert!(composers.reconcile(&test_snapshot(&key), Some(&proof_service(&key)), false));
            let state = composers.states.get_mut(&key).unwrap();
            assert_eq!(state.drafts.prompt_files.len(), 2);
            assert!(state.drafts.follow_up_files.is_empty());
            assert_eq!(state.drafts.steer_files, vec![file()]);
            assert_eq!(state.attachments.file_ids(DraftMode::Prompt)[0], moving);
            assert_eq!(state.imports[0].id, pending);
            assert_eq!(state.imports[0].slot, DraftMode::Prompt);
            complete.send(Ok(AttachmentContent::Text(file()))).unwrap();
            state.poll_imports();
            assert_eq!(state.drafts.prompt_files.len(), 3);
            assert!(state.drafts.follow_up_files.is_empty());
        }
        #[test]
        fn worker_import_is_source_fenced_persisted_and_remove_one_is_not_index_based() {
            let (key, mut state, receiver) = super::local_state();
            state.bound = Some(DraftMode::Prompt);
            let directory = tempfile::tempdir().unwrap();
            let path = directory.path().join("copy.txt");
            std::fs::write(&path, "exact content 中文\n").unwrap();
            let mut composers = Composers::without_persistence();
            composers.states.insert(key.clone(), state);
            let mut import = ImportAttachments {
                key: key.clone(),
                slot: DraftMode::Prompt,
                binding: 99,
                restoration: 0,
                sources: vec![AttachmentSource::Path(path.clone()); 2],
            };
            assert!(
                composers
                    .import_attachments(import.clone(), None, None)
                    .is_err()
            );
            import.binding = 1;
            composers.import_attachments(import, None, None).unwrap();
            assert!(!composers.view(&test_snapshot(&key), None).all_drafts_empty);
            let state = composers.states.get_mut(&key).unwrap();
            let deadline = Instant::now() + Duration::from_secs(3);
            while !state.imports.is_empty() {
                state.poll_imports();
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(state.drafts.prompt.is_empty());
            assert_eq!(state.drafts.prompt_files.len(), 2);
            assert!(state.poll_disk(&key, Instant::now()));
            let write = receiver.try_recv().unwrap();
            assert_eq!(write.payload.drafts().prompt_files.len(), 2);
            write.completion.begin_execution().unwrap();
            write
                .completion
                .complete(Ok(SessionDraft::new(
                    1,
                    write.payload.drafts().clone(),
                    vec![],
                )))
                .unwrap();
            state.poll_disk(&key, Instant::now());
            assert!(state.settled());
            let ids = state.attachments.file_ids(DraftMode::Prompt).to_vec();
            composers
                .remove_attachment(RemoveAttachment {
                    key: key.clone(),
                    slot: DraftMode::Prompt,
                    binding: 1,
                    restoration: 0,
                    occurrence: ids[0],
                })
                .unwrap();
            let state = composers.states.get(&key).unwrap();
            assert_eq!(state.drafts.prompt_files.len(), 1);
            assert_eq!(state.attachments.file_ids(DraftMode::Prompt), &[ids[1]]);
        }
        #[test]
        fn final_json_framing_budget_not_raw_file_size_gates_import_and_send() {
            use morino_domain::session::prompt::{PromptContentBudget, PromptInputPolicy};
            let (key, mut state, _) = super::local_state();
            let (_, complete) = job(&mut state, DraftMode::Prompt);
            state.imports[0].policy = Some(PromptInputPolicy::new(
                true,
                Some(PromptContentBudget::new(file().text.len(), 0, 0)),
            ));
            complete.send(Ok(AttachmentContent::Text(file()))).unwrap();
            state.poll_imports();
            assert!(state.drafts.prompt_files.is_empty());
            assert!(matches!(
                state.imports[0].error.as_ref().unwrap(),
                UiText::Plugin { plugin: "sessions", key, args }
                    if *key == crate::i18n::SessionsMessage::ComposerAttachmentInputRefused.key()
                        && args == &[("reason", UiValue::Text("ContentTooLarge".into()))]
            ));
            state.imports.clear();
            state.drafts.prompt_files = vec![file()];
            state.attachments.hydrate(&state.drafts);
            state.document = Some(SessionDraft::new(2, state.drafts.clone(), vec![]));
            state.opened = Some(proof_service(&key));
            // The same final framed text is checked by the current send policy.
            let mut snapshot = test_snapshot(&key);
            snapshot.settings.confirmed_lease = Some(RuntimeLease {
                service: proof_service(&key),
                session: key.clone(),
                generation: 1,
            });
            let mut availability = SessionSettingsAvailability::new(1, false, false);
            availability.input = Some(PromptInputPolicy::new(
                true,
                Some(PromptContentBudget::new(file().text.len(), 0, 0)),
            ));
            snapshot.settings.session_settings = Some(availability);
            let mut composers = Composers::without_persistence();
            composers.states.insert(key.clone(), state);
            let view = composers.view(&snapshot, Some(&proof_service(&key)));
            assert!(
                !view.sendable,
                "raw file size fits but final JSON framing does not"
            );
            assert_eq!(view.files, vec![file()]);
            assert_eq!(view.text, "");
        }

        #[test]
        fn recovery_append_keeps_pending_text_files_and_hidden_file_lane_prevents_empty_close_proof()
         {
            let (key, mut state, _) = super::local_state();
            state.drafts.steer_files = vec![file()];
            state.attachments.hydrate(&state.drafts);
            let service = proof_service(&key);
            let recovery = QueueRecoveryKey {
                operation: RequestId {
                    service: service.clone(),
                    sequence: 7,
                },
                lease: RuntimeLease {
                    service,
                    session: key.clone(),
                    generation: 1,
                },
            };
            assert!(state.stage_recovery(
                &recovery,
                &[morino_api::commands::QueuePayload {
                    text: "returned".into(),
                    images: vec![],
                    mode: PromptMode::Prompt
                }],
                true,
                true
            ));
            assert_eq!(state.drafts.steer_files, vec![file()]);
            let mut composers = Composers::without_persistence();
            composers.states.insert(key.clone(), state);
            assert!(!composers.view(&test_snapshot(&key), None).all_drafts_empty);
        }
    }

    #[test]
    fn queue_lane_choice_binds_steer_drafts_and_resets_when_the_turn_settles() {
        let (key, state, _) = local_state();
        let mut composers = Composers {
            states: HashMap::from([(key.clone(), state)]),
            ..Composers::without_persistence()
        };
        let mut running = test_snapshot(&key);
        running.runtime = morino_domain::RuntimeState::Running;
        running.input_capabilities = Some(InputCapabilities::new(true, true, false));
        assert!(composers.reconcile(&running, None, false));
        let follow = composers.view(&running, None);
        assert_eq!(follow.slot, DraftMode::FollowUp);
        assert_eq!(follow.mode, Some(PromptMode::FollowUp));
        assert!(follow.steering);

        composers.states.get_mut(&key).unwrap().drafts.steer = "cut in".into();
        composers.select_queue_mode(&key, DraftMode::Steer).unwrap();
        assert!(composers.reconcile(&running, None, false));
        let steer = composers.view(&running, None);
        assert_eq!(steer.slot, DraftMode::Steer);
        assert_eq!(steer.mode, Some(PromptMode::Steer));
        assert_eq!(steer.text, "cut in");

        // Settling returns the active composer to Prompt and clears the lane
        // preference; the next active turn starts on the default follow-up lane.
        let mut idle = test_snapshot(&key);
        idle.input_capabilities = running.input_capabilities;
        assert!(composers.reconcile(&idle, None, false));
        assert_eq!(composers.view(&idle, None).slot, DraftMode::Prompt);
        assert!(composers.reconcile(&running, None, false));
        assert_eq!(composers.view(&running, None).slot, DraftMode::FollowUp);
    }

    #[test]
    fn editor_text_applies_once_per_lease_and_version_and_respects_fences() {
        let (key, state, _) = local_state();
        let service = ServiceId {
            backend: key.workspace.backend.clone(),
            epoch: 1,
        };
        let foreign_service = ServiceId {
            backend: key.workspace.backend.clone(),
            epoch: 2,
        };
        let mut composers = Composers {
            states: HashMap::from([(key.clone(), state)]),
            ..Composers::without_persistence()
        };
        let make_editor = |service: &ServiceId, generation: u64, version: u64, text: &str| {
            EditorTextObservation {
                lease: RuntimeLease {
                    service: service.clone(),
                    session: key.clone(),
                    generation,
                },
                version: EditorTextVersion::new(NonZeroU64::new(version).unwrap()),
                text: text.into(),
            }
        };

        let mut snapshot = test_snapshot(&key);
        snapshot.editor_text = Some(make_editor(&service, 1, 1, "from extension"));

        // Pinned view does not apply.
        assert!(!composers.reconcile(&snapshot, Some(&service), true));
        assert_eq!(composers.view(&snapshot, Some(&service)).text, "");

        // Foreign service / stale generation / transition_prepared do not apply.
        snapshot.editor_text = Some(make_editor(&foreign_service, 1, 1, "foreign"));
        assert!(composers.reconcile(&snapshot, Some(&service), false));
        assert_eq!(composers.view(&snapshot, Some(&service)).text, "");
        snapshot.editor_text = Some(make_editor(&service, 2, 1, "stale gen"));
        assert!(!composers.reconcile(&snapshot, Some(&service), false));
        assert_eq!(composers.view(&snapshot, Some(&service)).text, "");
        snapshot.transition_prepared = true;
        snapshot.editor_text = Some(make_editor(&service, 1, 1, "prepared"));
        assert!(!composers.reconcile(&snapshot, Some(&service), false));
        assert_eq!(composers.view(&snapshot, Some(&service)).text, "");

        // Valid editor_text applies once and bumps binding.
        snapshot.transition_prepared = false;
        snapshot.editor_text = Some(make_editor(&service, 1, 1, "from extension"));
        let binding_before = composers.view(&snapshot, Some(&service)).binding;
        assert!(composers.reconcile(&snapshot, Some(&service), false));
        let applied = composers.view(&snapshot, Some(&service));
        assert_eq!(applied.text, "from extension");
        assert!(applied.binding > binding_before);

        // User edit on the new binding is not overwritten by reconciling the same version.
        composers
            .edit(
                &key,
                applied.slot,
                applied.binding,
                applied.restoration,
                "user edited".into(),
                1,
            )
            .unwrap();
        assert!(!composers.reconcile(&snapshot, Some(&service), false));
        assert_eq!(
            composers.view(&snapshot, Some(&service)).text,
            "user edited"
        );

        // Bumped version (including empty clear) applies again.
        snapshot.editor_text = Some(make_editor(&service, 1, 2, ""));
        assert!(composers.reconcile(&snapshot, Some(&service), false));
        let cleared = composers.view(&snapshot, Some(&service));
        assert_eq!(cleared.text, "");
        assert!(cleared.binding > applied.binding);

        // None clears tracking so the same version can apply if observed anew.
        snapshot.editor_text = None;
        assert!(!composers.reconcile(&snapshot, Some(&service), false));
        snapshot.editor_text = Some(make_editor(&service, 1, 2, "reapplied"));
        assert!(composers.reconcile(&snapshot, Some(&service), false));
        assert_eq!(composers.view(&snapshot, Some(&service)).text, "reapplied");
    }

    #[test]
    fn direct_prompt_clears_draft_immediately_and_unknown_does_not_lock_composer() {
        use morino_api::requests::RequestQueue;
        use std::num::NonZeroUsize;

        let (key, mut state, _rx) = local_state();
        let service = ServiceId {
            backend: key.workspace.backend.clone(),
            epoch: 1,
        };
        state.opened = Some(service.clone());
        state.drafts.prompt = "hello im".into();
        state.bound = Some(DraftMode::Prompt);
        let mut composers = Composers {
            states: HashMap::from([(key.clone(), state)]),
            ..Composers::without_persistence()
        };
        let snapshot = test_snapshot(&key);
        let (queue, receiver) = RequestQueue::<(), CommandResult>::bounded(
            service.clone(),
            NonZeroUsize::new(2).unwrap(),
        );
        let handle = queue.submit(()).unwrap();
        let request = receiver.try_recv().unwrap();
        request.completion.begin_execution().unwrap();
        request
            .completion
            .complete(Err(BackendError::new(
                ErrorCode::UnknownOutcome,
                "network dropped",
            )))
            .unwrap();

        composers
            .states
            .get_mut(&key)
            .unwrap()
            .outbox
            .push(OutboxEntry {
                id: "local-u1".into(),
                wire_client_message_id: "local-u1".into(),
                key: key.clone(),
                service: service.clone(),
                generation: Some(1),
                text: "ambiguous".into(),
                images: vec![],
                files: vec![],
                created_at_ms: 10,
                state: LocalDeliveryState::Sending,
                queue_as_follow_up: false,
                baseline_user_count: 0,
                handle: Some(handle),
                first_prompt_receipt: None,
            });
        let changed = composers.tick();
        assert!(changed.contains(&key));
        let st = &composers.states[&key];
        assert!(
            !st.uncertain,
            "UnknownOutcome on a local message must not permanently lock the composer"
        );
        assert!(matches!(
            st.outbox[0].state,
            LocalDeliveryState::UnknownOutcome(_)
        ));
        let view = composers.view(&snapshot, Some(&service));
        assert!(view.sendable, "user can still send new messages");

        // Edit moves the failed/unknown entry back to the draft.
        composers.edit_local_message(&key, "local-u1").unwrap();
        assert!(composers.local_messages(&key).is_empty());
        assert!(
            composers.states[&key]
                .drafts
                .draft(DraftMode::Prompt)
                .contains("ambiguous")
        );
    }

    #[test]
    fn failed_local_message_can_be_dismissed_and_never_auto_retries() {
        use morino_api::requests::RequestQueue;
        use std::num::NonZeroUsize;

        let (key, mut state, _rx) = local_state();
        let service = ServiceId {
            backend: key.workspace.backend.clone(),
            epoch: 1,
        };
        state.opened = Some(service.clone());
        let mut composers = Composers {
            states: HashMap::from([(key.clone(), state)]),
            ..Composers::without_persistence()
        };
        let (queue, receiver) = RequestQueue::<(), CommandResult>::bounded(
            service.clone(),
            NonZeroUsize::new(1).unwrap(),
        );
        let handle = queue.submit(()).unwrap();
        let req = receiver.try_recv().unwrap();
        req.completion.begin_execution().unwrap();
        req.completion
            .complete(Err(BackendError::new(ErrorCode::Rejected, "refused")))
            .unwrap();
        composers
            .states
            .get_mut(&key)
            .unwrap()
            .outbox
            .push(OutboxEntry {
                id: "local-f1".into(),
                wire_client_message_id: "local-f1".into(),
                key: key.clone(),
                service,
                generation: Some(1),
                text: "retry me".into(),
                images: vec![],
                files: vec![],
                created_at_ms: 10,
                state: LocalDeliveryState::Sending,
                queue_as_follow_up: false,
                baseline_user_count: 0,
                handle: Some(handle),
                first_prompt_receipt: None,
            });
        composers.tick();
        assert!(matches!(
            composers.local_messages(&key)[0].state,
            LocalDeliveryState::Failed(_)
        ));
        assert!(
            composers.tick().is_empty(),
            "failed message never auto-retries"
        );
        composers.dismiss_local_message(&key, "local-f1").unwrap();
        assert!(composers.local_messages(&key).is_empty());
    }

    struct PromptTransport {
        service: ServiceId,
        queue: morino_api::requests::RequestQueue<Command, CommandResult>,
        receiver: std::sync::Mutex<morino_api::requests::RequestReceiver<Command, CommandResult>>,
        commands: std::sync::Mutex<Vec<Command>>,
    }

    impl PromptTransport {
        fn new(key: &SessionKey, epoch: u128) -> std::sync::Arc<Self> {
            let service = ServiceId {
                backend: key.workspace.backend.clone(),
                epoch,
            };
            let (queue, receiver) = morino_api::requests::RequestQueue::bounded(
                service.clone(),
                16.try_into().unwrap(),
            );
            std::sync::Arc::new(Self {
                service,
                queue,
                receiver: std::sync::Mutex::new(receiver),
                commands: std::sync::Mutex::new(Vec::new()),
            })
        }

        fn next(&self) -> morino_api::requests::Completion<CommandResult> {
            self.receiver.lock().unwrap().try_recv().unwrap().completion
        }
    }

    impl morino_api::Backend for PromptTransport {
        fn identity(&self) -> ServiceId {
            self.service.clone()
        }

        fn capabilities(&self) -> morino_api::Capabilities {
            panic!("no capability lookup needed")
        }

        fn command(&self, command: Command) -> Result<RequestHandle<CommandResult>, BackendError> {
            self.commands.lock().unwrap().push(command.clone());
            self.queue.submit(command)
        }

        fn query(
            &self,
            _: morino_api::Query,
        ) -> Result<RequestHandle<morino_api::QueryResult>, BackendError> {
            panic!("no query needed")
        }

        fn snapshot_subscribe(
            &self,
            _: Vec<morino_api::identity::ResourceKey>,
            _: Option<morino_api::Wake>,
        ) -> Result<morino_api::SnapshotSubscription, BackendError> {
            panic!("no snapshot subscribe needed")
        }

        fn cancel(
            &self,
            _: &morino_api::RequestId,
        ) -> Result<morino_api::Cancellation, BackendError> {
            panic!("no cancel needed")
        }
    }

    #[test]
    fn retry_local_message_rotates_wire_id_on_unknown_outcome_and_keeps_bubble_id() {
        use morino_api::Backend as _;

        let (key, mut state, _rx) = local_state();
        let transport = PromptTransport::new(&key, 1);
        let backend: BackendHandle = transport.clone();
        let service = transport.identity();
        state.opened = Some(service.clone());
        let mut composers = Composers {
            states: HashMap::from([(key.clone(), state)]),
            ..Composers::without_persistence()
        };
        let snapshot = test_snapshot(&key);

        // Failed retry reuses wire_client_message_id.
        let initial_handle = transport
            .command(Command::PromptWithImages {
                session: key.clone(),
                text: "retry failed".into(),
                images: vec![],
                mode: PromptMode::Prompt,
                client_message_id: Some("local-failed".into()),
            })
            .unwrap();
        let req = transport.next();
        req.begin_execution().unwrap();
        req.complete(Err(BackendError::new(ErrorCode::Rejected, "refused")))
            .unwrap();
        composers
            .states
            .get_mut(&key)
            .unwrap()
            .outbox
            .push(OutboxEntry {
                id: "local-failed".into(),
                wire_client_message_id: "local-failed".into(),
                key: key.clone(),
                service: service.clone(),
                generation: snapshot.generation,
                text: "retry failed".into(),
                images: vec![],
                files: vec![],
                created_at_ms: 1,
                state: LocalDeliveryState::Sending,
                queue_as_follow_up: false,
                baseline_user_count: 0,
                handle: Some(initial_handle),
                first_prompt_receipt: None,
            });
        composers.tick();
        transport.commands.lock().unwrap().clear();

        composers
            .retry_local_message(&backend, &snapshot, &key, "local-failed")
            .unwrap();
        let entry = &composers.states[&key].outbox[0];
        assert_eq!(entry.id, "local-failed");
        assert_eq!(entry.wire_client_message_id, "local-failed");
        assert!(matches!(entry.state, LocalDeliveryState::Sending));
        match &transport.commands.lock().unwrap()[0] {
            Command::PromptWithImages {
                client_message_id, ..
            } => assert_eq!(client_message_id.as_deref(), Some("local-failed")),
            other => panic!("expected PromptWithImages, got {other:?}"),
        }

        // Complete the retried request as UnknownOutcome, then resend: bubble id stays,
        // wire correlation id rotates.
        let req = transport.next();
        req.begin_execution().unwrap();
        req.complete(Err(BackendError::new(ErrorCode::UnknownOutcome, "dropped")))
            .unwrap();
        composers.tick();
        assert!(matches!(
            composers.states[&key].outbox[0].state,
            LocalDeliveryState::UnknownOutcome(_)
        ));
        transport.commands.lock().unwrap().clear();

        composers
            .retry_local_message(&backend, &snapshot, &key, "local-failed")
            .unwrap();
        let entry = &composers.states[&key].outbox[0];
        assert_eq!(entry.id, "local-failed");
        assert_ne!(entry.wire_client_message_id, "local-failed");
        let rotated = entry.wire_client_message_id.clone();
        assert!(matches!(entry.state, LocalDeliveryState::Sending));
        match &transport.commands.lock().unwrap()[0] {
            Command::PromptWithImages {
                client_message_id, ..
            } => assert_eq!(client_message_id.as_deref(), Some(rotated.as_str())),
            other => panic!("expected PromptWithImages, got {other:?}"),
        }
    }

    #[test]
    fn second_direct_send_queues_behind_active_and_advances_after_delivery() {
        use morino_api::Backend as _;

        let (key, mut state, _rx) = local_state();
        let transport = PromptTransport::new(&key, 1);
        let backend: BackendHandle = transport.clone();
        let service = transport.identity();
        state.opened = Some(service.clone());
        state.bound = Some(DraftMode::Prompt);
        state.drafts.prompt = "first".into();
        let mut composers = Composers {
            states: HashMap::from([(key.clone(), state)]),
            ..Composers::without_persistence()
        };
        let snapshot = test_snapshot(&key);

        let first_intent = SendIntent {
            submission: 1,
            key: key.clone(),
            service: service.clone(),
            generation: snapshot.generation,
            incarnation: snapshot.opening.as_ref().map(|o| o.incarnation),
            slot: DraftMode::Prompt,
            mode: PromptMode::Prompt,
            text: "first".into(),
            images: vec![],
            files: vec![],
            occurrences: vec![],
            binding: composers.states[&key].binding,
            restoration: composers.states[&key].restoration,
            durable_revision: 0,
            client_message_id: Some("local-1".into()),
        };
        composers.send(&backend, &snapshot, first_intent).unwrap();
        assert_eq!(transport.commands.lock().unwrap().len(), 1);
        assert!(matches!(
            composers.states[&key].outbox[0].state,
            LocalDeliveryState::Sending
        ));

        let second_intent = SendIntent {
            submission: 2,
            key: key.clone(),
            service: service.clone(),
            generation: snapshot.generation,
            incarnation: snapshot.opening.as_ref().map(|o| o.incarnation),
            slot: DraftMode::Prompt,
            mode: PromptMode::Prompt,
            text: "second".into(),
            images: vec![],
            files: vec![],
            occurrences: vec![],
            binding: composers.states[&key].binding,
            restoration: composers.states[&key].restoration,
            durable_revision: 0,
            client_message_id: Some("local-2".into()),
        };
        composers.states.get_mut(&key).unwrap().drafts.prompt = "second".into();
        composers.send(&backend, &snapshot, second_intent).unwrap();
        assert_eq!(transport.commands.lock().unwrap().len(), 1);
        assert_eq!(composers.states[&key].outbox.len(), 2);
        assert!(matches!(
            composers.states[&key].outbox[1].state,
            LocalDeliveryState::QueuedBehindActive
        ));

        let first_req = transport.next();
        let req_id = first_req.id().clone();
        first_req.begin_execution().unwrap();
        first_req
            .complete(Ok(CommandResult::Delivered(
                morino_api::commands::DeliveryReceipt {
                    request: req_id,
                    lease: RuntimeLease {
                        service: service.clone(),
                        session: key.clone(),
                        generation: snapshot.generation.unwrap(),
                    },
                    prompt_version: None,
                },
            )))
            .unwrap();
        composers.tick();
        assert!(composers.advance_queued_outbox(&backend, &snapshot));
        assert_eq!(transport.commands.lock().unwrap().len(), 2);
        let second_entry = composers.states[&key]
            .outbox
            .iter()
            .find(|e| e.id == "local-2")
            .unwrap();
        assert!(matches!(second_entry.state, LocalDeliveryState::Sending));
        match &transport.commands.lock().unwrap()[1] {
            Command::PromptWithImages {
                text,
                client_message_id,
                ..
            } => {
                assert_eq!(text, "second");
                assert_eq!(client_message_id.as_deref(), Some("local-2"));
            }
            other => panic!("expected PromptWithImages, got {other:?}"),
        }
    }

    fn follow_up_capabilities() -> InputCapabilities {
        InputCapabilities::new(true, true, false)
    }

    fn prompt_intent(
        key: &SessionKey,
        service: &ServiceId,
        snapshot: &SessionSnapshot,
        state: &DraftState,
        submission: u64,
        text: &str,
        id: &str,
    ) -> SendIntent {
        SendIntent {
            submission,
            key: key.clone(),
            service: service.clone(),
            generation: snapshot.generation,
            incarnation: snapshot.opening.as_ref().map(|o| o.incarnation),
            slot: DraftMode::Prompt,
            mode: PromptMode::Prompt,
            text: text.into(),
            images: vec![],
            files: vec![],
            occurrences: vec![],
            binding: state.binding,
            restoration: state.restoration,
            durable_revision: 0,
            client_message_id: Some(id.into()),
        }
    }

    #[test]
    fn second_send_while_first_is_sending_advances_as_follow_up_queue_even_before_runtime_running()
    {
        use morino_api::Backend as _;

        let (key, mut state, _rx) = local_state();
        let transport = PromptTransport::new(&key, 1);
        let backend: BackendHandle = transport.clone();
        let service = transport.identity();
        state.opened = Some(service.clone());
        state.bound = Some(DraftMode::Prompt);
        state.drafts.prompt = "first".into();
        let mut composers = Composers {
            states: HashMap::from([(key.clone(), state)]),
            ..Composers::without_persistence()
        };
        let mut snapshot = test_snapshot(&key);
        snapshot.input_capabilities = Some(follow_up_capabilities());

        let first = prompt_intent(
            &key,
            &service,
            &snapshot,
            &composers.states[&key],
            1,
            "first",
            "local-1",
        );
        composers.send(&backend, &snapshot, first).unwrap();
        composers.states.get_mut(&key).unwrap().drafts.prompt = "second".into();
        let second = prompt_intent(
            &key,
            &service,
            &snapshot,
            &composers.states[&key],
            2,
            "second",
            "local-2",
        );
        composers.send(&backend, &snapshot, second).unwrap();
        assert_eq!(transport.commands.lock().unwrap().len(), 1);
        assert!(matches!(
            composers.states[&key].outbox[1].state,
            LocalDeliveryState::QueuedBehindActive
        ));

        let first_req = transport.next();
        let req_id = first_req.id().clone();
        first_req.begin_execution().unwrap();
        first_req
            .complete(Ok(CommandResult::Delivered(
                morino_api::commands::DeliveryReceipt {
                    request: req_id,
                    lease: RuntimeLease {
                        service: service.clone(),
                        session: key.clone(),
                        generation: snapshot.generation.unwrap(),
                    },
                    prompt_version: None,
                },
            )))
            .unwrap();
        composers.tick();
        assert!(composers.states[&key].outbox[1].queue_as_follow_up);
        assert!(composers.advance_queued_outbox(&backend, &snapshot));
        assert_eq!(transport.commands.lock().unwrap().len(), 2);
        match &transport.commands.lock().unwrap()[1] {
            Command::PromptWithImages {
                text,
                mode,
                client_message_id,
                ..
            } => {
                assert_eq!(text, "second");
                assert_eq!(*mode, PromptMode::FollowUp);
                assert_eq!(client_message_id.as_deref(), None);
            }
            other => panic!("expected PromptWithImages follow-up, got {other:?}"),
        }
        let pending = composers
            .in_flight_follow_up(&key)
            .expect("in-flight follow-up");
        assert_eq!(pending.text, "second");
    }

    #[test]
    fn second_send_while_first_is_delivered_awaiting_echo_dispatches_as_follow_up_immediately() {
        use morino_api::Backend as _;

        let (key, mut state, _rx) = local_state();
        let transport = PromptTransport::new(&key, 1);
        let backend: BackendHandle = transport.clone();
        let service = transport.identity();
        state.opened = Some(service.clone());
        state.bound = Some(DraftMode::Prompt);
        state.drafts.prompt = "first".into();
        let mut composers = Composers {
            states: HashMap::from([(key.clone(), state)]),
            ..Composers::without_persistence()
        };
        let mut snapshot = test_snapshot(&key);
        snapshot.input_capabilities = Some(follow_up_capabilities());

        let first = prompt_intent(
            &key,
            &service,
            &snapshot,
            &composers.states[&key],
            1,
            "first",
            "local-1",
        );
        composers.send(&backend, &snapshot, first).unwrap();
        let first_req = transport.next();
        let req_id = first_req.id().clone();
        first_req.begin_execution().unwrap();
        first_req
            .complete(Ok(CommandResult::Delivered(
                morino_api::commands::DeliveryReceipt {
                    request: req_id,
                    lease: RuntimeLease {
                        service: service.clone(),
                        session: key.clone(),
                        generation: snapshot.generation.unwrap(),
                    },
                    prompt_version: None,
                },
            )))
            .unwrap();
        composers.tick();
        assert!(matches!(
            composers.states[&key].outbox[0].state,
            LocalDeliveryState::DeliveredAwaitingEcho
        ));

        composers.states.get_mut(&key).unwrap().drafts.prompt = "second".into();
        let second = prompt_intent(
            &key,
            &service,
            &snapshot,
            &composers.states[&key],
            2,
            "second",
            "local-2",
        );
        composers.send(&backend, &snapshot, second).unwrap();
        assert_eq!(composers.states[&key].drafts.prompt, "");
        assert_eq!(composers.states[&key].outbox.len(), 1);
        assert_eq!(transport.commands.lock().unwrap().len(), 2);
        match &transport.commands.lock().unwrap()[1] {
            Command::PromptWithImages {
                text,
                mode,
                client_message_id,
                ..
            } => {
                assert_eq!(text, "second");
                assert_eq!(*mode, PromptMode::FollowUp);
                assert_eq!(client_message_id.as_deref(), None);
            }
            other => panic!("expected PromptWithImages follow-up, got {other:?}"),
        }
        let pending = composers
            .in_flight_follow_up(&key)
            .expect("in-flight follow-up");
        assert_eq!(pending.text, "second");
    }

    #[test]
    fn second_send_after_first_failed_dispatches_as_direct_prompt() {
        use morino_api::Backend as _;

        let (key, mut state, _rx) = local_state();
        let transport = PromptTransport::new(&key, 1);
        let backend: BackendHandle = transport.clone();
        let service = transport.identity();
        state.opened = Some(service.clone());
        state.bound = Some(DraftMode::Prompt);
        state.drafts.prompt = "first".into();
        let mut composers = Composers {
            states: HashMap::from([(key.clone(), state)]),
            ..Composers::without_persistence()
        };
        let mut snapshot = test_snapshot(&key);
        snapshot.input_capabilities = Some(follow_up_capabilities());

        let first = prompt_intent(
            &key,
            &service,
            &snapshot,
            &composers.states[&key],
            1,
            "first",
            "local-1",
        );
        composers.send(&backend, &snapshot, first).unwrap();
        composers.states.get_mut(&key).unwrap().drafts.prompt = "second".into();
        let second = prompt_intent(
            &key,
            &service,
            &snapshot,
            &composers.states[&key],
            2,
            "second",
            "local-2",
        );
        composers.send(&backend, &snapshot, second).unwrap();

        let first_req = transport.next();
        first_req.begin_execution().unwrap();
        first_req
            .complete(Err(BackendError::new(ErrorCode::Rejected, "refused")))
            .unwrap();
        composers.tick();
        assert!(!composers.states[&key].outbox[1].queue_as_follow_up);
        assert!(composers.advance_queued_outbox(&backend, &snapshot));
        match &transport.commands.lock().unwrap()[1] {
            Command::PromptWithImages {
                text,
                mode,
                client_message_id,
                ..
            } => {
                assert_eq!(text, "second");
                assert_eq!(*mode, PromptMode::Prompt);
                assert_eq!(client_message_id.as_deref(), Some("local-2"));
            }
            other => panic!("expected direct PromptWithImages, got {other:?}"),
        }
        assert!(composers.in_flight_follow_up(&key).is_none());
    }

    #[test]
    fn second_send_advances_as_follow_up_after_echo_confirms_first_before_running() {
        use morino_api::Backend as _;

        let (key, mut state, _rx) = local_state();
        let transport = PromptTransport::new(&key, 1);
        let backend: BackendHandle = transport.clone();
        let service = transport.identity();
        state.opened = Some(service.clone());
        state.bound = Some(DraftMode::Prompt);
        state.drafts.prompt = "first".into();
        let mut composers = Composers {
            states: HashMap::from([(key.clone(), state)]),
            ..Composers::without_persistence()
        };
        let mut snapshot = test_snapshot(&key);
        snapshot.input_capabilities = Some(follow_up_capabilities());

        let first = prompt_intent(
            &key,
            &service,
            &snapshot,
            &composers.states[&key],
            1,
            "first",
            "local-1",
        );
        composers.send(&backend, &snapshot, first).unwrap();
        composers.states.get_mut(&key).unwrap().drafts.prompt = "second".into();
        let second = prompt_intent(
            &key,
            &service,
            &snapshot,
            &composers.states[&key],
            2,
            "second",
            "local-2",
        );
        composers.send(&backend, &snapshot, second).unwrap();

        assert!(composers.confirm_local_messages(&key, &["local-1".into()]));
        assert_eq!(composers.states[&key].outbox.len(), 1);
        assert!(composers.states[&key].outbox[0].queue_as_follow_up);
        assert!(composers.advance_queued_outbox(&backend, &snapshot));
        match &transport.commands.lock().unwrap()[1] {
            Command::PromptWithImages {
                text,
                mode,
                client_message_id,
                ..
            } => {
                assert_eq!(text, "second");
                assert_eq!(*mode, PromptMode::FollowUp);
                assert_eq!(client_message_id.as_deref(), None);
            }
            other => panic!("expected PromptWithImages follow-up, got {other:?}"),
        }
    }
}
