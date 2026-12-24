//! Adoption binding: immutable proposals go out, correlated adoption comes back.
//!
//! One in-flight native transaction retains its complete source and authority.
//! Only a correlated observed snapshot can produce the worker's Bound proof.

use octarium_api::SessionKey;
use octarium_domain::session::DraftMode;
use serde::{Deserialize, Serialize};

use super::protocol::{EditorEvent, EditorRequest, EditorSnapshot, EventKind};

/// Which draft slot one proposed request belongs to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Source {
    pub key: Option<SessionKey>,
    #[serde(with = "slot")]
    pub slot: DraftMode,
    pub binding: u64,
    pub restoration: u64,
}

/// One candidate request, with the authority observation it was built from.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Proposal {
    pub request: EditorRequest,
    pub source: Source,
    pub authority_request: u64,
    /// Observed row epoch, not draft identity or runtime command authority.
    /// Epoch-only changes must obtain a fresh native adoption even for equal text.
    #[serde(default)]
    pub observed_context: Option<(Option<u64>, Option<u64>)>,
    /// Native state observed before this transaction; protects intervening edits.
    pub predecessor: Option<(u64, EditorSnapshot)>,
}

/// What one received event produced. `adopted` is the only input-to-worker proof.
#[derive(Default)]
pub struct Effects {
    /// The one correlated adoption: the only input-to-worker proof.
    pub adopted: Option<Proposal>,
    /// A user edit the editor reports with its exact source.
    pub edit: Option<(Source, String)>,
    /// A refusal or mismatch worth surfacing on the model.
    pub error: Option<String>,
    /// Composition (IME) start/end with its source and live text.
    pub composition: Option<(Source, String, bool)>,
}

/// Only a witnessed ordinary same-owner race is an expected local deferral.
/// Missing proof or a lost one-shot action must remain user-visible.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Rejection {
    RetainedInput,
    Unexpected,
}

#[derive(Clone, PartialEq)]
pub struct Binding {
    pub output: EditorRequest,
    proposal: Option<Proposal>,
    adopted: Option<(Proposal, EditorSnapshot)>,
    marked: bool,
    quarantine: Option<String>,
    next_request: u64,
}

impl Binding {
    pub fn new() -> Self {
        Self {
            output: EditorRequest::default(),
            proposal: None,
            adopted: None,
            marked: false,
            quarantine: None,
            next_request: 0,
        }
    }

    pub fn proposal(&self) -> Option<Proposal> {
        self.proposal.clone()
    }

    /// Revocation always starts from confirmed native custody, not an in-flight
    /// proposal that a recoverable stale rejection may already have retired.
    pub fn revocation(&self) -> Option<Proposal> {
        if self.quarantine.is_some() {
            return None;
        }
        self.adopted.as_ref().map(|(confirmed, snapshot)| {
            let mut proposal = confirmed.clone();
            proposal.request.text = snapshot.text.clone();
            proposal.request.selection = Some(snapshot.selection);
            proposal.request.editable = false;
            proposal
        })
    }

    pub fn failure(&self) -> Option<String> {
        self.quarantine.clone()
    }

