//! Section-owned retained preparation for one cumulative Markdown source.
//!
//! The Markdown AST and NSH document are still prepared from the full source on
//! every step. What is retained is the native conversion of closed top-level
//! blocks whose source prefix and AST are proven unchanged.
use std::{
    cell::{Cell, OnceCell, RefCell},
    rc::Rc,
    sync::Arc,
};

use nsh_core::element::SharedString;

use super::{PreparedMarkdown, native};

/// Cumulative diagnostics for one section's retained preparation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StreamingStats {
    /// Full-source preparations performed lazily for rendered requests.
    pub preparations: u64,
    /// Closed top-level blocks whose native conversion was reused.
    pub reused_blocks: u64,
    /// Top-level native blocks that were prepared afresh for this source.
    pub prepared_blocks: u64,
    /// Retained payloads dropped because append stability could not be proven.
    pub invalidations: u64,
}

/// One immutable preparation request for an exact cumulative source. The
/// section owner keeps the latest request; old requests retain their own exact
/// source and prepared document.
pub struct StreamingMarkdown {
    source: SharedString,
    previous: RefCell<Option<Arc<native::RetainedMarkdown>>>,
    prepared: OnceCell<Arc<PreparedMarkdown>>,
    retained: RefCell<Option<Arc<native::RetainedMarkdown>>>,
    settled: Cell<bool>,
    stats: Rc<Cell<StreamingStats>>,
}

impl StreamingMarkdown {
    pub fn new(source: SharedString) -> Rc<Self> {
        Rc::new(Self {
            source,
            previous: RefCell::new(None),
            prepared: OnceCell::new(),
            retained: RefCell::new(None),
            settled: Cell::new(false),
            stats: Rc::new(Cell::new(StreamingStats::default())),
        })
    }

    /// Derive the next cumulative request. A non-append source is always
    /// invalidated; append sources still re-prove grammar, definitions and
    /// footnotes during preparation before any block is reused.
    pub fn update(&self, source: SharedString) -> Rc<Self> {
        let appended =
            source.len() >= self.source.len() && source.as_str().starts_with(self.source.as_str());
        let retained = self.retained.borrow().clone();
        let previous = match (&retained, appended) {
            (Some(retained), true) => Some(retained.clone()),
            (Some(_), false) => {
                let mut stats = self.stats.get();
                stats.invalidations += 1;
                self.stats.set(stats);
                None
            }
            (None, _) => None,
        };
        Rc::new(Self {
            source,
            previous: RefCell::new(previous),
            prepared: OnceCell::new(),
            retained: RefCell::new(None),
            settled: Cell::new(false),
            stats: self.stats.clone(),
        })
    }

    /// Release retained AST/block caches once the owning section has settled.
    pub fn settle(&self) {
        self.settled.set(true);
        *self.previous.borrow_mut() = None;
        *self.retained.borrow_mut() = None;
    }

    pub fn source(&self) -> &SharedString {
        &self.source
    }

    /// Prepare lazily so plain/code sections never pay for a Markdown parse.
    pub fn prepared_markdown(&self) -> &PreparedMarkdown {
        self.prepared
            .get_or_init(|| {
                let previous = self.previous.borrow_mut().take();
                if self.settled.get() {
                    let prepared = native::prepare(self.source.clone());
                    let mut stats = self.stats.get();
                    stats.preparations += 1;
                    stats.prepared_blocks += prepared.document().blocks.len() as u64;
                    self.stats.set(stats);
                    return Arc::new(prepared);
                }
                let (prepared, retained, report) =
                    native::prepare_streaming(self.source.clone(), previous.as_deref());
                let mut stats = self.stats.get();
                stats.preparations += 1;
                stats.reused_blocks += report.reused_blocks as u64;
                stats.prepared_blocks += report.prepared_blocks as u64;
                if report.invalidated {
                    stats.invalidations += 1;
                }
                self.stats.set(stats);
                *self.retained.borrow_mut() = retained.map(Arc::new);
                Arc::new(prepared)
            })
            .as_ref()
    }

    pub fn stats(&self) -> StreamingStats {
        self.stats.get()
    }
}

#[cfg(test)]
mod tests;
