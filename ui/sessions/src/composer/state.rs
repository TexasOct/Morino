//! The composer's retained UI-thread state: the native binding, the local edit
//! FIFO, Adopted proofs, completion, composition pin and pending submissions.
//!
//! The app owns page/selection/navigation and its published model; the
//! composer reads app-owned facts through [`ComposerModel`], either directly or
//! from a narrow retained-host projection. Tracked and untracked reads retain
//! their original reactive behaviour. Intents
//! leave only through [`SessionPort`].
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use nsh_core::prelude::*;
use octarium_api::{ServiceId, SessionKey, WorkspaceKey};
use octarium_domain::session::DraftMode;

use super::{
    binding::{Binding, Proposal, Source},
    completion::{Completion, FileSearchView, Insertion, Intent, Scope},
    edits::{
        EditAck, LocalEdit, admit_binding_acks, confirm_local_edits, coordinate_native_event,
        coordination_pending, handoff_pending, pending_text, propose_insertion, propose_ordinary,
        submit_first_edit,
    },
    port::{CompositionPin, SessionPort},
    protocol::{CompletionEvent, CompletionPolicy, EditorEvent, EditorMeasure, EditorRequest},
};
use crate::{
    controller::{
        AttachmentSource, ImportAttachments, QueueIntent, RemoveAttachment, SendIntent,
        SettingsSubmission, StopIntent, mailbox::Watermarks,
    },
    reading::row::SessionRow,
};

/// The facts the composer reads from the frame's projection, and the one
/// place it reports a refusal. The plugin supplies this value; no client
/// model trait is involved.
#[derive(Clone, Default, PartialEq)]
pub struct ComposerModel {
    pub request: u64,
    pub connected: bool,
    pub workspace: Option<WorkspaceKey>,
    pub service: Option<ServiceId>,
    pub sessions: Vec<SessionRow>,
    pub permission_submission: u64,
    pub error: Option<String>,
}

impl ComposerModel {
    /// The current connection request fence.
    pub fn request(&self) -> u64 {
        self.request
    }

    pub fn connected(&self) -> bool {
        self.connected
    }

    /// The workspace whose observation the model currently describes.
    pub fn workspace(&self) -> Option<&WorkspaceKey> {
        self.workspace.as_ref()
    }

    pub fn service(&self) -> Option<&ServiceId> {
        self.service.as_ref()
    }

    pub fn sessions(&self) -> &[SessionRow] {
        &self.sessions
    }

    /// The worker's permission-response processing watermark.
    pub fn permission_submission(&self) -> u64 {
        self.permission_submission
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn set_error(&mut self, error: String) {
        self.error = Some(error);
    }
}

/// One allocator per shared SessionPort. Pane-local composers must not reuse
/// submission IDs against that worker's scalar processing watermarks.
#[derive(Clone, Default)]
pub struct ComposerSequencer(Rc<Cell<u64>>);

impl ComposerSequencer {
    fn next_after(&self, floor: u64) -> Option<u64> {
        let next = self.0.get().max(floor).checked_add(1)?;
        self.0.set(next);
        Some(next)
    }
}

/// What the Model picker's search field holds. It lives on the composer
/// because the popup re-renders with the composer: a field that owned its own
/// signal would be rebuilt empty on the next render and lose the typed text.
#[derive(Clone, Copy)]
pub struct PickerSearch {
    query: Signal<String>,
    focused: Signal<bool>,
    composing: Signal<bool>,
}

impl Default for PickerSearch {
    fn default() -> Self {
        Self::new()
    }
}

impl PickerSearch {
    pub fn new() -> Self {
        Self {
            query: signal(String::new()),
            focused: signal(false),
            composing: signal(false),
        }
    }

    pub fn query(&self) -> Signal<String> {
        self.query
    }

    pub fn focused(&self) -> Signal<bool> {
        self.focused
    }

    pub fn composing(&self) -> Signal<bool> {
        self.composing
    }

    /// Forget the text and the focus the closing popup held.
    pub fn clear(&self) {
        self.query.set(String::new());
        self.composing.set(false);
        self.focused.set(false);
    }
}

#[derive(Clone, Default, PartialEq, Eq)]
struct FileSearchState {
    request: u64,
    workspace: Option<WorkspaceKey>,
    view: FileSearchView,
}

fn file_search_state_from_result(
    request: u64,
    workspace: WorkspaceKey,
    query: String,
    result: Result<Vec<octarium_api::files::WorkspaceFileMatch>, String>,
) -> FileSearchState {
    match result {
        Ok(matches) => FileSearchState {
            request,
            workspace: Some(workspace),
            view: FileSearchView {
                query: Some(query),
                matches: std::sync::Arc::new(matches),
                error: None,
            },
        },
        Err(error) => FileSearchState {
            request,
            workspace: Some(workspace),
            view: FileSearchView {
                query: Some(query),
                matches: Default::default(),
                error: Some(error),
            },
        },
    }
}

#[derive(Clone, PartialEq)]
struct PendingSend {
    request: u64,
    intent: SendIntent,
    defer_until_idle: bool,
}

#[derive(Clone)]
pub struct Composer {
    model: Signal<ComposerModel>,
    selected: Signal<Option<SessionKey>>,
    composition_pin: Rc<RefCell<Option<CompositionPin>>>,
    port: Option<Rc<dyn SessionPort>>,
    on_composition_end: Rc<dyn Fn()>,
    composing: Signal<bool>,
    current: Memo<Option<SessionRow>>,
    editor_value: Memo<String>,
    has_committed_text: Memo<bool>,
    edits: Signal<Vec<LocalEdit>>,
    applied_edits: Signal<Vec<EditAck>>,
    composition_text: Signal<String>,
    composition_row: Signal<Option<SessionRow>>,
    deferred_send: Signal<Option<Rc<PendingSend>>>,
    awaiting_submission: Signal<Option<(SessionKey, u64)>>,
    submission_sequence: Signal<u64>,
    awaiting_stop: Signal<Option<u64>>,
    stop_sequence: Signal<u64>,
    awaiting_queue: Signal<Option<u64>>,
    binding: Signal<Binding>,
    native_request: Signal<EditorRequest>,
    native_measure: Signal<Option<EditorMeasure>>,
    binding_acks: Signal<Vec<Proposal>>,
    adopted_row: Signal<Option<SessionRow>>,
    editor_rows: Signal<Vec<(u64, SessionRow)>>,
    completion: Signal<Completion>,
    file_search: Signal<FileSearchState>,
    file_search_owner: nsh_core::element::reactive::Owner,
    file_search_dispatched: Rc<RefCell<Option<(u64, WorkspaceKey, String, u64)>>>,
    file_search_task: Rc<RefCell<Option<nsh_core::element::Spawned<()>>>>,
    file_search_seq: Rc<Cell<u64>>,
    settings_sequence: Signal<u64>,
    settings_awaiting: Signal<Option<(u64, bool)>>,
    sequencer: ComposerSequencer,
    /// Renders authored status text for the native editor request. The app
    /// hands over its shell copy; the composer never owns a second locale.
    render: Rc<dyn Fn(&octarium_i18n::message::UiText) -> String>,
    picker_search: PickerSearch,
}

thread_local! {
    static FALLBACK_COPY: std::cell::RefCell<Option<octarium_i18n::I18n>> =
        const { std::cell::RefCell::new(None) };
}

fn fallback_render(text: &octarium_i18n::message::UiText) -> String {
    FALLBACK_COPY.with(|slot| {
        slot.borrow_mut()
            .get_or_insert_with(|| {
                octarium_i18n::I18n::new(
                    octarium_domain::settings::locale::SupportedLocale::default(),
                )
            })
            .render(text)
    })
}

impl Composer {
    /// `selected` stays app-owned; the composer only reads it. `on_composition_end` runs after a
    /// composition is released, inside a tracked model read, so the app can reconcile its
    /// selection.
    pub fn new(
        model: Signal<ComposerModel>,
        selected: Signal<Option<SessionKey>>,
        port: Option<Rc<dyn SessionPort>>,
        on_composition_end: Rc<dyn Fn()>,
    ) -> Self {
        Self::with_sequencer(
            model,
            selected,
            port,
            on_composition_end,
            ComposerSequencer::default(),
        )
    }

    /// Retained pane composers sharing a port also share its submission IDs.
    pub fn with_sequencer(
        model: Signal<ComposerModel>,
        selected: Signal<Option<SessionKey>>,
        port: Option<Rc<dyn SessionPort>>,
        on_composition_end: Rc<dyn Fn()>,
        sequencer: ComposerSequencer,
    ) -> Self {
        let edits = signal(Vec::<LocalEdit>::new());
        let composing = signal(false);
        let composition_text = signal(String::new());
        let composition_row = signal(None::<SessionRow>);
        let protocol = Binding::new();
        let native_request = signal(protocol.output.clone());
        let binding = signal(protocol);
        let current = computed(move || {
            if composing.get() {
                return composition_row.get();
            }
            model.with(|model| {
                model
                    .sessions()
                    .iter()
                    .find(|row| Some(&row.key) == selected.get().as_ref())
                    .cloned()
            })
        });
        let editor_value = computed(move || {
            if composing.get() {
                return composition_text.get();
            }
            let Some((key, slot, binding)) = current
                .get()
                .map(|row| (row.key.clone(), row.composer.slot, row.composer.binding))
            else {
                return String::new();
            };
            edits
                .with(|edits| pending_text(edits, &key, slot, binding))
                .or_else(|| {
                    current
                        .get()
                        .filter(|row| row.key == key && row.composer.slot == slot)
                        .map(|row| row.composer.text.clone())
                })
                .unwrap_or_default()
        });
        Self {
            model,
            selected,
            composition_pin: Rc::default(),
            port,
            on_composition_end,
            composing,
            current,
            editor_value,
            has_committed_text: computed(move || {
                editor_value.with(|text| !text.trim().is_empty())
                    || current.with(|current| {
                        current.as_ref().is_some_and(|row| {
                            !row.composer.images.is_empty() || !row.composer.files.is_empty()
                        })
                    })
            }),
            edits,
            applied_edits: signal(Vec::new()),
            composition_text,
            composition_row,
            deferred_send: signal(None),
            awaiting_submission: signal(None),
            submission_sequence: signal(0),
            awaiting_stop: signal(None),
            stop_sequence: signal(0),
            awaiting_queue: signal(None),
            binding,
            native_request,
            native_measure: signal(None),
            binding_acks: signal(Vec::new()),
            adopted_row: signal(None),
            editor_rows: signal(Vec::new()),
            completion: signal(Completion::default()),
            file_search: signal(FileSearchState::default()),
            file_search_owner: nsh_core::element::reactive::Owner::current(),
            file_search_dispatched: Rc::default(),
            file_search_task: Rc::default(),
            file_search_seq: Rc::new(Cell::new(0)),
            settings_sequence: signal(0),
            settings_awaiting: signal(None),
            sequencer,
            render: Rc::new(fallback_render),
            picker_search: PickerSearch::new(),
        }
    }

    /// The app's shell copy renders authored status for the native editor.
    pub fn with_render(
        mut self,
        render: Rc<dyn Fn(&octarium_i18n::message::UiText) -> String>,
    ) -> Self {
        self.render = render;
        self
    }

    /// Register the editor and completion synchronizing effects. The app calls
    /// this after its own effects so their original registration order holds.
    pub fn start(&self) {
        let syncing = self.clone();
        effect(move || syncing.sync_editor());
        let completing = self.clone();
        effect(move || completing.sync_completion());
        // A deferred send wakes only when the published row changes: the
        // turn's delivery mode and durable draft are the readiness facts.
        let queued = self.clone();
        effect(move || {
            let _ = queued.current.with(|current| {
                current.as_ref().map(|row| {
                    (
                        row.composer.mode,
                        row.composer.sendable,
                        row.composer.defer_until_idle,
                        row.composer.durable_revision,
                        row.composer.editable,
                    )
                })
            });
            queued.flush_send();
        });
    }

    /// Whether this host still owns unresolved native or worker custody.
    /// This is observation only: absence of a model row is not cancellation.
    pub fn retention_pending(&self) -> bool {
        self.composing.get()
            || !self.edits.with(Vec::is_empty)
            || !self.applied_edits.with(Vec::is_empty)
            || !self.binding_acks.with(Vec::is_empty)
            || self
                .completion
                .with(|completion| completion.insertion.is_some())
            || self.deferred_send.with(|pending| {
                pending
                    .as_ref()
                    .is_some_and(|pending| !pending.defer_until_idle)
            })
            || self.awaiting_submission.get().is_some()
            || self.awaiting_stop.get().is_some()
            || self.awaiting_queue.get().is_some()
            || self.settings_awaiting.get().is_some()
            || if self.desired_source().is_some() {
                self.handoff_pending()
            } else {
                self.binding.with(|binding| {
                    binding.failure().is_some()
                        || binding
                            .proposal()
                            .is_some_and(|proposal| !binding.ready(&proposal.source))
                        || binding
                            .latest_adopted_snapshot()
                            .is_some_and(|(source, _, _)| !binding.ready(&source))
                })
            }
    }

