//! Local edit custody between the native editor and the session worker.
//!
//! A captured edit waits in a FIFO until the worker reports the exact
//! `EditAck` for its version and the observed row has caught up to it. A
//! mailbox admission (a nonzero version) is never application proof. Adopted
//! proofs are retried only after every captured edit has reached the worker.
use octarium_api::SessionKey;
use octarium_domain::session::DraftMode;

use super::{
    binding::{Binding, Effects, Proposal, Source},
    completion::{Completion, Insertion},
    protocol::{EditorEvent, EventKind},
};

/// Successful local application, independent of the currently observed
/// workspace. A mailbox admission or another session's watermark is not this
/// proof.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditAck {
    pub key: SessionKey,
    pub slot: DraftMode,
    pub binding: u64,
    pub restoration: u64,
    pub version: u64,
}

/// One native edit captured with its exact source, pending worker application.
#[derive(Clone, PartialEq, Eq)]
pub struct LocalEdit {
    key: SessionKey,
    slot: DraftMode,
    binding: u64,
    restoration: u64,
    text: String,
    version: u64,
    source: Source,
    pinned_completion: bool,
}

impl LocalEdit {
    fn capture(source: Source, text: String) -> Option<Self> {
        Some(Self {
            key: source.key.clone()?,
            slot: source.slot,
            binding: source.binding,
            restoration: source.restoration,
            text,
            version: 0,
            source,
            pinned_completion: false,
        })
    }

    fn submit(
        &mut self,
        submit: impl FnOnce(SessionKey, DraftMode, u64, u64, String) -> Result<u64, String>,
    ) -> Result<(), String> {
        self.version = submit(
            self.key.clone(),
            self.slot,
            self.binding,
            self.restoration,
            self.text.clone(),
        )?;
        Ok(())
    }
}

/// The newest pending local text for one exact draft slot and binding, which
/// the editor shows over the observed row until the worker applies it.
pub fn pending_text(
    edits: &[LocalEdit],
    key: &SessionKey,
    slot: DraftMode,
    binding: u64,
) -> Option<String> {
    edits
        .iter()
        .rev()
        .find(|edit| &edit.key == key && edit.slot == slot && edit.binding == binding)
        .map(|edit| edit.text.clone())
}

/// Presentation only: every retained edit belongs to the same ordinary source.
/// This includes mailbox contention, but excludes completion's pinned one-shot.
pub fn ordinary_edits_pending(edits: &[LocalEdit], source: &Source) -> bool {
    !edits.is_empty()
        && edits
            .iter()
            .all(|edit| !edit.pinned_completion && &edit.source == source)
}

/// Submit just the FIFO head. A version is admission, never application proof.
pub fn submit_first_edit(
    edits: &mut [LocalEdit],
    completion: &mut Completion,
    submit: impl FnOnce(SessionKey, DraftMode, u64, u64, String) -> Result<u64, String>,
) -> Result<(), String> {
    if let Some(edit) = edits.first_mut().filter(|edit| edit.version == 0) {
        edit.submit(submit)?;
    }
    if let Some(insert) = &mut completion.insertion
        && let Some(edit) = edits
            .iter()
            .find(|edit| edit.pinned_completion && edit.source == insert.scope.source)
    {
        insert.version = edit.version;
    }
    Ok(())
}

/// `edit_version` reports the observed row's applied edit version for a
/// session, or `None` when that session is not observed.
pub fn confirm_local_edits(
    edits: &mut Vec<LocalEdit>,
    acks: &mut Vec<EditAck>,
    edit_version: impl Fn(&SessionKey) -> Option<u64>,
    completion: &mut Completion,
) {
    retire_applied_edits(edits, acks, edit_version);
    settle_completion(completion, edits);
}

pub fn admit_binding_acks(
    acks: &mut Vec<Proposal>,
    edits: &[LocalEdit],
    mut admit: impl FnMut(&Proposal) -> Result<(), String>,
) -> Result<(), String> {
    if !edits.is_empty() {
        return Ok(());
    }
    while let Some(proof) = acks.first() {
        admit(proof)?;
        acks.remove(0);
    }
    Ok(())
}

