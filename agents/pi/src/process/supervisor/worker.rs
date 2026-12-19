#[cfg(any(not(unix), test))]
use std::{
    io,
    process::ExitStatus,
    sync::mpsc::{Receiver, RecvTimeoutError},
    thread,
    time::Instant,
};
use std::{process::Child, time::Duration};

use super::{GRACEFUL_STOP_TIMEOUT, MAX_KILL_AFTER, WORKER_POLL_INTERVAL};

/// Control messages from the supervisor to one runtime's process worker.
#[derive(Debug)]
pub(super) enum ProcessControl {
    /// Command input is closing; kill the child if it outlives this grace period.
    Stop { kill_after: Duration },
    /// Kill the child immediately.
    Kill,
}

/// How the worker observed a confirmed, reaped process exit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ExitReport {
    Exited { code: Option<i32> },
    Killed { code: Option<i32> },
}

impl ExitReport {
    pub(super) fn code(self) -> Option<i32> {
        match self {
            Self::Exited { code } | Self::Killed { code } => code,
        }
    }
}

#[cfg(any(not(unix), test))]
pub(super) trait ProcessObservation {
    fn try_wait(&mut self) -> io::Result<Option<ExitStatus>>;
    fn kill(&mut self) -> io::Result<()>;
}

#[cfg(any(not(unix), test))]
impl ProcessObservation for Child {
    fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        Child::try_wait(self)
    }

    fn kill(&mut self) -> io::Result<()> {
        Child::kill(self)
    }
}

/// Own the child process: detect exit, honor a graceful stop, and force a kill
/// once the graceful window lapses.
#[cfg(any(not(unix), test))]
pub(super) fn run_process_worker(
    child: &mut impl ProcessObservation,
    control_rx: &Receiver<ProcessControl>,
) -> ExitReport {
    let mut graceful_deadline: Option<Instant> = None;
    let mut control_disconnected = false;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                return ExitReport::Exited {
                    code: status.code(),
                };
            }
            Ok(None) => {}
            Err(_) => {
                // Observation failed, not exit. Keep the child owned and retry
                // termination; never report an unconfirmed successful exit.
                return kill_now(child);
            }
        }

        if graceful_deadline.is_some_and(|deadline| Instant::now() >= deadline) {
            return kill_now(child);
        }

        let wait = if control_disconnected {
            WORKER_POLL_INTERVAL
        } else {
            graceful_deadline
                .map(|deadline| {
                    deadline
                        .saturating_duration_since(Instant::now())
                        .min(WORKER_POLL_INTERVAL)
                })
                .unwrap_or(WORKER_POLL_INTERVAL)
        };

        match control_rx.recv_timeout(wait) {
            Ok(ProcessControl::Stop { kill_after }) => {
                graceful_deadline = Some(Instant::now() + kill_after.min(MAX_KILL_AFTER));
            }
            Ok(ProcessControl::Kill) => return kill_now(child),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                // The supervisor is gone and never asked for a stop, but a
                // dropped runtime still must not leak a child process.
                control_disconnected = true;
                graceful_deadline.get_or_insert_with(|| Instant::now() + GRACEFUL_STOP_TIMEOUT);
            }
        }
    }
}

#[cfg(any(not(unix), test))]
fn kill_now(child: &mut impl ProcessObservation) -> ExitReport {
    loop {
        // A failed kill can mean the child just exited, or an OS error. Only
        // try_wait confirms exit; do not block indefinitely in child.wait().
        let _ = child.kill();
        match child.try_wait() {
            Ok(Some(status)) => {
                return ExitReport::Killed {
                    code: status.code(),
                };
            }
            Ok(None) | Err(_) => thread::sleep(WORKER_POLL_INTERVAL),
        }
    }
}

#[cfg(unix)]
pub(super) enum ProcessBacking {
    Local(Child),
    Supervised(std::sync::Arc<dyn octarium_agent_protocol::process_host::HostedProcess>),
}

