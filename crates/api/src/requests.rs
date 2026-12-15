//! Bounded admission and result correlation shared by service implementations.
use std::{
    num::NonZeroUsize,
    sync::{Arc, Condvar, Mutex, mpsc},
    time::Duration,
};

use crate::{
    error::{BackendError, ErrorCode},
    events::Wake,
    identity::{RequestId, ServiceId},
};

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::identity::BackendId;

    mod asynchronous {
        //! Event-driven observation of the original immutable completion.
        use std::{
            future::Future as _,
            task::{Context, Poll, Wake as TaskWake, Waker},
        };

        use super::*;

        #[derive(Default)]
        struct Signal(AtomicUsize);
        impl TaskWake for Signal {
            fn wake(self: Arc<Self>) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }

        #[test]
        fn completion_future_registers_once_and_wakes_the_current_task() {
            let (handle, completion) = request();
            let first = Arc::new(Signal::default());
            let second = Arc::new(Signal::default());
            let first_waker = Waker::from(first.clone());
            let second_waker = Waker::from(second.clone());
            let mut future = std::pin::pin!(handle.completed());
            assert!(
                future
                    .as_mut()
                    .poll(&mut Context::from_waker(&first_waker))
                    .is_pending()
            );
            assert!(
                future
                    .as_mut()
                    .poll(&mut Context::from_waker(&second_waker))
                    .is_pending()
            );
            assert_eq!(handle.shared.state.lock().unwrap().wakes.len(), 1);
            completion.begin_execution().unwrap();
            completion.complete(Ok(7)).unwrap();
            assert_eq!(first.0.load(Ordering::SeqCst), 0);
            assert_eq!(second.0.load(Ordering::SeqCst), 1);
            assert!(matches!(
                future
                    .as_mut()
                    .poll(&mut Context::from_waker(&second_waker)),
                Poll::Ready(Ok(7))
            ));
        }

        #[test]
        fn dropping_async_observer_never_cancels_the_original_operation_or_retains_its_task() {
            let (handle, completion) = request();
            let signal = Arc::new(Signal::default());
            let waker = Waker::from(signal.clone());
            {
                let mut future = std::pin::pin!(handle.completed());
                assert!(
                    future
                        .as_mut()
                        .poll(&mut Context::from_waker(&waker))
                        .is_pending()
                );
            }
            assert_eq!(
                Arc::strong_count(&signal),
                2,
                "only the test and its waker retain the task"
            );
            assert!(completion.begin_execution().unwrap());
            completion.complete(Ok(9)).unwrap();
            assert_eq!(signal.0.load(Ordering::SeqCst), 0);
            let mut future = std::pin::pin!(handle.completed());
            assert!(matches!(
                future.as_mut().poll(&mut Context::from_waker(&waker)),
                Poll::Ready(Ok(9))
            ));
        }
    }

    fn request() -> (RequestHandle<u8>, Completion<u8>) {
        let service = ServiceId {
            backend: BackendId::parse("completion-wake").unwrap(),
            epoch: 1,
        };
        let (queue, receiver) = RequestQueue::bounded(service, NonZeroUsize::new(1).unwrap());
        let handle = queue.submit(()).unwrap();
        (handle, receiver.try_recv().unwrap().completion)
    }

    fn counter(calls: &Arc<AtomicUsize>) -> Wake {
        let calls = calls.clone();
        Arc::new(move || {
            calls.fetch_add(1, Ordering::SeqCst);
        })
    }

    #[test]
    fn original_completion_wakes_once_and_duplicate_registration_does_not_replay() {
        let (handle, completion) = request();
        let calls = Arc::new(AtomicUsize::new(0));
        let wake = counter(&calls);
        handle.notify_when_complete(wake.clone()).unwrap();
        handle.clone().notify_when_complete(wake).unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert!(completion.begin_execution().unwrap());
        assert!(completion.complete(Ok(7)).unwrap());
        assert!(!completion.complete(Ok(9)).unwrap());
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(matches!(
            handle.try_poll().unwrap(),
            RequestPoll::Ready(Ok(7))
        ));
    }

    #[test]
    fn queued_cancellation_wakes_once_and_cannot_be_overwritten() {
        let (handle, completion) = request();
        let calls = Arc::new(AtomicUsize::new(0));
        handle.notify_when_complete(counter(&calls)).unwrap();
        assert_eq!(
            completion.cancel().unwrap(),
            Cancellation::CancelledBeforeExecution
        );
        assert_eq!(completion.cancel().unwrap(), Cancellation::AlreadyCompleted);
        assert!(!completion.begin_execution().unwrap());
        assert!(!completion.complete(Ok(7)).unwrap());
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(
            matches!(handle.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Cancelled)
        );
    }

    #[test]
    fn queued_refusal_wakes_once_without_execution_and_preserves_cancel_winner() {
        for cancel in [false, true] {
            let (handle, completion) = request();
            let calls = Arc::new(AtomicUsize::new(0));
            handle.notify_when_complete(counter(&calls)).unwrap();
            if cancel {
                assert_eq!(
                    completion.cancel().unwrap(),
                    Cancellation::CancelledBeforeExecution
                );
            }
            assert_eq!(
                completion
                    .refuse_before_execution(BackendError::new(
                        ErrorCode::DeadlineExceeded,
                        "bounded admission expired"
                    ))
                    .unwrap(),
                !cancel
            );
            assert!(!completion.begin_execution().unwrap());
            assert_eq!(calls.load(Ordering::SeqCst), 1);
            assert!(
                matches!(handle.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == if cancel { ErrorCode::Cancelled } else { ErrorCode::DeadlineExceeded })
            );
        }
    }

    #[test]
    fn nonterminal_cancellation_does_not_wake_before_the_original_outcome() {
        for downstream in [false, true] {
            let (handle, completion) = request();
            let calls = Arc::new(AtomicUsize::new(0));
            handle.notify_when_complete(counter(&calls)).unwrap();
            completion.begin_execution().unwrap();
            if downstream {
                completion.downstream_accepted().unwrap();
            }
            assert_eq!(
                completion.cancel().unwrap(),
                if downstream {
                    Cancellation::TooLate
                } else {
                    Cancellation::OutcomeUncertain
                }
            );
            assert_eq!(calls.load(Ordering::SeqCst), 0);
            completion.complete(Ok(7)).unwrap();
            assert_eq!(calls.load(Ordering::SeqCst), 1);
        }
    }

    #[test]
    fn registration_after_completion_wakes_outside_the_lock() {
        let (handle, completion) = request();
        completion.begin_execution().unwrap();
        completion.complete(Ok(7)).unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let signal = calls.clone();
        let original = handle.clone();
        handle
            .notify_when_complete(Arc::new(move || {
                assert!(matches!(
                    original.try_poll().unwrap(),
                    RequestPoll::Ready(Ok(7))
                ));
                signal.fetch_add(1, Ordering::SeqCst);
            }))
            .unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn observer_capacity_does_not_change_the_original_request_or_outcome() {
        let (handle, completion) = request();
        let calls = Arc::new(AtomicUsize::new(0));
        for _ in 0..MAX_COMPLETION_OBSERVERS {
            handle.notify_when_complete(counter(&calls)).unwrap();
        }
        assert_eq!(
            handle
                .notify_when_complete(counter(&calls))
                .unwrap_err()
                .code,
            ErrorCode::Backpressure
        );
        assert!(matches!(handle.try_poll().unwrap(), RequestPoll::Pending));
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        completion.begin_execution().unwrap();
        completion.complete(Ok(7)).unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), MAX_COMPLETION_OBSERVERS);
        handle.notify_when_complete(counter(&calls)).unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), MAX_COMPLETION_OBSERVERS + 1);
    }

    #[test]
    fn busy_registration_keeps_the_original_handle_for_later_observation() {
        let (handle, completion) = request();
        let calls = Arc::new(AtomicUsize::new(0));
        let guard = handle.shared.state.lock().unwrap();
        assert_eq!(
            handle
                .notify_when_complete(counter(&calls))
                .unwrap_err()
                .code,
            ErrorCode::Busy
        );
        drop(guard);
        handle.notify_when_complete(counter(&calls)).unwrap();
        completion.begin_execution().unwrap();
        completion.complete(Ok(7)).unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_failed_observer_cannot_strand_other_clients_or_change_the_outcome() {
        let (handle, completion) = request();
        let calls = Arc::new(AtomicUsize::new(0));
        handle
            .notify_when_complete(Arc::new(|| panic!("observer failure")))
            .unwrap();
        handle.notify_when_complete(counter(&calls)).unwrap();
        completion.begin_execution().unwrap();
        assert!(completion.complete(Ok(7)).unwrap());
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(matches!(
            handle.try_poll().unwrap(),
            RequestPoll::Ready(Ok(7))
        ));
    }

    fn scheduling_sequence() -> RequestSequence {
        RequestSequence::new(ServiceId {
            backend: BackendId::parse("admission-wake").unwrap(),
            epoch: 1,
        })
    }

    #[test]
    fn admission_wakes_the_owner_and_a_refused_admission_does_not() {
        let sequence = scheduling_sequence();
        let calls = Arc::new(AtomicUsize::new(0));
        sequence.set_wake(Some(counter(&calls)));
        let (queue, receiver) = RequestQueue::<u8, u8>::bounded_with_sequence(
            sequence.clone(),
            NonZeroUsize::new(1).unwrap(),
        );
        queue.submit(7_u8).unwrap();
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "admission must wake the owner"
        );
        // A full queue refuses without admitting anything, so it must not wake.
        assert!(queue.submit(8_u8).is_err());
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(receiver.try_recv().unwrap().payload, 7);
        queue.submit(9_u8).unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn removing_the_wake_stops_admission_notifications() {
        let sequence = scheduling_sequence();
        let calls = Arc::new(AtomicUsize::new(0));
        sequence.set_wake(Some(counter(&calls)));
        let (queue, receiver) = RequestQueue::<u8, u8>::bounded_with_sequence(
            sequence.clone(),
            NonZeroUsize::new(2).unwrap(),
        );
        queue.submit(1_u8).unwrap();
        sequence.set_wake(None);
        queue.submit(2_u8).unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(receiver.try_recv().unwrap().payload, 1);
        assert_eq!(receiver.try_recv().unwrap().payload, 2);
    }
}

