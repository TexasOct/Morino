//! Bounded admission; writer I/O never holds a producer/health lock.
use std::{
    collections::VecDeque,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use serde::Serialize;

use crate::{event::Level, record::Record};

const NORMAL_CAPACITY: usize = 256;
const CRITICAL_RESERVE: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SinkStatus {
    Disabled,
    Healthy,
    Failed,
    Closed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SinkFailure {
    None,
    PermissionDenied,
    DiskFull,
    BrokenPipe,
    Io,
    WorkerUnavailable,
}

impl SinkFailure {
    pub(crate) fn from_io(error: &std::io::Error) -> Self {
        match error.kind() {
            std::io::ErrorKind::PermissionDenied => Self::PermissionDenied,
            std::io::ErrorKind::StorageFull => Self::DiskFull,
            std::io::ErrorKind::BrokenPipe => Self::BrokenPipe,
            _ => Self::Io,
        }
    }
    fn decode(value: u8) -> Self {
        match value {
            0 => Self::None,
            1 => Self::PermissionDenied,
            2 => Self::DiskFull,
            3 => Self::BrokenPipe,
            5 => Self::WorkerUnavailable,
            _ => Self::Io,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct SinkHealth {
    status: SinkStatus,
    failure: SinkFailure,
    accepted: u64,
    written: u64,
    queue_dropped: [u64; 5],
    contention_dropped: u64,
    write_failed: u64,
    abandoned: u64,
    pending: u64,
    in_flight: u64,
    write_indeterminate: u64,
    last_record: u64,
}

impl SinkHealth {
    pub fn status(&self) -> SinkStatus {
        self.status
    }
    pub fn failure(&self) -> SinkFailure {
        self.failure
    }
    pub fn accepted(&self) -> u64 {
        self.accepted
    }
    pub fn written(&self) -> u64 {
        self.written
    }
    pub fn dropped(&self) -> u64 {
        self.queue_dropped.iter().sum::<u64>() + self.contention_dropped
    }
    pub fn dropped_at(&self, level: Level) -> u64 {
        self.queue_dropped[level as usize]
    }
    pub fn abandoned(&self) -> u64 {
        self.abandoned
    }
    pub fn pending(&self) -> u64 {
        self.pending
    }
    pub fn in_flight(&self) -> u64 {
        self.in_flight
    }
    pub fn write_failed(&self) -> u64 {
        self.write_failed
    }
    pub fn write_indeterminate(&self) -> u64 {
        self.write_indeterminate
    }
    pub fn last_record(&self) -> u64 {
        self.last_record
    }
    pub fn contention_dropped(&self) -> u64 {
        self.contention_dropped
    }
}

pub(crate) struct SinkState {
    pub(crate) enabled: bool,
    pub(crate) failed: AtomicBool,
    failure: std::sync::atomic::AtomicU8,
    closed: AtomicBool,
    accepted: AtomicU64,
    written: AtomicU64,
    queue_dropped: [AtomicU64; 5],
    contention_dropped: AtomicU64,
    write_failed: AtomicU64,
    abandoned: AtomicU64,
    pending: AtomicU64,
    in_flight: AtomicU64,
    write_indeterminate: AtomicU64,
    last_record: AtomicU64,
}

impl SinkState {
    pub(crate) fn new(enabled: bool) -> Arc<Self> {
        Arc::new(Self {
            enabled,
            failed: AtomicBool::new(false),
            failure: std::sync::atomic::AtomicU8::new(0),
            closed: AtomicBool::new(false),
            accepted: AtomicU64::new(0),
            written: AtomicU64::new(0),
            queue_dropped: std::array::from_fn(|_| AtomicU64::new(0)),
            contention_dropped: AtomicU64::new(0),
            write_failed: AtomicU64::new(0),
            abandoned: AtomicU64::new(0),
            pending: AtomicU64::new(0),
            in_flight: AtomicU64::new(0),
            write_indeterminate: AtomicU64::new(0),
            last_record: AtomicU64::new(0),
        })
    }

    pub(crate) fn snapshot(&self) -> SinkHealth {
        let get = |counter: &AtomicU64| counter.load(Ordering::Relaxed);
        SinkHealth {
            status: if !self.enabled {
                SinkStatus::Disabled
            } else if self.failed.load(Ordering::Acquire) {
                SinkStatus::Failed
            } else if self.closed.load(Ordering::Acquire) {
                SinkStatus::Closed
            } else {
                SinkStatus::Healthy
            },
            failure: SinkFailure::decode(self.failure.load(Ordering::Relaxed)),
            accepted: get(&self.accepted),
            written: get(&self.written),
            queue_dropped: std::array::from_fn(|ix| get(&self.queue_dropped[ix])),
            contention_dropped: get(&self.contention_dropped),
            write_failed: get(&self.write_failed),
            abandoned: get(&self.abandoned),
            pending: get(&self.pending),
            in_flight: get(&self.in_flight),
            write_indeterminate: get(&self.write_indeterminate),
            last_record: get(&self.last_record),
        }
    }

    pub(crate) fn start(&self) {
        self.in_flight.store(1, Ordering::Release);
    }
    pub(crate) fn finish_io(&self) {
        self.in_flight.store(0, Ordering::Release);
    }
    pub(crate) fn complete(&self, sequence: u64) {
        self.written.fetch_add(1, Ordering::Relaxed);
        self.last_record.store(sequence, Ordering::Relaxed);
        self.in_flight.store(0, Ordering::Release);
    }
    pub(crate) fn mark_failed(&self, failure: SinkFailure) {
        self.failure.store(failure as u8, Ordering::Relaxed);
        self.failed.store(true, Ordering::Release);
    }
    pub(crate) fn fail(&self, error: &std::io::Error) {
        self.mark_failed(SinkFailure::from_io(error));
        self.write_failed.fetch_add(1, Ordering::Relaxed);
        self.failed.store(true, Ordering::Release);
        self.write_indeterminate
            .fetch_add(self.in_flight.swap(0, Ordering::AcqRel), Ordering::Relaxed);
    }
}

struct Queued {
    record: Arc<Record>,
    accepted: u8,
}

struct Queue {
    records: VecDeque<Queued>,
    normal: usize,
    closed: bool,
}

pub(crate) struct Delivery {
    queue: Mutex<Queue>,
    wake: Condvar,
    pub(crate) states: Vec<Arc<SinkState>>,
    pub(crate) done: AtomicBool,
}

impl Delivery {
    pub(crate) fn new(states: Vec<Arc<SinkState>>) -> Arc<Self> {
        Arc::new(Self {
            queue: Mutex::new(Queue {
                records: VecDeque::with_capacity(NORMAL_CAPACITY + CRITICAL_RESERVE),
                normal: 0,
                closed: false,
            }),
            wake: Condvar::new(),
            states,
            done: AtomicBool::new(false),
        })
    }

    pub(crate) fn has_headroom(&self) -> bool {
        self.queue
            .try_lock()
            .is_ok_and(|queue| !queue.closed && queue.records.len() < NORMAL_CAPACITY / 2)
    }

    pub(crate) fn send(&self, record: Arc<Record>) -> bool {
        if !self
            .states
            .iter()
            .any(|state| state.enabled && !state.failed.load(Ordering::Acquire))
        {
            return false;
        }
        let Ok(mut queue) = self.queue.try_lock() else {
            for state in &self.states {
                if state.enabled && !state.failed.load(Ordering::Acquire) {
                    state.contention_dropped.fetch_add(1, Ordering::Relaxed);
                }
            }
            return false;
        };
        if queue.closed {
            return false;
        }
        let normal = record.level > Level::Warn;
        if queue.records.len() == NORMAL_CAPACITY + CRITICAL_RESERVE
            || (normal && queue.normal == NORMAL_CAPACITY)
        {
            for state in &self.states {
                if state.enabled && !state.failed.load(Ordering::Acquire) {
                    state.queue_dropped[record.level as usize].fetch_add(1, Ordering::Relaxed);
                }
            }
            return false;
        }
        let mut accepted = 0;
        for (ix, state) in self.states.iter().enumerate() {
            if state.enabled && !state.failed.load(Ordering::Acquire) {
                accepted |= 1 << ix;
                state.accepted.fetch_add(1, Ordering::Relaxed);
                state.pending.fetch_add(1, Ordering::Relaxed);
            }
        }
        if accepted == 0 {
            return false;
        }
        if normal {
            queue.normal += 1;
        }
        queue.records.push_back(Queued { record, accepted });
        drop(queue);
        self.wake.notify_one();
        true
    }

    pub(crate) fn receive(&self, wait: Duration) -> Option<Arc<Record>> {
        let mut queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        if queue.records.is_empty() && !queue.closed {
            queue = self
                .wake
                .wait_timeout(queue, wait)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        let queued = queue.records.pop_front()?;
        if queued.record.level > Level::Warn {
            queue.normal -= 1;
        }
        for (ix, state) in self.states.iter().enumerate() {
            if queued.accepted & (1 << ix) != 0 {
                state.pending.fetch_sub(1, Ordering::Relaxed);
                if state.failed.load(Ordering::Acquire) {
                    state.abandoned.fetch_add(1, Ordering::Relaxed);
                } else {
                    // Include preparation/rotation time in the in-flight snapshot.
                    state.start();
                }
            }
        }
        Some(queued.record)
    }

    pub(crate) fn is_drained(&self) -> bool {
        let queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        queue.closed && queue.records.is_empty()
    }

    pub(crate) fn close(&self) {
        let mut queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        queue.closed = true;
        drop(queue);
        self.wake.notify_all();
    }

    pub(crate) fn abandon(&self) {
        let mut queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        for queued in queue.records.drain(..) {
            for (ix, state) in self.states.iter().enumerate() {
                if queued.accepted & (1 << ix) != 0 {
                    state.pending.fetch_sub(1, Ordering::Relaxed);
                    state.abandoned.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
        queue.normal = 0;
        queue.closed = true;
        drop(queue);
        self.wake.notify_all();
    }

    pub(crate) fn mark_closed(&self) {
        for state in &self.states {
            state.closed.store(true, Ordering::Release);
        }
    }
    pub(crate) fn finish(&self) {
        self.mark_closed();
        self.done.store(true, Ordering::Release);
    }
}

pub(crate) fn stderr_worker(delivery: Arc<Delivery>, mut writer: impl std::io::Write) {
    let state = delivery.states[0].clone();
    let mut flushed = Instant::now();
    loop {
        if let Some(record) = delivery.receive(Duration::from_millis(100)) {
            state.start();
            if let Err(error) = writer.write_all(record.stderr.as_deref().unwrap_or(&record.text)) {
                state.fail(&error);
                delivery.abandon();
                break;
            }
            state.complete(record.sequence);
        }
        if flushed.elapsed() >= Duration::from_secs(1) || delivery.is_drained() {
            state.start();
            if let Err(error) = writer.flush() {
                state.fail(&error);
                delivery.abandon();
                break;
            }
            state.finish_io();
            flushed = Instant::now();
        }
        if delivery.is_drained() {
            break;
        }
    }
    delivery.finish();
}

#[cfg(test)]
mod tests {
    use std::{
        io::{self, Write},
        sync::{Arc, Mutex, mpsc},
        time::Duration,
    };

    use super::{Delivery, SinkState, stderr_worker};
    use crate::event::Level;
    use crate::record::Record;

    fn record(sequence: u64, level: Level) -> Arc<Record> {
        Arc::new(Record {
            sequence,
            level,
            text: b"safe\n".to_vec(),
            json: b"{}\n".to_vec(),
            stderr: None,
        })
    }

    #[test]
    fn forced_delivery_contention_counts_loss_without_accepting_record() {
        let state = SinkState::new(true);
        let delivery = Delivery::new(vec![state.clone()]);
        let record = Arc::new(Record {
            sequence: 1,
            level: Level::Debug,
            text: Vec::new(),
            json: Vec::new(),
            stderr: None,
        });
        let lock = delivery.queue.lock().unwrap();
        assert!(!delivery.send(record));
        drop(lock);
        let health = state.snapshot();
        assert_eq!(health.contention_dropped(), 1);
        assert_eq!(health.accepted(), 0);
        assert_eq!(health.pending(), 0);
    }

    #[test]
    fn blocked_writer_preserves_reserve_and_reports_known_vs_inflight_loss() {
        struct Blocked {
            entered: Option<mpsc::Sender<()>>,
            release: mpsc::Receiver<()>,
        }
        impl Write for Blocked {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                if let Some(tx) = self.entered.take() {
                    tx.send(()).unwrap();
                    self.release.recv().unwrap();
                }
                Ok(bytes.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let state = SinkState::new(true);
        let delivery = Delivery::new(vec![state.clone()]);
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        assert!(delivery.send(record(0, Level::Info)));
        let worker = delivery.clone();
        let thread = std::thread::spawn(move || {
            stderr_worker(
                worker,
                Blocked {
                    entered: Some(entered_tx),
                    release: release_rx,
                },
            )
        });
        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        for ix in 1..=256 {
            assert!(delivery.send(record(ix, Level::Info)));
        }
        assert!(!delivery.send(record(300, Level::Info)));
        for ix in 301..365 {
            assert!(delivery.send(record(ix, Level::Error)));
        }
        assert!(!delivery.send(record(400, Level::Error)));
        assert_eq!(state.snapshot().pending(), 320);
        assert_eq!(state.snapshot().dropped_at(Level::Info), 1);
        assert_eq!(state.snapshot().dropped_at(Level::Error), 1);
        delivery.close();
        delivery.abandon();
        assert_eq!(state.snapshot().abandoned(), 320);
        assert_eq!(state.snapshot().in_flight(), 1);
        release_tx.send(()).unwrap();
        thread.join().unwrap();
        assert_eq!(state.snapshot().written(), 1);
    }

    #[test]
    fn failed_pair_member_accounts_for_its_already_accepted_queue() {
        let text = SinkState::new(true);
        let json = SinkState::new(true);
        let delivery = Delivery::new(vec![text.clone(), json.clone()]);
        for ix in 1..=3 {
            assert!(delivery.send(record(ix, Level::Info)));
        }
        let first = delivery.receive(Duration::ZERO).unwrap();
        text.fail(&io::Error::from(io::ErrorKind::StorageFull));
        json.complete(first.sequence);
        for _ in 0..2 {
            let next = delivery.receive(Duration::ZERO).unwrap();
            json.complete(next.sequence);
        }
        assert_eq!(text.snapshot().pending(), 0);
        assert_eq!(text.snapshot().abandoned(), 2);
        assert_eq!(text.snapshot().write_indeterminate(), 1);
        assert_eq!(json.snapshot().written(), 3);
    }

    #[test]
    fn failing_sink_never_blocks_an_independent_healthy_sink() {
        struct Failed;
        impl Write for Failed {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(io::ErrorKind::StorageFull.into())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        struct Memory(Arc<Mutex<Vec<u8>>>);
        impl Write for Memory {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let first = Delivery::new(vec![SinkState::new(true)]);
        let second = Delivery::new(vec![SinkState::new(true)]);
        first.send(record(1, Level::Error));
        second.send(record(1, Level::Error));
        first.close();
        second.close();
        let output = Arc::new(Mutex::new(Vec::new()));
        stderr_worker(first.clone(), Failed);
        stderr_worker(second.clone(), Memory(output.clone()));
        assert_eq!(first.states[0].snapshot().write_failed(), 1);
        assert_eq!(second.states[0].snapshot().written(), 1);
        assert_eq!(&*output.lock().unwrap(), b"safe\n");
    }
}
