#![allow(clippy::type_complexity)]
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

use morino_api::{SessionKey, WorkspaceKey};
use morino_plugin_sdk::i18n::message::UiText;
use nsh_core::prelude::*;

use super::{
    binding::{Binding, Proposal},
    completion::Completion,
    edits::{EditAck, LocalEdit, confirm_local_edits, pending_text, submit_first_edit},
    port::{CompositionPin, SessionPort},
    protocol::{EditorMeasure, EditorRequest},
};
use crate::{
    controller::{SettingsSubmission, mailbox::Watermarks},
    reading::row::SessionRow,
};

mod completion;
mod dispatch;
mod editor;
mod types;
#[cfg(test)]
mod tests;

pub use self::types::{ComposerModel, ComposerSequencer, PickerSearch};

use self::dispatch::retry_binding_acks;
use self::types::{FileSearchState, PendingSend, fallback_render};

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
    render: Rc<dyn Fn(&UiText) -> String>,
    picker_search: PickerSearch,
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
    pub fn with_render(mut self, render: Rc<dyn Fn(&UiText) -> String>) -> Self {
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
            untracked(|| queued.flush_send());
        });
    }

    /// Whether this host still owns unresolved worker-side receipts or edits.
    pub fn has_worker_pending(&self) -> bool {
        !self.edits.with_untracked(Vec::is_empty)
            || !self.applied_edits.with_untracked(Vec::is_empty)
            || !self.binding_acks.with_untracked(Vec::is_empty)
            || self.awaiting_submission.get_untracked().is_some()
            || self.awaiting_stop.get_untracked().is_some()
            || self.awaiting_queue.get_untracked().is_some()
            || self.settings_awaiting.get_untracked().is_some()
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

    pub(crate) fn try_session_settings(&self, mut intent: SettingsSubmission) -> bool {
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
}
