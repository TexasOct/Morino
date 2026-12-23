//! Shared Tokio runtime for client background async tasks and blocking work.
//!
//! The host can install its ambient Tokio handle before starting workers.
//! Standalone callers lazily fall back to a process-local runtime.

use std::{future::Future, sync::OnceLock, time::Duration};

use tokio::{
    runtime::{Builder, Handle, Runtime},
    task::JoinHandle,
    time::error::Elapsed,
};

struct SharedRuntime {
    handle: OnceLock<Handle>,
    fallback: OnceLock<Runtime>,
}

impl SharedRuntime {
    const fn new() -> Self {
        Self {
            handle: OnceLock::new(),
            fallback: OnceLock::new(),
        }
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    fn is_initialized(&self) -> bool {
        self.handle.get().is_some()
    }

    #[cfg(any(any(target_os = "macos", target_os = "ios"), test))]
    fn install(&self, handle: Handle) -> bool {
        self.handle.set(handle).is_ok()
    }

    fn get_or_init(&self) -> &Handle {
        self.handle.get_or_init(|| {
            self.fallback
                .get_or_init(|| {
                    Builder::new_multi_thread()
                        .worker_threads(1)
                        .thread_name("octarium-async")
                        .enable_all()
                        .build()
                        .expect("octarium-client shared tokio runtime")
                })
                .handle()
                .clone()
        })
    }
}

static RUNTIME: SharedRuntime = SharedRuntime::new();

// A single shared reactor keeps control-lane reads independent of host work
// and synchronous client adapters, without dedicating a thread to each lane.
pub fn io_runtime() -> &'static Handle {
    static IO: OnceLock<Runtime> = OnceLock::new();
    IO.get_or_init(|| {
        Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("octarium-client-io")
            .enable_all()
            .build()
            .expect("client socket runtime")
    })
    .handle()
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
pub fn is_initialized() -> bool {
    RUNTIME.is_initialized()
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
pub fn install_shared_handle(handle: Handle) -> bool {
    RUNTIME.install(handle)
}

pub fn runtime() -> &'static Handle {
    RUNTIME.get_or_init()
}

pub fn spawn<F>(future: F) -> JoinHandle<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    runtime().spawn(future)
}

pub fn spawn_blocking<F, R>(f: F) -> JoinHandle<R>
where
    F: FnOnce() -> R + Send + 'static,
    R: Send + 'static,
{
    runtime().spawn_blocking(f)
}

pub fn spawn_with_timeout<F>(timeout: Duration, future: F) -> JoinHandle<Result<F::Output, Elapsed>>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    runtime().spawn(async move { tokio::time::timeout(timeout, future).await })
}

pub fn block_on<F: Future>(future: F) -> F::Output {
    if Handle::try_current().is_ok() {
        tokio::task::block_in_place(|| runtime().block_on(future))
    } else {
        runtime().block_on(future)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_runtime_adopts_installed_handle_without_creating_fallback() {
        let external = Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("test-external-runtime")
            .enable_all()
            .build()
            .unwrap();
        let slot = SharedRuntime::new();
        assert!(slot.install(external.handle().clone()));
        assert_eq!(slot.get_or_init().id(), external.handle().id());
        assert!(slot.fallback.get().is_none());
    }

    #[test]
    fn shared_runtime_falls_back_lazily_when_uninstalled() {
        let slot = SharedRuntime::new();
        let handle = slot.get_or_init();
        assert!(slot.fallback.get().is_some());

        let external = Builder::new_current_thread().build().unwrap();
        assert!(!slot.install(external.handle().clone()));
        assert_eq!(slot.get_or_init().id(), handle.id());
    }
}
