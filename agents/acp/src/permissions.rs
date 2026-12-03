//! SDK responders never escape the driver. Every terminal path removes one
//! exact token before replying, so cancellation and late decisions cannot race
//! into a second answer. Dropping a responder alone does not send cancellation.
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use agent_client_protocol::{self as acp, v1::schema::*};
use octarium_agent_protocol::{select_auto_approve_in, select_auto_approve_option};
use octarium_domain::session::permission::{
    PermissionConsumer, PermissionDecision, PermissionOption, PermissionOptionKind as Kind,
    PermissionRequest,
};

use crate::{
    connection::{Event, MAX_UPDATE_BYTES},
    driver::Shared,
};

#[cfg(test)]
mod tests;

pub(crate) const CAPACITY: usize = 16;
pub(crate) const DEADLINE: Duration = Duration::from_secs(300);
struct Pending {
    responder: acp::Responder<RequestPermissionResponse, acp::V1>,
    request: PermissionRequest,
    bytes: usize,
    deadline: Instant,
    done: async_channel::Sender<()>,
    consumer: PermissionConsumer,
    epoch: u64,
}
pub(crate) struct Registered {
    pub request: PermissionRequest,
    pub cancellation: acp::RequestCancellation,
    pub done: async_channel::Receiver<()>,
    pub deadline: Instant,
    pub epoch: u64,
}

fn map_option_kind(kind: PermissionOptionKind) -> Option<Kind> {
    match kind {
        PermissionOptionKind::AllowOnce => Some(Kind::AllowOnce),
        PermissionOptionKind::AllowAlways => Some(Kind::AllowAlways),
        PermissionOptionKind::RejectOnce => Some(Kind::RejectOnce),
        PermissionOptionKind::RejectAlways => Some(Kind::RejectAlways),
        _ => None,
    }
}

fn is_valid_request(request: &RequestPermissionRequest, bytes: usize) -> bool {
    bytes <= MAX_UPDATE_BYTES
        && !request.options.is_empty()
        && request.options.len() <= 64
        && request.options.iter().all(|option| {
            !option.option_id.0.is_empty()
                && option.option_id.0.len() <= 1024
                && option.name.len() <= 4096
                && map_option_kind(option.kind).is_some()
        })
        && request.options.iter().enumerate().all(|(i, option)| {
            request.options[..i]
                .iter()
                .all(|other| other.option_id != option.option_id)
        })
        && !request.tool_call.tool_call_id.0.is_empty()
        && request.tool_call.tool_call_id.0.len() <= 1024
        && request
            .tool_call
            .fields
            .title
            .as_ref()
            .is_none_or(|title| title.len() <= 8192)
}

#[derive(Clone, Default)]
pub(crate) struct Permissions {
    entries: Arc<Mutex<HashMap<String, Pending>>>,
    sequence: Arc<AtomicU64>,
}
impl Permissions {
    pub(crate) fn auto_approve_option(
        request: &RequestPermissionRequest,
    ) -> Option<PermissionOptionId> {
        let bytes = serde_json::to_vec(request).ok()?.len();
        if !is_valid_request(request, bytes) {
            return None;
        }
        select_auto_approve_in(&request.options, |option| map_option_kind(option.kind))
            .map(|option| option.option_id.clone())
    }

