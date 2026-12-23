//! Bounded, read-only foreground identity. Process presence is not work evidence.
//! No terminal text, prompts, environment, native session files or global hooks.
use std::{
    path::Path,
    time::{Duration, Instant},
};

use octarium_api::terminal_agents::TerminalAgentObservation;
use octarium_domain::workspace::{TerminalAgentKind, WorkspaceTerminalId};
use octarium_host::{TerminalAgentAdmission, TerminalAgentReporter};
use octarium_sync::PoisonExt;
use octarium_terminal_agents::{ObservedShellAgent, ShellIntegration};

use super::Terminal;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;

const INTERVAL: Duration = Duration::from_millis(750);
const MAX_PROCESSES: usize = 256;
const MAX_ARGUMENT_BYTES: usize = 256 << 10;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Target {
    pid: u32,
    group: i32,
    started: (u64, u64),
    executable: String,
    kind: TerminalAgentKind,
}

struct Process {
    pid: u32,
    parent: u32,
    group: i32,
    started: (u64, u64),
    executable: String,
    arguments: Vec<String>,
}

/// A failed/incomplete query must not be interpreted as a confirmed departure.
enum Sample {
    Known(Option<Target>),
    Unavailable,
}

pub(super) struct Observer {
    admission: TerminalAgentAdmission,
    terminal: WorkspaceTerminalId,
    current: Option<Target>,
    next: Instant,
    native: Vec<Native>,
    active_native: Option<u32>,
}

struct Native {
    observer: ObservedShellAgent,
    reporter: Option<TerminalAgentReporter>,
    pending: Vec<TerminalAgentObservation>,
    overflow: bool,
}

impl Observer {
    pub(super) fn new(admission: TerminalAgentAdmission, terminal: WorkspaceTerminalId) -> Self {
        Self {
            admission,
            terminal,
            current: None,
            next: Instant::now(),
            native: Vec::new(),
            active_native: None,
        }
    }

    pub(super) fn poll(
        &mut self,
        terminal: &Terminal,
        shell: u32,
        group: Option<i32>,
        integration: Option<&ShellIntegration>,
    ) {
        // A stopped/background job retains its own generation and continues
        // draining native events. Resuming must not replay an old codec into a
        // newly admitted generation or stall hooks on a full socket backlog.
        self.native.retain_mut(|native| {
            if native.reporter.is_none()
                && let Ok(reporter) = self
                    .admission
                    .admit(self.terminal.clone(), native.observer.kind())
            {
                reporter.observe(TerminalAgentObservation::Started);
                native.reporter = Some(reporter);
            }
            for event in native.observer.drain() {
                if native.pending.len() < 64 {
                    native.pending.push(event);
                } else {
                    native.overflow = true;
                }
            }
            if let Some(reporter) = &native.reporter {
                for event in native.pending.drain(..) {
                    reporter.observe(if matches!(event, TerminalAgentObservation::StartFailed) {
                        TerminalAgentObservation::Lost
                    } else {
                        event
                    });
                }
                if std::mem::take(&mut native.overflow) {
                    reporter.observe(TerminalAgentObservation::Lost);
                }
            }
            let alive = native.observer.is_alive(shell);
            if !alive && let Some(reporter) = &native.reporter {
                reporter.observe(TerminalAgentObservation::Exited { code: None });
            }
            alive
        });
        if self.native.len() < 8
            && let Some(observer) =
                integration.and_then(|integration| integration.accept(shell, group))
        {
            self.native.push(Native {
                observer,
                reporter: None,
                pending: Vec::new(),
                overflow: false,
            });
        }
        let mut foreground = self
            .native
            .iter()
            .enumerate()
            .filter(|(_, native)| native.observer.is_foreground(shell, group));
        let selected = foreground.next().map(|(index, _)| index);
        let selected = selected.filter(|_| foreground.next().is_none());
        let identity = selected.map(|index| self.native[index].observer.process_id());
        if self.active_native != identity {
            if let Some(old) = terminal.agent.lock_or_recover().take()
                && self.active_native.is_none()
            {
                old.observe(TerminalAgentObservation::Exited { code: None });
            }
            self.active_native = identity;
            self.current = None;
            self.next = Instant::now();
        }
        if let Some(index) = selected {
            *terminal.agent.lock_or_recover() = self.native[index].reporter.clone();
            return;
        }
        if Instant::now() < self.next {
            return;
        }
        self.next = Instant::now() + INTERVAL;
        // Uncertain inventory cannot authenticate the old selection in a
        // different foreground group. Never display its name/work on that job.
        if self
            .current
            .as_ref()
            .is_some_and(|target| Some(target.group) != group)
        {
            if let Some(old) = terminal.agent.lock_or_recover().take() {
                old.observe(TerminalAgentObservation::Exited { code: None });
            }
            self.current = None;
        }
        let Sample::Known(target) = sample(shell, group) else {
            return;
        };
        if self.current != target {
            if let Some(old) = terminal.agent.lock_or_recover().take() {
                old.observe(TerminalAgentObservation::Exited { code: None });
            }
            self.current = target;
        }
        let Some(target) = &self.current else { return };
        let mut slot = terminal.agent.lock_or_recover();
        if slot.is_none() {
            // Retry admission on a later bounded sample if backend ingress is busy.
            if let Ok(reporter) = self.admission.admit(self.terminal.clone(), target.kind) {
                reporter.observe(TerminalAgentObservation::Started);
                // Work/turn remain Unknown and coverage Disconnected. A foreground
                // process cannot prove readiness, approval, completion or success.
                *slot = Some(reporter);
            }
        }
    }
}

