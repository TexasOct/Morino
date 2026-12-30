//! Native editor request synchronization, edit adoption proofs, and IME composition custody.

use morino_domain::session::DraftMode;
use nsh_core::prelude::*;

use super::{Composer, dispatch::retry_binding_acks};
use super::super::{
    binding::{Binding, Proposal, Source},
    edits::{coordinate_native_event, coordination_pending, propose_ordinary},
    protocol::{EditorEvent, EditorMeasure, EditorRequest},
};

impl Composer {
    pub(super) fn desired_source(&self) -> Option<Source> {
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

    pub(super) fn sync_editor(&self) {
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
                untracked(|| {
                    self.native_request.set(next.output.clone());
                    self.binding.set(next);
                });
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
                untracked(|| self.model.update(|model| model.set_error(error)));
            }
            return;
        }
        if next.output != self.native_request.get_untracked() {
            untracked(|| {
                self.editor_rows.update(|rows| {
                    rows.push((next.output.request_id, row));
                    if rows.len() > 32 {
                        rows.remove(0);
                    }
                });
                self.native_request.set(next.output.clone());
            });
        }
        untracked(|| self.binding.set(next));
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
                    .with(|edits| super::super::edits::ordinary_edits_pending(edits, &proposal.source))
        })
    }

    /// Presentation-only: ordinary edits (with or without IME) keep the
    /// paperclip visually active until exact ACK/model settlement.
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
        self.flush_send();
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

    pub(super) fn release_composition_pin_if_settled(&self) {
        // Unmark captures a final edit. Keep protecting the draft until the
        // worker has acknowledged it, including during mailbox backpressure.
        if !self.composing.get_untracked() && self.edits.with_untracked(Vec::is_empty) {
            self.composition_pin.borrow_mut().take();
        }
    }
}
