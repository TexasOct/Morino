//! Retain and poll captured window closes.
use std::cell::RefCell;

use super::close::{CloseDecision, CloseHandle, CloseOrder, CloseProgress};

#[cfg(test)]
mod tests;

pub struct CloseJobs<C, R> {
    jobs: RefCell<Vec<Job<C, R>>>,
}

struct Job<C, R> {
    id: u64,
    capture: C,
    execution: CloseExecution<R>,
}

impl<C, R> Default for CloseJobs<C, R> {
    fn default() -> Self {
        Self {
            jobs: RefCell::new(Vec::new()),
        }
    }
}

impl<C, R> CloseJobs<C, R> {
    pub fn contains(&self, id: u64) -> bool {
        self.jobs.borrow().iter().any(|job| job.id == id)
    }

    pub fn start(
        &self,
        id: u64,
        capture: C,
        prepare: impl FnOnce(&C) -> Vec<(CloseOrder, R)>,
    ) -> bool {
        if self.contains(id) {
            return false;
        }
        let mut resources = prepare(&capture);
        // Preserve the window's existing stack order, including equal ranks.
        resources.sort_by_key(|(order, _)| *order);
        self.jobs.borrow_mut().push(Job {
            id,
            capture,
            execution: CloseExecution::new(
                resources
                    .into_iter()
                    .map(|(_, resource)| resource)
                    .collect(),
            ),
        });
        true
    }

    pub fn poll(
        &self,
        mut poll_job: impl FnMut(u64, &C, &mut CloseExecution<R>) -> bool,
    ) -> Vec<u64> {
        let mut jobs = self.jobs.take();
        jobs.retain_mut(|job| poll_job(job.id, &job.capture, &mut job.execution));
        *self.jobs.borrow_mut() = jobs;
        self.jobs
            .borrow()
            .iter()
            .filter(|job| job.decision().is_some())
            .map(|job| job.id)
            .collect()
    }

    /// Returns true when the decision failed and removed the job.
    pub fn decide(&self, id: u64, decision: CloseDecision, fail: impl FnOnce(&C, String)) -> bool {
        {
            let jobs = self.jobs.borrow();
            let Some(job) = jobs.iter().find(|job| job.id == id) else {
                return false;
            };
            let Some(handle) = job.decision() else {
                return false;
            };
            let Err(error) = handle.decide(decision) else {
                return false;
            };
            fail(&job.capture, error);
        }
        self.jobs.borrow_mut().retain(|job| job.id != id);
        true
    }
}

impl<C, R> Job<C, R> {
    fn decision(&self) -> Option<&CloseHandle> {
        self.execution
            .active()
            .map(|(_, handle)| handle)
            .filter(|handle| handle.needs_decision())
    }
}

pub struct CloseExecution<R> {
    remaining: Vec<R>,
    active: Option<(R, CloseHandle)>,
    completed: Vec<R>,
    terminal: bool,
}

/// Bind resource admission and window settlement to the captured placement.
pub trait CloseHost<R> {
    fn retained(&self) -> bool;
    fn admit(&self, resource: &R) -> Result<Option<CloseHandle>, String>;
    fn settle(&self, resource: &R) -> bool;
    fn settle_host(&self, resource: &R);
    fn cancel(&self) -> bool;
    fn fail(&self, error: String, unknown: bool);
    fn resolve(&self, completed: &[R]) -> bool;
}

impl<R> CloseExecution<R> {
    /// Stack of resources. Admission starts with the last entry.
    pub fn new(remaining: Vec<R>) -> Self {
        Self {
            remaining,
            active: None,
            completed: Vec::new(),
            terminal: false,
        }
    }

    pub fn active(&self) -> Option<(&R, &CloseHandle)> {
        self.active
            .as_ref()
            .map(|(resource, handle)| (resource, handle))
    }

    pub fn completed(&self) -> &[R] {
        &self.completed
    }

    /// Returns whether the original close still needs to be retained.
    pub fn poll(&mut self, host: &impl CloseHost<R>) -> bool {
        if self.terminal {
            return host.retained();
        }
        if let Some((resource, active)) = &self.active {
            match active.poll() {
                CloseProgress::Pending => return true,
                CloseProgress::Cancelled => {
                    if self.completed.is_empty() && host.cancel() {
                        return false;
                    }
                    host.fail("File kept open".into(), false);
                    self.terminal = true;
                    return true;
                }
                CloseProgress::Failed { error, unknown } => {
                    host.fail(error, unknown);
                    // Keep the original receipt and ledger until the prompt
                    // releases custody. Unknown never re-admits the operation.
                    self.terminal = true;
                    return true;
                }
                CloseProgress::Closed => {
                    if !host.settle(resource) {
                        return true;
                    }
                    host.settle_host(resource);
                    let (resource, _) = self.active.take().expect("the active close just settled");
                    self.completed.push(resource);
                }
            }
        }
        let Some(resource) = self.remaining.pop() else {
            return !host.resolve(&self.completed);
        };
        match host.admit(&resource) {
            Ok(Some(handle)) => self.active = Some((resource, handle)),
            Ok(None) if host.settle(&resource) => self.completed.push(resource),
            Ok(None) => self.remaining.push(resource),
            Err(error) => {
                self.remaining.push(resource);
                host.fail(error, false);
                self.terminal = true;
            }
        }
        true
    }
}
