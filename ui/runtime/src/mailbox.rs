//! Bounded worker mailbox for host-agnostic queued intent dispatch and refusal.

use std::sync::mpsc::Receiver;

pub struct WorkerIntent<W>(Box<dyn Item<W> + Send>);

trait Item<W> {
    fn run(self: Box<Self>, worker: Option<&mut W>);
}

struct Command<T, W> {
    payload: T,
    execute: fn(T, &mut W),
    refuse: fn(T),
}

impl<T: 'static, W: 'static> Item<W> for Command<T, W> {
    fn run(self: Box<Self>, worker: Option<&mut W>) {
        match worker {
            Some(worker) => (self.execute)(self.payload, worker),
            None => (self.refuse)(self.payload),
        }
    }
}

impl<W: 'static> WorkerIntent<W> {
    pub fn new<T: Send + 'static>(payload: T, execute: fn(T, &mut W)) -> Self {
        Self::with_refusal(payload, execute, drop)
    }

    pub fn with_refusal<T: Send + 'static>(
        payload: T,
        execute: fn(T, &mut W),
        refuse: fn(T),
    ) -> Self {
        Self(Box::new(Command {
            payload,
            execute,
            refuse,
        }))
    }

    pub fn run(self, worker: &mut W) {
        self.0.run(Some(worker));
    }

    pub fn refuse(self) {
        self.0.run(None);
    }
}

pub fn drain_intents<W: 'static>(
    rx: &Receiver<WorkerIntent<W>>,
    worker: &mut W,
    limit: usize,
) -> bool {
    let mut changed = false;
    for _ in 0..limit {
        let Ok(intent) = rx.try_recv() else {
            break;
        };
        changed = true;
        intent.run(worker);
    }
    changed
}

pub fn refuse_intents<W: 'static>(rx: &Receiver<WorkerIntent<W>>) {
    while let Ok(intent) = rx.try_recv() {
        intent.refuse();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;

    #[test]
    fn drain_and_refuse_dispatch_or_cancel_queued_intents() {
        let (tx, rx) = mpsc::sync_channel(8);
        let mut ran = Vec::new();
        let (refused_tx, refused_rx) = mpsc::sync_channel(2);

        tx.send(WorkerIntent::new(1_u32, |value, state: &mut Vec<u32>| {
            state.push(value);
        }))
        .unwrap();
        tx.send(WorkerIntent::with_refusal(
            (2_u32, refused_tx),
            |(value, _), state: &mut Vec<u32>| state.push(value),
            |(value, reply)| {
                let _ = reply.send(value);
            },
        ))
        .unwrap();

        assert!(drain_intents(&rx, &mut ran, 1));
        assert_eq!(ran, vec![1]);
        refuse_intents(&rx);
        assert_eq!(refused_rx.try_recv().unwrap(), 2);
        assert!(!drain_intents(&rx, &mut ran, 1));
    }
}