    /// The composition pin; the app reads it to freeze layout and selection.
    pub fn composing(&self) -> Signal<bool> {
        self.composing
    }

    /// The selected session row, pinned to the adopted row during composition.
    pub fn current(&self) -> Memo<Option<SessionRow>> {
        self.current
    }

    pub fn editor_value(&self) -> Memo<String> {
        self.editor_value
    }

    /// Changes when a user submission is accepted by the session port.
    pub fn submission_sequence(&self) -> ReadSignal<u64> {
        self.submission_sequence.read_only()
    }

    pub fn port(&self) -> Option<&Rc<dyn SessionPort>> {
        self.port.as_ref()
    }

    /// Permission choices share the same worker sequence across retained panes.
    pub(crate) fn next_permission_submission(&self, floor: u64) -> Option<u64> {
        self.sequencer.next_after(floor)
    }

    /// The app's published model, for views that check current authority.
    pub fn model(&self) -> Signal<ComposerModel> {
        self.model
    }

    /// The Model picker's search text, kept across renders of the popup.
    pub fn picker_search(&self) -> PickerSearch {
        self.picker_search
    }

    pub(crate) fn needs_submission(&self) -> bool {
        !self.edits.with_untracked(Vec::is_empty)
            || !self.binding_acks.with_untracked(Vec::is_empty)
    }

    pub(crate) fn needs_settlement(&self) -> bool {
        !self.applied_edits.with_untracked(Vec::is_empty)
            || self.deferred_send.with_untracked(Option::is_some)
            || self.composition_pin.borrow().is_some()
    }

    /// Frame step 1–2: submit the FIFO head, then retry Adopted proofs. Local
    /// version zero means mailbox contention, not rejected text.
    pub fn submit_pending(&self) {
        let Some(port) = &self.port else {
            return;
        };
        let (model, edits, completion) = (self.model, self.edits, self.completion);
        edits.update(|edits| {
            completion.update(|completion| {
                if let Err(error) = submit_first_edit(
                    edits,
                    completion,
                    |key, slot, binding, restoration, text| {
                        port.edit(key, slot, binding, restoration, text)
                    },
                ) {
                    model.update(|model| model.set_error(error));
                }
            });
        });
        retry_binding_acks(port.as_ref(), self.binding_acks, self.edits, self.model);
    }

    /// Frame step 3, only for a model the app accepted: release submissions
    /// the worker has processed. A watermark is processing, not success.
    pub fn observe_watermarks(&self, watermarks: Watermarks) {
        if self
            .awaiting_queue
            .get()
            .is_some_and(|pending| watermarks.queue >= pending)
        {
            self.awaiting_queue.set(None);
        }
        if self
            .settings_awaiting
            .get()
            .is_some_and(|(pending, _)| watermarks.settings >= pending)
        {
            self.settings_awaiting.set(None);
        }
        if self.awaiting_submission.with(|pending| {
            pending
                .as_ref()
                .is_some_and(|(_, pending)| watermarks.send >= *pending)
        }) {
            self.awaiting_submission.set(None);
        }
        if self
            .awaiting_stop
            .get()
            .is_some_and(|pending| watermarks.stop >= pending)
        {
            self.awaiting_stop.set(None);
        }
    }

    /// Frame step 5: take exact EditAcks and retire their edits once the
    /// published row caught up. Runs even when the app rejected a model.
    pub fn retire_applied(&self) {
        let Some(port) = &self.port else {
            return;
        };
        self.retire_applied_edits(port.take_applied_edits());
    }

    /// The app drains its shared port once and broadcasts exact acknowledgments.
    /// Nonmatching session/binding/restoration/version tuples cannot retire edits.
    pub fn retire_applied_edits(&self, acknowledged: Vec<EditAck>) {
        let (applied_edits, edits, completion) = (self.applied_edits, self.edits, self.completion);
        applied_edits.update(|pending| pending.extend(acknowledged));
        self.model.with_untracked(|current| {
            applied_edits.update(|pending| {
                edits.update(|edits| {
                    completion.update(|completion| {
                        let edit_version = |key: &SessionKey| {
                            current
                                .sessions()
                                .iter()
                                .find(|row| &row.key == key)
                                .map(|row| row.composer.edit_version)
                        };
                        confirm_local_edits(edits, pending, edit_version, completion);
                    })
                });
            });
        });
        self.release_composition_pin_if_settled();
        self.flush_send();
    }

    pub fn session_settings_unavailable(&self, intent: &SettingsSubmission) -> bool {
        (intent.input.switches_agent()
            && (self.deferred_send.with(Option::is_some)
                || self.awaiting_submission.with(Option::is_some)))
            || self.model.with(|model| {
                !model.connected() || model.workspace() != Some(&intent.target.session.workspace)
            })
            || self.current.with(|current| {
                current.as_ref().is_none_or(|row| {
                    row.generation != intent.target.generation
                        || row.incarnation != Some(intent.target.incarnation)
                        || row
                            .session_settings
                            .target
                            .as_ref()
                            .is_none_or(|target| !target.same_authority(&intent.target))
                        || !row.session_settings.advertised(&intent.input)
                })
            })
    }

    pub fn session_settings_disabled(&self, intent: &SettingsSubmission) -> bool {
        self.session_settings_unavailable(intent)
    }

    pub fn session_settings(&self, intent: SettingsSubmission) {
        self.try_session_settings(intent);
    }

    pub(super) fn try_session_settings(&self, mut intent: SettingsSubmission) -> bool {
        if self.session_settings_disabled(&intent) {
            return false;
        }
        let Some(submission) = self.sequencer.next_after(self.settings_sequence.get()) else {
            return false;
        };
        intent.submission = submission;
        if let Some(port) = &self.port {
            let switches_agent = intent.input.switches_agent();
            match port.session_settings(intent) {
                Ok(()) => {
                    self.settings_sequence.set(submission);
                    self.settings_awaiting
                        .set(Some((submission, switches_agent)));
                    return true;
                }
                Err(error) => self.model.update(|model| model.set_error(error)),
            }
        }
        false
    }

    fn desired_source(&self) -> Option<Source> {
        // Keep the tracked row read, but own only the source identity. Cloning
        // the row here also copies settings, queue and attachment presentation
        // data on every gate evaluation.
        self.current.with(|current| {
            current.as_ref().map(|row| {
                self.binding.with(|binding| {
                    binding.source(
                        row.key.clone(),
                        row.composer.slot,
                        row.composer.binding,
                        row.composer.restoration,
                    )
                })
            })
        })
    }

    fn sync_editor(&self) {
        let completion = self.completion.get();
        let edits = self.edits.get();
        let acks = self.binding_acks.get();
        let Some(row) = self.current.get() else {
            // Withdraw editability without inventing a source or erasing bytes.
            // Old committed callbacks still carry their original adopted owner.
            let mut next = self.binding.get_untracked();
            if let Some(proposal) = next.revocation()
                && next
                    .propose(proposal, coordination_pending(&completion, &edits, &acks))
                    .is_ok()
            {
                self.native_request.set(next.output.clone());
                self.binding.set(next);
            }
            return;
        };
        let source = self.binding.with_untracked(|binding| {
            binding.source(
                row.key.clone(),
                row.composer.slot,
                row.composer.binding,
                row.composer.restoration,
            )
        });
        let mut request = self.native_request.get_untracked();
        request.text = self.editor_value.get();
        // Requested caret is one-shot and cannot inherit from the prior request.
        request.selection = None;
        request.completion_precondition = None;
        request.editable = row.composer.editable;
        request.status = (self.render)(&row.composer.status);
        request.accessibility_label = match row.composer.slot {
            DraftMode::Prompt => "Message draft",
            DraftMode::Steer => "Steering draft",
            DraftMode::FollowUp => "Follow-up draft",
        }
        .into();
        let proposal = Proposal {
            request,
            source,
            authority_request: self.model.with(|model| model.request()),
            observed_context: Some((row.generation, row.incarnation)),
            predecessor: None,
        };
        // Track native protocol transitions without subscribing this effect to its
        // own writes. The request signal changes only for an admitted proposal.
        let result = self.binding.with_untracked(|binding| {
            let mut next = binding.clone();
            let result = propose_ordinary(&mut next, proposal, &completion, &edits, &acks);
            (next, result)
        });
        let (next, admission) = result;
        if let Err(error) = admission {
            if self
                .model
                .with_untracked(|model| model.error() != Some(error.as_str()))
            {
                self.model.update(|model| model.set_error(error));
            }
            return;
        }
        if next.output != self.native_request.get_untracked() {
            self.editor_rows.update(|rows| {
                rows.push((next.output.request_id, row));
                if rows.len() > 32 {
                    rows.remove(0);
                }
            });
            self.native_request.set(next.output.clone());
        }
        self.binding.set(next);
    }

    pub fn editor_request(&self) -> EditorRequest {
        self.native_request.get()
    }

    pub fn editor_proposal(&self) -> Option<Proposal> {
        self.binding.with(Binding::proposal)
    }

    pub fn editor_failure(&self) -> Option<String> {
        self.binding.with(Binding::failure)
    }

    /// Permission controls may act only from the real, currently adopted editor source.
    pub fn permission_source(&self) -> Option<Proposal> {
        if self.composing.get() || self.handoff_pending() {
            return None;
        }
        self.adopted_source()
    }

    /// Attachment addition stays available during IME composition as long as the
    /// current adopted draft is editable and no other handoff is pending.
    pub fn attachment_add_source(&self) -> Option<Proposal> {
        if self.handoff_pending_for_attachment() {
            return None;
        }
        self.adopted_source_ignoring_marked()
    }

    /// Presentation-only distinction: local ordinary edits still block every
    /// command until exact ACK/model settlement, but are not an unavailable
    /// source. Never use this predicate as command authority.
    pub fn ordinary_edit_sync(&self) -> bool {
        if self.composing.get()
            || self.awaiting_submission.with(Option::is_some)
            || self
                .completion
                .with(|completion| completion.insertion.is_some())
            || !self.binding_acks.with(Vec::is_empty)
        {
            return false;
        }
        self.adopted_source().is_some_and(|proposal| {
            proposal.request.editable
                && self
                    .edits
                    .with(|edits| super::edits::ordinary_edits_pending(edits, &proposal.source))
        })
    }

    /// Presentation-only: ordinary edits (with or without IME) keep the
    /// paperclip visually active until exact ACK/model settlement.
    pub fn ordinary_edit_transient_for_add(&self) -> bool {
        if self.awaiting_submission.with(Option::is_some)
            || self
                .completion
                .with(|completion| completion.insertion.is_some())
            || !self.binding_acks.with(Vec::is_empty)
        {
            return false;
        }
        let ordinary_pending = self
            .adopted_source_ignoring_marked()
            .is_some_and(|proposal| {
                proposal.request.editable
                    && self
                        .edits
                        .with(|edits| super::edits::ordinary_edits_pending(edits, &proposal.source))
            });
        ordinary_pending
            && self.current.with(|current| {
                current
                    .as_ref()
                    .is_some_and(|row| row.composer.editable && row.composer.removable)
            })
    }

    /// Presentation-only: the user's own ordinary edits are the only reason the
    /// published row still looks unready. A keystroke that has not received its
    /// exact ACK yet never withdraws a visible capability, so the actions keep
    /// their ready skin; the command gates (`send_disabled`,
    /// `attachment_remove_disabled`) still wait for the exact ACK. Never use
    /// this predicate as command authority.
    pub fn ordinary_edit_transient(&self) -> bool {
        self.ordinary_edit_sync()
            && self.current.with(|current| {
                current.as_ref().is_some_and(|row| {
                    // Editability and removable-custody come from worker
                    // authority, not from local dirtiness; a revocation must
                    // dim immediately even mid-typing.
                    row.composer.editable && row.composer.removable
                })
            })
    }

    fn adopted_source(&self) -> Option<Proposal> {
        self.adopted_source_inner(true)
    }

    fn adopted_source_ignoring_marked(&self) -> Option<Proposal> {
        self.adopted_source_inner(false)
    }