#[cfg(unix)]
pub(super) async fn run_process_worker_async(
    backing: ProcessBacking,
    mut control_rx: tokio::sync::mpsc::UnboundedReceiver<ProcessControl>,
) -> ExitReport {
    use tokio::signal::unix::{Signal, SignalKind, signal};

    match backing {
        ProcessBacking::Local(mut child) => {
            let mut sigchld: Option<Signal> = signal(SignalKind::child()).ok();
            let mut graceful_deadline: Option<tokio::time::Instant> = None;
            let mut control_disconnected = false;
            loop {
                match child.try_wait() {
                    Ok(Some(status)) => {
                        return ExitReport::Exited {
                            code: status.code(),
                        };
                    }
                    Ok(None) => {}
                    Err(_) => {
                        return kill_now_async(&mut child, sigchld.as_mut()).await;
                    }
                }

                if graceful_deadline
                    .is_some_and(|deadline| tokio::time::Instant::now() >= deadline)
                {
                    return kill_now_async(&mut child, sigchld.as_mut()).await;
                }

                tokio::select! {
                    ctrl = control_rx.recv(), if !control_disconnected => match ctrl {
                        Some(ProcessControl::Stop { kill_after }) => {
                            graceful_deadline = Some(
                                tokio::time::Instant::now() + kill_after.min(MAX_KILL_AFTER),
                            );
                        }
                        Some(ProcessControl::Kill) => {
                            return kill_now_async(&mut child, sigchld.as_mut()).await;
                        }
                        None => {
                            control_disconnected = true;
                            graceful_deadline.get_or_insert_with(|| {
                                tokio::time::Instant::now() + GRACEFUL_STOP_TIMEOUT
                            });
                        }
                    },
                    _ = wait_child_signal(sigchld.as_mut()) => {}
                    _ = async {
                        if let Some(deadline) = graceful_deadline {
                            tokio::time::sleep_until(deadline).await;
                        } else {
                            std::future::pending::<()>().await;
                        }
                    }, if graceful_deadline.is_some() => {}
                }
            }
        }
        ProcessBacking::Supervised(hosted) => {
            let mut graceful_deadline: Option<tokio::time::Instant> = None;
            let mut control_disconnected = false;
            loop {
                if hosted.is_handoff() {
                    return ExitReport::Exited { code: Some(0) };
                }
                if let Some(code) = hosted.try_exit_code() {
                    return ExitReport::Exited { code };
                }
                if graceful_deadline
                    .is_some_and(|deadline| tokio::time::Instant::now() >= deadline)
                {
                    let hosted = std::sync::Arc::clone(&hosted);
                    let code = tokio::task::spawn_blocking(move || hosted.close(200))
                        .await
                        .ok()
                        .flatten();
                    return ExitReport::Killed { code };
                }

                tokio::select! {
                    ctrl = control_rx.recv(), if !control_disconnected => match ctrl {
                        Some(ProcessControl::Stop { kill_after }) => {
                            graceful_deadline = Some(
                                tokio::time::Instant::now() + kill_after.min(MAX_KILL_AFTER),
                            );
                        }
                        Some(ProcessControl::Kill) => {
                            if hosted.is_handoff() {
                                return ExitReport::Exited { code: Some(0) };
                            }
                            let hosted = std::sync::Arc::clone(&hosted);
                            let code = tokio::task::spawn_blocking(move || hosted.close(100))
                                .await
                                .ok()
                                .flatten();
                            return ExitReport::Killed { code };
                        }
                        None => {
                            control_disconnected = true;
                            graceful_deadline.get_or_insert_with(|| {
                                tokio::time::Instant::now() + GRACEFUL_STOP_TIMEOUT
                            });
                        }
                    },
                    _ = tokio::time::sleep(WORKER_POLL_INTERVAL) => {}
                    _ = async {
                        if let Some(deadline) = graceful_deadline {
                            tokio::time::sleep_until(deadline).await;
                        } else {
                            std::future::pending::<()>().await;
                        }
                    }, if graceful_deadline.is_some() => {}
                }
            }
        }
    }
}

#[cfg(unix)]
async fn wait_child_signal(sigchld: Option<&mut tokio::signal::unix::Signal>) {
    match sigchld {
        Some(signal) => {
            let _ = signal.recv().await;
        }
        None => tokio::time::sleep(WORKER_POLL_INTERVAL).await,
    }
}

#[cfg(unix)]
async fn kill_now_async(
    child: &mut Child,
    mut sigchld: Option<&mut tokio::signal::unix::Signal>,
) -> ExitReport {
    loop {
        let _ = child.kill();
        match child.try_wait() {
            Ok(Some(status)) => {
                return ExitReport::Killed {
                    code: status.code(),
                };
            }
            Ok(None) | Err(_) => {
                tokio::select! {
                    _ = wait_child_signal(sigchld.as_deref_mut()) => {}
                    _ = tokio::time::sleep(WORKER_POLL_INTERVAL) => {}
                }
            }
        }
    }
}