    pub(crate) fn insert(
        &self,
        request: RequestPermissionRequest,
        responder: acp::Responder<RequestPermissionResponse, acp::V1>,
        consumer: PermissionConsumer,
        shared: &Shared,
    ) -> Result<Option<Registered>, acp::Error> {
        let Some(epoch) = consumer.current() else {
            responder.respond(RequestPermissionResponse::new(
                RequestPermissionOutcome::Cancelled,
            ))?;
            return Ok(None);
        };
        let bytes = match serde_json::to_vec(&request) {
            Ok(bytes) => bytes.len(),
            Err(error) => {
                responder.respond(RequestPermissionResponse::new(
                    RequestPermissionOutcome::Cancelled,
                ))?;
                return Err(acp::Error::into_internal_error(error));
            }
        };
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let valid = is_valid_request(&request, bytes);
        if !valid
            || entries.len() >= CAPACITY
            || entries
                .values()
                .map(|p| p.bytes)
                .sum::<usize>()
                .saturating_add(bytes)
                > MAX_UPDATE_BYTES
        {
            drop(entries);
            responder.respond(RequestPermissionResponse::new(
                RequestPermissionOutcome::Cancelled,
            ))?;
            return Ok(None);
        }
        if shared
            .permission_slots
            .try_update(Ordering::AcqRel, Ordering::Acquire, |count| {
                (count < CAPACITY).then_some(count + 1)
            })
            .is_err()
        {
            drop(entries);
            responder.respond(RequestPermissionResponse::new(
                RequestPermissionOutcome::Cancelled,
            ))?;
            return Ok(None);
        }
        let sequence = self
            .sequence
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
                value.checked_add(1)
            });
        let Ok(sequence) = sequence else {
            shared.permission_slots.fetch_sub(1, Ordering::AcqRel);
            drop(entries);
            responder.respond(RequestPermissionResponse::new(
                RequestPermissionOutcome::Cancelled,
            ))?;
            return Err(acp::Error::internal_error().data("permission token sequence exhausted"));
        };
        let id = format!("permission-{sequence}");
        let options = request
            .options
            .into_iter()
            .map(|option| {
                let kind = match option.kind {
                    PermissionOptionKind::AllowOnce => Kind::AllowOnce,
                    PermissionOptionKind::AllowAlways => Kind::AllowAlways,
                    PermissionOptionKind::RejectOnce => Kind::RejectOnce,
                    PermissionOptionKind::RejectAlways => Kind::RejectAlways,
                    _ => unreachable!("validated option"),
                };
                PermissionOption::new(option.option_id.0.to_string(), option.name, kind)
            })
            .collect();
        let tool = request.tool_call.tool_call_id.0.to_string();
        let title = request
            .tool_call
            .fields
            .title
            .filter(|title| !title.trim().is_empty())
            .unwrap_or_else(|| format!("Tool action · {tool}"));
        let normalized = PermissionRequest::new(id.clone(), tool, title, options);
        let cancellation = responder.cancellation();
        let (done, finished) = async_channel::bounded(1);
        let deadline = Instant::now() + DEADLINE;
        entries.insert(
            id,
            Pending {
                responder,
                request: normalized.clone(),
                bytes,
                deadline,
                done,
                consumer,
                epoch,
            },
        );
        Ok(Some(Registered {
            request: normalized,
            cancellation,
            done: finished,
            deadline,
            epoch,
        }))
    }
    pub(crate) fn settle(
        &self,
        id: &str,
        decision: PermissionDecision,
        shared: &Shared,
    ) -> Result<bool, acp::Error> {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let Some(pending) = entries.get(id) else {
            return Ok(false);
        };
        if !pending.request.accepts(&decision) {
            return Ok(false);
        }
        let expired = Instant::now() >= pending.deadline;
        let pending = entries.remove(id).expect("matched permission");
        drop(entries);
        let _ = pending.done.try_send(());
        let live = !expired && !pending.responder.cancellation().is_cancelled();
        let cancelling = matches!(decision, PermissionDecision::Cancel);
        let mut responder = Some(pending.responder);
        let selected = match decision {
            PermissionDecision::Select(option) if live => {
                pending.consumer.with_current(pending.epoch, || {
                    responder.take().expect("owned responder").respond(
                        RequestPermissionResponse::new(RequestPermissionOutcome::Selected(
                            SelectedPermissionOutcome::new(PermissionOptionId::new(option)),
                        )),
                    )
                })
            }
            _ => None,
        };
        let accepted = live && (selected.is_some() || cancelling);
        let result =
            selected.unwrap_or_else(|| {
                responder.take().expect("unselected responder").respond(
                    RequestPermissionResponse::new(RequestPermissionOutcome::Cancelled),
                )
            });
        // Terminal evidence is independent of an outgoing queue error. A failed
        // enqueue still removes this responder and must never allow replay.
        shared.emit(
            Event::PermissionSettled {
                request: id.to_owned(),
                timed_out: expired,
            },
            0,
        )?;
        result.map(|_| accepted)
    }
    pub(crate) fn approve_all_pending(&self, shared: &Shared) {
        let approvals: Vec<(String, String)> = self
            .entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter_map(|(id, pending)| {
                select_auto_approve_option(&pending.request)
                    .map(|option| (id.clone(), option.id.clone()))
            })
            .collect();
        for (id, option) in approvals {
            let _ = self.settle(&id, PermissionDecision::Select(option), shared);
        }
    }

    pub(crate) fn cancel_all(&self, shared: &Shared) {
        let ids: Vec<_> = self
            .entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .cloned()
            .collect();
        for id in ids {
            let _ = self.settle(&id, PermissionDecision::Cancel, shared);
        }
    }
}