    fn adopted_source_inner(&self, require_unmarked: bool) -> Option<Proposal> {
        let proposal = self.editor_proposal()?;
        let valid = self.current.with(|current| {
            let Some(current) = current.as_ref() else {
                return false;
            };
            self.adopted_row.with(|adopted| {
                let Some(adopted) = adopted.as_ref() else {
                    return false;
                };
                self.model.with(|model| {
                    model.connected()
                        && proposal.authority_request == model.request()
                        && model.workspace() == Some(&current.key.workspace)
                        && self.selected.get().as_ref() == Some(&current.key)
                }) && proposal.source.key.as_ref() == Some(&current.key)
                    && proposal.source.slot == current.composer.slot
                    && proposal.source.binding == current.composer.binding
                    && proposal.source.restoration == current.composer.restoration
                    && adopted.key == current.key
                    && adopted.generation == current.generation
                    && adopted.incarnation == current.incarnation
                    && proposal.observed_context == Some((adopted.generation, adopted.incarnation))
                    && self.binding.with(|binding| {
                        if require_unmarked {
                            binding.ready(&proposal.source)
                        } else {
                            binding.owns_adopted_source(&proposal.source)
                        }
                    })
            })
        });
        valid.then_some(proposal)
    }

    /// Presentation only: measurement cannot settle any native or worker receipt.
    pub fn editor_measure(&self, measure: EditorMeasure) {
        if measure.valid() && self.native_measure.get_untracked() != Some(measure) {
            self.native_measure.set(Some(measure));
        }
    }

    pub fn native_measure(&self) -> Option<EditorMeasure> {
        self.native_measure.get()
    }

    pub fn editor_event(&self, event: &EditorEvent) {
        batch(|| self.receive_editor_event(event));
    }

    fn receive_editor_event(&self, event: &EditorEvent) {
        let mut received = None;
        let mut completion = self.completion.get_untracked();
        self.binding.update(|binding| {
            self.edits.update(|edits| {
                self.binding_acks.update(|acks| {
                    received = Some(coordinate_native_event(
                        binding,
                        event,
                        &mut completion,
                        edits,
                        acks,
                    ));
                });
            });
        });
        let effects = received.expect("native event processed synchronously");
        self.completion.set(completion);
        if let Some(error) = effects.error {
            self.model.update(|model| model.set_error(error));
        }
        if let Some((source, text, active)) = effects.composition {
            self.composition_from_source(source, text, active);
        }
        if let Some(proposal) = effects.adopted {
            self.adopted_row.set(self.editor_rows.with(|rows| {
                rows.iter()
                    .find(|(id, _)| *id == proposal.request.request_id)
                    .map(|(_, row)| row.clone())
            }));
        }
        if let Some(port) = &self.port {
            retry_binding_acks(port.as_ref(), self.binding_acks, self.edits, self.model);
        }
        self.sync_editor();
    }

    fn composition_from_source(&self, source: Source, text: String, active: bool) {
        if active && !self.composing.get() {
            *self.composition_pin.borrow_mut() = self
                .port
                .as_ref()
                .zip(source.key.as_ref())
                .and_then(|(port, key)| port.pin_composition(key));
            let row = self
                .model
                .with(|model| {
                    model
                        .sessions()
                        .iter()
                        .find(|row| {
                            Some(&row.key) == source.key.as_ref()
                                && row.composer.slot == source.slot
                                && row.composer.binding == source.binding
                                && row.composer.restoration == source.restoration
                        })
                        .cloned()
                })
                .or_else(|| self.adopted_row.get());
            // Pin the actual adopted row, never a newer model's binding.
            self.composition_row.set(row);
        }
        self.composition_text.set(text);
        self.composing.set(active);
        if !active {
            self.composition_row.set(None);
            self.release_composition_pin_if_settled();
            (self.on_composition_end)();
        }
    }

    fn release_composition_pin_if_settled(&self) {
        // Unmark captures a final edit. Keep protecting the draft until the
        // worker has acknowledged it, including during mailbox backpressure.
        if !self.composing.get_untracked() && self.edits.with_untracked(Vec::is_empty) {
            self.composition_pin.borrow_mut().take();
        }
    }

    fn completion_scope(&self) -> Option<Scope> {
        let row = self.current.get()?;
        let (source, mut snapshot, adopted) =
            self.binding.with(Binding::latest_adopted_snapshot)?;
        if Some(&row.key) != source.key.as_ref()
            || row.composer.slot != source.slot
            || row.composer.binding != source.binding
            || row.composer.restoration != source.restoration
            || row.session_settings.agent_switch_pending
            || self.local_agent_switch_pending()
            || self.composing.get()
            || !self.binding.with(|binding| binding.ready(&source))
        {
            return None;
        }
        snapshot.editable &= row.composer.editable;
        Some(Scope {
            request: self.model.with(|model| model.request()),
            source,
            snapshot,
            adopted,
            target: row.completion.target.clone(),
        })
    }

    fn sync_completion(&self) {
        let scope = self.completion_scope();
        let view = self
            .current
            .get()
            .map(|row| row.completion.clone())
            .unwrap_or_default();
        let file_state = self.file_search.get();
        let workspace = scope
            .as_ref()
            .and_then(|s| s.source.key.as_ref())
            .map(|key| key.workspace.clone());
        let active_files = scope
            .as_ref()
            .filter(|s| {
                file_state.request == s.request
                    && file_state.workspace.is_some()
                    && file_state.workspace == workspace
            })
            .map(|_| &file_state.view);
        let mut completion = self.completion.get_untracked();
        completion.set_blocked(
            self.edits.with(|edits| !edits.is_empty())
                || self.binding_acks.with(|acks| !acks.is_empty()),
        );
        self.model.with_untracked(|model| {
            for row in model.sessions() {
                completion.acknowledge_discovery(
                    model.request(),
                    &row.key,
                    row.completion.submission,
                );
            }
        });
        let outcome = completion.sync_with_files(scope.clone(), &view, active_files);
        if outcome.discover_commands
            && let Some((request, intent)) = completion.discovery()
            && let Some(port) = &self.port
            && let Err(error) = port.discover_commands(request, intent)
        {
            completion.refuse_admission(error);
        }
        if let Some(query) = outcome.search_files {
            if let (Some(scope), Some(workspace), Some(port)) = (scope, workspace, &self.port) {
                let already_dispatched = self.file_search_dispatched.borrow().as_ref().is_some_and(
                    |(req, ws, q, _)| *req == scope.request && ws == &workspace && q == &query,
                );
                if !already_dispatched {
                    if let Some(previous) = self.file_search_task.borrow_mut().take() {
                        previous.cancel();
                    }
                    let seq = self.file_search_seq.get().wrapping_add(1);
                    self.file_search_seq.set(seq);
                    *self.file_search_dispatched.borrow_mut() =
                        Some((scope.request, workspace.clone(), query.clone(), seq));
                    match port.search_workspace_files(
                        scope.request,
                        workspace.clone(),
                        query.clone(),
                        24,
                    ) {
                        Ok(ticket) => {
                            if let Some(result) = ticket.poll() {
                                let next_state = file_search_state_from_result(
                                    scope.request,
                                    workspace,
                                    query,
                                    result,
                                );
                                self.file_search.set(next_state.clone());
                                let _ = completion.sync_with_files(
                                    Some(scope),
                                    &view,
                                    Some(&next_state.view),
                                );
                            } else {
                                let file_search = self.file_search;
                                let dispatched = self.file_search_dispatched.clone();
                                let req = scope.request;
                                // Spawn under the composer's long-lived owner, NOT the
                                // transient effect owner, so unrelated effect re-runs
                                // (e.g. EditAck arriving right after typing `@`) never
                                // cancel the in-flight file search polling task.
                                let task = self.file_search_owner.run(|| {
                                    spawn(async move {
                                        loop {
                                            let still_current = dispatched
                                                .borrow()
                                                .as_ref()
                                                .is_some_and(|(_, _, _, current)| *current == seq);
                                            if !still_current {
                                                return;
                                            }
                                            if let Some(result) = ticket.poll() {
                                                let next_state = file_search_state_from_result(
                                                    req, workspace, query, result,
                                                );
                                                let _ = file_search.try_set(next_state);
                                                return;
                                            }
                                            nsh_core::element::timer(
                                                std::time::Duration::from_millis(15),
                                            )
                                            .await;
                                        }
                                    })
                                });
                                *self.file_search_task.borrow_mut() = Some(task);
                            }
                        }
                        Err(error) => {
                            self.file_search.set(FileSearchState {
                                request: scope.request,
                                workspace: Some(workspace),
                                view: FileSearchView {
                                    query: Some(query),
                                    matches: Default::default(),
                                    error: Some(error),
                                },
                            });
                        }
                    }
                }
            }
        } else if !completion.has_file_query() {
            self.file_search_dispatched.borrow_mut().take();
            if let Some(previous) = self.file_search_task.borrow_mut().take() {
                previous.cancel();
            }
            if file_state != FileSearchState::default() {
                self.file_search.set(FileSearchState::default());
            }
        }
        if completion != self.completion.get_untracked() {
            self.completion.set(completion);
        }
    }

    pub fn completion_policy(&self) -> Option<CompletionPolicy> {
        self.binding.with(|binding| {
            self.completion
                .with(|completion| completion.policy(binding))
        })
    }

    pub fn completion_reveal_policy(&self, intent: &Intent) -> Option<CompletionPolicy> {
        let scope = self.completion_scope()?;
        let inventory = self.current.get()?.completion.inventory.clone();
        self.binding.with(|binding| {
            self.completion
                .with(|completion| completion.reveal_policy(binding, &scope, &inventory, intent))
        })
    }

    pub fn completion_rows(&self) -> Vec<Intent> {
        self.completion.with(Completion::rows)
    }

    pub fn completion_selected_intent(&self) -> Option<Intent> {
        self.completion.with(Completion::selected_intent)
    }

    pub fn completion_selected(&self, intent: &Intent) -> bool {
        self.completion
            .with(|completion| completion.selected(intent))
    }

    pub fn completion_accept_disabled(&self) -> bool {
        self.completion.with(Completion::is_blocked)
    }

    pub fn completion_warning(&self) -> String {
        self.completion
            .with(|completion| completion.warning.clone())
    }

    pub fn completion_retry_scope(&self) -> Option<Scope> {
        self.completion.with(Completion::retry_scope)
    }

    pub fn retry_command_discovery(&self, scope: &Scope) {
        self.sync_completion();
        let mut completion = self.completion.get_untracked();
        if !completion.retry_matches(scope) {
            return;
        }
        if let Some((request, intent)) = completion.discovery()
            && let Some(port) = &self.port
        {
            completion.retry = false;
            completion.refusal = None;
            if let Err(error) = port.discover_commands(request, intent) {
                completion.refuse_admission(error);
            }
        }
        self.completion.set(completion);
    }

    pub fn completion_key(&self, event: &CompletionEvent) {
        batch(|| {
            self.sync_completion();
            let mut completion = self.completion.get_untracked();
            let insertion = if self.completion_policy().as_ref() == Some(&event.policy) {
                completion.key(event)
            } else {
                None
            };
            self.completion.set(completion);
            if let Some(insertion) = insertion {
                self.insert_completion(insertion);
            }
        });
    }

    pub fn accept_completion(&self, intent: &Intent) {
        batch(|| {
            self.sync_completion();
            let mut completion = self.completion.get_untracked();
            let insertion = completion.accept(intent);
            self.completion.set(completion);
            if let Some(insertion) = insertion {
                self.insert_completion(insertion);
            }
        });
    }

    fn insert_completion(&self, insertion: Insertion) {
        let result = self.binding.with_untracked(|binding| {
            let mut next = binding.clone();
            let result = propose_insertion(
                &mut next,
                &insertion,
                &self.edits.get_untracked(),
                &self.binding_acks.get_untracked(),
            );
            (next, result)
        });
        let (next, result) = result;
        match result {
            Ok(Some(id)) => {
                self.completion.update(|completion| {
                    if let Some(insert) = &mut completion.insertion {
                        insert.proposal = Some(id);
                    }
                });
                if let Some(row) = self.current.get_untracked() {
                    self.editor_rows.update(|rows| {
                        rows.push((id, row));
                        if rows.len() > 32 {
                            rows.remove(0);
                        }
                    });
                }
                self.native_request.set(next.output.clone());
                self.binding.set(next);
            }
            result => {
                self.completion
                    .update(|completion| completion.insertion = None);
                if let Err(error) = result {
                    self.model.update(|model| model.set_error(error));
                }
            }
        }
    }

    fn handoff_pending(&self) -> bool {
        let desired = self.desired_source();
        self.binding.with(|binding| {
            self.completion.with(|completion| {
                self.edits.with(|edits| {
                    self.binding_acks.with(|acks| {
                        handoff_pending(binding, desired.as_ref(), completion, edits, acks)
                    })
                })
            })
        })
    }

    fn handoff_pending_for_attachment(&self) -> bool {
        let desired = self.desired_source();
        self.binding.with(|binding| {
            self.completion.with(|completion| {
                self.edits.with(|edits| {
                    self.binding_acks.with(|acks| {
                        super::edits::coordination_pending(completion, edits, acks)
                            || desired
                                .as_ref()
                                .is_none_or(|source| !binding.owns_adopted_source(source))
                    })
                })
            })
        })
    }