impl Drop for Observer {
    fn drop(&mut self) {
        for native in &self.native {
            if let Some(reporter) = &native.reporter {
                reporter.observe(TerminalAgentObservation::Exited { code: None });
            }
        }
    }
}

fn sample(shell: u32, group: Option<i32>) -> Sample {
    let Some(group) = group.filter(|group| *group > 0) else {
        return Sample::Unavailable;
    };
    // Never inspect a foreign process group, including a recycled PGID.
    #[cfg(unix)]
    if unsafe { libc::getsid(group) } != shell as i32 {
        return Sample::Unavailable;
    }
    #[cfg(target_os = "macos")]
    let processes = macos::processes(group);
    #[cfg(target_os = "linux")]
    let processes = linux::processes(group);
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let processes: Option<Vec<Process>> = None;
    match processes {
        Some(processes) => select(group, processes),
        None => Sample::Unavailable,
    }
}

fn select(group: i32, processes: Vec<Process>) -> Sample {
    if processes.iter().any(|process| process.group != group) {
        return Sample::Unavailable;
    }
    let recognized: Vec<_> = processes
        .iter()
        .filter_map(|process| {
            identify(&process.executable, &process.arguments).map(|kind| (process, kind))
        })
        .collect();
    // A JS launcher and its native child (Codex) describe one job, not two
    // agents. Prefer the outer recognized process. Independent roots or a
    // different nested product are ambiguous rather than a guessed selection.
    let roots: Vec<_> = recognized
        .iter()
        .filter(|(process, kind)| {
            let mut parent = process.parent;
            for _ in 0..MAX_PROCESSES {
                if recognized
                    .iter()
                    .any(|(other, other_kind)| other.pid == parent && other_kind == kind)
                {
                    return false;
                }
                let Some(ancestor) = processes.iter().find(|other| other.pid == parent) else {
                    break;
                };
                parent = ancestor.parent;
            }
            true
        })
        .collect();
    match roots.as_slice() {
        [] => Sample::Known(None),
        [(process, kind)] => Sample::Known(Some(Target {
            pid: process.pid,
            group,
            started: process.started,
            executable: process.executable.clone(),
            kind: *kind,
        })),
        _ => Sample::Unavailable,
    }
}

fn binary(path: &str) -> &str {
    Path::new(path)
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("")
}

fn identify(executable: &str, arguments: &[String]) -> Option<TerminalAgentKind> {
    use octarium_terminal_agents::kind_for_program;
    match binary(executable) {
        "node" | "nodejs" | "bun" => {
            // Only the script entry is inspected. Never search user arguments
            // (a prompt can contain any product name or path).
            let entry = arguments.get(1)?;
            if entry.starts_with('-') {
                return None;
            }
            // Recognize npm's explicit .bin entry without touching the filesystem:
            // resolving a process-controlled path could block this PTY worker on
            // an automount/network filesystem. Identity is not authenticity.
            let script = entry.as_str();
            if Path::new(script)
                .parent()
                .is_some_and(|parent| parent.ends_with("node_modules/.bin"))
            {
                return kind_for_program(binary(script));
            }
            if script.ends_with("/@anthropic-ai/claude-code/cli.js") {
                Some(TerminalAgentKind::ClaudeCode)
            } else if script.ends_with("/@openai/codex/bin/codex.js") {
                Some(TerminalAgentKind::Codex)
            } else if (script.contains("/@earendil-works/pi-coding-agent/")
                || script.contains("/@mariozechner/pi-coding-agent/"))
                && (script.ends_with("/dist/bundle/cli.js") || script.ends_with("/dist/cli.js"))
            {
                Some(TerminalAgentKind::Pi)
            } else {
                None
            }
        }
        program => kind_for_program(program),
    }
}

#[cfg(test)]
mod tests;
