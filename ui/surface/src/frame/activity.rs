/// A finished turn's verdict.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Success,
    Error,
}

/// Activity facts for one source, with the source's own scope type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Observation<S> {
    pub scope: S,
    pub active: bool,
    pub waiting: bool,
    pub outcome: Option<Outcome>,
    pub receipt: Option<String>,
    pub initially_unread: bool,
}

impl<S> Observation<S> {
    pub fn map_scope<T>(self, map: impl FnOnce(S) -> T) -> Observation<T> {
        Observation {
            scope: map(self.scope),
            active: self.active,
            waiting: self.waiting,
            outcome: self.outcome,
            receipt: self.receipt,
            initially_unread: self.initially_unread,
        }
    }
}