pub fn send_gate(handoff: bool, composing: bool, awaiting: bool, sendable: bool) -> bool {
    handoff || composing || awaiting || !sendable
}

pub fn coordination_pending(
    completion: &Completion,
    edits: &[LocalEdit],
    acks: &[Proposal],
) -> bool {
    completion.insertion.is_some() || !edits.is_empty() || !acks.is_empty()
}

pub fn handoff_pending(
    binding: &Binding,
    desired: Option<&Source>,
    completion: &Completion,
    edits: &[LocalEdit],
    acks: &[Proposal],
) -> bool {
    coordination_pending(completion, edits, acks)
        || desired.is_none_or(|source| !binding.ready(source))
}

pub fn propose_ordinary(
    binding: &mut Binding,
    mut proposal: Proposal,
    completion: &Completion,
    edits: &[LocalEdit],
    acks: &[Proposal],
) -> Result<(), String> {
    proposal.request.selection = None;
    proposal.request.completion_precondition = None;
    binding.propose(proposal, coordination_pending(completion, edits, acks))
}

pub fn propose_insertion(
    binding: &mut Binding,
    insertion: &Insertion,
    edits: &[LocalEdit],
    acks: &[Proposal],
) -> Result<Option<u64>, String> {
    let mut request = binding.output.clone();
    request.text = insertion.text.clone();
    request.selection = Some(insertion.selection);
    binding.propose_completion(
        Proposal {
            request,
            source: insertion.scope.source.clone(),
            authority_request: insertion.scope.request,
            observed_context: None,
            predecessor: None,
        },
        &(
            insertion.scope.source.clone(),
            insertion.scope.snapshot.clone(),
            insertion.scope.adopted,
        ),
        !edits.is_empty() || !acks.is_empty(),
    )
}

/// The event coordinator used by the mounted callback; captures real edits and
/// exact Adopted proofs before any worker admission can retire their custody.
pub fn coordinate_native_event(
    binding: &mut Binding,
    event: &EditorEvent,
    completion: &mut Completion,
    edits: &mut Vec<LocalEdit>,
    acks: &mut Vec<Proposal>,
) -> Effects {
    let (effects, edit) = capture_native_event(binding, event);
    if let Some(completed) = completion_adoption(completion, &effects) {
        completion.adopted_scope(
            completed.source.clone(),
            event.current.clone(),
            event.request_id.expect("correlated adoption"),
        );
        enqueue_local_edit(edits, completed);
    }
    if event.kind == EventKind::Rejected
        && completion
            .insertion
            .as_ref()
            .is_some_and(|insert| insert.proposal == event.request_id)
    {
        if let Some(id) = event.request_id {
            binding.retire_completion(id);
        }
        completion.insertion = None;
    }
    if let Some(edit) = edit {
        enqueue_local_edit(edits, edit);
    }
    if let Some(proposal) = &effects.adopted
        && proposal.source.key.is_some()
    {
        acks.push(proposal.clone());
    }
    effects
}

/// The pinned edit can leave the queue only through exact EditAck/model proof.
/// Inactive A needs no selected/current A row to release the accepted handoff.
fn settle_completion(completion: &mut Completion, edits: &[LocalEdit]) {
    if completion.insertion.as_ref().is_some_and(|insert| {
        insert.confirmed
            && insert.version != 0
            && !edits
                .iter()
                .any(|edit| edit.pinned_completion && edit.source == insert.scope.source)
    }) {
        completion.insertion = None;
    }
}

fn enqueue_local_edit(edits: &mut Vec<LocalEdit>, captured: LocalEdit) {
    if !captured.pinned_completion
        && let Some(last) = edits.last_mut().filter(|edit| {
            !edit.pinned_completion && edit.version == 0 && edit.source == captured.source
        })
    {
        *last = captured;
    } else {
        edits.push(captured);
    }
}