const MAX_COMPLETION_OBSERVERS: usize = 64;

/// New bounded preparation admission policy, independent of decision time and
/// downstream stop/finalization budgets. Local callers share this exact bound.
pub const PREPARATION_ADMISSION_BUDGET: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Cancellation {
    CancelledBeforeExecution,
    TooLate,
    OutcomeUncertain,
    AlreadyCompleted,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RequestPhase {
    Queued,
    Executing,
    DownstreamAccepted,
    Completed,
}
#[derive(Clone, Debug)]
pub enum RetainedOutcome {
    Pending(RequestPhase),
    Command(Result<Box<crate::commands::CommandResult>, BackendError>),
    Query(Result<Box<crate::queries::QueryResult>, BackendError>),
    /// The original observer received the only successful payload.
    TransientCompleted,
    Expired,
}
#[derive(Clone, Debug)]
pub enum RequestPoll<T> {
    Pending,
    Ready(Result<T, BackendError>),
}
struct State<T> {
    phase: RequestPhase,
    result: Option<Result<T, BackendError>>,
    wakes: Vec<Wake>,
    settled_without_effect: bool,
}
struct Shared<T> {
    state: Mutex<State<T>>,
    changed: Condvar,
}

/// Drop only releases this observer. The service retains the operation and outcome.
pub struct RequestHandle<T> {
    id: RequestId,
    shared: Arc<Shared<T>>,
}
impl<T> Clone for RequestHandle<T> {
    fn clone(&self) -> Self {
        Self {
            id: self.id.clone(),
            shared: self.shared.clone(),
        }
    }
}
impl<T: Clone> RequestHandle<T> {
    pub fn id(&self) -> &RequestId {
        &self.id
    }
    /// True when this request is known to have settled prior to downstream effect.
    pub fn settled_without_effect(&self) -> bool {
        self.shared
            .state
            .try_lock()
            .is_ok_and(|state| state.settled_without_effect && state.result.is_some())
    }
    /// Observe this admitted operation without waiting.
    ///
    /// `Err(Busy)` is observation lock contention; retry the same handle.
    /// `Ok(RequestPoll::Ready(Err(Busy)))` is a terminal operation outcome and
    /// must not be resubmitted as a fresh mutation.
    pub fn try_poll(&self) -> Result<RequestPoll<T>, BackendError> {
        let state = self.shared.state.try_lock().map_err(lock_error)?;
        Ok(match &state.result {
            Some(result) => RequestPoll::Ready(result.clone()),
            None => RequestPoll::Pending,
        })
    }
    /// Notify once when this original request reaches a terminal outcome.
    /// Registration after completion notifies immediately. Pending registration
    /// is bounded and deduplicated by callback identity; Busy registers nothing.
    /// Callbacks run outside the request lock and must not block.
    pub fn notify_when_complete(&self, wake: Wake) -> Result<(), BackendError> {
        let mut state = self.shared.state.try_lock().map_err(lock_error)?;
        if state.result.is_none() {
            if state.wakes.iter().any(|old| Arc::ptr_eq(old, &wake)) {
                return Ok(());
            }
            if state.wakes.len() >= MAX_COMPLETION_OBSERVERS {
                return Err(BackendError::new(
                    ErrorCode::Backpressure,
                    "completion observers are full",
                ));
            }
            state.wakes.push(wake);
            return Ok(());
        }
        drop(state);
        notify_wakes(vec![wake]);
        Ok(())
    }
    /// Await this original receipt without blocking an executor thread or
    /// cancelling the operation when this observer is dropped. A single bounded
    /// completion observer wakes the current task; no timer polls the request.
    pub async fn completed(&self) -> Result<T, BackendError> {
        let signal = Arc::new(Mutex::new(None::<std::task::Waker>));
        let notified = Arc::downgrade(&signal);
        let wake: Wake = Arc::new(move || {
            let Some(notified) = notified.upgrade() else {
                return;
            };
            let waker = notified
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take();
            if let Some(waker) = waker {
                waker.wake();
            }
        });
        let mut registered = false;
        std::future::poll_fn(move |cx| {
            *signal
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(cx.waker().clone());
            if !registered {
                match self.notify_when_complete(wake.clone()) {
                    Ok(()) => registered = true,
                    Err(error) if error.code == ErrorCode::Busy => {
                        cx.waker().wake_by_ref();
                        return std::task::Poll::Pending;
                    }
                    Err(error) => return std::task::Poll::Ready(Err(error)),
                }
            }
            match self.try_poll() {
                Ok(RequestPoll::Ready(result)) => std::task::Poll::Ready(result),
                Ok(RequestPoll::Pending) => std::task::Poll::Pending,
                Err(error) if error.code == ErrorCode::Busy => {
                    cx.waker().wake_by_ref();
                    std::task::Poll::Pending
                }
                Err(error) => std::task::Poll::Ready(Err(error)),
            }
        })
        .await
    }
    /// Bounded waiting for worker/headless callers, never GPUI callbacks.
    pub fn wait_timeout(&self, timeout: Duration) -> Result<RequestPoll<T>, BackendError> {
        let state = self.shared.state.lock().map_err(|_| failed())?;
        let (state, _) = self
            .shared
            .changed
            .wait_timeout_while(state, timeout, |s| s.result.is_none())
            .map_err(|_| failed())?;
        Ok(match &state.result {
            Some(result) => RequestPoll::Ready(result.clone()),
            None => RequestPoll::Pending,
        })
    }
}
/// The service keeps a clone for cancellation and retained outcome lookup.
pub struct Completion<T> {
    id: RequestId,
    shared: Arc<Shared<T>>,
}
impl<T> Clone for Completion<T> {
    fn clone(&self) -> Self {
        Self {
            id: self.id.clone(),
            shared: self.shared.clone(),
        }
    }
}
impl<T: Clone> Completion<T> {
    pub fn id(&self) -> &RequestId {
        &self.id
    }
    pub fn handle(&self) -> RequestHandle<T> {
        RequestHandle {
            id: self.id.clone(),
            shared: self.shared.clone(),
        }
    }
    /// Returns false after pre-execution cancellation. Call before any effects.
    pub fn begin_execution(&self) -> Result<bool, BackendError> {
        let mut state = self.shared.state.lock().map_err(|_| failed())?;
        if state.phase != RequestPhase::Queued {
            return Ok(false);
        }
        state.phase = RequestPhase::Executing;
        Ok(true)
    }
    /// Call immediately after downstream acceptance, before publishing a receipt.
    pub fn downstream_accepted(&self) -> Result<(), BackendError> {
        let mut state = self.shared.state.lock().map_err(|_| failed())?;
        if state.phase != RequestPhase::Executing {
            return Err(BackendError::new(
                ErrorCode::InvalidInput,
                "request is not executing",
            ));
        }
        state.phase = RequestPhase::DownstreamAccepted;
        Ok(())
    }
    pub fn cancel(&self) -> Result<Cancellation, BackendError> {
        let mut state = self.shared.state.try_lock().map_err(lock_error)?;
        let result = match state.phase {
            RequestPhase::Queued => {
                state.phase = RequestPhase::Completed;
                state.settled_without_effect = true;
                state.result = Some(Err(BackendError::new(
                    ErrorCode::Cancelled,
                    "cancelled before execution",
                )));
                Cancellation::CancelledBeforeExecution
            }
            RequestPhase::Executing => Cancellation::OutcomeUncertain,
            RequestPhase::DownstreamAccepted => Cancellation::TooLate,
            RequestPhase::Completed => Cancellation::AlreadyCompleted,
        };
        let wakes = if result == Cancellation::CancelledBeforeExecution {
            std::mem::take(&mut state.wakes)
        } else {
            Vec::new()
        };
        drop(state);
        self.shared.changed.notify_all();
        notify_wakes(wakes);
        Ok(result)
    }
    /// Terminal outcomes cannot overwrite cancellation or a previous completion.
    pub fn complete(&self, result: Result<T, BackendError>) -> Result<bool, BackendError> {
        let mut state = self.shared.state.lock().map_err(|_| failed())?;
        if state.phase == RequestPhase::Completed {
            return Ok(false);
        }
        if state.phase == RequestPhase::Queued {
            return Err(BackendError::new(
                ErrorCode::InvalidInput,
                "execution has not begun",
            ));
        }
        state.phase = RequestPhase::Completed;
        state.result = Some(result);
        let wakes = std::mem::take(&mut state.wakes);
        drop(state);
        self.shared.changed.notify_all();
        notify_wakes(wakes);
        Ok(true)
    }
    pub fn phase(&self) -> Result<RequestPhase, BackendError> {
        Ok(self.shared.state.try_lock().map_err(lock_error)?.phase)
    }

    /// Record that this operation produced no downstream side effect.
    pub fn mark_no_effect(&self) {
        if let Ok(mut state) = self.shared.state.lock()
            && state.phase != RequestPhase::DownstreamAccepted
        {
            state.settled_without_effect = true;
        }
    }

    /// Refuse an original queued request without admitting execution/effects.
    /// Cancellation and another terminal owner win atomically and are preserved.
    pub fn refuse_before_execution(&self, error: BackendError) -> Result<bool, BackendError> {
        let mut state = self.shared.state.lock().map_err(|_| failed())?;
        if state.phase != RequestPhase::Queued {
            return Ok(false);
        }
        state.phase = RequestPhase::Completed;
        state.settled_without_effect = true;
        state.result = Some(Err(error));
        let wakes = std::mem::take(&mut state.wakes);
        drop(state);
        self.shared.changed.notify_all();
        notify_wakes(wakes);
        Ok(true)
    }
}
pub struct AdmittedRequest<P, T> {
    pub payload: P,
    pub completion: Completion<T>,
}

/// Coalescing notification that one service lifetime admitted a new request.
/// It only schedules a later worker drain; it must return promptly and never
/// block on the queue or touch a UI entity.
pub type RequestWake = std::sync::Arc<dyn Fn() + Send + Sync>;

/// Sequence numbers for operations which share a request namespace.
#[derive(Clone, Default)]
pub struct RequestCounter(Arc<Mutex<u64>>);

impl RequestCounter {
    /// Allocate an identity for an operation that does not use a request queue.
    pub fn reserve(&self) -> Result<u64, BackendError> {
        let mut last = self.0.lock().map_err(|_| failed())?;
        let sequence = next_sequence(*last)?;
        *last = sequence;
        Ok(sequence)
    }
}

fn next_sequence(last: u64) -> Result<u64, BackendError> {
    last.checked_add(1)
        .ok_or_else(|| BackendError::new(ErrorCode::Closed, "request sequence exhausted"))
}

/// Binds request IDs and admission wakeups to one service lifetime.
#[derive(Clone)]
pub struct RequestSequence {
    inner: Arc<ServiceSequence>,
}
struct ServiceSequence {
    service: ServiceId,
    counter: RequestCounter,
    /// Installed by the owning worker so an admission never waits for a poll
    /// interval before it is seen.
    wake: Mutex<Option<RequestWake>>,
}
impl RequestSequence {
    pub fn new(service: ServiceId) -> Self {
        Self::with_counter(service, RequestCounter::default())
    }

    /// Share sequence numbers with other services while retaining this service's identity.
    pub fn with_counter(service: ServiceId, counter: RequestCounter) -> Self {
        Self {
            inner: Arc::new(ServiceSequence {
                service,
                counter,
                wake: Mutex::new(None),
            }),
        }
    }

    /// Install (or remove) the drain wake for every queue sharing this sequence.
    pub fn set_wake(&self, wake: Option<RequestWake>) {
        *self
            .inner
            .wake
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = wake;
    }

    fn notified(&self) {
        // Never invoke the callback under the lock.
        let wake = self
            .inner
            .wake
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone();
        if let Some(wake) = wake {
            wake();
        }
    }
}
pub struct RequestQueue<P, T> {
    sequence: RequestSequence,
    sender: mpsc::SyncSender<AdmittedRequest<P, T>>,
}
impl<P, T> Clone for RequestQueue<P, T> {
    fn clone(&self) -> Self {
        Self {
            sequence: self.sequence.clone(),
            sender: self.sender.clone(),
        }
    }
}
pub struct RequestReceiver<P, T>(mpsc::Receiver<AdmittedRequest<P, T>>);
impl<P, T: Clone> RequestQueue<P, T> {
    pub fn bounded(service: ServiceId, capacity: NonZeroUsize) -> (Self, RequestReceiver<P, T>) {
        Self::bounded_with_sequence(RequestSequence::new(service), capacity)
    }
    pub fn bounded_with_sequence(
        sequence: RequestSequence,
        capacity: NonZeroUsize,
    ) -> (Self, RequestReceiver<P, T>) {
        let (sender, receiver) = mpsc::sync_channel(capacity.get());
        (Self { sequence, sender }, RequestReceiver(receiver))
    }
    /// Rejected payloads have no handle or externally observable operation ID.
    pub fn submit(&self, payload: P) -> Result<RequestHandle<T>, BackendError> {
        self.admit(payload).map(|(handle, _)| handle)
    }
    /// The backend retains control before exposing the observer handle to a client.
    pub fn admit(&self, payload: P) -> Result<(RequestHandle<T>, Completion<T>), BackendError> {
        let mut last = self
            .sequence
            .inner
            .counter
            .0
            .try_lock()
            .map_err(lock_error)?;
        let sequence = next_sequence(*last)?;
        let completion = Completion {
            id: RequestId {
                service: self.sequence.inner.service.clone(),
                sequence,
            },
            shared: Arc::new(Shared {
                state: Mutex::new(State {
                    phase: RequestPhase::Queued,
                    result: None,
                    wakes: Vec::new(),
                    settled_without_effect: false,
                }),
                changed: Condvar::new(),
            }),
        };
        let handle = completion.handle();
        let retained = completion.clone();
        self.sender
            .try_send(AdmittedRequest {
                payload,
                completion,
            })
            .map_err(|e| match e {
                mpsc::TrySendError::Full(_) => {
                    BackendError::new(ErrorCode::QueueFull, "service admission queue is full")
                }
                mpsc::TrySendError::Disconnected(_) => {
                    BackendError::new(ErrorCode::Closed, "service admission queue is closed")
                }
            })?;
        *last = sequence;
        drop(last);
        // The request is already in the queue: the wake only ends the worker's
        // idle wait so it can drain it now instead of at the next poll tick.
        self.sequence.notified();
        Ok((handle, retained))
    }
}
impl<P, T> RequestReceiver<P, T> {
    pub fn try_recv(&self) -> Result<AdmittedRequest<P, T>, mpsc::TryRecvError> {
        self.0.try_recv()
    }
    pub fn recv_timeout(
        &self,
        timeout: Duration,
    ) -> Result<AdmittedRequest<P, T>, mpsc::RecvTimeoutError> {
        self.0.recv_timeout(timeout)
    }
}
pub(crate) fn failed() -> BackendError {
    BackendError::new(ErrorCode::WorkerFailed, "service state lock poisoned")
}

fn notify_wakes(wakes: Vec<Wake>) {
    for wake in wakes {
        // A failed observer must not change the outcome or strand other clients.
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| wake()));
    }
}

pub(crate) fn lock_error<T>(error: std::sync::TryLockError<T>) -> BackendError {
    match error {
        std::sync::TryLockError::WouldBlock => {
            BackendError::new(ErrorCode::Busy, "service state is busy")
        }
        std::sync::TryLockError::Poisoned(_) => failed(),
    }
}
