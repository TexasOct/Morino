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
mod tests {
    use super::*;
    use crate::markdown::prepare;

    fn assert_matches_full(step: &PreparedMarkdown, source: &str, label: &str) {
        let full = prepare(source.to_owned().into());
        assert_eq!(step.source().as_ref(), source, "{label}: source");
        assert_eq!(step.document(), full.document(), "{label}: document");
        assert_eq!(
            step.document().plain_text(),
            full.document().plain_text(),
            "{label}: plain text"
        );
    }

    fn assert_source_maps_match(
        step: &PreparedMarkdown,
        full: &PreparedMarkdown,
        source: &str,
        label: &str,
    ) {
        let options = {
            let mut options = ::markdown::ParseOptions::gfm();
            options.constructs.math_text = true;
            options.constructs.math_flow = true;
            options
        };
        let Ok(root) = ::markdown::to_mdast(source, &options) else {
            return;
        };
        for child in root.children().expect("root children") {
            let start = child.position().expect("position").start.offset;
            assert_eq!(
                step.mapped_source_range(start, 0..0),
                full.mapped_source_range(start, 0..0),
                "{label}: source map at {start}"
            );
        }
    }

    fn append_to(
        owner: &StreamingMarkdown,
        prefix: &str,
        delta: &str,
        label: &str,
    ) -> Rc<StreamingMarkdown> {
        let next = owner.update(format!("{prefix}{delta}").into());
        assert_matches_full(next.prepared_markdown(), &format!("{prefix}{delta}"), label);
        next
    }

    #[test]
    fn append_reuses_closed_blocks_for_fences_and_tail() {
        let first = "说明\n\n```rust\nlet a = 1;\n";
        let owner = StreamingMarkdown::new(first.into());
        assert_matches_full(owner.prepared_markdown(), first, "first");
        assert_eq!(owner.stats().reused_blocks, 0);

        let second = format!("{first}let b = 2;\n```\n");
        let owner = append_to(&owner, first, "let b = 2;\n```\n", "closed fence");
        assert!(owner.stats().reused_blocks > 0, "{:?}", owner.stats());

        let owner = append_to(&owner, &second, "\n后续正文", "tail");
        assert!(owner.stats().reused_blocks > 1, "{:?}", owner.stats());
    }

    #[test]
    fn production_owner_retains_reuse_without_debug_assertions() {
        let first = "stable paragraph\n\n```rust\nlet x = 1;\n";
        let owner = StreamingMarkdown::new(first.into());
        assert_matches_full(owner.prepared_markdown(), first, "initial");
        let second = format!("{first}```\n");
        let next = owner.update(second.clone().into());
        assert_matches_full(next.prepared_markdown(), &second, "closed fence");
        assert!(
            next.stats().reused_blocks >= 1,
            "the owner must retain reuse in release builds too: {:?}",
            next.stats()
        );
    }

    #[test]
    fn duplicate_nested_headings_alerts_and_footnotes_match_full_preparation() {
        let cases: &[(&str, &[&str])] = &[
            (
                "# Repeat\n\n> ## Repeat\n\n- item\n\n  ### Repeat\n\nparagraph\n",
                &["\n\n# Repeat\n", "\n\n- tail\n"],
            ),
            (
                "> [!WARNING]\n> Alert body with *emphasis*.\n>\n> - item\n>   - nested\n>\n> > inner quote\n",
                &["\n\nAfter alert\n", "\n> [!NOTE]\n> second alert\n"],
            ),
            (
                "Body[^note] and [ref][id].\n\n[^note]: footnote *body*\n\n[id]: https://example.com\n",
                &["\n\nAfter footnote\n"],
            ),
        ];
        for (case_index, (first, deltas)) in cases.iter().enumerate() {
            let mut owner = StreamingMarkdown::new((*first).into());
            let mut source = (*first).to_owned();
            let mut step = owner.prepared_markdown();
            let mut full = prepare(source.clone().into());
            assert_eq!(
                step.document(),
                full.document(),
                "case {case_index}: initial"
            );
            assert_source_maps_match(step, &full, &source, &format!("case {case_index} initial"));
            for (delta_index, delta) in deltas.iter().enumerate() {
                source.push_str(delta);
                owner = owner.update(source.clone().into());
                step = owner.prepared_markdown();
                full = prepare(source.clone().into());
                let label = format!("case {case_index} delta {delta_index}");
                assert_matches_full(step, &source, &label);
                assert_source_maps_match(step, &full, &source, &label);
            }
            if case_index < 2 {
                assert!(owner.stats().reused_blocks > 0, "{:?}", owner.stats());
            }
            if case_index == 2 {
                // Footnote syntax disables retention rather than reporting an
                // invalidation: there is no retained payload to drop.
                assert_eq!(owner.stats().reused_blocks, 0, "{:?}", owner.stats());
            }
        }
    }

    #[test]
    fn late_reference_definition_invalidates_earlier_blocks() {
        let first = "See [guide][id].\n\nbody\n";
        let owner = StreamingMarkdown::new(first.into());
        assert_matches_full(owner.prepared_markdown(), first, "unresolved");
        assert!(
            owner
                .prepared_markdown()
                .document()
                .plain_text()
                .contains("[guide]")
        );

        let owner = append_to(
            &owner,
            first,
            "\n[id]: https://example.com\n",
            "late definition",
        );
        assert!(owner.stats().invalidations > 0, "{:?}", owner.stats());
        assert_eq!(owner.stats().reused_blocks, 0, "{:?}", owner.stats());
        assert!(
            owner
                .prepared_markdown()
                .document()
                .plain_text()
                .contains("guide")
        );
    }

