use octarium_domain::SessionId;

use super::{RuntimeEvent, RuntimeEventKind, RuntimeSupervisor};
use crate::protocol::DecodedRecord;

/// Remaining allowances of one raw poll.
///
/// A dimension is `None` when the caller did not bound it, so the ordinary full
/// drain and the count-only path keep their existing behavior without sentinel
/// arithmetic. Examined totals are derived by subtracting what remains from the
/// caller's input instead of accumulating per record.
struct PollBudget {
    remaining: Option<usize>,
    bytes: Option<usize>,
}

/// Result of one raw poll with exact examined totals.
///
/// The examined totals report what this call removed, including stale records
/// and completion diagnostics. `refused_head_source_bytes` is the retained
/// charge of the first head this call actually inspected and refused, or
/// `None` when no byte comparison refused a head.
#[derive(Default)]
pub(crate) struct RawPollBatch {
    pub(crate) events: Vec<RuntimeEvent>,
    pub(crate) drained: bool,
    pub(crate) examined_records: usize,
    pub(crate) examined_source_bytes: usize,
    pub(crate) refused_head_source_bytes: Option<usize>,
}

impl PollBudget {
    fn exhausted(&self) -> bool {
        self.remaining == Some(0) || self.bytes == Some(0)
    }

    /// A record is admissible only within the bytes still available, so charging
    /// an admitted record can never underflow the remaining allowance.
    fn admits(&self, bytes: usize) -> bool {
        self.bytes.is_none_or(|remaining| bytes <= remaining)
    }

    /// Count each examined record once and spend exactly the charge its
    /// producer measured. Unbounded dimensions are left untouched.
    fn charge(&mut self, bytes: usize) {
        if let Some(remaining) = &mut self.remaining {
            *remaining -= 1;
        }
        if let Some(remaining) = &mut self.bytes {
            *remaining -= bytes;
        }
    }
}

impl RuntimeSupervisor {
    /// Drain queued runtime events, keeping live events and eligible natural exits.
    /// A full queue may keep a reaped generation reserved until its reader
    /// delivers already-read records. Polling makes space; records are not
    /// discarded just to allow a restart. With no poll, start returns Stopping
    /// without blocking or spawning another generation. The supervisor's
    /// MAX_RUNTIME_SLOTS limit caps such reservations across sessions.
    pub fn poll(&mut self) -> Vec<RuntimeEvent> {
        self.poll_with_budget(None, None).events
    }

    /// Examine at most `max_events` queued records and return at most that many
    /// events. Stale or otherwise rejected records consume the examined budget
    /// even though they are not returned. Completion delivery waits for an
    /// actual empty receive so a bounded poll cannot retire a finished live
    /// runtime while later records for it remain queued. A budget exhausted
    /// exactly at the queue end is not treated as proof of exhaustion.
    pub fn poll_bounded(&mut self, max_events: usize) -> Vec<RuntimeEvent> {
        self.poll_bounded_with_status(max_events).0
    }

    /// Bounded drain returning the conservative exhaustion observation as well
    /// as its events. The zero quota is a strict no-op before any reaping.
    pub(crate) fn poll_bounded_with_status(
        &mut self,
        max_events: usize,
    ) -> (Vec<RuntimeEvent>, bool) {
        let batch = self.poll_with_budget(Some(max_events), None);
        (batch.events, batch.drained)
    }

    /// Test-only compatibility wrapper over the count-and-byte budget. It keeps
    /// the previous three-element shape for the existing raw regressions; the
    /// accounted port below reports both examined totals instead.
    #[cfg(test)]
    pub(crate) fn poll_bounded_with_bytes(
        &mut self,
        max_events: usize,
        max_bytes: usize,
    ) -> (Vec<RuntimeEvent>, bool, usize) {
        let batch = self.poll_with_budget(Some(max_events), Some(max_bytes));
        (batch.events, batch.drained, batch.examined_source_bytes)
    }

    /// Accounted raw drain over an examined-record count and the
    /// producer-charged input bytes. The examined totals are derived from the
    /// caller's input less the remaining allowance, and the refusal witness
    /// reports the charged head that a byte comparison kept in place.
    /// Initial zero count or bytes is a strict no-op before any reaping.
    pub(crate) fn poll_accounted_raw(
        &mut self,
        max_events: usize,
        max_bytes: usize,
    ) -> RawPollBatch {
        self.poll_with_budget(Some(max_events), Some(max_bytes))
    }