/// Actual correlated adoption is the sole input-to-worker transition. Binding
/// already validates the entire proposal before exposing Effects::adopted.
fn completion_adoption(completion: &mut Completion, effects: &Effects) -> Option<LocalEdit> {
    let insertion = completion.insertion.as_mut()?;
    let proposal = effects.adopted.as_ref()?;
    if insertion.confirmed
        || insertion.proposal != Some(proposal.request.request_id)
        || insertion.scope.source != proposal.source
    {
        return None;
    }
    insertion.confirmed = true;
    let mut edit = LocalEdit::capture(proposal.source.clone(), proposal.request.text.clone())?;
    edit.pinned_completion = true;
    Some(edit)
}

/// Retire only the exact edit the worker actually applied. An inactive owner
/// needs no current session row; a visible owner additionally waits for the
/// rebased model before removing the overlay. Unmatched/obsolete ACKs grant
/// nothing, and failed/mailbox-only edits have no success proof to consume.
fn retire_applied_edits(
    edits: &mut Vec<LocalEdit>,
    acks: &mut Vec<EditAck>,
    edit_version: impl Fn(&SessionKey) -> Option<u64>,
) {
    acks.retain(|ack| {
        let Some(index) = edits.iter().position(|edit| {
            edit.version != 0
                && edit.version == ack.version
                && edit.key == ack.key
                && edit.slot == ack.slot
                && edit.binding == ack.binding
                && edit.restoration == ack.restoration
        }) else {
            return false;
        };
        if edit_version(&ack.key).is_some_and(|observed| observed < ack.version) {
            return true;
        }
        edits.remove(index);
        false
    });
}

/// Shared bridge-to-view-state intent seam. Neither model selection nor service
/// observation participates in identifying a locally captured native edit.
fn capture_native_event(
    binding: &mut Binding,
    event: &EditorEvent,
) -> (Effects, Option<LocalEdit>) {
    let mut effects = binding.receive(event);
    let edit = effects
        .edit
        .take()
        .and_then(|(source, text)| LocalEdit::capture(source, text));
    (effects, edit)
}

#[cfg(test)]
mod tests {
    use octarium_api::{BackendId, WorkspaceKey};
    use octarium_domain::{SessionId, workspace::WorkspaceId};

    use super::*;

    fn key() -> SessionKey {
        SessionKey {
            workspace: WorkspaceKey {
                backend: BackendId::parse("edits-test").unwrap(),
                workspace: WorkspaceId::new(),
            },
            session: SessionId::new("session"),
        }
    }

    fn source(key: &SessionKey, binding: u64) -> Source {
        Source {
            key: Some(key.clone()),
            slot: DraftMode::Prompt,
            binding,
            restoration: 0,
        }
    }

    fn ack(key: &SessionKey, binding: u64, version: u64) -> EditAck {
        EditAck {
            key: key.clone(),
            slot: DraftMode::Prompt,
            binding,
            restoration: 0,
            version,
        }
    }

    #[test]
    fn ordinary_edit_appearance_excludes_other_sources_and_pinned_completion() {
        let key = key();
        let owner = source(&key, 1);
        let mut edits = vec![LocalEdit::capture(owner.clone(), "a".into()).unwrap()];
        assert!(ordinary_edits_pending(&edits, &owner));
        edits[0].version = 7;
        assert!(ordinary_edits_pending(&edits, &owner));
        edits[0].pinned_completion = true;
        assert!(!ordinary_edits_pending(&edits, &owner));
        edits[0].pinned_completion = false;
        edits.push(LocalEdit::capture(source(&key, 2), "b".into()).unwrap());
        assert!(!ordinary_edits_pending(&edits, &owner));
        assert!(!ordinary_edits_pending(&[], &owner));
    }

