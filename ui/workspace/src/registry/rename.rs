//! Holds registry rename tickets and the authority to inspect their original requests.
use std::{
    collections::HashMap,
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex},
};

use octarium_api::{BackendError, BackendId, CommandResult, ServiceId};
use octarium_sync::PoisonExt;

mod naming;
mod project;
mod validation;
mod workspace;

use naming::project_failure_needs_readback;
pub use naming::{AppliedRename, Target};
pub use project::ProjectCapture;
pub use validation::{NameError, validate_registry_name};
pub use workspace::{WorkspaceCapture, validate_name};

const MAX_UNRESOLVED_RENAMES: usize = 8;

#[derive(Debug)]
pub enum Outcome {
    Completed(Box<CommandResult>),
    Failed(BackendError),
    Pending,
    Unknown(String),
}

#[derive(Clone)]
pub enum Phase {
    Pending,
    Completed,
    Failed(String),
    Unknown(String),
}

pub trait Capture: Clone {
    fn scope(&self) -> (u64, &ServiceId);
    fn target(&self) -> Target<'_>;
}

pub trait OriginalObservation: Clone {
    fn inspect(&self) -> impl Future<Output = Outcome> + Send;
}

pub trait PreparedRename {
    type Observation: OriginalObservation;

    fn observation(&self) -> Self::Observation;
    fn execute(self) -> impl Future<Output = Outcome> + Send;
}

#[derive(Clone)]
pub struct Ticket<C, O>(Arc<Mutex<State<C, O>>>);

struct State<C, O> {
    phase: Phase,
    observation: Option<O>,
    checking: bool,
    expected: Option<(C, String)>,
    result: Option<Outcome>,
}

impl<C: Capture, O: OriginalObservation> Ticket<C, O> {
    fn pending() -> Self {
        Self(Arc::new(Mutex::new(State {
            phase: Phase::Pending,
            observation: None,
            checking: false,
            expected: None,
            result: None,
        })))
    }

    pub fn phase(&self) -> Phase {
        self.0.lock_or_recover().phase.clone()
    }

    fn fail(&self, reason: String) {
        self.0.lock_or_recover().phase = Phase::Failed(reason);
    }

    fn arm(&self, capture: &C, name: &str, observation: O) {
        let mut state = self.0.lock_or_recover();
        state.observation = Some(observation);
        state.expected = Some((capture.clone(), name.into()));
    }

    fn deliver(&self, result: Outcome) {
        let mut state = self.0.lock_or_recover();
        if let Some((capture, name)) = &state.expected {
            state.phase = receipt(capture, name, &result).0;
        }
        state.checking = false;
        state.result = Some(result);
    }

    /// Inspects the original lane and never resends the mutation.
    pub fn check(&self) -> Result<impl Future<Output = ()> + use<C, O>, String> {
        let mut state = self.0.lock_or_recover();
        if !matches!(state.phase, Phase::Unknown(_)) || state.checking {
            return Err("The original rename is not available for observation".into());
        }
        let observation = state
            .observation
            .clone()
            .ok_or("No original rename receipt is available")?;
        state.checking = true;
        let ticket = self.clone();
        Ok(async move { ticket.deliver(observation.inspect().await) })
    }
}

pub struct Queued<C: Capture, O: OriginalObservation>(Option<Job<C, O>>);

impl<C: Capture, O: OriginalObservation> Queued<C, O> {
    pub fn new(capture: C, name: String) -> (Self, Ticket<C, O>) {
        let ticket = Ticket::pending();
        (
            Self(Some(Job {
                capture,
                name,
                ticket: ticket.clone(),
            })),
            ticket,
        )
    }
}

impl<C: Capture, O: OriginalObservation> Drop for Queued<C, O> {
    fn drop(&mut self) {
        if let Some(job) = self.0.take() {
            job.ticket
                .fail("The connection closed before the rename was sent".into());
        }
    }
}

pub struct Renames<C, O>(HashMap<BackendId, Job<C, O>>);

impl<C, O> Default for Renames<C, O> {
    fn default() -> Self {
        Self(HashMap::new())
    }
}

struct Job<C, O> {
    capture: C,
    name: String,
    ticket: Ticket<C, O>,
}

pub enum Publication<'a> {
    Applied(AppliedRename<'a>),
    Readback,
}

impl<C: Capture + Send + 'static, O: OriginalObservation + Send + 'static> Renames<C, O> {
    pub fn begin<P: PreparedRename<Observation = O> + Send + 'static>(
        &mut self,
        mut queued: Queued<C, O>,
        stopped: impl Fn() -> bool,
        request: impl Fn() -> u64,
        prepare: impl FnOnce(&C, &str) -> Result<P, String>,
    ) -> Option<Pin<Box<dyn Future<Output = ()> + Send>>> {
        let job = queued.0.take().expect("queued rename consumed once");
        let (original_request, service) = job.capture.scope();
        let prepared = (|| {
            if stopped() {
                return Err("The connection closed before the rename was sent".to_owned());
            }
            if self.0.contains_key(&service.backend) {
                return Err("An original registry rename is still unresolved".into());
            }
            if self.0.len() >= MAX_UNRESOLVED_RENAMES {
                return Err("Original registry rename custody is at capacity".into());
            }
            let prepared = prepare(&job.capture, &job.name)?;
            // Preparation may block while reserving authority on the lane.
            if stopped() {
                return Err("The connection closed before the rename was sent".into());
            }
            if request() != original_request {
                return Err("The captured registry observation changed".into());
            }
            Ok(prepared)
        })();
        match prepared {
            Ok(prepared) => {
                job.ticket
                    .arm(&job.capture, &job.name, prepared.observation());
                let ticket = job.ticket.clone();
                self.0.insert(service.backend.clone(), job);
                Some(Box::pin(
                    async move { ticket.deliver(prepared.execute().await) },
                ))
            }
            Err(error) => {
                job.ticket.fail(error);
                None
            }
        }
    }

    pub fn unresolved(&self) -> impl Iterator<Item = &BackendId> {
        self.0.keys()
    }

    pub fn poll(&mut self, mut publish: impl FnMut(u64, &ServiceId, Publication<'_>)) -> bool {
        let mut changed = false;
        self.0.retain(|_, job| {
            let Some(result) = job.ticket.0.lock_or_recover().result.take() else {
                return true;
            };
            changed = true;
            let (phase, applied) = receipt(&job.capture, &job.name, &result);
            let (request, service) = job.capture.scope();
            if let Some(applied) = applied {
                publish(request, service, Publication::Applied(applied));
            } else if matches!(job.capture.target(), Target::Project { .. })
                && matches!(&result, Outcome::Failed(error) if project_failure_needs_readback(error.code))
            {
                publish(request, service, Publication::Readback);
            }
            !matches!(phase, Phase::Completed | Phase::Failed(_))
        });
        changed
    }
}

fn receipt<'a>(
    capture: &'a impl Capture,
    name: &str,
    result: &'a Outcome,
) -> (Phase, Option<AppliedRename<'a>>) {
    let phase = match result {
        Outcome::Completed(result) => {
            if let Some(rename) = capture.target().verify(capture.scope().1, name, result) {
                return (Phase::Completed, Some(rename));
            }
            Phase::Unknown("The original reply does not prove this exact rename".into())
        }
        Outcome::Failed(error) => Phase::Failed(error.to_string()),
        Outcome::Pending => Phase::Unknown(
            "The original rename is still pending; check its receipt without resending".into(),
        ),
        Outcome::Unknown(reason) => Phase::Unknown(reason.clone()),
    };
    (phase, None)
}