    pub(crate) fn take_history_raw(
        &mut self,
        session: &SessionId,
        generation: u64,
        request: &str,
    ) -> Option<RuntimeEvent> {
        if self.runtimes.get(session)?.generation != generation
            || self
                .agent_pending
                .get(&(session.clone(), generation, request.to_owned()))?
                .as_str()
                != "get_entries"
            || self
                .deferred_events
                .iter()
                .any(|(event, _)| event.session_id == *session)
        {
            return None;
        }
        let event = self.event_rx.take_first_in_lane(
            |event| event.session_id == *session,
            |event, _| event.generation == generation && matches!(
                &event.kind, RuntimeEventKind::Record(DecodedRecord::Response(reply))
                    if reply.id.as_deref() == Some(request)
                       && reply.command.as_deref().is_none_or(|command| command == "get_entries")
            ),
        )?;
        self.pending.remove(&(session.clone(), request.to_owned()));
        Some(event)
    }

    fn poll_with_budget(
        &mut self,
        max_events: Option<usize>,
        max_bytes: Option<usize>,
    ) -> RawPollBatch {
        if max_events == Some(0) || max_bytes == Some(0) {
            return RawPollBatch::default();
        }
        self.reap_stopping();
        let joined_before_drain: Vec<_> = self
            .queue_response_custody
            .keys()
            .filter(|(id, generation)| {
                self.runtimes
                    .get(id)
                    .is_none_or(|h| h.generation != *generation)
                    && self
                        .stopping
                        .get(id)
                        .is_none_or(|h| h.generation != *generation)
            })
            .cloned()
            .collect();
        let mut events = Vec::new();
        let mut budget = PollBudget {
            remaining: max_events,
            bytes: max_bytes,
        };
        let mut receive_exhausted = false;
        let mut refused_head_source_bytes = None;
        while !budget.exhausted() {
            let deferred_charge = self.deferred_events.front().map(|(_, bytes)| *bytes);
            let admitted = if let Some(bytes) = deferred_charge {
                // A deferred head that does not fit stops the poll before the
                // receiver is examined; the parked suffix keeps its count and
                // charges and no empty observation is implied.
                if !budget.admits(bytes) {
                    refused_head_source_bytes = Some(bytes);
                    break;
                }
                self.pop_deferred_runtime_event()
            } else {
                // The refusal is recorded from the borrowed head inside the
                // existing comparison, so a refused receiver head is neither
                // popped nor inspected a second time.
                let mut receiver_refusal = None;
                let received = self.event_rx.try_recv_if(|_, bytes| {
                    if budget.admits(bytes) {
                        true
                    } else {
                        receiver_refusal = Some(bytes);
                        false
                    }
                });
                match received {
                    Ok(None) => {
                        refused_head_source_bytes = receiver_refusal;
                        break;
                    }
                    Ok(admitted) => admitted,
                    Err(_) => {
                        receive_exhausted = true;
                        break;
                    }
                }
            };
            let Some((event, bytes)) = admitted else {
                break;
            };
            // The examined quota is spent before stale, generation, response or
            // pending-command logic, so a rejected record still costs its charge.
            budget.charge(bytes);
            let current_generation = self
                .runtimes
                .get(&event.session_id)
                .map(|runtime| runtime.generation);
            let is_exit = matches!(event.kind, RuntimeEventKind::Exited { .. });
            let protected_response = self
                .queue_response_custody
                .contains_key(&(event.session_id.clone(), event.generation))
                && matches!(
                    &event.kind,
                    RuntimeEventKind::Record(DecodedRecord::Response(_))
                );
            if current_generation != Some(event.generation) && !protected_response {
                event.observation.trace(
                    self.event_tx.logger.as_ref(),
                    &event.session_id.0,
                    event.generation,
                    "supervisor",
                    "rejected",
                    ("unknown", "unknown"),
                );
                continue;
            }

            if let RuntimeEventKind::Record(DecodedRecord::Response(response)) = &event.kind
                && let Some(id) = &response.id
            {
                self.pending.remove(&(event.session_id.clone(), id.clone()));
            }
            if is_exit {
                self.pending.retain(|(id, _), _| id != &event.session_id);
            }
            events.push(event);
        }

        // Retiring a finished live generation before later queued records are
        // examined would make those records stale. Completion delivery and the
        // custody drain proof therefore wait for an actual empty receive.
        let mut completion_bytes_blocked = None;
        if receive_exhausted {
            let exited: Vec<_> = self
                .runtimes
                .iter()
                .filter(|(_, handle)| {
                    handle.worker.finished_without_consuming() && handle.worker.io_finished()
                })
                .map(|(id, _)| id.clone())
                .collect();
            for id in exited {
                self.retire_exited(&id);
            }
            let (prefix, blocked) = self.take_completion_prefix(&mut budget);
            events.extend(prefix);
            completion_bytes_blocked = blocked;
            if blocked.is_some() {
                refused_head_source_bytes = blocked;
            }
            // The receive loop above is the barrier. Generations joined by the
            // following reap must wait for a later poll; their last buffered record
            // may have been enqueued after the receive loop ended. A partial
            // completion drain leaves the proof unavailable to a later call.
            if self.completions.is_empty() {
                for key in joined_before_drain {
                    if let Some(drained) = self.queue_response_custody.get_mut(&key) {
                        *drained = true;
                    }
                }
            }
        }

        let stopping_before_final_reap = self.stopping.len();
        self.reap_stopping();
        // A completion scan stopped by the byte allowance is not resumed here:
        // the same allowance would refuse its head again, and its suffix must
        // stay owned for a later call with a larger budget.
        if receive_exhausted && completion_bytes_blocked.is_none() {
            let (prefix, blocked) = self.take_completion_prefix(&mut budget);
            events.extend(prefix);
            if blocked.is_some() {
                refused_head_source_bytes = blocked;
            }
        }
        // A stopping generation removed by this final reap may have queued its
        // last protected record after the receive loop observed empty. Its
        // completion can be drained above without making this call an
        // exhaustion observation.
        let examined_records = max_events
            .zip(budget.remaining)
            .map_or(0, |(max, remaining)| max - remaining);
        let examined_source_bytes = max_bytes
            .zip(budget.bytes)
            .map_or(0, |(max, remaining)| max - remaining);
        let mut batch = RawPollBatch {
            events,
            examined_records,
            examined_source_bytes,
            refused_head_source_bytes,
            ..RawPollBatch::default()
        };
        // A byte-refused head already withholds the exhaustion proof through
        // its retained suffix. Requiring its absence makes that invariant
        // explicit on the already-undrained cases.
        batch.drained = receive_exhausted
            && batch.refused_head_source_bytes.is_none()
            && self.completions.is_empty()
            && stopping_before_final_reap == self.stopping.len();
        batch
    }

