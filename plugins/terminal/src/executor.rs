//! Terminal orchestration shares the UI background runtime; standalone callers use one worker.
use std::sync::OnceLock;

use tokio::runtime::{Builder, Handle, Runtime};

static SHARED: OnceLock<Handle> = OnceLock::new();
static FALLBACK: OnceLock<Runtime> = OnceLock::new();

pub fn install_background_runtime(handle: Handle) {
    let _ = SHARED.set(handle);
}

pub(crate) fn runtime() -> &'static Handle {
    SHARED.get_or_init(|| {
        FALLBACK
            .get_or_init(|| {
                Builder::new_multi_thread()
                    .worker_threads(1)
                    .enable_time()
                    .thread_name("octarium-terminal-tasks")
                    .build()
                    .expect("terminal background runtime")
            })
            .handle()
            .clone()
    })
}
