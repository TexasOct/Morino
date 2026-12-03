//! Poll one captured close in its caller-supplied admission order.
use super::close::{CloseHandle, CloseProgress};

#[cfg(test)]
mod tests;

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
