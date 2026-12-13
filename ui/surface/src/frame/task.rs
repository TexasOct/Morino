//! The UI-thread task protocol and asynchronous receipts.
//!
//! A task is cross-frame work the frame polls once per frame: an editor
//! activation, a file open, a focus handoff. It is not a future and never runs
//! on the UI thread's stack. Every [`CloseJob`] is a task through the blanket
//! implementation below.

use std::{any::Any, cell::RefCell, rc::Rc};

use nsh_core::prelude::{ReadSignal, Signal, SignalEquals, signal_with};
use octarium_i18n::message::UiText;

use crate::frame::close::{CloseJob, CloseProgress};

/// Where in a frame a poll runs.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FramePhase {
    /// Before the frame takes its snapshot.
    Pre,
    /// While the snapshot is taken.
    Snapshot,
    /// Before the accepted model is published.
    PublishBefore,
    /// After the accepted model is published.
    PublishAfter,
    /// After publication, while the frame is polled.
    Poll,
    /// The frame is being released.
    Cleanup,
}

/// What one task poll may use.
pub struct TaskCx<'a> {
    pub phase: FramePhase,
    /// Whether the owner that started the task has gone or cancelled it.
    pub cancelled: &'a dyn Fn() -> bool,
}

impl TaskCx<'_> {
    pub fn is_cancelled(&self) -> bool {
        (self.cancelled)()
    }
}

/// One poll's outcome. A poll yields at most one result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TaskPoll<T> {
    Pending,
    Ready(T),
    Cancelled,
}

/// Cross-frame work the UI thread polls once per frame.
pub trait Task: 'static {
    type Output;

    fn poll(&self, cx: &TaskCx<'_>) -> TaskPoll<Self::Output>;

    /// Release whatever the task holds. Called on owner teardown and on
    /// cancellation.
    fn cancel(&self) {}
}

/// Every close job is a task whose output is its progress.
impl<T: CloseJob> Task for T {
    type Output = CloseProgress;

    fn poll(&self, _cx: &TaskCx<'_>) -> TaskPoll<Self::Output> {
        match CloseJob::poll(self) {
            CloseProgress::Pending => TaskPoll::Pending,
            next => TaskPoll::Ready(next),
        }
    }
}

/// One accepted asynchronous command's result and cancel handle.
pub struct Receipt<T> {
    pub id: u64,
    pub result: ReadSignal<Option<Result<T, UiText>>>,
    pub cancel: Rc<dyn Fn()>,
}

impl<T> Receipt<T> {
    /// A receipt whose result a producer writes and a consumer reads.
    pub fn channel(id: u64, cancel: Rc<dyn Fn()>) -> (Self, Signal<Option<Result<T, UiText>>>)
    where
        T: 'static,
    {
        let value = signal_with(None::<Result<T, UiText>>, SignalEquals::Never);
        let result = value.read_only();
        (Self { id, result, cancel }, value)
    }
}

/// Tasks one owner queued, polled once per frame.
pub struct TaskQueue<T: 'static> {
    tasks: RefCell<Vec<Box<dyn Task<Output = T>>>>,
}

impl<T: 'static> Default for TaskQueue<T> {
    fn default() -> Self {
        Self {
            tasks: RefCell::default(),
        }
    }
}

impl<T: 'static> TaskQueue<T> {
    pub fn push(&self, task: impl Task<Output = T> + 'static) {
        self.tasks.borrow_mut().push(Box::new(task));
    }

    /// Poll every task exactly once and collect this frame's results.
    ///
    /// Finished and cancelled tasks leave the queue; nothing polls twice.
    pub fn poll(&self, cx: &TaskCx<'_>) -> Vec<T> {
        let mut tasks = self.tasks.borrow_mut();
        let mut results = Vec::new();
        let mut index = 0;
        while index < tasks.len() {
            match tasks[index].poll(cx) {
                TaskPoll::Pending => index += 1,
                TaskPoll::Ready(result) => {
                    results.push(result);
                    tasks.remove(index);
                }
                TaskPoll::Cancelled => {
                    tasks.remove(index);
                }
            }
        }
        results
    }

    /// Cancel and drop every queued task.
    pub fn cancel_all(&self) {
        for task in self.tasks.borrow_mut().drain(..) {
            task.cancel();
        }
    }

    pub fn is_empty(&self) -> bool {
        self.tasks.borrow().is_empty()
    }
}