    pub fn queue_unavailable(
        &self,
        target: &crate::controller::StopTarget,
        item: &octarium_api::identity::QueueItemId,
        action: &octarium_api::commands::QueueItemAction,
    ) -> bool {
        self.attachment_add_source().is_none()
            || !self.edits.with(Vec::is_empty)
            || self.awaiting_queue.get().is_some()
            || self.current.with(|current| {
                current.as_ref().is_none_or(|row| {
                    !row.queue.permits(&QueueIntent {
                        submission: 0,
                        target: target.clone(),
                        item: item.clone(),
                        action: action.clone(),
                    })
                })
            })
    }

    pub fn queue_disabled(
        &self,
        target: &crate::controller::StopTarget,
        item: &octarium_api::identity::QueueItemId,
        action: &octarium_api::commands::QueueItemAction,
    ) -> bool {
        self.permission_source().is_none() || self.queue_unavailable(target, item, action)
    }
    pub fn respond_extension(
        &self,
        target: &crate::controller::ExtensionTarget,
        answer: octarium_api::commands::ExtensionAnswer,
    ) {
        let Some(port) = &self.port else {
            return;
        };
        let request = self.model.with(ComposerModel::request);
        if let Err(error) = port.respond_extension(
            request,
            crate::controller::ExtensionIntent {
                submission: 0,
                target: target.clone(),
                answer,
            },
        ) {
            self.model.update(|model| model.set_error(error));
        }
    }

    pub fn select_queue_mode(&self, mode: octarium_api::commands::PromptMode) {
        if !matches!(
            mode,
            octarium_api::commands::PromptMode::Steer
                | octarium_api::commands::PromptMode::FollowUp
        ) {
            return;
        }
        let slot = if mode == octarium_api::commands::PromptMode::Steer {
            DraftMode::Steer
        } else {
            DraftMode::FollowUp
        };
        let Some(row) = self.current.get() else {
            return;
        };
        if row.composer.mode != Some(mode) || row.composer.slot == slot {
            return;
        }
        let Some(port) = &self.port else {
            return;
        };
        let request = self.model.with(ComposerModel::request);
        if let Err(error) = port.select_queue_mode(request, row.key.clone(), slot) {
            self.model.update(|model| model.set_error(error));
        }
    }

    pub fn change_queue_item(
        &self,
        target: crate::controller::StopTarget,
        item: octarium_api::identity::QueueItemId,
        action: octarium_api::commands::QueueItemAction,
    ) {
        if self.queue_disabled(&target, &item, &action) {
            return;
        }
        let Some(port) = &self.port else {
            return;
        };
        let Some(submission) = self.sequencer.next_after(0) else {
            return;
        };
        match port.change_queue_item(
            self.model.with(|m| m.request()),
            QueueIntent {
                submission,
                target,
                item,
                action,
            },
        ) {
            Ok(()) => self.awaiting_queue.set(Some(submission)),
            Err(error) => self.model.update(|m| m.set_error(error)),
        }
    }

    pub fn clear_queue_unavailable(&self, target: &crate::controller::StopTarget) -> bool {
        self.attachment_add_source().is_none()
            || !self.edits.with(Vec::is_empty)
            || self.awaiting_queue.get().is_some()
            || self.current.with(|current| {
                current.as_ref().is_none_or(|row| {
                    !row.queue.clearable || row.queue.target.as_ref() != Some(target)
                })
            })
    }

    pub fn clear_queue_disabled(&self, target: &crate::controller::StopTarget) -> bool {
        self.permission_source().is_none() || self.clear_queue_unavailable(target)
    }

    pub fn clear_queue(&self, target: crate::controller::StopTarget) {
        if self.clear_queue_disabled(&target) {
            return;
        }
        let Some(port) = &self.port else {
            return;
        };
        let Some(submission) = self.sequencer.next_after(0) else {
            return;
        };
        match port.clear_queue(
            self.model.with(|m| m.request()),
            crate::controller::ClearIntent { submission, target },
        ) {
            Ok(()) => self.awaiting_queue.set(Some(submission)),
            Err(error) => self.model.update(|m| m.set_error(error)),
        }
    }

    pub fn stop_unavailable(&self) -> bool {
        self.handoff_pending_for_attachment()
            || self.awaiting_stop.get().is_some()
            || self
                .current
                .with(|current| current.as_ref().is_none_or(|row| !row.stop.enabled))
    }

    pub fn stop_disabled(&self) -> bool {
        self.composing.get() || self.handoff_pending() || self.stop_unavailable()
    }

    pub fn stop_active_work(&self) {
        if self.stop_disabled() {
            return;
        }
        let Some(port) = &self.port else {
            return;
        };
        let Some(target) = self.current.get().and_then(|row| row.stop.target.clone()) else {
            return;
        };
        let Some(submission) = self
            .sequencer
            .next_after(self.stop_sequence.get_untracked())
        else {
            return;
        };
        match port.stop_work(
            self.model.with(|model| model.request()),
            StopIntent { submission, target },
        ) {
            Ok(()) => {
                self.stop_sequence.set(submission);
                self.awaiting_stop.set(Some(submission));
                // Stopping the turn also withdraws a send that was waiting for
                // this turn to end; an accepted stop is not a send trigger.
                let retained = self
                    .deferred_send
                    .with(|pending| pending.clone())
                    .filter(|pending| !pending.defer_until_idle);
                self.deferred_send.set(retained);
            }
            Err(error) => self.model.update(|model| model.set_error(error)),
        }
    }

    pub fn attachment_remove_unavailable(&self, source: &Option<Proposal>, request: u64) -> bool {
        self.attachment_add_disabled()
            || self.attachment_add_source() != *source
            || self.model.with(|model| model.request() != request)
    }

    pub fn attachment_remove_disabled(&self) -> bool {
        self.permission_source()
            .is_none_or(|proposal| !proposal.request.editable)
            || self.current.with(|current| {
                current
                    .as_ref()
                    .is_none_or(|row| !row.composer.removable || !row.composer.editable)
            })
    }

    pub fn attachment_add_disabled(&self) -> bool {
        self.attachment_add_source()
            .is_none_or(|proposal| !proposal.request.editable)
            || self.current.with(|current| {
                current
                    .as_ref()
                    .is_none_or(|row| !row.composer.removable || !row.composer.editable)
            })
    }

    pub fn attachment_paste_current(&self, paste: &super::protocol::AttachmentPaste) -> bool {
        self.permission_source().as_ref() == Some(&paste.proposal)
            && self.binding.with(|binding| {
                binding
                    .latest_adopted_snapshot()
                    .is_some_and(|(source, snapshot, editable)| {
                        editable && source == paste.proposal.source && snapshot == paste.snapshot
                    })
            })
    }

    pub fn import_attachments(
        &self,
        source: &Proposal,
        sources: Vec<AttachmentSource>,
    ) -> Result<(), String> {
        if self.attachment_add_disabled() || self.attachment_add_source().as_ref() != Some(source) {
            return Err(
                "Attachment source changed or is not editable; add again to the current draft"
                    .into(),
            );
        }
        let key = source
            .source
            .key
            .clone()
            .ok_or("Attachment source is unavailable")?;
        self.port
            .as_ref()
            .ok_or("Attachment import is unavailable while disconnected")?
            .import_attachments(ImportAttachments {
                key,
                slot: source.source.slot,
                binding: source.source.binding,
                restoration: source.source.restoration,
                sources,
            })
    }

    pub fn remove_attachment(
        &self,
        source: &Proposal,
        intent: RemoveAttachment,
    ) -> Result<(), String> {
        if self.attachment_remove_disabled()
            || self.permission_source().as_ref() != Some(source)
            || source.source.key.as_ref() != Some(&intent.key)
            || source.source.slot != intent.slot
            || source.source.binding != intent.binding
            || source.source.restoration != intent.restoration
            || self.current.with(|current| {
                current.as_ref().is_none_or(|row| {
                    !row.composer
                        .attachments
                        .iter()
                        .any(|attachment| attachment.occurrence == intent.occurrence)
                })
            })
        {
            return Err(
                "Attachment source changed or is not editable. Review the current draft.".into(),
            );
        }
        self.port
            .as_ref()
            .ok_or_else(|| "Attachment removal is unavailable while disconnected.".to_owned())?
            .remove_attachment(intent)
    }

    fn local_agent_switch_pending(&self) -> bool {
        self.settings_awaiting
            .with(|pending| pending.is_some_and(|(_, switches_agent)| switches_agent))
    }

    fn send_context_ready(&self, row: &SessionRow) -> bool {
        (row.composer.sendable || row.composer.send_context_ready)
            && self.send_context_editable(row)
    }

    fn send_context_editable(&self, row: &SessionRow) -> bool {
        row.composer.editable
            && !row.session_settings.agent_switch_pending
            && self
                .model
                .with(|model| model.connected() && model.workspace() == Some(&row.key.workspace))
    }

    fn send_available(&self, row: &SessionRow) -> bool {
        (row.composer.sendable || row.composer.send_context_ready || row.composer.defer_until_idle)
            && self.send_context_editable(row)
    }

    /// True while an asynchronous send is waiting for composer edits, worker receipt,
    /// or backend prompt delivery confirmation.
    /// A captured send is waiting for the current turn to settle, not for a
    /// worker receipt.
    pub fn deferred_after_turn_pending(&self) -> bool {
        self.deferred_send.with(|pending| {
            pending
                .as_ref()
                .is_some_and(|pending| pending.defer_until_idle)
        })
    }

    pub fn send_pending(&self) -> bool {
        self.deferred_send.with(Option::is_some)
            || self.awaiting_submission.with(Option::is_some)
            || self
                .current
                .with(|current| current.as_ref().is_some_and(|row| row.composer.pending))
    }

    pub fn confirmed_sends(&self) -> u64 {
        self.current.with(|current| {
            current
                .as_ref()
                .map_or(0, |row| row.composer.confirmed_sends)
        })
    }

    pub fn send_disabled(&self) -> bool {
        // Content in the editor (committed or active IME) or attached files/images
        // enables Send whenever the delivery context and editable source are ready.
        self.send_pending()
            || self.local_agent_switch_pending()
            || !self
                .current
                .with(|current| current.as_ref().is_some_and(|row| self.send_available(row)))
            || !self.has_committed_text.get()
            || !self.send_source_owned()
    }

    fn send_source_owned(&self) -> bool {
        // A status-only reproposal can be in flight after an edit ACK. It
        // does not revoke the native editor's ownership of the same draft.
        let Some(source) = self.desired_source() else {
            return false;
        };
        let authority = self.model.with(ComposerModel::request);
        self.binding
            .with(|binding| binding.owns_editable_source(&source, authority))
            && self.current.with(|current| {
                self.adopted_row.with(|adopted| {
                    current
                        .as_ref()
                        .zip(adopted.as_ref())
                        .is_some_and(|(row, owner)| {
                            row.key == owner.key
                                && row.generation == owner.generation
                                && row.incarnation == owner.incarnation
                        })
                })
            })
    }

    pub(super) fn send_from_editor(&self, gesture: &super::protocol::EditorEvent) {
        if self
            .binding
            .with_untracked(|binding| binding.matches_send(gesture))
        {
            self.send();
        }
    }

    pub fn send(&self) {
        if self.port.is_none() || self.send_disabled() {
            return;
        }
        let (Some(row), Some(service)) = (
            self.current.get(),
            self.model.with(|model| model.service().cloned()),
        ) else {
            return;
        };
        let mode = row.composer.mode;
        let defer_until_idle = mode.is_none() && row.composer.defer_until_idle;
        if mode.is_none() && !defer_until_idle {
            return;
        }
        let intent = SendIntent {
            submission: 0,
            key: row.key.clone(),
            service,
            generation: row.generation,
            incarnation: row.incarnation,
            slot: row.composer.slot,
            mode: mode.unwrap_or(octarium_api::commands::PromptMode::Prompt),
            text: self.editor_value.get(),
            images: row.composer.images.clone(),
            files: row.composer.files.clone(),
            occurrences: row
                .composer
                .attachments
                .iter()
                .map(|image| image.occurrence)
                .collect(),
            binding: row.composer.binding,
            restoration: row.composer.restoration,
            // Resolve from the matching durable worker projection, never from
            // the pre-edit revision visible when the user clicks.
            durable_revision: 0,
        };
        let request = self.model.with(|model| model.request());
        batch(|| {
            self.deferred_send.set(Some(Rc::new(PendingSend {
                request,
                intent,
                defer_until_idle,
            })));
            self.flush_send();
        });
    }

