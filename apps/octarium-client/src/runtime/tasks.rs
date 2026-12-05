//! Cooperative background task scheduling for the client worker.

use std::{
    future::Future,
    sync::Arc,
    task::{Wake, Waker},
    time::Duration,
};

use tokio::{sync::Notify, task::JoinHandle};

pub(crate) async fn sleep(duration: Duration) {
    if !duration.is_zero() {
        tokio::time::sleep(duration).await;
    }
}

struct NotifyWaker(Arc<Notify>);

impl Wake for NotifyWaker {
    fn wake(self: Arc<Self>) {
        self.0.notify_one();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        self.0.notify_one();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::runtime) enum TaskGroup {
    Prewarm,
    Select(u64),
    WorkspaceGit,
}

pub(in crate::runtime) struct TaskRunner {
    notify: Arc<Notify>,
    waker: Waker,
    handles: Vec<(TaskGroup, JoinHandle<()>)>,
}

impl Default for TaskRunner {
    fn default() -> Self {
        Self::new(Arc::new(Notify::new()))
    }
}

impl Drop for TaskRunner {
    fn drop(&mut self) {
        for (_, handle) in self.handles.drain(..) {
            handle.abort();
        }
    }
}

impl TaskRunner {
    pub(in crate::runtime) fn new(notify: Arc<Notify>) -> Self {
        let waker = Waker::from(Arc::new(NotifyWaker(notify.clone())));
        Self {
            notify,
            waker,
            handles: Vec::new(),
        }
    }

    pub(in crate::runtime) fn waker(&self) -> &Waker {
        &self.waker
    }

    pub(in crate::runtime) fn spawn(
        &mut self,
        group: TaskGroup,
        future: impl Future<Output = ()> + Send + 'static,
    ) {
        self.handles.retain(|(_, handle)| !handle.is_finished());
        let notify = self.notify.clone();
        let handle = tokio::spawn(async move {
            future.await;
            notify.notify_one();
        });
        self.handles.push((group, handle));
    }

    pub(in crate::runtime) fn cancel_where(
        &mut self,
        mut predicate: impl FnMut(TaskGroup) -> bool,
    ) {
        self.handles.retain(|(group, handle)| {
            if predicate(*group) {
                handle.abort();
                false
            } else {
                !handle.is_finished()
            }
        });
    }

    pub(in crate::runtime) async fn wait_tick(&self, interval: Duration) {
        tokio::select! {
            _ = self.notify.notified() => {}
            _ = tokio::time::sleep(interval) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        sync::atomic::{AtomicBool, Ordering},
        time::Instant,
    };

    use super::*;

    #[test]
    fn concurrent_tasks_progress_on_single_thread_tokio_runtime() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        rt.block_on(async {
            let mut runner = TaskRunner::default();
            let a_done = Arc::new(AtomicBool::new(false));
            let b_done = Arc::new(AtomicBool::new(false));

            let a_flag = a_done.clone();
            runner.spawn(TaskGroup::Select(1), async move {
                sleep(Duration::from_millis(5)).await;
                a_flag.store(true, Ordering::Relaxed);
            });
            let b_flag = b_done.clone();
            runner.spawn(TaskGroup::Select(1), async move {
                sleep(Duration::from_millis(5)).await;
                b_flag.store(true, Ordering::Relaxed);
            });

            let deadline = Instant::now() + Duration::from_secs(1);
            while !(a_done.load(Ordering::Relaxed) && b_done.load(Ordering::Relaxed)) {
                runner.wait_tick(Duration::from_millis(20)).await;
                assert!(Instant::now() < deadline);
            }
        });
    }

    #[test]
    fn cancelling_group_aborts_pending_tasks() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        rt.block_on(async {
            let mut runner = TaskRunner::default();
            let ran = Arc::new(AtomicBool::new(false));
            let flag = ran.clone();
            runner.spawn(TaskGroup::Select(1), async move {
                sleep(Duration::from_millis(50)).await;
                flag.store(true, Ordering::Relaxed);
            });
            runner.cancel_where(|group| group == TaskGroup::Select(1));
            tokio::task::yield_now().await;
            assert!(runner.handles.is_empty());
            assert!(!ran.load(Ordering::Relaxed));
        });
    }
}