    #[test]
    fn unsent_edits_from_one_source_coalesce_but_sent_ones_stay_ordered() {
        let key = key();
        let mut edits = Vec::new();
        enqueue_local_edit(
            &mut edits,
            LocalEdit::capture(source(&key, 1), "a".into()).unwrap(),
        );
        enqueue_local_edit(
            &mut edits,
            LocalEdit::capture(source(&key, 1), "ab".into()).unwrap(),
        );
        assert_eq!(edits.len(), 1);
        assert_eq!(
            pending_text(&edits, &key, DraftMode::Prompt, 1).as_deref(),
            Some("ab")
        );

        let mut completion = Completion::default();
        submit_first_edit(&mut edits, &mut completion, |_, _, _, _, _| Ok(7)).unwrap();
        enqueue_local_edit(
            &mut edits,
            LocalEdit::capture(source(&key, 1), "abc".into()).unwrap(),
        );
        assert_eq!(edits.len(), 2, "an admitted edit is never overwritten");
        assert_eq!(
            pending_text(&edits, &key, DraftMode::Prompt, 1).as_deref(),
            Some("abc")
        );
    }

    #[test]
    fn only_the_fifo_head_is_submitted_and_admission_is_not_application() {
        let key = key();
        let mut edits = vec![
            LocalEdit::capture(source(&key, 1), "first".into()).unwrap(),
            LocalEdit::capture(source(&key, 2), "second".into()).unwrap(),
        ];
        let mut completion = Completion::default();
        let mut submitted = Vec::new();
        submit_first_edit(&mut edits, &mut completion, |_, _, binding, _, text| {
            submitted.push((binding, text));
            Ok(3)
        })
        .unwrap();
        assert_eq!(submitted, vec![(1, "first".to_owned())]);
        assert_eq!(edits.len(), 2, "admission does not retire the edit");
    }

    #[test]
    fn an_exact_ack_retires_its_edit_only_once_the_observed_row_caught_up() {
        let key = key();
        let mut edits = vec![LocalEdit::capture(source(&key, 1), "text".into()).unwrap()];
        let mut completion = Completion::default();
        submit_first_edit(&mut edits, &mut completion, |_, _, _, _, _| Ok(5)).unwrap();

        // The row still shows an older version: keep both the edit and its ACK.
        let mut acks = vec![ack(&key, 1, 5)];
        confirm_local_edits(&mut edits, &mut acks, |_| Some(4), &mut completion);
        assert_eq!((edits.len(), acks.len()), (1, 1));

        // A foreign binding's ACK grants nothing and is dropped.
        acks.push(ack(&key, 9, 5));
        confirm_local_edits(&mut edits, &mut acks, |_| Some(4), &mut completion);
        assert_eq!((edits.len(), acks.len()), (1, 1));

        // Caught up, or the session is not observed at all: the exact ACK retires it.
        confirm_local_edits(&mut edits, &mut acks, |_| Some(5), &mut completion);
        assert!(edits.is_empty() && acks.is_empty());

        let mut edits = vec![LocalEdit::capture(source(&key, 1), "text".into()).unwrap()];
        submit_first_edit(&mut edits, &mut completion, |_, _, _, _, _| Ok(6)).unwrap();
        let mut acks = vec![ack(&key, 1, 6)];
        confirm_local_edits(&mut edits, &mut acks, |_| None, &mut completion);
        assert!(edits.is_empty() && acks.is_empty());
    }

    #[test]
    fn adopted_proofs_wait_until_every_captured_edit_reached_the_worker() {
        let key = key();
        let proof = Proposal {
            request: Default::default(),
            source: source(&key, 1),
            authority_request: 1,
            observed_context: None,
            predecessor: None,
        };
        let edits = vec![LocalEdit::capture(source(&key, 1), "pending".into()).unwrap()];
        let mut acks = vec![proof.clone()];
        let mut admitted = 0;
        admit_binding_acks(&mut acks, &edits, |_| {
            admitted += 1;
            Ok(())
        })
        .unwrap();
        assert_eq!((admitted, acks.len()), (0, 1));
        admit_binding_acks(&mut acks, &[], |_| {
            admitted += 1;
            Ok(())
        })
        .unwrap();
        assert_eq!((admitted, acks.len()), (1, 0));
    }
}