    pub fn propose(&mut self, mut proposal: Proposal, pending: bool) -> Result<(), String> {
        // Retain the entire current transaction during IME or edit/Bound custody.
        // The state effect re-evaluates the latest whole proposal on settlement.
        if self.quarantine.is_some() || self.marked || pending {
            return Ok(());
        }
        // One native transaction in flight. Superseding it before its real
        // callback would strand the host on an owner the coordinator never saw.
        if self.proposal.as_ref().is_some_and(|proposal| {
            self.adopted
                .as_ref()
                .is_none_or(|(adopted, _)| adopted != proposal)
        }) {
            return Ok(());
        }
        // Changed already witnessed ordinary same-owner typing. After its exact
        // worker ACK, do not send those same bytes back through a fresh native
        // adoption/Bound round trip. Keep the immutable transaction untouched.
        // A source/authority/epoch/property change or explicit selection still
        // requires a new proposal and real correlated adoption.
        if let Some((adopted, snapshot)) = &self.adopted
            && self.proposal.as_ref() == Some(adopted)
            && proposal.request.selection.is_none()
            && proposal.request.completion_precondition.is_none()
            && proposal.request.text == snapshot.text
            && proposal.request.editable == snapshot.editable
        {
            let mut witnessed = adopted.clone();
            witnessed.request.text = snapshot.text.clone();
            witnessed.request.selection = None;
            witnessed.request.completion_precondition = None;
            let mut candidate = proposal.clone();
            candidate.request.request_id = adopted.request.request_id;
            candidate.predecessor = adopted.predecessor.clone();
            if candidate == witnessed {
                return Ok(());
            }
        }
        if self.proposal.as_ref().is_some_and(|current| {
            let mut candidate = proposal.clone();
            candidate.request.request_id = current.request.request_id;
            candidate.predecessor = current.predecessor.clone();
            candidate == *current
                && self.adopted.as_ref().is_some_and(|(_, snapshot)| {
                    snapshot.text == candidate.request.text
                        && snapshot.editable == candidate.request.editable
                })
        }) {
            return Ok(());
        }
        proposal.predecessor = self
            .adopted
            .as_ref()
            .map(|(previous, snapshot)| (previous.request.request_id, snapshot.clone()));
        self.next_request = self
            .next_request
            .checked_add(1)
            .ok_or("Editor request sequence exhausted")?;
        proposal.request.request_id = self.next_request;
        self.output = proposal.request.clone();
        self.proposal = Some(proposal);
        Ok(())
    }

    pub fn propose_completion(
        &mut self,
        mut proposal: Proposal,
        adopted: &(Source, EditorSnapshot, bool),
        guards: bool,
    ) -> Result<Option<u64>, String> {
        if guards
            || !adopted.2
            || self.completion_claim(&adopted.0, &adopted.1).is_none()
            || proposal.source != adopted.0
        {
            return Ok(None);
        }
        let Some((previous, _)) = &self.adopted else {
            return Ok(None);
        };
        if proposal.authority_request != previous.authority_request {
            return Ok(None);
        }
        // Preserve the original observation epoch; insertion grants no new source.
        proposal.observed_context = previous.observed_context;
        let before = self.output.request_id;
        self.propose(proposal, false)?;
        Ok((self.output.request_id != before).then_some(self.output.request_id))
    }

    /// Read-only contextual claim; scheduled/adopting transactions grant nothing.
    pub fn completion_claim(&self, source: &Source, snapshot: &EditorSnapshot) -> Option<u64> {
        if !self.ready(source) || !snapshot.editable {
            return None;
        }
        self.adopted
            .as_ref()
            .filter(|(_, current)| current == snapshot)
            .map(|(proposal, _)| proposal.request.request_id)
    }

