//! Terminal runtime double shared by this crate's unit-test modules.
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Instant,
};

use alacritty_terminal::{
    Term,
    event::{Event, EventListener},
    term::Config,
    vte::ansi::Rgb,
};
use octarium_sync::PoisonExt;

use crate::runtime::{TerminalRuntime, TerminalSize};

pub struct Events;
impl EventListener for Events {
    fn send_event(&self, _: Event) {}
}
pub struct Fixture {
    term: Mutex<Term<Events>>,
    closing: AtomicBool,
    exited: AtomicBool,
    reaped: AtomicBool,
    requests: AtomicUsize,
    changed: AtomicBool,
    term_time: std::sync::atomic::AtomicU64,
    shutdown_deadlines: Mutex<Vec<Instant>>,
    shutdown_failure: Mutex<Option<String>>,
    writes: Mutex<Vec<Vec<u8>>>,
    agent: Mutex<Option<Arc<octarium_api::terminal_agents::TerminalAgentSnapshot>>>,
}
impl Default for Fixture {
    fn default() -> Self {
        Self::new()
    }
}

impl Fixture {
    pub fn new() -> Self {
        Self {
            term: Mutex::new(Term::new(
                Config::default(),
                &TerminalSize::default(),
                Events,
            )),
            closing: AtomicBool::new(false),
            exited: AtomicBool::new(false),
            reaped: AtomicBool::new(false),
            requests: AtomicUsize::new(0),
            changed: AtomicBool::new(false),
            term_time: std::sync::atomic::AtomicU64::new(0),
            shutdown_deadlines: Mutex::new(Vec::new()),
            shutdown_failure: Mutex::new(None),
            writes: Mutex::new(Vec::new()),
            agent: Mutex::new(None),
        }
    }
    pub fn reap(&self) {
        self.reaped.store(true, Ordering::SeqCst);
    }
    pub fn mark_exited(&self) {
        self.exited.store(true, Ordering::SeqCst);
    }
    pub fn closing(&self) -> bool {
        self.closing.load(Ordering::SeqCst)
    }
    pub fn requests(&self) -> usize {
        self.requests.load(Ordering::SeqCst)
    }
    pub fn take_term_time(&self) -> std::time::Duration {
        std::time::Duration::from_nanos(self.term_time.swap(0, Ordering::SeqCst))
    }
    pub fn mark_changed(&self) {
        self.changed.store(true, Ordering::SeqCst);
    }
    pub fn shutdown_deadlines(&self) -> Vec<Instant> {
        self.shutdown_deadlines.lock_or_recover().clone()
    }
    pub fn writes(&self) -> Vec<Vec<u8>> {
        self.writes.lock_or_recover().clone()
    }
    pub fn set_agent_snapshot(
        &self,
        snapshot: octarium_api::terminal_agents::TerminalAgentSnapshot,
    ) {
        *self.agent.lock_or_recover() = Some(Arc::new(snapshot));
    }
    pub fn fail_shutdown(&self, failure: &str) {
        *self.shutdown_failure.lock_or_recover() = Some(failure.into());
    }
}
impl TerminalRuntime for Fixture {
    type Events = Events;
    fn with_term<T>(&self, read: impl FnOnce(&mut Term<Events>) -> T) -> T {
        let mut term = self.term.lock_or_recover();
        let start = Instant::now();
        let result = read(&mut term);
        self.term_time
            .fetch_add(start.elapsed().as_nanos() as u64, Ordering::SeqCst);
        result
    }
    fn take_changed(&self) -> bool {
        self.changed.swap(false, Ordering::SeqCst)
    }
    fn title(&self) -> String {
        String::new()
    }
    fn set_default_colors(&self, _: Rgb, _: Rgb) {}
    fn default_color(_: usize, defaults: [Rgb; 2]) -> Rgb {
        defaults[0]
    }
    fn error(&self) -> Option<String> {
        None
    }
    fn exited(&self) -> bool {
        self.exited.load(Ordering::SeqCst)
    }
    fn cleanup_finished(&self) -> bool {
        self.reaped.load(Ordering::SeqCst)
    }
    fn agent_snapshot(&self) -> Option<Arc<octarium_api::terminal_agents::TerminalAgentSnapshot>> {
        self.agent.lock_or_recover().clone()
    }
    fn write(&self, bytes: Vec<u8>) -> Result<(), String> {
        self.writes.lock_or_recover().push(bytes);
        Ok(())
    }
    fn resize(&self, _: TerminalSize) -> Result<(), String> {
        Ok(())
    }
    fn request_shutdown(&self) {
        self.requests.fetch_add(1, Ordering::SeqCst);
        self.closing.store(true, Ordering::SeqCst);
    }
    fn shutdown_until(&self, deadline: Instant) -> Result<(), String> {
        self.shutdown_deadlines.lock_or_recover().push(deadline);
        self.request_shutdown();
        if let Some(failure) = self.shutdown_failure.lock_or_recover().clone() {
            return Err(failure);
        }
        if self.cleanup_finished() {
            Ok(())
        } else {
            Err("not reaped".into())
        }
    }
}
