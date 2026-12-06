//! Bounded worker mailbox. Each registration supplies its execution and optional shutdown handler.
use super::Worker;

pub(super) struct PaneIntent(Box<dyn Item + Send>);

trait Item {
    fn run(self: Box<Self>, worker: Option<&mut Worker>);
    #[cfg(test)]
    fn into_payload(self: Box<Self>) -> Box<dyn std::any::Any>;
}

struct Command<T> {
    payload: T,
    execute: fn(T, &mut Worker),
    refuse: fn(T),
}

impl<T: 'static> Item for Command<T> {
    fn run(self: Box<Self>, worker: Option<&mut Worker>) {
        match worker {
            Some(worker) => (self.execute)(self.payload, worker),
            None => (self.refuse)(self.payload),
        }
    }

    #[cfg(test)]
    fn into_payload(self: Box<Self>) -> Box<dyn std::any::Any> {
        Box::new(self.payload)
    }
}

impl PaneIntent {
    pub(super) fn new<T: Send + 'static>(payload: T, execute: fn(T, &mut Worker)) -> Self {
        Self::with_refusal(payload, execute, drop)
    }

    pub(super) fn with_refusal<T: Send + 'static>(
        payload: T,
        execute: fn(T, &mut Worker),
        refuse: fn(T),
    ) -> Self {
        Self(Box::new(Command {
            payload,
            execute,
            refuse,
        }))
    }

    #[cfg(test)]
    pub(super) fn into_payload<T: 'static>(self) -> Option<T> {
        self.0
            .into_payload()
            .downcast::<T>()
            .ok()
            .map(|payload| *payload)
    }
}

impl Worker {
    pub(super) fn refuse_queued_panes(&mut self) {
        while let Ok(intent) = self.pane_intents.try_recv() {
            intent.0.run(None);
        }
    }

    pub(super) fn pane_commands(&mut self) -> bool {
        let mut changed = false;
        for _ in 0..16 {
            let Ok(intent) = self.pane_intents.try_recv() else {
                break;
            };
            changed = true;
            intent.0.run(Some(self));
        }
        changed
    }
}
