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
    completion::{Completion, Insertion, Intent, Scope},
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
        self.attachment_add_source().is_none()
            || self.settings_awaiting.get().is_some()
            || (intent.input.switches_agent()
                && (self.deferred_send.with(Option::is_some)
                    || self.awaiting_submission.with(Option::is_some)))
            || self.current.with(|current| {
                current.as_ref().is_none_or(|row| {
                    row.session_settings.target.as_ref() != Some(&intent.target)
                        || !row.session_settings.advertised(&intent.input)
                })
            })
    }

    pub fn session_settings_disabled(&self, intent: &SettingsSubmission) -> bool {
        self.permission_source().is_none() || self.session_settings_unavailable(intent)
    }

    pub fn session_settings(&self, mut intent: SettingsSubmission) {
        if self.session_settings_disabled(&intent) {
            return;
        }
        let Some(submission) = self.sequencer.next_after(self.settings_sequence.get()) else {
            return;
        };
        intent.submission = submission;
        if let Some(port) = &self.port {
            let switches_agent = intent.input.switches_agent();
            match port.session_settings(intent) {
                Ok(()) => {
                    self.settings_sequence.set(submission);
                    self.settings_awaiting
                        .set(Some((submission, switches_agent)));
                }
                Err(error) => self.model.update(|model| model.set_error(error)),
            }
        }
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
        let discover = completion.sync(scope, &view);
        if discover
            && let Some((request, intent)) = completion.discovery()
            && let Some(port) = &self.port
            && let Err(error) = port.discover_commands(request, intent)
        {
            completion.refuse_admission(error);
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
        action: octarium_api::commands::QueueItemAction,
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
                        action,
                    })
                })
            })
    }

    pub fn queue_disabled(
        &self,
        target: &crate::controller::StopTarget,
        item: &octarium_api::identity::QueueItemId,
        action: octarium_api::commands::QueueItemAction,
    ) -> bool {
        self.permission_source().is_none() || self.queue_unavailable(target, item, action)
    }
    pub fn change_queue_item(
        &self,
        target: crate::controller::StopTarget,
        item: octarium_api::identity::QueueItemId,
        action: octarium_api::commands::QueueItemAction,
    ) {
        if self.queue_disabled(&target, &item, action) {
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
mod tests;
