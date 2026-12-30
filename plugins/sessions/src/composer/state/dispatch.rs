//! Queue, extension, stop, attachment, and send dispatch transitions over `SessionPort`.

use std::rc::Rc;

use morino_api::commands::{ExtensionAnswer, QueueItemAction};
use morino_api::{self as api, identity::QueueItemId};
use morino_domain::session::DraftMode;
use nsh_core::prelude::*;

use super::{
    Composer,
    types::{ComposerModel, PendingSend},
};
use super::super::{
    binding::Proposal,
    edits::{LocalEdit, admit_binding_acks, handoff_pending},
    port::SessionPort,
    protocol::AttachmentPaste,
};
use crate::{
    controller::{
        AttachmentSource, ClearIntent, ExtensionIntent, ExtensionTarget, ImportAttachments,
        QueueIntent, RemoveAttachment, SendIntent, StopIntent, StopTarget,
    },
    reading::row::SessionRow,
};

impl Composer {
    pub(super) fn handoff_pending(&self) -> bool {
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

    pub(super) fn handoff_pending_for_attachment(&self) -> bool {
        let desired = self.desired_source();
        self.binding.with(|binding| {
            self.completion.with(|completion| {
                self.edits.with(|edits| {
                    self.binding_acks.with(|acks| {
                        super::super::edits::coordination_pending(completion, edits, acks)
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
        target: &StopTarget,
        item: &QueueItemId,
        action: &QueueItemAction,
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
        target: &StopTarget,
        item: &QueueItemId,
        action: &QueueItemAction,
    ) -> bool {
        self.permission_source().is_none() || self.queue_unavailable(target, item, action)
    }
    pub fn respond_extension(&self, target: &ExtensionTarget, answer: ExtensionAnswer) {
        let Some(port) = &self.port else {
            return;
        };
        let request = self.model.with(ComposerModel::request);
        if let Err(error) = port.respond_extension(
            request,
            ExtensionIntent {
                submission: 0,
                target: target.clone(),
                answer,
            },
        ) {
            self.model.update(|model| model.set_error(error));
        }
    }

    pub fn select_queue_mode(&self, mode: api::commands::PromptMode) {
        if !matches!(
            mode,
            api::commands::PromptMode::Steer | api::commands::PromptMode::FollowUp
        ) {
            return;
        }
        let slot = if mode == api::commands::PromptMode::Steer {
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
        target: StopTarget,
        item: QueueItemId,
        action: QueueItemAction,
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

    pub fn clear_queue_unavailable(&self, target: &StopTarget) -> bool {
        self.attachment_add_source().is_none()
            || !self.edits.with(Vec::is_empty)
            || self.awaiting_queue.get().is_some()
            || self.current.with(|current| {
                current.as_ref().is_none_or(|row| {
                    !row.queue.clearable || row.queue.target.as_ref() != Some(target)
                })
            })
    }

    pub fn clear_queue_disabled(&self, target: &StopTarget) -> bool {
        self.permission_source().is_none() || self.clear_queue_unavailable(target)
    }

    pub fn clear_queue(&self, target: StopTarget) {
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
            ClearIntent { submission, target },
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

    pub fn attachment_paste_current(&self, paste: &AttachmentPaste) -> bool {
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

    pub(super) fn local_agent_switch_pending(&self) -> bool {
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
            mode: mode.unwrap_or(api::commands::PromptMode::Prompt),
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
            // Resolve from the matching worker projection, never from
            // the pre-edit revision visible when the user clicks.
            durable_revision: 0,
            client_message_id: None,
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

    pub(super) fn flush_send(&self) {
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
        let durable_revision = draft.durable_revision.unwrap_or(0);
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
            client_message_id: (mode == api::commands::PromptMode::Prompt
                && crate::compact_instructions(&capture.text).is_none())
            .then(crate::controller::next_client_message_id),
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
pub(super) fn retry_binding_acks(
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