    fn flush_send(&self) {
        let (Some(port), Some(pending)) = (&self.port, self.deferred_send.get_untracked()) else {
            return;
        };
        let request = pending.request;
        let capture = &pending.intent;
        let defer_until_idle = pending.defer_until_idle;
        if self.composing.get() {
            return;
        }
        let cancel = || {
            self.deferred_send.set(None);
            // A deferred capture follows this session's published row only;
            // switching away releases it silently and leaves the draft for the
            // reader to resend.
            if !defer_until_idle {
                self.model.update(|model| {
                    model.set_error("Message not sent: the draft or its delivery context changed. Click Send to try again.".into());
                });
            }
        };
        let Some(row) = self.current.get() else {
            cancel();
            return;
        };
        let draft = &row.composer;
        if !self
            .model
            .with(|model| model.request() == request && model.service() == Some(&capture.service))
            || row.key != capture.key
            || row.generation != capture.generation
            || row.incarnation != capture.incarnation
            || draft.slot != capture.slot
            || draft.binding != capture.binding
            || draft.restoration != capture.restoration
            || !self.editor_value.with(|text| text == &capture.text)
            || draft.images != capture.images
            || draft.files != capture.files
            || draft
                .attachments
                .iter()
                .map(|a| a.occurrence)
                .ne(capture.occurrences.iter().copied())
        {
            cancel();
            return;
        }
        if defer_until_idle {
            // The agent has no queued-input slot: keep the exact draft until
            // the current turn settles, then deliver it as an ordinary prompt.
            if draft.mode.is_none() {
                return;
            }
        } else if draft.mode != Some(capture.mode) {
            cancel();
            return;
        }
        if !self.send_context_ready(&row)
            || self.local_agent_switch_pending()
            || self.editor_failure().is_some()
        {
            cancel();
            return;
        }
        let Some(mode) = draft.mode else {
            return;
        };
        let Some(durable_revision) = draft.durable_revision else {
            return;
        };
        if !draft.sendable || draft.text != capture.text || self.handoff_pending() {
            return;
        }
        let Some(submission) = self
            .sequencer
            .next_after(self.submission_sequence.get_untracked())
        else {
            cancel();
            return;
        };
        let intent = SendIntent {
            submission,
            durable_revision,
            mode,
            ..capture.clone()
        };
        batch(|| {
            match port.send(request, intent) {
                Ok(()) => {
                    self.submission_sequence.set(submission);
                    self.awaiting_submission
                        .set(Some((capture.key.clone(), submission)));
                }
                Err(error) => self.model.update(|model| model.set_error(error)),
            }
            self.deferred_send.set(None);
        });
    }
}

/// Retry only immutable Adopted proofs, after all captured edits have reached
/// the worker. Its business handler drains edits before applying Bound.
fn retry_binding_acks(
    port: &dyn SessionPort,
    acks: Signal<Vec<Proposal>>,
    edits: Signal<Vec<LocalEdit>>,
    model: Signal<ComposerModel>,
) {
    acks.update(|acks| {
        if let Err(error) = admit_binding_acks(acks, &edits.get_untracked(), |proof| {
            let Some(key) = proof.source.key.clone() else {
                return Ok(());
            };
            port.acknowledge_binding(
                proof.authority_request,
                key,
                proof.source.binding,
                proof.source.restoration,
            )
        }) {
            model.update(|model| model.set_error(error));
        }
    });
}

#[cfg(test)]
mod tests {
    use nsh_core::{ApproxTextEngine, Core, Points, Size, element::Root};
    use octarium_api::BackendId;
    use octarium_domain::{SessionId, workspace::WorkspaceId};

    use super::*;

    mod narrow_reads {
        //! Exercise the real Composer reads, not a second implementation of the gates.
        //! Two unrelated, uniquely sized row strings are allocation sentinels: cloning a
        //! SessionRow is an Arc clone and copies neither, just like borrowing its facts.
        use std::alloc::{GlobalAlloc, Layout, System};

        use octarium_api::{
            commands::{PromptMode, QueueItemAction, SettingsIntent},
            identity::{QueueItemId, RuntimeLease},
            snapshots::{SettingAction, SettingChoice, SettingControl},
        };
        use octarium_domain::{RuntimeState, workspace::ProjectId};

        use super::*;
        use crate::{
            controller::{
                AgentTarget, AttachmentContent, AttachmentView, QueueCard, SettingsInput,
                SettingsSlot, StopTarget,
            },
            reading::row::RowRecord,
        };

        const TITLE_BYTES: usize = 16_381;
        const SETTINGS_BYTES: usize = 16_379;
        const CHOICES: usize = 128;
        const REPEATS: usize = 32;
        type Gate<'a> = (&'static str, Box<dyn Fn() + 'a>);

        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
        struct Copies {
            title: usize,
            settings: usize,
        }
        thread_local! {
            static COPIES: Cell<Option<Copies>> = const { Cell::new(None) };
        }
        struct RowCopyAllocator;
        #[global_allocator]
        static ALLOCATOR: RowCopyAllocator = RowCopyAllocator;