impl<T: 'static> Drop for TaskQueue<T> {
    fn drop(&mut self) {
        for task in self.tasks.get_mut().drain(..) {
            task.cancel();
        }
    }
}

/// Type-erased task storage, for queues that mix outputs.
pub type BoxedTask = Box<dyn Task<Output = ()>>;

/// Erase a task whose result is settled elsewhere.
pub fn erase<T: 'static>(
    task: impl Task<Output = T> + 'static,
    settle: impl Fn(T) + 'static,
) -> BoxedTask {
    struct Erased<S, F> {
        task: S,
        settle: F,
    }
    impl<S, F> Task for Erased<S, F>
    where
        S: Task,
        S::Output: 'static,
        F: Fn(S::Output) + 'static,
    {
        type Output = ();
        fn poll(&self, cx: &TaskCx<'_>) -> TaskPoll<()> {
            match self.task.poll(cx) {
                TaskPoll::Pending => TaskPoll::Pending,
                TaskPoll::Ready(result) => {
                    (self.settle)(result);
                    TaskPoll::Ready(())
                }
                TaskPoll::Cancelled => TaskPoll::Cancelled,
            }
        }
        fn cancel(&self) {
            self.task.cancel();
        }
    }
    Box::new(Erased { task, settle })
}

/// Downcast helper for pending values handed through [`TaskPoll`] payloads.
pub fn downcast<T: Any>(pending: &dyn Any) -> Option<&T> {
    pending.downcast_ref::<T>()
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    struct Counted {
        polls: Rc<Cell<usize>>,
        ready_at: usize,
        cancelled: Rc<Cell<bool>>,
    }

    impl Task for Counted {
        type Output = usize;
        fn poll(&self, cx: &TaskCx<'_>) -> TaskPoll<usize> {
            self.polls.set(self.polls.get() + 1);
            if cx.is_cancelled() {
                return TaskPoll::Cancelled;
            }
            if self.polls.get() >= self.ready_at {
                TaskPoll::Ready(self.polls.get())
            } else {
                TaskPoll::Pending
            }
        }
        fn cancel(&self) {
            self.cancelled.set(true);
        }
    }

    fn cx(cancelled: &'static dyn Fn() -> bool) -> TaskCx<'static> {
        TaskCx {
            phase: FramePhase::Poll,
            cancelled,
        }
    }

    fn never() -> bool {
        false
    }

    fn always() -> bool {
        true
    }

    #[test]
    fn one_poll_per_task_per_frame_and_one_result() {
        let runtime = nsh_core::element::reactive::Runtime::default();
        let _entered = runtime.enter();
        let polls = Rc::new(Cell::new(0));
        let queue = TaskQueue::default();
        queue.push(Counted {
            polls: polls.clone(),
            ready_at: 2,
            cancelled: Rc::default(),
        });
        let never = &never as &'static dyn Fn() -> bool;
        assert!(queue.poll(&cx(never)).is_empty());
        assert_eq!(polls.get(), 1, "one poll per frame");
        assert_eq!(queue.poll(&cx(never)), vec![2]);
        assert_eq!(polls.get(), 2);
        assert!(queue.is_empty());
    }

    #[test]
    fn cancelled_tasks_leave_the_queue() {
        let runtime = nsh_core::element::reactive::Runtime::default();
        let _entered = runtime.enter();
        let cancelled = Rc::new(Cell::new(false));
        let queue = TaskQueue::default();
        queue.push(Counted {
            polls: Rc::default(),
            ready_at: usize::MAX,
            cancelled: cancelled.clone(),
        });
        let yes = &always as &'static dyn Fn() -> bool;
        assert!(queue.poll(&cx(yes)).is_empty());
        assert!(queue.is_empty());
    }

    #[test]
    fn dropping_the_queue_cancels_its_tasks() {
        let runtime = nsh_core::element::reactive::Runtime::default();
        let _entered = runtime.enter();
        let cancelled = Rc::new(Cell::new(false));
        {
            let queue = TaskQueue::default();
            queue.push(Counted {
                polls: Rc::default(),
                ready_at: usize::MAX,
                cancelled: cancelled.clone(),
            });
        }
        assert!(cancelled.get());
    }
}