    /// Remove a bounded prefix from each session's completion vector in
    /// existing per-session order. Each examined completion is counted once and
    /// charged its retained diagnostic bytes; a completion that cannot fit the
    /// remaining byte allowance stops the scan in place with its per-session
    /// suffix, which also withholds the exhaustion proof. Untouched suffixes
    /// stay owned in place, and an entry is removed only once its vector is
    /// empty. Cross-session order is the existing unspecified HashMap order.
    fn take_completion_prefix(
        &mut self,
        budget: &mut PollBudget,
    ) -> (Vec<RuntimeEvent>, Option<usize>) {
        let mut drained = Vec::new();
        let mut refused_head_source_bytes = None;
        let keys: Vec<_> = self.completions.keys().cloned().collect();
        for key in keys {
            if budget.exhausted() {
                break;
            }
            let Some(completions) = self.completions.get_mut(&key) else {
                continue;
            };
            // Count the accepted prefix through a borrowed iterator, then move
            // it out once instead of shifting the vector per completion.
            let mut accepted = 0;
            for completion in completions.iter() {
                if budget.exhausted() {
                    break;
                }
                let charge = completion.diagnostic_bytes();
                if !budget.admits(charge) {
                    refused_head_source_bytes = Some(charge);
                    break;
                }
                budget.charge(charge);
                accepted += 1;
            }
            drained.extend(completions.drain(..accepted));
            if completions.is_empty() {
                self.completions.remove(&key);
            }
            if refused_head_source_bytes.is_some() {
                break;
            }
        }
        (drained, refused_head_source_bytes)
    }

    pub fn pending_command(&self, session_id: &SessionId, id: &str) -> Option<&str> {
        self.pending
            .get(&(session_id.clone(), id.to_owned()))
            .map(String::as_str)
    }
}
