//! Commands applied to the running runtime.
//!
//! Admission is decided by the caller; this module only dispatches an accepted
//! command to the runtime it already holds, in arrival order.

use super::{Command, TerminalReceiptKind, Worker, operation::Completion, runtime::Runtime};

impl Worker {
    pub(super) fn handle(&mut self, command: Command) {
        match command {
            Command::Launch {
                request,
                scope,
                opener,
                initial_size,
            } => self.start(
                TerminalReceiptKind::Launch,
                request,
                scope,
                opener,
                None,
                initial_size,
            ),
            Command::Attach {
                request,
                scope,
                opener,
                terminal,
            } => self.start(
                TerminalReceiptKind::Attach,
                request,
                scope,
                opener,
                Some(terminal),
                crate::runtime::TerminalSize::default(),
            ),
            Command::Write {
                generation,
                bytes,
                applied,
            } => self.with_runtime(generation, applied, |runtime, applied| {
                runtime.write_applied(bytes, applied)
            }),
            Command::Resize {
                generation,
                size,
                applied,
            } => self.with_runtime(generation, applied, |runtime, applied| {
                runtime.resize_applied(size, applied)
            }),
            Command::Focus {
                generation,
                size,
                applied,
            } => self.with_runtime(generation, applied, |runtime, applied| {
                runtime.focus_applied(size, applied)
            }),
            Command::Select {
                generation,
                start,
                end,
                block,
                applied,
            } => self.with_runtime(generation, applied, |runtime, applied| {
                runtime.select(start, end, block);
                applied.finish(Ok(()));
            }),
            Command::Clear {
                generation,
                applied,
            } => {
                self.with_runtime(generation, applied, Runtime::clear_applied);
            }
            Command::Scroll {
                generation,
                delta,
                applied,
            } => self.with_runtime(generation, applied, |runtime, applied| {
                runtime.scroll(delta);
                applied.finish(Ok(()));
            }),
            Command::Close {
                request,
                generation,
            } => self.close(request, generation),
            Command::Snapshot => {
                if let Some(runtime) = &self.runtime {
                    runtime.wake_observation();
                }
            }
            Command::Dispose => {}
        }
    }

    /// Apply one admitted input against the runtime and report the real outcome
    /// back to its owner. A stale source, a missing runtime or a full runtime
    /// input queue is an original-operation failure, never a silent enqueue.
    fn with_runtime(
        &mut self,
        generation: u64,
        applied: Completion,
        apply: impl FnOnce(&Runtime, Completion),
    ) {
        if generation != self.generation_value {
            applied.finish(Err("Terminal input belongs to another observation".into()));
        } else if let Some(runtime) = &self.runtime {
            apply(runtime, applied);
        } else {
            applied.finish(Err("Terminal observation is not running".into()));
        }
    }
}