    #[test]
    fn non_append_and_replaced_source_are_conservative() {
        let owner = StreamingMarkdown::new("# Title\n\nbody\n".into());
        assert_matches_full(owner.prepared_markdown(), "# Title\n\nbody\n", "initial");
        let owner = owner.update("unrelated".into());
        assert_matches_full(owner.prepared_markdown(), "unrelated", "non-append");
        assert!(owner.stats().invalidations > 0, "{:?}", owner.stats());
    }

    #[test]
    fn cumulative_edges_cover_crlf_utf8_tables_setext_and_html() {
        let cases = [
            (
                "Title\n=====\n\nbody\n\n| 名称 | 值 |\n|---|---|\n| 一 | 二 |\n\n<b>raw</b>\n",
                "\n后续\r\n",
            ),
            (
                "# 标题\r\n\r\n> 引用\r\n> > 嵌套\r\n\r\n```rust\r\nlet x = \"字符\";\r\n",
                "```\r\n\r\n尾巴\r\n",
            ),
            (
                "same\n\nsame\n\n- item\n  - nested\n",
                "\n> quote\n> > nested\n",
            ),
            (
                "para\n\n<div>block</div>\n\n[ref]: https://example.com\n",
                "\n[ref] and [text][ref]\n",
            ),
        ];
        for (first, delta) in cases {
            let owner = StreamingMarkdown::new(first.into());
            assert_matches_full(owner.prepared_markdown(), first, "case initial");
            let second = format!("{first}{delta}");
            append_to(&owner, first, delta, "case append");
            let _ = second;
        }
    }

    fn split_source(source: &str, seed: u64) -> Vec<String> {
        let chars: Vec<char> = source.chars().collect();
        let mut state = seed | 1;
        let mut next = || {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            ((state >> 33) as usize % 7) + 1
        };
        let mut steps = Vec::new();
        let mut at = 0;
        while at < chars.len() {
            let end = (at + next()).min(chars.len());
            steps.push(chars[..end].iter().collect());
            at = end;
        }
        steps
    }

    #[test]
    fn deterministic_random_splits_match_full_preparation_at_every_step() {
        let source = "# 标题\n\n> 引用\n> > 嵌套\n> - 列表\n\n- one\n  - two\n1. first\n2. second\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n```rust\nlet s = \"same\";\nlet t = \"same\";\n```\n\n[guide][id] and [plain]\n\n[id]: https://example.com\n";
        for seed in [1, 7, 42, 0x5eed] {
            let mut owner: Option<Rc<StreamingMarkdown>> = None;
            for (index, step) in split_source(source, seed).into_iter().enumerate() {
                let next = match &owner {
                    Some(owner) => owner.update(step.clone().into()),
                    None => StreamingMarkdown::new(step.clone().into()),
                };
                assert_matches_full(
                    next.prepared_markdown(),
                    &step,
                    &format!("seed {seed} step {index}"),
                );
                owner = Some(next);
            }
            let stats = owner.unwrap().stats();
            assert!(stats.preparations > 1, "seed {seed}: {stats:?}");
            assert!(stats.reused_blocks > 0, "seed {seed}: {stats:?}");
        }
    }

    #[test]
    fn streaming_keeps_compensated_source_maps_for_reused_and_changed_blocks() {
        let first = "[guide][id]\n\n<b>raw</b>\n\n| a | b |\n|---|---|\n| 1 | 2 |\n";
        let components = [
            first,
            "[guide][id]\n\n<b>raw</b>\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n[tail][id]\n",
            "[guide][id]\n\n<b>raw</b>\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n[tail][id]\n\n[id]: https://example.com\n",
            "[guide][id]\n\n<b>raw</b>\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n[tail][id]\n\n[id]: https://example.com\n\nsame\n",
        ];
        let mut owner = StreamingMarkdown::new(components[0].into());
        for (index, source) in components.iter().enumerate() {
            if index > 0 {
                owner = owner.update(source.to_string().into());
            }
            let step = owner.prepared_markdown();
            let full = prepare(source.to_string().into());
            let options = {
                let mut options = ::markdown::ParseOptions::gfm();
                options.constructs.math_text = true;
                options.constructs.math_flow = true;
                options
            };
            let root = ::markdown::to_mdast(source, &options).expect("test source parses");
            for child in root.children().expect("root children") {
                let start = child.position().expect("position").start.offset;
                assert_eq!(
                    step.mapped_source_range(start, 0..0),
                    full.mapped_source_range(start, 0..0),
                    "step {index} block at {start}"
                );
            }
        }
    }

    #[test]
    fn settle_releases_retained_markdown_while_preserving_prepared_document() {
        let first = "说明\n\n```rust\nlet a = 1;\n";
        let second = format!("{first}```\n\n尾部");
        let owner = StreamingMarkdown::new(first.into());
        owner.prepared_markdown();
        let next = owner.update(second.clone().into());
        next.prepared_markdown();
        assert!(next.retained.borrow().is_some());
        assert!(next.previous.borrow().is_none());

        next.settle();
        assert!(next.retained.borrow().is_none());
        assert!(next.previous.borrow().is_none());
        assert_eq!(
            next.prepared_markdown().document(),
            prepare(second.into()).document()
        );
    }
}