        fn allocated(size: usize) {
            // No allocation in this hook, and no accounting on other test threads or
            // outside the explicit scope. try_with also permits thread-local teardown.
            let _ = COPIES.try_with(|slot| {
                if let Some(mut copies) = slot.get() {
                    copies.title += usize::from(size == TITLE_BYTES);
                    copies.settings += usize::from(size == SETTINGS_BYTES);
                    slot.set(Some(copies));
                }
            });
        }
        unsafe impl GlobalAlloc for RowCopyAllocator {
            unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
                allocated(layout.size());
                // SAFETY: pass the caller's layout through to the system allocator.
                unsafe { System.alloc(layout) }
            }
            unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
                allocated(layout.size());
                // SAFETY: pass the caller's layout through to the system allocator.
                unsafe { System.alloc_zeroed(layout) }
            }
            unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
                allocated(size);
                // SAFETY: preserve the pointer/layout contract and requested new size.
                unsafe { System.realloc(ptr, layout, size) }
            }
            unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
                // SAFETY: forward the allocation's original pointer and layout.
                unsafe { System.dealloc(ptr, layout) }
            }
        }
        fn copies(f: impl FnOnce()) -> Copies {
            struct Reset;
            impl Drop for Reset {
                fn drop(&mut self) {
                    COPIES.with(|slot| slot.set(None));
                }
            }
            COPIES.with(|slot| {
                assert!(slot.get().is_none(), "copy scopes cannot nest");
                slot.set(Some(Copies::default()));
            });
            let _reset = Reset;
            f();
            COPIES.with(|slot| slot.get().unwrap())
        }

        fn published() -> ComposerModel {
            let service = ServiceId {
                backend: key().workspace.backend.clone(),
                epoch: 1,
            };
            let target = AgentTarget {
                service: service.clone(),
                session: key(),
                incarnation: 1,
                generation: Some(1),
                revision: 1,
                connection: 1,
                project: ProjectId::from_persisted_path(std::path::Path::new("/composer-test"))
                    .unwrap(),
            };
            let stop = StopTarget {
                lease: RuntimeLease {
                    service: service.clone(),
                    session: key(),
                    generation: 1,
                },
                incarnation: 1,
            };
            let mut row = SessionRow::from_record(RowRecord {
                reading_namespace: 0,
                key: key(),
                title: "t".repeat(TITLE_BYTES),
                state: RuntimeState::Running,
                revision: 1,
                generation: Some(1),
                incarnation: Some(1),
                transcript: Default::default(),
                composer: Default::default(),
                completion: Default::default(),
                agent: Default::default(),
                session_settings: Default::default(),
                subagents: Default::default(),
                stop: Default::default(),
                queue: Default::default(),
                recovery_status: String::new(),
                permissions: vec![],
                extension: None,
                permission_timeout: None,
                history_error: None,
            });
            row.composer.slot = source().slot;
            row.composer.binding = source().binding;
            row.composer.restoration = source().restoration;
            row.composer.text = "draft".into();
            row.composer.sendable = true;
            row.composer.editable = true;
            row.composer.removable = true;
            row.composer.attachments.push(AttachmentView {
                occurrence: 5,
                name: "fixture.txt".into(),
                mime_type: "text/plain".into(),
                encoded_bytes: 0,
                content: AttachmentContent::Loading,
                preview: None,
                thumbnail: None,
            });
            row.stop.target = Some(stop.clone());
            row.stop.enabled = true;
            row.queue.target = Some(stop.clone());
            row.queue.cards.push(QueueCard {
                item: QueueItemId::new(stop.lease, std::num::NonZeroU64::new(1).unwrap()),
                mode: PromptMode::FollowUp,
                text: "queued".into(),
                image_count: 0,
                mutable: true,
                resume: true,
                priority: true,
                send_now: true,
                can_move_up: false,
                can_move_down: false,
            });
            let settings = std::sync::Arc::make_mut(&mut row.session_settings);
            settings.target = Some(target);
            settings.enabled = true;
            settings.status = "s".repeat(SETTINGS_BYTES);
            settings.model = Some(SettingControl::new(
                "model",
                true,
                (0..CHOICES)
                    .map(|i| {
                        SettingChoice::new(
                            format!("model-{i}"),
                            format!("Model {i}"),
                            SettingAction::Settings(SettingsIntent::Model(
                                octarium_api::commands::ModelChoice::new(
                                    "fixture",
                                    format!("model-{i}"),
                                ),
                            )),
                        )
                    })
                    .collect(),
            ));
            ComposerModel {
                request: 1,
                connected: true,
                workspace: Some(key().workspace),
                service: Some(service),
                sessions: vec![row],
                permission_submission: 0,
                error: None,
            }
        }
        // The reactive host shields callback panics. Catch inside the mounted closure
        // and rethrow outside Core so a failed assertion really fails the Rust test.
        fn checked_run(test: impl FnOnce() + 'static) {
            let outcome = Rc::new(std::cell::RefCell::new(None));
            let captured = outcome.clone();
            run(move || {
                *captured.borrow_mut() =
                    Some(std::panic::catch_unwind(std::panic::AssertUnwindSafe(test)));
            });
            let result = outcome.borrow_mut().take().expect("fixture ran");
            if let Err(panic) = result {
                std::panic::resume_unwind(panic);
            }
        }
        fn composer() -> Composer {
            Composer::new(
                signal(published()),
                signal(Some(key())),
                None,
                Rc::new(|| {}),
            )
        }
        fn adopt(c: &Composer) {
            c.sync_editor();
            let p = c.editor_proposal().unwrap();
            c.editor_event(&EditorEvent {
                kind: super::super::super::protocol::EventKind::Adopted,
                request_id: Some(p.request.request_id),
                source: Some(p.source),
                authority_request: Some(p.authority_request),
                current: super::super::super::protocol::EditorSnapshot {
                    text: p.request.text,
                    selection: p.request.selection.unwrap_or_default(),
                    editable: p.request.editable,
                },
                marked: false,
            });
            // No worker in this fixture: explicitly settle the immutable Bound proof.
            c.binding_acks.update(Vec::clear);
        }
        fn setting(c: &Composer) -> SettingsSubmission {
            c.current.with(|row| {
                let settings = &row.as_ref().unwrap().session_settings;
                SettingsSubmission {
                    target: settings.target.clone().unwrap(),
                    submission: 0,
                    input: SettingsInput::Choice {
                        slot: SettingsSlot::Model,
                        choice: settings.model.as_ref().unwrap().choices[0].clone(),
                    },
                }
            })
        }

        #[test]
        fn narrow_predicates_do_not_clone_settings_heavy_rows() {
            checked_run(|| {
                let c = composer();
                adopt(&c);
                let intent = setting(&c);
                let (target, item) = c.current.with(|row| {
                    let queue = &row.as_ref().unwrap().queue;
                    (queue.target.clone().unwrap(), queue.cards[0].item.clone())
                });
                // Warm the memo, then calibrate the real SessionRow::clone path.
                assert_eq!(
                    c.current.with(|row| row.as_ref().unwrap().title.len()),
                    TITLE_BYTES
                );
                assert_eq!(copies(|| drop(c.current.get())), Copies::default());
                assert_eq!(
                    copies(|| {
                        c.current.with(|row| assert!(row.is_some()));
                    }),
                    Copies::default()
                );
                let cases: [Gate<'_>; 9] = [
                    (
                        "desired_source",
                        Box::new(|| assert_eq!(c.desired_source(), Some(source()))),
                    ),
                    (
                        "handoff_pending",
                        Box::new(|| assert!(!c.handoff_pending())),
                    ),
                    ("send_disabled", Box::new(|| assert!(!c.send_disabled()))),
                    (
                        "permission_source",
                        Box::new(|| assert!(c.permission_source().is_some())),
                    ),
                    (
                        "attachment_remove_disabled",
                        Box::new(|| assert!(!c.attachment_remove_disabled())),
                    ),
                    (
                        "queue_disabled",
                        Box::new(|| {
                            assert!(!c.queue_disabled(&target, &item, &QueueItemAction::Delete))
                        }),
                    ),
                    (
                        "session_settings_disabled",
                        Box::new(|| assert!(!c.session_settings_disabled(&intent))),
                    ),
                    ("stop_disabled", Box::new(|| assert!(!c.stop_disabled()))),
                    (
                        "retention_pending",
                        Box::new(|| assert!(!c.retention_pending())),
                    ),
                ];
                let measured: Vec<_> = cases
                    .iter()
                    .map(|(name, check)| {
                        (
                            *name,
                            copies(|| {
                                for _ in 0..REPEATS {
                                    check();
                                }
                            }),
                        )
                    })
                    .collect();
                for (name, count) in &measured {
                    eprintln!("{name}: {count:?} / {REPEATS} evaluations");
                }
                for (name, count) in measured {
                    assert_eq!(count, Copies::default(), "{name} must borrow row facts");
                }
            });
        }

        #[test]
        fn borrowed_source_and_gates_remain_tracked_across_absence_and_retirement() {
            checked_run(|| {
                let c = composer();
                adopt(&c);
                let read = c.clone();
                let desired = computed(move || read.desired_source());
                let read = c.clone();
                let permission = computed(move || read.permission_source().is_some());
                let read = c.clone();
                let send = computed(move || read.send_disabled());
                assert_eq!(desired.get(), Some(source()));
                assert!(permission.get());
                assert!(!send.get());
                // An absent row must keep the memo subscribed so reappearance is seen.
                let row = c.model.with(|model| model.sessions[0].clone());
                c.model.update(|model| model.sessions.clear());
                assert!(desired.get().is_none());
                assert!(!permission.get());
                assert!(send.get());
                c.model.update(|model| model.sessions.push(row));
                assert_eq!(desired.get(), Some(source()));
                assert!(permission.get());
                c.selected.set(None);
                assert!(desired.get().is_none());
                c.selected.set(Some(key()));
                assert_eq!(desired.get(), Some(source()));
                // Withdrawn observations keep custody but withdraw action eligibility.
                c.model.update(|model| {
                    model.connected = false;
                    model.sessions[0].withdraw();
                });
                assert!(!permission.get());
                assert!(send.get());
                c.model.set(published());
                assert!(permission.get());
                assert!(!send.get());
                // Missing adopted proof is also a tracked denial, not a cached false.
                let adopted = c.adopted_row.get();
                c.adopted_row.set(None);
                assert!(!permission.get());
                c.adopted_row.set(adopted);
                assert!(permission.get());
                c.model.update(|model| model.request += 1);
                assert!(!permission.get(), "old adoption grants no new authority");
                adopt(&c);
                assert!(permission.get());
            });
        }

        #[test]
        fn narrow_permission_reads_keep_exact_source_epoch_and_custody_fences() {
            checked_run(|| {
                let c = composer();
                adopt(&c);
                let intent = setting(&c);
                let read = c.clone();
                let permission = computed(move || read.permission_source().is_some());
                let assert_blocked = || {
                    assert!(!permission.get());
                    assert!(c.attachment_remove_disabled());
                };
                c.model.update(|m| {
                    m.workspace.as_mut().unwrap().workspace = WorkspaceId::parse("other").unwrap()
                });
                assert_blocked();
                c.model.update(|m| m.workspace = Some(key().workspace));
                assert!(c.permission_source().is_some());
                for fence in 0..5 {
                    c.model.update(|m| match fence {
                        0 => m.sessions[0].composer.slot = DraftMode::Steer,
                        1 => m.sessions[0].composer.binding += 1,
                        2 => m.sessions[0].composer.restoration += 1,
                        3 => m.sessions[0].generation = Some(2),
                        _ => m.sessions[0].incarnation = Some(2),
                    });
                    assert_blocked();
                    c.sync_editor();
                    assert_blocked(); // a proposal is not native adoption
                    if fence >= 3 {
                        assert!(c.session_settings_disabled(&intent));
                    }
                    adopt(&c);
                    assert!(c.permission_source().is_some());
                }
                c.composing.set(true);
                assert_blocked();
                assert!(c.send_disabled());
                c.composing.set(false);
                assert!(c.permission_source().is_some());
                c.awaiting_submission.set(Some((key(), 7)));
                c.observe_watermarks(Watermarks {
                    send: 6,
                    ..Default::default()
                });
                assert!(
                    c.send_disabled(),
                    "unknown/unprocessed send still owns custody"
                );
                c.observe_watermarks(Watermarks {
                    send: 7,
                    ..Default::default()
                });
                assert!(!c.send_disabled());
                c.model.update(|m| m.sessions[0].composer.editable = false);
                assert!(c.attachment_remove_disabled());
                c.model.update(|m| m.sessions[0].composer.sendable = false);
                assert!(c.send_disabled());
            });
        }

        #[test]
        fn narrow_action_gates_track_live_row_flags_and_processing_watermarks() {
            checked_run(|| {
                let c = composer();
                adopt(&c);
                let intent = setting(&c);
                let (target, item) = c.current.with(|row| {
                    let queue = &row.as_ref().unwrap().queue;
                    (queue.target.clone().unwrap(), queue.cards[0].item.clone())
                });
                let read = c.clone();
                let settings = computed(move || read.session_settings_disabled(&intent));
                let read = c.clone();
                let queue =
                    computed(move || read.queue_disabled(&target, &item, &QueueItemAction::Delete));
                let read = c.clone();
                let attachment = computed(move || read.attachment_remove_disabled());
                let read = c.clone();
                let stop = computed(move || read.stop_disabled());
                assert!(!settings.get() && !queue.get() && !attachment.get() && !stop.get());
                c.model.update(|m| {
                    std::sync::Arc::make_mut(&mut m.sessions[0].session_settings).enabled = false;
                    m.sessions[0].queue.cards[0].mutable = false;
                    m.sessions[0].composer.removable = false;
                    m.sessions[0].stop.enabled = false;
                });
                assert!(settings.get() && queue.get() && attachment.get() && stop.get());
                c.model.set(published());
                assert!(!settings.get() && !queue.get() && !attachment.get() && !stop.get());
                c.settings_awaiting.set(Some((9, false)));
                c.awaiting_queue.set(Some(9));
                c.awaiting_stop.set(Some(9));
                c.observe_watermarks(Watermarks {
                    settings: 8,
                    queue: 8,
                    stop: 8,
                    ..Default::default()
                });
                assert!(!settings.get() && queue.get() && stop.get());
                c.observe_watermarks(Watermarks {
                    settings: 9,
                    queue: 9,
                    stop: 9,
                    ..Default::default()
                });
                assert!(!settings.get() && !queue.get() && !stop.get());
            });
        }

        #[test]
        fn ordinary_edit_presentation_keeps_all_source_and_command_fences() {
            checked_run(|| {
                let c = composer();
                adopt(&c);
                let proposal = c.editor_proposal().unwrap();
                let mut changed = EditorEvent {
                    kind: super::super::super::protocol::EventKind::Changed,
                    request_id: Some(proposal.request.request_id),
                    source: Some(proposal.source),
                    authority_request: Some(proposal.authority_request),
                    current: super::super::super::protocol::EditorSnapshot {
                        text: "local edit".into(),
                        selection: Default::default(),
                        editable: true,
                    },
                    marked: false,
                };
                c.editor_event(&changed);
                assert!(c.ordinary_edit_sync());
                assert!(!c.send_disabled());
                assert!(c.attachment_remove_disabled());
                assert!(c.permission_source().is_none());

                // These remain real unavailability, never the edit-sync appearance.
                c.composing.set(true);
                assert!(!c.ordinary_edit_sync());
                c.composing.set(false);
                c.awaiting_submission.set(Some((key(), 1)));
                assert!(!c.ordinary_edit_sync());
                c.awaiting_submission.set(None);
                c.binding_acks
                    .update(|acks| acks.push(c.editor_proposal().unwrap()));
                assert!(!c.ordinary_edit_sync());
                c.binding_acks.update(Vec::clear);

                for fence in 0..7 {
                    let before = c.model.get();
                    c.model.update(|m| match fence {
                        0 => m.connected = false,
                        1 => m.request += 1,
                        2 => {
                            m.workspace.as_mut().unwrap().workspace =
                                WorkspaceId::parse("foreign").unwrap()
                        }
                        3 => m.sessions[0].composer.binding += 1,
                        4 => m.sessions[0].composer.restoration += 1,
                        5 => m.sessions[0].generation = Some(2),
                        _ => m.sessions[0].incarnation = Some(2),
                    });
                    assert!(!c.ordinary_edit_sync(), "stale presentation fence {fence}");
                    c.model.set(before);
                    assert!(c.ordinary_edit_sync());
                }
                c.selected.set(None);
                assert!(!c.ordinary_edit_sync());
                c.selected.set(Some(key()));
                assert!(c.ordinary_edit_sync());
                // A marked callback remains composition, not an ordinary local edit.
                changed.marked = true;
                c.editor_event(&changed);
                assert!(!c.ordinary_edit_sync());
            });
        }

        #[test]
        fn attachment_occurrence_check_borrows_but_still_rejects_stale_removal() {
            checked_run(|| {
                let c = composer();
                adopt(&c);
                let proposal = c.permission_source().unwrap();
                let intent = RemoveAttachment {
                    key: key(),
                    slot: source().slot,
                    binding: source().binding,
                    restoration: source().restoration,
                    occurrence: 5,
                };
                // With no port, reaching this refusal proves the member was admitted.
                assert_eq!(
                    copies(|| {
                        for _ in 0..REPEATS {
                            assert_eq!(
                                c.remove_attachment(&proposal, intent.clone()),
                                Err("Attachment removal is unavailable while disconnected.".into())
                            );
                        }
                    }),
                    Copies::default()
                );
                c.model
                    .update(|m| m.sessions[0].composer.attachments.clear());
                assert_eq!(
                    c.remove_attachment(&proposal, intent.clone()),
                    Err(
                        "Attachment source changed or is not editable. Review the current draft."
                            .into()
                    )
                );
                c.model.set(published());
                for fence in 0..5 {
                    let mut stale = intent.clone();
                    match fence {
                        0 => stale.key.session = SessionId::new("other"),
                        1 => stale.slot = DraftMode::Steer,
                        2 => stale.binding += 1,
                        3 => stale.restoration += 1,
                        _ => stale.occurrence += 1,
                    }
                    assert_eq!(
                c.remove_attachment(&proposal, stale),
                Err(
                    "Attachment source changed or is not editable. Review the current draft."
                        .into()
                )
            );
                }
            });
        }
    }

    #[test]
    fn retained_panes_share_monotonic_worker_submission_ids() {
        let left = ComposerSequencer::default();
        let right = left.clone();
        assert_eq!(left.next_after(0), Some(1));
        assert_eq!(right.next_after(0), Some(2));
        assert_eq!(left.next_after(8), Some(9));
        assert_eq!(right.next_after(2), Some(10));
    }

    #[test]
    fn rejected_admission_cannot_reuse_an_id_and_exhaustion_never_wraps() {
        let sequence = ComposerSequencer::default();
        assert_eq!(sequence.next_after(0), Some(1));
        assert_eq!(sequence.next_after(0), Some(2));
        assert_eq!(sequence.next_after(u64::MAX - 1), Some(u64::MAX));
        assert_eq!(sequence.next_after(0), None);
        assert_eq!(sequence.next_after(u64::MAX), None);
    }

    type Test = Box<dyn FnOnce()>;
    thread_local! { static TEST: std::cell::RefCell<Option<Test>> = const { std::cell::RefCell::new(None) }; }
    #[component]
    fn Fixture() -> impl IntoElement {
        TEST.with(|s| s.borrow_mut().take().unwrap())();
        view()
    }
    fn run(test: impl FnOnce() + 'static) {
        // Core shields component callback panics. Preserve the result inside the
        // callback and rethrow outside Core so failed assertions fail the Rust test.
        let outcome = Rc::new(std::cell::RefCell::new(None));
        let captured = outcome.clone();
        TEST.with(|s| {
            *s.borrow_mut() = Some(Box::new(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(test));
                *captured.borrow_mut() = Some(result);
            }));
        });
        let mut core = Core::new(ApproxTextEngine, Size::new(Points(400.), Points(300.)));
        core.set_components(nsh_base::registry());
        core.mount_root(&Root::new::<Fixture>(|| ()));
        core.commit();
        let result = outcome.borrow_mut().take().expect("composer fixture ran");
        if let Err(panic) = result {
            std::panic::resume_unwind(panic);
        }
    }

    #[test]
    fn mounted_fixture_propagates_assertion_failures_to_the_test_harness() {
        let result = std::panic::catch_unwind(|| {
            run(|| panic!("intentional composer fixture failure"));
        });
        let panic = result.expect_err("Core must not turn a failed fixture into a passing test");
        assert_eq!(
            panic.downcast_ref::<&str>(),
            Some(&"intentional composer fixture failure")
        );
    }
    fn make_composer() -> Composer {
        Composer::new(
            signal(ComposerModel::default()),
            signal(None),
            None,
            Rc::new(|| {}),
        )
    }
    fn key() -> SessionKey {
        SessionKey {
            workspace: WorkspaceKey {
                backend: BackendId::parse("retention").unwrap(),
                workspace: WorkspaceId::parse("workspace").unwrap(),
            },
            session: SessionId::new("session"),
        }
    }
    fn source() -> Source {
        Source {
            key: Some(key()),
            slot: DraftMode::Prompt,
            binding: 1,
            restoration: 2,
        }
    }
    fn proof() -> Proposal {
        Proposal {
            authority_request: 1,
            observed_context: Some((Some(1), Some(1))),
            predecessor: None,
            source: source(),
            request: EditorRequest {
                request_id: 1,
                text: "draft".into(),
                selection: None,
                editable: true,
                ..Default::default()
            },
        }
    }

    #[test]
    fn retention_observes_every_custody_category_without_mutating_it() {
        run(|| {
            let c = make_composer();
            assert!(!c.retention_pending(), "empty stable editor has no custody");
            c.composing.set(true);
            assert!(c.retention_pending());
            assert!(c.composing.get());
            c.composing.set(false);
            assert!(!c.retention_pending());
            let mut binding = Binding::new();
            binding.propose(proof(), false).unwrap();
            let p = binding.proposal().unwrap();
            let mut completion = Completion::default();
            let mut edits = vec![];
            let mut acks = vec![];
            let mut event = EditorEvent {
                kind: super::super::protocol::EventKind::Adopted,
                request_id: Some(p.request.request_id),
                source: Some(p.source),
                authority_request: Some(1),
                current: super::super::protocol::EditorSnapshot {
                    text: "draft".into(),
                    selection: Default::default(),
                    editable: true,
                },
                marked: false,
            };
            coordinate_native_event(&mut binding, &event, &mut completion, &mut edits, &mut acks);
            event.kind = super::super::protocol::EventKind::Changed;
            event.current.text = "pending".into();
            coordinate_native_event(&mut binding, &event, &mut completion, &mut edits, &mut acks);
            c.edits.set(edits);
            assert!(c.retention_pending());
            c.edits.update(|edits| {
                submit_first_edit(edits, &mut Completion::default(), |_, _, _, _, _| Ok(7))
                    .unwrap();
            });
            let ack = EditAck {
                key: key(),
                slot: DraftMode::Prompt,
                binding: 1,
                restoration: 2,
                version: 7,
            };
            let mut wrong = ack.clone();
            wrong.restoration = 3;
            c.retire_applied_edits(vec![wrong]);
            assert!(c.retention_pending());
            assert_eq!(c.edits.with(Vec::len), 1);
            c.retire_applied_edits(vec![ack]);
            assert!(
                !c.retention_pending(),
                "only exact worker application settles edits"
            );
            // Independent application ledger custody is observable even if the FIFO
            // is empty. Existing confirmation, not the predicate, clears it.
            c.applied_edits.set(vec![EditAck {
                key: key(),
                slot: DraftMode::Prompt,
                binding: 1,
                restoration: 2,
                version: 8,
            }]);
            assert!(c.retention_pending());
            c.retire_applied_edits(vec![]);
            assert!(!c.retention_pending());
            c.binding_acks.set(vec![proof()]);
            assert!(c.retention_pending());
            assert_eq!(c.binding_acks.with(Vec::len), 1);
            c.binding_acks
                .update(|acks| admit_binding_acks(acks, &[], |_| Ok(())).unwrap());
            assert!(!c.retention_pending());
            let (source, snapshot, adopted) = binding.latest_adopted_snapshot().unwrap();
            c.completion.update(|completion| {
                completion.insertion = Some(Insertion {
                    text: "complete".into(),
                    selection: Default::default(),
                    scope: Scope {
                        request: 1,
                        source,
                        snapshot,
                        adopted,
                        target: None,
                    },
                    proposal: None,
                    confirmed: false,
                    version: 0,
                })
            });
            let mut completion = c.completion.get_untracked();
            completion.insertion.as_mut().unwrap().proposal = propose_insertion(
                &mut binding,
                completion.insertion.as_ref().unwrap(),
                &[],
                &[],
            )
            .unwrap();
            c.completion.set(completion.clone());
            assert!(c.retention_pending());
            let p = binding.proposal().unwrap();
            let event = EditorEvent {
                kind: super::super::protocol::EventKind::Adopted,
                request_id: Some(p.request.request_id),
                source: Some(p.source),
                authority_request: Some(p.authority_request),
                current: super::super::protocol::EditorSnapshot {
                    text: p.request.text,
                    selection: p.request.selection.unwrap_or_default(),
                    editable: p.request.editable,
                },
                marked: false,
            };
            let (mut edits, mut acks) = (vec![], vec![]);
            coordinate_native_event(&mut binding, &event, &mut completion, &mut edits, &mut acks);
            assert!(completion.insertion.as_ref().unwrap().confirmed);
            submit_first_edit(&mut edits, &mut completion, |_, _, _, _, _| Ok(9)).unwrap();
            c.completion.set(completion);
            c.edits.set(edits);
            c.binding_acks.set(acks);
            let ack = EditAck {
                key: key(),
                slot: DraftMode::Prompt,
                binding: 1,
                restoration: 2,
                version: 9,
            };
            let mut wrong = ack.clone();
            wrong.version = 10;
            c.retire_applied_edits(vec![wrong]);
            assert!(c.completion.with(|s| s.insertion.is_some()));
            assert!(c.retention_pending());
            c.retire_applied_edits(vec![ack]);
            assert!(c.completion.with(|s| s.insertion.is_none()));
            assert!(c.retention_pending(), "binding ACK still owns custody");
            c.binding_acks
                .update(|acks| admit_binding_acks(acks, &[], |_| Ok(())).unwrap());
            assert!(
                !c.retention_pending(),
                "exact insertion proof and ACK settle custody"
            );
        });
    }

    #[test]
    fn retention_waits_for_scalar_watermarks_and_actual_native_adoption() {
        run(|| {
            let c = make_composer();
            c.awaiting_submission.set(Some((key(), 3)));
            c.awaiting_stop.set(Some(5));
            c.settings_awaiting.set(Some((7, false)));
            assert!(c.retention_pending());
            c.observe_watermarks(Watermarks {
                send: 2,
                stop: 4,
                settings: 6,
                ..Default::default()
            });
            assert!(c.retention_pending());
            c.observe_watermarks(Watermarks {
                send: 3,
                stop: 5,
                settings: 6,
                ..Default::default()
            });
            assert!(c.retention_pending());
            c.observe_watermarks(Watermarks {
                send: 3,
                stop: 5,
                settings: 7,
                ..Default::default()
            });
            assert!(!c.retention_pending());
            c.binding.update(|b| b.propose(proof(), false).unwrap());
            assert!(c.retention_pending());
            let p = c.binding.with(Binding::proposal).unwrap();
            c.editor_event(&EditorEvent {
                kind: super::super::protocol::EventKind::Adopted,
                request_id: Some(p.request.request_id),
                source: Some(p.source),
                authority_request: Some(1),
                current: super::super::protocol::EditorSnapshot {
                    text: "draft".into(),
                    selection: Default::default(),
                    editable: true,
                },
                marked: false,
            });
            // Adoption adds an immutable Bound proof. This fixture has no worker:
            // until that exact proof is admitted, the editable transaction stays
            // retained and a missing row cannot replace it with a revocation.
            assert!(c.retention_pending());
            assert!(c.editor_proposal().unwrap().request.editable);
            assert_eq!(c.binding_acks.with(Vec::len), 1);
            c.binding_acks.update(|acks| {
                admit_binding_acks(acks, &[], |adopted| {
                    assert_eq!(adopted.source.key.as_ref(), Some(&key()));
                    assert!(adopted.request.editable);
                    Ok(())
                })
                .unwrap();
            });
            c.sync_editor();
            // Missing row now requests a noneditable revocation. It too is real
            // native custody until the exact second Adopted callback arrives.
            assert!(c.retention_pending());
            let p = c.editor_proposal().unwrap();
            assert!(!p.request.editable);
            c.editor_event(&EditorEvent {
                kind: super::super::protocol::EventKind::Adopted,
                request_id: Some(p.request.request_id),
                source: Some(p.source),
                authority_request: Some(1),
                current: super::super::protocol::EditorSnapshot {
                    text: p.request.text,
                    selection: Default::default(),
                    editable: false,
                },
                marked: false,
            });
            assert!(
                c.retention_pending(),
                "revocation also retains its Bound proof"
            );
            assert_eq!(c.binding_acks.with(Vec::len), 1);
            c.binding_acks.update(|acks| {
                admit_binding_acks(acks, &[], |adopted| {
                    assert_eq!(adopted.source.key.as_ref(), Some(&key()));
                    assert!(!adopted.request.editable);
                    Ok(())
                })
                .unwrap();
            });
            assert!(
                !c.retention_pending(),
                "stable adopted revocation and its exact Bound proof are settled"
            );
        });
    }

    #[test]
    fn native_measurement_is_geometry_only_and_invalid_values_cannot_replace_it() {
        run(|| {
            let c = make_composer();
            let before = c.binding.get_untracked().proposal();
            let measure = EditorMeasure {
                width: 420.0,
                height: 160.0,
                minimum_height: 31.0,
            };
            c.editor_measure(measure);
            assert_eq!(c.native_measure(), Some(measure));
            c.editor_measure(EditorMeasure {
                width: f32::NAN,
                height: 100.0,
                minimum_height: 31.0,
            });
            c.editor_measure(EditorMeasure {
                width: 0.0,
                height: 100.0,
                minimum_height: 31.0,
            });
            c.editor_measure(EditorMeasure {
                width: 420.0,
                height: -1.0,
                minimum_height: 31.0,
            });
            for minimum_height in [f32::NAN, f32::INFINITY, -1.0, 0.0, 161.0] {
                c.editor_measure(EditorMeasure {
                    minimum_height,
                    ..measure
                });
            }
            assert_eq!(c.native_measure(), Some(measure));
            assert_eq!(c.binding.get_untracked().proposal(), before);
            assert!(!c.retention_pending());
            assert!(c.edits.get_untracked().is_empty());
            assert!(c.binding_acks.get_untracked().is_empty());
            assert!(!c.composing.get_untracked());
            c.editor_measure(EditorMeasure {
                width: 240.0,
                height: 80.0,
                minimum_height: 31.0,
            });
            assert_eq!(c.native_measure().unwrap().height, 80.0);
        });
    }

    thread_local! {
        static LAYOUT: std::cell::RefCell<Option<Composer>> = const { std::cell::RefCell::new(None) };
    }
    #[component]
    fn LayoutFixture() -> impl IntoElement {
        let c = make_composer();
        LAYOUT.with(|slot| *slot.borrow_mut() = Some(c.clone()));
        let copy = signal_with(
            Rc::new(std::cell::RefCell::new(octarium_i18n::I18n::new(
                Default::default(),
            ))),
            SignalEquals::Never,
        );
        view()
            .flex_col()
            .w_full()
            .h_full()
            .justify_end()
            .child(super::super::view::panel(
                c,
                view().test_id("jump-action").child(
                    nsh_base::button()
                        .w(px(90.0))
                        .h(px(30.0))
                        .child(text("Latest")),
                ),
                signal(900.0),
                computed(|| false),
                copy.read_only(),
                super::super::view::ComposerOptions {
                    ui_font_family: computed(|| None),
                    focus: None,
                },
            ))
    }

    #[test]
    fn mounted_measurements_resize_one_native_identity_and_center_jump() {
        use std::collections::HashMap;

        use nsh_core::{Bounds, MountItem, NodeId};
        let mut core = Core::new(ApproxTextEngine, Size::new(Points(1000.0), Points(900.0)));
        core.set_components(nsh_base::registry());
        core.mount_root(&Root::new::<LayoutFixture>(|| ()));
        let mut frames: HashMap<NodeId, Bounds<Points>> = HashMap::new();
        let mut parents = HashMap::new();
        let mut ids = HashMap::new();
        let mut native = None;
        let mut creations = 0;
        let mut heights = Vec::new();
        for (index, width, content) in [
            (0, 1000.0, 40.0),
            (1, 640.0, 140.0),
            (2, 320.0, 800.0),
            (3, 1000.0, 40.0),
        ] {
            core.set_viewport(Size::new(Points(width), Points(900.0)));
            if let Some(id) = native {
                assert!(core.component_event(
                id,
                nsh_core::EventKind::NativeEvent,
                &nsh_core::EventPayload::Native {
                    name: "measure".into(),
                    data: serde_json::json!({"width": width, "height": content, "minimum_height": 31.0}),
                }
            ));
            }
            // Layout callbacks publish measured shelf heights in subsequent commits.
            for _ in 0..5 {
                if let Some(batch) = core.commit() {
                    for item in batch.items {
                        match item {
                            MountItem::Frame { id, frame } => {
                                frames.insert(id, frame);
                            }
                            MountItem::Insert { parent, child, .. } => {
                                parents.insert(child, parent);
                            }
                            MountItem::ViewProps { id, props } => {
                                if let Some(test) = props.test_id {
                                    ids.insert(test.to_string(), id);
                                }
                            }
                            MountItem::Component { id, name }
                                if name.as_ref() == super::super::NATIVE_COMPONENT =>
                            {
                                assert!(native.is_none(), "must never replace the retained editor");
                                native = Some(id);
                                creations += 1;
                            }
                            _ => {}
                        }
                    }
                }
            }
            let origin = |mut id: NodeId| {
                let mut x = 0.0;
                while let Some(frame) = frames.get(&id) {
                    x += frame.origin.x.0;
                    let Some(parent) = parents.get(&id) else {
                        break;
                    };
                    id = *parent;
                }
                x
            };
            let jump = ids["jump-action"];
            let center = origin(jump) + frames[&jump].size.width.0 / 2.0;
            assert!(
                (center - width / 2.0).abs() < 0.2,
                "step={index}: jump={center} width={width}"
            );
            heights.push(frames[&native.unwrap()].size.height.0);
        }
        assert_eq!(creations, 1);
        assert!(
            heights[0] < heights[1] && heights[1] < heights[2],
            "{heights:?}"
        );
        assert_eq!(
            40.0, heights[3],
            "native content deletion shrinks the same node"
        );
    }

    #[test]
    fn async_file_search_survives_edit_ack_effect_rerun_and_retries_after_leaving_mention() {
        use std::sync::{Arc, Mutex};
        use std::time::{Duration, Instant};

        use octarium_api::files::WorkspaceFileMatch;

        use crate::controller::{AgentIntent, DecisionIntent, DiscoveryIntent};

        use super::super::{
            completion::Trigger,
            port::{FileSearchTicket, SessionPort},
            protocol::{EditorSnapshot, EventKind, Selection},
        };

        struct AsyncFileSearchPort {
            next_edit: Mutex<u64>,
            tickets: Mutex<Vec<(String, FileSearchTicket)>>,
        }

        impl AsyncFileSearchPort {
            fn new() -> Self {
                Self {
                    next_edit: Mutex::new(0),
                    tickets: Mutex::new(Vec::new()),
                }
            }
        }

        impl SessionPort for AsyncFileSearchPort {
            fn edit(
                &self,
                _key: SessionKey,
                _slot: DraftMode,
                _binding: u64,
                _restoration: u64,
                _text: String,
            ) -> Result<u64, String> {
                let mut next = self.next_edit.lock().unwrap();
                *next += 1;
                Ok(*next)
            }
            fn take_applied_edits(&self) -> Vec<EditAck> {
                Vec::new()
            }
            fn acknowledge_binding(
                &self,
                _request: u64,
                _key: SessionKey,
                _binding: u64,
                _restoration: u64,
            ) -> Result<(), String> {
                Ok(())
            }
            fn send(&self, _request: u64, _intent: SendIntent) -> Result<(), String> {
                Ok(())
            }
            fn stop_work(&self, _request: u64, _intent: StopIntent) -> Result<(), String> {
                Ok(())
            }
            fn remove_attachment(&self, _intent: RemoveAttachment) -> Result<(), String> {
                Ok(())
            }
            fn discover_commands(
                &self,
                _request: u64,
                _intent: DiscoveryIntent,
            ) -> Result<(), String> {
                Ok(())
            }
            fn search_workspace_files(
                &self,
                _request: u64,
                _workspace: WorkspaceKey,
                query: String,
                _limit: u16,
            ) -> Result<FileSearchTicket, String> {
                let ticket = FileSearchTicket::new();
                self.tickets.lock().unwrap().push((query, ticket.clone()));
                Ok(ticket)
            }
            fn decide(&self, _request: u64, _intent: DecisionIntent) -> Result<(), String> {
                Ok(())
            }
            fn new_agent_session(&self, _request: u64, _intent: AgentIntent) -> Result<(), String> {
                Ok(())
            }
            fn session_settings(&self, _intent: SettingsSubmission) -> Result<(), String> {
                Ok(())
            }
        }

        let port = Arc::new(AsyncFileSearchPort::new());
        let mounted_port = port.clone();
        type Action = Box<dyn FnOnce(&Composer)>;
        thread_local! {
            static ACTION: std::cell::RefCell<Option<Action>> = const { std::cell::RefCell::new(None) };
            static SETUP_PORT: std::cell::RefCell<Option<Arc<AsyncFileSearchPort>>> = const { std::cell::RefCell::new(None) };
        }
        SETUP_PORT.with(|slot| *slot.borrow_mut() = Some(mounted_port));

        #[component]
        fn FileSearchFixture() -> impl IntoElement {
            let mounted_port = SETUP_PORT.with(|slot| slot.borrow_mut().take()).unwrap();
            let mut row = SessionRow::from_record(crate::reading::row::RowRecord {
                reading_namespace: 0,
                key: key(),
                title: "File Search".into(),
                state: octarium_domain::RuntimeState::Idle,
                revision: 1,
                generation: Some(1),
                incarnation: Some(1),
                transcript: Default::default(),
                composer: Default::default(),
                completion: Default::default(),
                agent: Default::default(),
                session_settings: Default::default(),
                subagents: Default::default(),
                stop: Default::default(),
                queue: Default::default(),
                recovery_status: String::new(),
                permissions: vec![],
                extension: None,
                permission_timeout: None,
                history_error: None,
            });
            row.composer.slot = DraftMode::Prompt;
            row.composer.binding = 1;
            row.composer.restoration = 2;
            row.composer.editable = true;
            let model = signal(ComposerModel {
                request: 7,
                connected: true,
                workspace: Some(key().workspace),
                service: None,
                sessions: vec![row],
                permission_submission: 0,
                error: None,
            });
            let composer = Composer::new(
                model,
                signal(Some(key())),
                Some(Rc::new(mounted_port) as Rc<dyn SessionPort>),
                Rc::new(|| {}),
            );
            composer.start();
            nsh_base::button()
                .accessibility_label("composer-file-search-action")
                .on_press(move || {
                    if let Some(action) = ACTION.with(|slot| slot.borrow_mut().take()) {
                        action(&composer);
                    }
                })
        }

        let mut core = Core::new(ApproxTextEngine, Size::new(Points(400.), Points(300.)));
        core.set_components(nsh_base::registry());
        core.mount_root(&Root::new::<FileSearchFixture>(|| ()));
        let mut button_id = None;
        if let Some(batch) = core.commit() {
            for item in batch.items {
                if let nsh_core::MountItem::ViewProps { id, props } = item
                    && props.accessibility.label.as_deref() == Some("composer-file-search-action")
                {
                    button_id = Some(id);
                }
            }
        }
        let button_id = button_id.expect("action button mounted");
        fn run_in(
            core: &mut Core<ApproxTextEngine>,
            button_id: nsh_core::NodeId,
            f: impl FnOnce(&Composer) + 'static,
        ) {
            let outcome = Rc::new(std::cell::RefCell::new(None));
            let slot = outcome.clone();
            ACTION.with(|action| {
                *action.borrow_mut() = Some(Box::new(move |composer| {
                    *slot.borrow_mut() =
                        Some(std::panic::catch_unwind(std::panic::AssertUnwindSafe(
                            || f(composer),
                        )));
                }));
            });
            assert!(core.component_event(
                button_id,
                nsh_core::EventKind::Press,
                &nsh_core::EventPayload::None,
            ));
            core.commit();
            if let Err(panic) = outcome.borrow_mut().take().expect("action ran") {
                std::panic::resume_unwind(panic);
            }
        }

        let proposal_cell: Rc<std::cell::RefCell<Option<Proposal>>> = Rc::default();
        let p_out = proposal_cell.clone();
        run_in(&mut core, button_id, move |composer| {
            let p = composer.editor_proposal().expect("initial proposal");
            composer.editor_event(&EditorEvent {
                kind: EventKind::Adopted,
                request_id: Some(p.request.request_id),
                source: Some(p.source.clone()),
                authority_request: Some(p.authority_request),
                current: EditorSnapshot {
                    text: String::new(),
                    selection: Selection { anchor: 0, head: 0 },
                    editable: true,
                },
                marked: false,
            });
            composer.binding_acks.update(Vec::clear);
            *p_out.borrow_mut() = Some(p);
        });
        let p = proposal_cell.borrow().clone().unwrap();

        // Typing `@` queues a pending edit AND dispatches an async workspace file search.
        let p1 = p.clone();
        run_in(&mut core, button_id, move |composer| {
            composer.editor_event(&EditorEvent {
                kind: EventKind::Changed,
                request_id: Some(p1.request.request_id),
                source: Some(p1.source.clone()),
                authority_request: Some(p1.authority_request),
                current: EditorSnapshot {
                    text: "@".into(),
                    selection: Selection { anchor: 1, head: 1 },
                    editable: true,
                },
                marked: false,
            });
            batch(|| composer.submit_pending());
            assert!(!composer.edits.with_untracked(Vec::is_empty));
        });

        let first_ticket = {
            let tickets = port.tickets.lock().unwrap();
            assert_eq!(tickets.len(), 1, "typing @ must dispatch workspace search");
            assert_eq!(tickets[0].0, "");
            tickets[0].1.clone()
        };

        // Simulate EditAck arriving BEFORE the daemon replies — this re-runs the
        // `sync_completion` effect and previously cancelled the polling task!
        let p2 = p.clone();
        run_in(&mut core, button_id, move |composer| {
            batch(|| {
                composer.model.update(|model| {
                    model.sessions[0].composer.text = "@".into();
                    model.sessions[0].composer.edit_version = 1;
                });
                composer.retire_applied_edits(vec![EditAck {
                    key: key(),
                    slot: DraftMode::Prompt,
                    binding: p2.source.binding,
                    restoration: p2.source.restoration,
                    version: 1,
                }]);
            });
            assert!(
                composer.edits.with_untracked(Vec::is_empty),
                "EditAck must settle pending edits and re-run sync_completion"
            );
        });

        // Now resolve the ticket asynchronously as the daemon would ~10ms later.
        first_ticket.resolve(Ok(vec![WorkspaceFileMatch {
            relative_path: "src/main.rs".into(),
            name: "main.rs".into(),
            is_directory: false,
        }]));

        let deadline = Instant::now() + Duration::from_secs(2);
        let found_rows = Rc::new(std::cell::RefCell::new(Vec::new()));
        loop {
            let rows_out = found_rows.clone();
            run_in(&mut core, button_id, move |composer| {
                *rows_out.borrow_mut() = composer.completion_rows();
            });
            if !found_rows.borrow().is_empty() {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "async file search rows never appeared after EditAck effect re-run"
            );
            std::thread::sleep(Duration::from_millis(10));
            core.run_component_tasks();
            core.commit();
        }
        {
            let rows = found_rows.borrow();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].trigger, Trigger::FileMention);
            assert_eq!(rows[0].command, "src/main.rs");
        }

        // Deleting `@` leaves file-mention mode and resets cached search state, so
        // typing `@` again dispatches a fresh daemon search.
        let p3 = p.clone();
        run_in(&mut core, button_id, move |composer| {
            composer.editor_event(&EditorEvent {
                kind: EventKind::Changed,
                request_id: Some(p3.request.request_id),
                source: Some(p3.source.clone()),
                authority_request: Some(p3.authority_request),
                current: EditorSnapshot {
                    text: String::new(),
                    selection: Selection { anchor: 0, head: 0 },
                    editable: true,
                },
                marked: false,
            });
        });

        let p4 = p;
        run_in(&mut core, button_id, move |composer| {
            assert!(composer.completion_rows().is_empty());
            composer.editor_event(&EditorEvent {
                kind: EventKind::Changed,
                request_id: Some(p4.request.request_id),
                source: Some(p4.source),
                authority_request: Some(p4.authority_request),
                current: EditorSnapshot {
                    text: "@".into(),
                    selection: Selection { anchor: 1, head: 1 },
                    editable: true,
                },
                marked: false,
            });
        });
        assert_eq!(
            port.tickets.lock().unwrap().len(),
            2,
            "re-entering @ after leaving mention must dispatch a fresh workspace search"
        );
    }
}
