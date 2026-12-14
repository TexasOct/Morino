//! Cooperative background task scheduling for the client runtime kernel.

use std::{
    future::Future,
    pin::Pin,
    sync::Arc,
    task::{Wake, Waker},
    time::Duration,
};

use tokio::{sync::Notify, task::JoinHandle};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TaskKey {
    pub owner: &'static str,
    pub id: u64,
}

impl TaskKey {
    pub const fn new(owner: &'static str, id: u64) -> Self {
        Self { owner, id }
    }
}

/// Task operations available to a plugin while the worker polls it.
pub trait FeatureTasks: Send + Sync {
    fn spawn_boxed(
        &mut self,
        key: TaskKey,
        future: Pin<Box<dyn Future<Output = ()> + Send + 'static>>,
    );

    fn cancel_owner(&mut self, owner: &'static str);

    fn waker(&self) -> &Waker;
}

impl dyn FeatureTasks + '_ {
    pub fn spawn(&mut self, key: TaskKey, future: impl Future<Output = ()> + Send + 'static) {
        self.spawn_boxed(key, Box::pin(future));
    }
}

pub async fn sleep(duration: Duration) {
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
pub enum TaskGroup {
    Prewarm,
    Select(u64),
}

impl TaskGroup {
    pub const fn key(self) -> TaskKey {
        match self {
            Self::Prewarm => TaskKey::new("workspace:prewarm", 0),
            Self::Select(request) => TaskKey::new("workspace:select", request),
        }
    }
}

pub struct TaskRunner {
    notify: Arc<Notify>,
    waker: Waker,
    handles: Vec<(TaskKey, JoinHandle<()>)>,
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
    pub fn new(notify: Arc<Notify>) -> Self {
        let waker = Waker::from(Arc::new(NotifyWaker(notify.clone())));
        Self {
            notify,
            waker,
            handles: Vec::new(),
        }
    }

    pub fn waker(&self) -> &Waker {
        &self.waker
    }

    pub fn spawn(&mut self, key: TaskKey, future: impl Future<Output = ()> + Send + 'static) {
        self.handles.retain(|(_, handle)| !handle.is_finished());
        let notify = self.notify.clone();
        let handle = tokio::spawn(async move {
            future.await;
            notify.notify_one();
        });
        self.handles.push((key, handle));
    }

    pub fn cancel_where(&mut self, mut predicate: impl FnMut(TaskKey) -> bool) {
        self.handles.retain(|(key, handle)| {
            if predicate(*key) {
                handle.abort();
                false
            } else {
                !handle.is_finished()
            }
        });
    }

    pub fn cancel_owner(&mut self, owner: &'static str) {
        self.cancel_where(|key| key.owner == owner);
    }

    pub fn spawn_group(
        &mut self,
        group: TaskGroup,
        future: impl Future<Output = ()> + Send + 'static,
    ) {
        self.spawn(group.key(), future);
    }

    pub fn cancel_groups(&mut self, mut predicate: impl FnMut(TaskGroup) -> bool) {
        self.cancel_where(|key| match key.owner {
            "workspace:prewarm" => predicate(TaskGroup::Prewarm),
            "workspace:select" => predicate(TaskGroup::Select(key.id)),
            _ => false,
        });
    }

    pub async fn wait_tick(&self, interval: Duration) {
        tokio::select! {
            _ = self.notify.notified() => {}
            _ = tokio::time::sleep(interval) => {}
        }
    }
}

impl FeatureTasks for TaskRunner {
    fn spawn_boxed(
        &mut self,
        key: TaskKey,
        future: Pin<Box<dyn Future<Output = ()> + Send + 'static>>,
    ) {
        self.spawn(key, future);
    }

    fn cancel_owner(&mut self, owner: &'static str) {
        self.cancel_owner(owner);
    }

    fn waker(&self) -> &Waker {
        self.waker()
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

            let key = TaskKey::new("workspace:select", 1);
            let a_flag = a_done.clone();
            runner.spawn(key, async move {
                sleep(Duration::from_millis(5)).await;
                a_flag.store(true, Ordering::Relaxed);
            });
            let b_flag = b_done.clone();
            runner.spawn(key, async move {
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
            let key = TaskKey::new("workspace:select", 1);
            runner.spawn(key, async move {
                sleep(Duration::from_millis(50)).await;
                flag.store(true, Ordering::Relaxed);
            });
            runner.cancel_where(|current| current == key);
            tokio::task::yield_now().await;
            assert!(runner.handles.is_empty());
            assert!(!ran.load(Ordering::Relaxed));
        });
    }

    #[test]
    fn dropping_the_owner_aborts_background_tasks() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        rt.block_on(async {
            let ran = Arc::new(AtomicBool::new(false));
            {
                let mut runner = TaskRunner::default();
                let flag = ran.clone();
                runner.spawn(TaskKey::new("workspace:select", 1), async move {
                    sleep(Duration::from_millis(50)).await;
                    flag.store(true, Ordering::Relaxed);
                });
                // Dropping the owner is the only cancellation here.
            }
            sleep(Duration::from_millis(100)).await;
            assert!(!ran.load(Ordering::Relaxed), "drop aborts the spawned task");
        });
    }

    #[test]
    fn cancelling_owner_aborts_only_matching_owner_tasks() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        rt.block_on(async {
            let mut runner = TaskRunner::default();
            let tasks: &mut dyn FeatureTasks = &mut runner;
            let owned_ran = Arc::new(AtomicBool::new(false));
            let other_done = Arc::new(AtomicBool::new(false));

            let owned_flag = owned_ran.clone();
            tasks.spawn(TaskKey::new("git:summary", 1), async move {
                sleep(Duration::from_millis(50)).await;
                owned_flag.store(true, Ordering::Relaxed);
            });
            let other_flag = other_done.clone();
            tasks.spawn(TaskKey::new("files:tree", 2), async move {
                sleep(Duration::from_millis(5)).await;
                other_flag.store(true, Ordering::Relaxed);
            });

            tasks.cancel_owner("git:summary");
            let deadline = Instant::now() + Duration::from_secs(1);
            while !other_done.load(Ordering::Relaxed) {
                runner.wait_tick(Duration::from_millis(20)).await;
                assert!(Instant::now() < deadline);
            }
            assert!(!owned_ran.load(Ordering::Relaxed));
        });
    }
}