    pub fn receive(&mut self, event: &EditorEvent) -> Effects {
        let mut effects = Effects::default();
        if self.quarantine.is_some() {
            return effects;
        }
        let matches = |proposal: &Proposal| {
            event.request_id == Some(proposal.request.request_id)
                && event.source.as_ref() == Some(&proposal.source)
                && event.authority_request == Some(proposal.authority_request)
        };
        match event.kind {
            EventKind::Adopted => {
                let Some(proposal) = self.proposal.as_ref().filter(|proposal| matches(proposal))
                else {
                    return effects;
                };
                let selection = event.current.selection;
                let exact = !event.marked
                    && event.current.text == proposal.request.text
                    && event.current.editable == proposal.request.editable
                    && selection.anchor <= event.current.text.encode_utf16().count()
                    && selection.head <= event.current.text.encode_utf16().count()
                    && proposal
                        .request
                        .selection
                        .is_none_or(|requested| requested == selection);
                if !exact {
                    self.adopted = None;
                    effects.error =
                        Some("Native editor adoption did not match its immutable proposal".into());
                    return effects;
                }
                if self
                    .adopted
                    .as_ref()
                    .is_some_and(|(previous, _)| previous == proposal)
                {
                    return effects;
                }
                self.adopted = Some((proposal.clone(), event.current.clone()));
                self.marked = false;
                effects.adopted = Some(proposal.clone());
            }
            EventKind::Changed => {
                // A committed old-source edit keeps its old adopted transaction,
                // even while a new proposal is awaiting the native host.
                let Some((proposal, snapshot)) = self
                    .adopted
                    .as_mut()
                    .filter(|(proposal, _)| matches(proposal))
                else {
                    return effects;
                };
                if !snapshot.editable {
                    if snapshot.text == event.current.text {
                        *snapshot = event.current.clone();
                    }
                    return effects;
                }
                let was_marked = self.marked;
                self.marked = event.marked;
                if was_marked || event.marked {
                    effects.composition = Some((
                        proposal.source.clone(),
                        event.current.text.clone(),
                        event.marked,
                    ));
                }
                if !event.marked && (was_marked || snapshot.text != event.current.text) {
                    effects.edit = Some((proposal.source.clone(), event.current.text.clone()));
                }
                *snapshot = event.current.clone();
            }
            EventKind::Quarantined => {
                if self.proposal.as_ref().is_some_and(matches) {
                    let error =
                        "Native composer readback failed; input disabled for this mount".to_owned();
                    // Never accept the failed candidate snapshot as old-source
                    // text or a new predecessor. Confirmed custody is retained.
                    self.proposal = None;
                    self.marked = false;
                    self.quarantine = Some(error.clone());
                    effects.error = Some(error);
                }
            }
            EventKind::Rejected => {
                if self.proposal.as_ref().is_some_and(matches) {
                    // Keep the prior adopted owner for its committed callbacks.
                    // Clearing only the rejected transaction permits a fresh
                    // proposal after those edits have settled.
                    let rejection = self.rejection(event);
                    self.proposal = None;
                    if rejection == Rejection::Unexpected {
                        effects.error = Some(
                            "Native editor deferred a stale proposal; retaining its current input"
                                .into(),
                        );
                    }
                }
            }
        }
        effects
    }

    fn rejection(&self, event: &EditorEvent) -> Rejection {
        let (Some(proposal), Some((adopted, snapshot))) = (&self.proposal, &self.adopted) else {
            return Rejection::Unexpected;
        };
        let witnessed_race = proposal.predecessor.as_ref().is_some_and(|(id, before)| {
            *id == adopted.request.request_id
                && before != snapshot
                && before.editable == snapshot.editable
                // Do not hide a lost independent text update. Ordinary retries
                // must only refresh the captured or already-observed input.
                && (proposal.request.text == before.text || proposal.request.text == snapshot.text)
        });
        // macos::apply emits the old owner's Changed before rejecting a raced
        // predecessor. Require that independently correlated observation; never
        // treat the rejected candidate's bytes as an edit or adoption proof.
        // Cross-source/connection/epoch handoffs and one-shot selection requests
        // (notably completion insertion) are deliberately not silent retries.
        let selection = snapshot.selection;
        let len = snapshot.text.encode_utf16().count();
        if witnessed_race
            && proposal.request.request_id != adopted.request.request_id
            && proposal.source == adopted.source
            && proposal.authority_request == adopted.authority_request
            && proposal.observed_context == adopted.observed_context
            && proposal.request.selection.is_none()
            && proposal.request.completion_precondition.is_none()
            && !self.marked
            && !event.marked
            && snapshot.editable
            && selection.anchor <= len
            && selection.head <= len
            && snapshot == &event.current
        {
            Rejection::RetainedInput
        } else {
            Rejection::Unexpected
        }
    }

    /// The source identity for one draft slot of the current row.
    pub fn source(
        &self,
        key: SessionKey,
        slot: DraftMode,
        binding: u64,
        restoration: u64,
    ) -> Source {
        Source {
            key: Some(key),
            slot,
            binding,
            restoration,
        }
    }

    pub(super) fn matches_send(&self, gesture: &EditorEvent) -> bool {
        !gesture.marked
            && !self.marked
            && self.quarantine.is_none()
            && self.adopted.as_ref().is_some_and(|(proposal, snapshot)| {
                gesture.request_id == Some(proposal.request.request_id)
                    && gesture.source.as_ref() == Some(&proposal.source)
                    && gesture.authority_request == Some(proposal.authority_request)
                    && gesture.current.editable
                    && snapshot.editable
                    && gesture.current.text == snapshot.text
            })
    }

    /// A pending props update does not revoke an already observed editable owner.
    pub fn owns_editable_source(&self, source: &Source, authority: u64) -> bool {
        self.quarantine.is_none()
            && self.adopted.as_ref().is_some_and(|(adopted, snapshot)| {
                &adopted.source == source
                    && adopted.authority_request == authority
                    && snapshot.editable
            })
    }

    /// Adopted ownership independent of transient IME composition state.
    pub fn owns_adopted_source(&self, source: &Source) -> bool {
        self.quarantine.is_none()
            && self.adopted.as_ref().is_some_and(|(adopted, _)| {
                &adopted.source == source && self.proposal.as_ref() == Some(adopted)
            })
    }

    /// Ready requires an observed current transaction, never merely scheduled props.
    pub fn ready(&self, source: &Source) -> bool {
        !self.marked && self.owns_adopted_source(source)
    }

    pub fn retire_completion(&mut self, request: u64) {
        if self
            .proposal
            .as_ref()
            .is_some_and(|proposal| proposal.request.request_id == request)
            && self
                .adopted
                .as_ref()
                .is_none_or(|(proposal, _)| proposal.request.request_id != request)
        {
            self.proposal = None;
        }
    }

    pub fn latest_adopted_snapshot(&self) -> Option<(Source, EditorSnapshot, bool)> {
        self.adopted.as_ref().map(|(proposal, snapshot)| {
            (
                proposal.source.clone(),
                snapshot.clone(),
                snapshot.editable && !self.marked && self.quarantine.is_none(),
            )
        })
    }
}

impl Default for Binding {
    fn default() -> Self {
        Self::new()
    }
}

mod slot {
    use octarium_domain::session::DraftMode;
    use serde::{Deserialize, Deserializer, Serializer};

    pub(super) fn serialize<S: Serializer>(
        value: &DraftMode,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(match value {
            DraftMode::Prompt => "prompt",
            DraftMode::Steer => "steer",
            DraftMode::FollowUp => "follow-up",
        })
    }
    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<DraftMode, D::Error> {
        match String::deserialize(deserializer)?.as_str() {
            "prompt" => Ok(DraftMode::Prompt),
            "steer" => Ok(DraftMode::Steer),
            "follow-up" => Ok(DraftMode::FollowUp),
            _ => Err(serde::de::Error::custom("invalid composer slot")),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    //! Current binding equivalents of the retained native-editor regressions.
    //! These are protocol tests, not claims about AppKit setters or IME delivery.
    use octarium_api::{BackendId, WorkspaceKey};
    use octarium_domain::{SessionId, workspace::WorkspaceId};

    use super::*;
    use crate::composer::protocol::Selection;

    pub(crate) fn proposal(text: &str) -> Proposal {
        Proposal {
            request: EditorRequest {
                text: text.into(),
                editable: true,
                ..Default::default()
            },
            source: Source {
                key: Some(SessionKey {
                    workspace: WorkspaceKey {
                        backend: BackendId::parse("native-regression").unwrap(),
                        workspace: WorkspaceId::new(),
                    },
                    session: SessionId::new("source"),
                }),
                slot: DraftMode::Prompt,
                binding: 3,
                restoration: 4,
            },
            authority_request: 5,
            observed_context: Some((Some(6), Some(7))),
            predecessor: None,
        }
    }

    pub(crate) fn event(proposal: &Proposal) -> EditorEvent {
        EditorEvent {
            kind: EventKind::Adopted,
            request_id: Some(proposal.request.request_id),
            source: Some(proposal.source.clone()),
            authority_request: Some(proposal.authority_request),
            current: EditorSnapshot {
                text: proposal.request.text.clone(),
                selection: proposal.request.selection.unwrap_or_else(|| {
                    let end = proposal.request.text.encode_utf16().count();
                    Selection {
                        anchor: end,
                        head: end,
                    }
                }),
                editable: proposal.request.editable,
            },
            marked: false,
        }
    }

    pub(crate) fn adopted(text: &str) -> (Binding, Proposal, EditorSnapshot) {
        let mut binding = Binding::new();
        binding.propose(proposal(text), false).unwrap();
        let proposal = binding.proposal().unwrap();
        let native = event(&proposal);
        assert_eq!(binding.receive(&native).adopted, Some(proposal.clone()));
        (binding, proposal, native.current)
    }

    #[test]
    fn equal_text_needs_exact_native_adoption_after_each_source_or_authority_change() {
        for changed in 0..5 {
            let (mut binding, old, _) = adopted("equal text");
            let mut next = old.clone();
            match changed {
                0 => next.source.key.as_mut().unwrap().session = SessionId::new("replacement"),
                1 => next.source.binding += 1,
                2 => next.source.restoration += 1,
                3 => next.authority_request += 1,
                _ => next.observed_context = Some((Some(6), Some(8))),
            }
            binding.propose(next, false).unwrap();
            let next = binding.proposal().unwrap();
            assert_ne!(next.request.request_id, old.request.request_id);
            assert!(!binding.ready(&next.source));
            assert!(binding.receive(&event(&old)).adopted.is_none());
            assert!(!binding.ready(&next.source));
            assert_eq!(binding.receive(&event(&next)).adopted, Some(next.clone()));
            assert!(binding.ready(&next.source));
            assert!(
                binding.receive(&event(&next)).adopted.is_none(),
                "no duplicate Bound proof"
            );
        }
    }

    #[test]
    fn external_rollback_to_original_bytes_still_requires_native_adoption() {
        let (mut binding, original, _) = adopted("draft");
        let mut changed = event(&original);
        changed.kind = EventKind::Changed;
        changed.current.text = "draftx".into();
        assert!(binding.receive(&changed).edit.is_some());
        let mut settled = original.clone();
        settled.request.text = "draftx".into();
        binding.propose(settled, false).unwrap();
        assert_eq!(binding.proposal(), Some(original.clone()));

        // Equality with immutable original proposal bytes is not proof of the
        // native editor's latest text. A remote rollback must actually apply.
        binding.propose(original.clone(), false).unwrap();
        let rollback = binding.proposal().unwrap();
        assert_ne!(rollback.request.request_id, original.request.request_id);
        assert_eq!(rollback.request.text, "draft");
        assert!(!binding.ready(&rollback.source));
        assert_eq!(
            binding.receive(&event(&rollback)).adopted,
            Some(rollback.clone())
        );
        let request = binding.output.request_id;
        binding.propose(rollback, false).unwrap();
        assert_eq!(
            binding.output.request_id, request,
            "unchanged adopted text remains quiescent"
        );
    }

    #[test]
    fn acknowledged_native_typing_does_not_require_reapplying_the_same_text() {
        let (mut binding, original, _) = adopted("draft");
        for text in ["draftx", "draft", "draft中", "draft"] {
            let mut changed = event(&original);
            changed.kind = EventKind::Changed;
            changed.current.text = text.into();
            let end = text.encode_utf16().count();
            changed.current.selection = Selection {
                anchor: end,
                head: end,
            };
            assert!(binding.receive(&changed).edit.is_some());
            let mut next = original.clone();
            next.request.text = text.into();
            binding.propose(next, false).unwrap();
            assert_eq!(
                binding.proposal(),
                Some(original.clone()),
                "the editor already witnessed this same-owner text"
            );
            assert!(binding.ready(&original.source));
        }
        let mut replacement = original.clone();
        replacement.request.text = "remote replacement".into();
        binding.propose(replacement, false).unwrap();
        assert_ne!(
            binding.proposal().unwrap().request.request_id,
            original.request.request_id
        );
        assert!(!binding.ready(&original.source));
    }

    #[test]
    fn uncorrelated_or_inexact_readback_cannot_acknowledge_a_proposal() {
        for mismatch in 0..8 {
            let mut binding = Binding::new();
            let mut request = proposal("A😀中"); // four UTF-16 code units, not three bytes/scalars.
            request.request.selection = Some(Selection { anchor: 1, head: 3 });
            binding.propose(request, false).unwrap();
            let pending = binding.proposal().unwrap();
            let mut wrong = event(&pending);
            match mismatch {
                0 => wrong.request_id = Some(pending.request.request_id + 1),
                1 => wrong.source.as_mut().unwrap().restoration += 1,
                2 => wrong.authority_request = Some(pending.authority_request + 1),
                3 => wrong.current.text.push('x'),
                4 => wrong.current.editable = false,
                5 => wrong.current.selection = Selection { anchor: 1, head: 5 },
                6 => wrong.current.selection = Selection { anchor: 0, head: 0 },
                _ => wrong.marked = true,
            }
            assert!(binding.receive(&wrong).adopted.is_none());
            assert!(!binding.ready(&pending.source));
            assert_eq!(
                binding.receive(&event(&pending)).adopted,
                Some(pending.clone())
            );
            assert!(binding.ready(&pending.source));
        }
    }

    #[test]
    fn ime_commit_keeps_original_source_until_both_composition_and_worker_custody_settle() {
        let (mut binding, original, _) = adopted("before");
        let mut changed = event(&original);
        changed.kind = EventKind::Changed;
        changed.marked = true;
        changed.current.text = "中".into();
        let effects = binding.receive(&changed);
        assert!(effects.edit.is_none());
        assert_eq!(
            effects.composition,
            Some((original.source.clone(), "中".into(), true))
        );
        let mut replacement = original.clone();
        replacement.source.binding += 1;
        replacement.request.text = "other draft".into();
        binding.propose(replacement.clone(), false).unwrap();
        assert_eq!(binding.proposal(), Some(original.clone()));

        changed.marked = false;
        changed.current.text = "中文😀".into();
        changed.current.selection = Selection { anchor: 4, head: 4 };
        let committed = binding.receive(&changed);
        assert_eq!(
            committed.edit,
            Some((original.source.clone(), "中文😀".into()))
        );
        assert_eq!(
            committed.composition,
            Some((original.source.clone(), "中文😀".into(), false))
        );
        assert!(binding.receive(&changed).edit.is_none());
        binding.propose(replacement.clone(), true).unwrap();
        assert_eq!(
            binding.proposal(),
            Some(original.clone()),
            "pending worker edit retains its owner"
        );
        binding.propose(replacement, false).unwrap();
        let replacement = binding.proposal().unwrap();
        assert_eq!(
            replacement.predecessor,
            Some((original.request.request_id, changed.current.clone()))
        );
        changed.current.text.push('!');
        let late = binding.receive(&changed);
        assert_eq!(late.edit, Some((original.source, "中文😀!".into())));
        assert!(!binding.ready(&replacement.source));
    }

    #[test]
    fn rejected_candidate_keeps_confirmed_custody_and_readback_quarantine_is_terminal() {
        let (mut binding, original, snapshot) = adopted("confirmed");
        let mut next = original.clone();
        next.source.binding += 1;
        next.request.text = "candidate must not become the predecessor".into();
        binding.propose(next.clone(), false).unwrap();
        let candidate = binding.proposal().unwrap();
        let mut rejected = event(&candidate);
        rejected.kind = EventKind::Rejected;
        assert!(binding.receive(&rejected).error.is_some());
        assert_eq!(binding.revocation().unwrap().source, original.source);
        binding.propose(next, false).unwrap();
        let candidate = binding.proposal().unwrap();
        assert_eq!(
            candidate.predecessor,
            Some((original.request.request_id, snapshot.clone()))
        );
        let mut failed = event(&candidate);
        failed.kind = EventKind::Quarantined;
        failed.current.text = "unverified readback".into();
        assert!(binding.receive(&failed).error.is_some());
        assert!(binding.failure().is_some());
        assert!(binding.proposal().is_none());
        assert!(binding.revocation().is_none());
        assert!(!binding.ready(&original.source));
        assert_eq!(
            binding.latest_adopted_snapshot(),
            Some((original.source, snapshot, false))
        );
        binding.propose(proposal("retry"), false).unwrap();
        assert!(
            binding.proposal().is_none(),
            "quarantine must not silently retry this mount"
        );
        assert!(binding.receive(&event(&candidate)).adopted.is_none());
    }

    #[test]
    fn only_witnessed_same_owner_ordinary_races_are_non_user_facing() {
        for mismatch in 0..17 {
            let (mut binding, old, _) = adopted("confirmed input");
            let mut next = old.clone();
            next.request.status = "Saved".into();
            match mismatch {
                1 => next.source.key.as_mut().unwrap().session = SessionId::new("foreign"),
                2 => next.authority_request += 1,
                3 => next.observed_context = Some((Some(6), Some(8))),
                4 => next.source.binding += 1,
                5 => next.source.restoration += 1,
                6 => next.request.selection = Some(Selection { anchor: 0, head: 0 }),
                7 => next.request.completion_precondition = Some(Default::default()),
                16 => next.request.text = "independent meaningful update".into(),
                _ => {}
            }
            binding.propose(next, false).unwrap();
            let candidate = binding.proposal().unwrap();
            let mut changed = event(&old);
            changed.kind = EventKind::Changed;
            changed.current.selection = Selection { anchor: 2, head: 2 };
            if mismatch == 8 {
                changed.current.editable = false;
            }
            if mismatch == 9 {
                changed.marked = true;
            }
            if mismatch == 13 {
                changed.current.selection.head = 100;
            }
            if mismatch != 10 {
                assert!(binding.receive(&changed).error.is_none());
            }
            if mismatch == 11 {
                binding
                    .proposal
                    .as_mut()
                    .unwrap()
                    .predecessor
                    .as_mut()
                    .unwrap()
                    .0 += 1;
            }
            if mismatch == 12 {
                binding.proposal.as_mut().unwrap().predecessor = None;
            }
            let mut rejected = event(&candidate);
            rejected.kind = EventKind::Rejected;
            rejected.current = changed.current.clone();
            if mismatch == 14 {
                rejected.current.text.push_str("unobserved");
            }
            if mismatch == 15 {
                rejected.marked = true;
            }
            let effects = binding.receive(&rejected);
            assert_eq!(effects.error.is_none(), mismatch == 0, "case {mismatch}");
            assert!(effects.adopted.is_none() && effects.edit.is_none());
            assert!(binding.proposal().is_none());
            assert!(
                !binding.ready(&old.source),
                "even safe deferral grants no Bound"
            );
            assert_eq!(binding.latest_adopted_snapshot().unwrap().0, old.source);
        }
    }

    #[test]
    fn uncorrelated_rejection_cannot_retire_or_acknowledge_a_current_candidate() {
        for mismatch in 0..3 {
            let (mut binding, old, _) = adopted("confirmed input");
            let mut next = old.clone();
            next.request.status = "Saved".into();
            binding.propose(next, false).unwrap();
            let candidate = binding.proposal().unwrap();
            let mut rejected = event(&candidate);
            rejected.kind = EventKind::Rejected;
            match mismatch {
                0 => rejected.request_id = Some(old.request.request_id),
                1 => rejected.authority_request = Some(candidate.authority_request + 1),
                _ => {
                    rejected
                        .source
                        .as_mut()
                        .unwrap()
                        .key
                        .as_mut()
                        .unwrap()
                        .session = SessionId::new("foreign")
                }
            }
            let effects = binding.receive(&rejected);
            assert!(effects.error.is_none() && effects.adopted.is_none());
            assert_eq!(binding.proposal(), Some(candidate));
            assert!(!binding.ready(&old.source));
        }
    }
}
