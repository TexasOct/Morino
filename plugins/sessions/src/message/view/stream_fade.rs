//! Continuous buffer-backed character reveal and fade-in for streaming assistant Markdown.
use std::{cell::RefCell, rc::Rc, time::Duration};

use morino_ui_kit::style::{self, ColorRole};
use nsh_base::text_view::{Block, Document, Inline};
use nsh_core::{
    prelude::*,
    time::{self, Instant},
};

use crate::message::style::motion::STREAM_FADE_MS;

const FADE_DURATION_MS: f32 = STREAM_FADE_MS;
const FRAME_STEP_MS: u64 = 16;
const BASE_CPS: f32 = 95.0;
const BACKLOG_CATCHUP_RATE: f32 = 5.5;
const MIN_ALPHA: f32 = 0.04;
const MAX_CATCHUP_STEPS: usize = 240;

#[derive(Clone, Copy, Debug)]
struct FadeChunk {
    start: usize,
    end: usize,
    born_at: Instant,
}

#[derive(Default)]
struct FadeSchedule {
    initialized: bool,
    known_chars: usize,
    reveal_head: f32,
    settled_chars: usize,
    last_step: Option<Instant>,
    chunks: Vec<FadeChunk>,
}

impl FadeSchedule {
    fn step(
        &mut self,
        mut document: Document,
        allow_initial_fade: bool,
        base_role: ColorRole,
        now: Instant,
        settle_immediately: bool,
    ) -> (Document, bool) {
        let total = count_document_chars(&document);
        if settle_immediately {
            self.chunks.clear();
            self.initialized = true;
            self.known_chars = total;
            self.reveal_head = total as f32;
            self.settled_chars = total;
            self.last_step = Some(now);
            return (document, false);
        }

        let frame = Duration::from_millis(FRAME_STEP_MS);
        if !self.initialized {
            self.initialized = true;
            self.known_chars = total;
            if allow_initial_fade && total > 0 {
                self.reveal_head = 0.0;
                self.settled_chars = 0;
                self.last_step = Some(now - frame);
            } else {
                self.reveal_head = total as f32;
                self.settled_chars = total;
                self.last_step = Some(now);
                return (document, false);
            }
        } else if total < self.known_chars {
            self.chunks.clear();
            self.known_chars = total;
            self.reveal_head = total as f32;
            self.settled_chars = total;
            self.last_step = Some(now);
            return (document, false);
        } else if total > self.known_chars {
            if self.chunks.is_empty() && self.reveal_head >= self.known_chars as f32 {
                self.last_step = Some(now - frame);
            }
            self.known_chars = total;
        }

        self.advance_buffer(total, now);
        self.prune_settled(now);

        let reveal_limit = (self.reveal_head.ceil() as usize).min(total);
        let active = !self.chunks.is_empty() || reveal_limit < total;
        if !active {
            return (document, false);
        }

        let mut cursor = 0usize;
        apply_blocks(
            &mut document.blocks,
            &mut cursor,
            reveal_limit,
            self.settled_chars,
            &self.chunks,
            now,
            base_role,
        );
        for footnote in &mut document.footnotes {
            apply_blocks(
                &mut footnote.children,
                &mut cursor,
                reveal_limit,
                self.settled_chars,
                &self.chunks,
                now,
                base_role,
            );
        }
        (document, true)
    }

    fn advance_buffer(&mut self, total: usize, now: Instant) {
        let prev_time = self.last_step.unwrap_or(now);
        if now > prev_time && self.reveal_head < total as f32 {
            let step_budget = Duration::from_millis(FRAME_STEP_MS);
            let mut cursor_time = prev_time;
            let mut steps = 0usize;
            while cursor_time < now && self.reveal_head < total as f32 && steps < MAX_CATCHUP_STEPS
            {
                let step_end = (cursor_time + step_budget).min(now);
                let dt = step_end.duration_since(cursor_time).as_secs_f32();
                let backlog = (total as f32 - self.reveal_head).max(0.0);
                let velocity = BASE_CPS + backlog * BACKLOG_CATCHUP_RATE;
                let prev_revealed = (self.reveal_head.ceil() as usize).min(total);
                self.reveal_head = (self.reveal_head + velocity * dt).min(total as f32);
                if (total as f32 - self.reveal_head) < 0.15 {
                    self.reveal_head = total as f32;
                }
                let next_revealed = (self.reveal_head.ceil() as usize).min(total);
                if next_revealed > prev_revealed {
                    self.push_chunk(prev_revealed, next_revealed, step_end);
                }
                cursor_time = step_end;
                steps += 1;
            }
            if self.reveal_head < total as f32 && steps >= MAX_CATCHUP_STEPS {
                let prev_revealed = (self.reveal_head.ceil() as usize).min(total);
                self.reveal_head = total as f32;
                if total > prev_revealed {
                    self.push_chunk(prev_revealed, total, now);
                }
            }
        }
        self.last_step = Some(now);
    }

    fn push_chunk(&mut self, start: usize, end: usize, born_at: Instant) {
        if let Some(last) = self.chunks.last_mut()
            && last.born_at == born_at
            && last.end == start
        {
            last.end = end;
            return;
        }
        self.chunks.push(FadeChunk {
            start,
            end,
            born_at,
        });
    }

    fn prune_settled(&mut self, now: Instant) {
        let fade = Duration::from_secs_f32(FADE_DURATION_MS / 1000.0);
        let mut first_active = 0usize;
        for chunk in &self.chunks {
            if now >= chunk.born_at && now.duration_since(chunk.born_at) >= fade {
                self.settled_chars = self.settled_chars.max(chunk.end);
                first_active += 1;
            } else {
                break;
            }
        }
        if first_active > 0 {
            self.chunks.drain(..first_active);
        }
    }
}

pub(super) struct StreamFade {
    schedule: FadeSchedule,
    tick: Signal<u64>,
    owner: Owner,
    task: Option<nsh_core::element::Spawned<()>>,
}

impl StreamFade {
    pub(super) fn new() -> Rc<RefCell<Self>> {
        Rc::new(RefCell::new(Self {
            schedule: FadeSchedule::default(),
            tick: signal(0),
            owner: Owner::current(),
            task: None,
        }))
    }

    /// Observe `document` and reveal buffered text continuously with a smooth
    /// trailing fade gradient while streaming is active.
    pub(super) fn project(
        &mut self,
        document: Document,
        streaming: bool,
        allow_initial_fade: bool,
        base_role: ColorRole,
    ) -> Document {
        let (projected, active) = self.schedule.step(
            document,
            allow_initial_fade,
            base_role,
            time::now(),
            !streaming || !morino_ui_kit::style::animations_active(),
        );
        if active {
            // Subscribe only while buffered or fading characters are active.
            let _ = self.tick.get();
            self.ensure_timer();
        } else {
            self.stop_timer();
        }
        projected
    }

    fn ensure_timer(&mut self) {
        if self.task.is_some() {
            return;
        }
        let tick = self.tick;
        // The document memo is cleaned up on every recomputation, including
        // its own tick. Keep the timer under the mounted rich branch instead.
        self.task = Some(self.owner.run(|| {
            set_interval(Duration::from_millis(FRAME_STEP_MS), move || {
                tick.update(|frame| *frame = frame.wrapping_add(1));
            })
        }));
    }

    pub(super) fn stop_timer(&mut self) {
        if let Some(handle) = self.task.take() {
            handle.cancel();
        }
    }
}

fn count_document_chars(document: &Document) -> usize {
    let mut total = count_blocks_chars(&document.blocks);
    for footnote in &document.footnotes {
        total += count_blocks_chars(&footnote.children);
    }
    total
}

fn count_blocks_chars(blocks: &[Block]) -> usize {
    blocks
        .iter()
        .map(|block| match block {
            Block::Paragraph { content, .. } | Block::Heading { content, .. } => {
                count_inlines_chars(content)
            }
            Block::Blockquote { children, .. } | Block::Details { children, .. } => {
                count_blocks_chars(children)
            }
            Block::List { items, .. } => items
                .iter()
                .map(|item| count_blocks_chars(&item.children))
                .sum(),
            Block::CodeBlock(code) => code.code.chars().count(),
            Block::Math { tex } => tex.chars().count(),
            Block::Table(table) => {
                let head: usize = table
                    .head
                    .iter()
                    .map(|cell| count_inlines_chars(&cell.content))
                    .sum();
                let body: usize = table
                    .rows
                    .iter()
                    .flat_map(|row| row.iter())
                    .map(|cell| count_inlines_chars(&cell.content))
                    .sum();
                head + body
            }
            Block::Rule => 1,
            Block::Custom(node) => {
                if !node.children.is_empty() {
                    count_blocks_chars(&node.children)
                } else if !node.content.is_empty() {
                    count_inlines_chars(&node.content)
                } else {
                    node.text.chars().count()
                }
            }
            _ => 0,
        })
        .sum()
}

fn count_inlines_chars(inlines: &[Inline]) -> usize {
    inlines
        .iter()
        .map(|inline| match inline {
            Inline::Text { text } | Inline::Keyboard { text } => text.chars().count(),
            Inline::Code { code } => code.chars().count(),
            Inline::Math { tex } => tex.chars().count(),
            Inline::Strong { content }
            | Inline::Emphasis { content }
            | Inline::Strikethrough { content }
            | Inline::Underline { content }
            | Inline::Highlight { content, .. }
            | Inline::TextStyle { content, .. }
            | Inline::Superscript { content }
            | Inline::Subscript { content }
            | Inline::Small { content }
            | Inline::Link { content, .. } => count_inlines_chars(content),
            Inline::Custom(node) => {
                if !node.content.is_empty() {
                    count_inlines_chars(&node.content)
                } else {
                    node.text.chars().count()
                }
            }
            Inline::Image(_) => 1,
            _ => 0,
        })
        .sum()
}

fn truncate_chars(text: &mut String, keep_chars: usize) {
    if let Some((byte, _)) = text.char_indices().nth(keep_chars) {
        text.truncate(byte);
    }
}

fn apply_blocks(
    blocks: &mut Vec<Block>,
    cursor: &mut usize,
    reveal_limit: usize,
    settled: usize,
    chunks: &[FadeChunk],
    now: Instant,
    role: ColorRole,
) {
    let source = std::mem::take(blocks);
    let mut out = Vec::with_capacity(source.len());
    for mut block in source {
        if *cursor >= reveal_limit {
            break;
        }
        match &mut block {
            Block::Paragraph { content, .. } => {
                apply_inlines(content, cursor, reveal_limit, settled, chunks, now, role);
                if !content.is_empty() {
                    out.push(block);
                }
            }
            Block::Heading { content, .. } => {
                apply_inlines(
                    content,
                    cursor,
                    reveal_limit,
                    settled,
                    chunks,
                    now,
                    ColorRole::Text,
                );
                if !content.is_empty() {
                    out.push(block);
                }
            }
            Block::Blockquote { children, .. } => {
                apply_blocks(
                    children,
                    cursor,
                    reveal_limit,
                    settled,
                    chunks,
                    now,
                    ColorRole::Muted,
                );
                if !children.is_empty() {
                    out.push(block);
                }
            }
            Block::Details { children, .. } => {
                apply_blocks(children, cursor, reveal_limit, settled, chunks, now, role);
                if !children.is_empty() {
                    out.push(block);
                }
            }
            Block::List { items, .. } => {
                let source_items = std::mem::take(items);
                for mut item in source_items {
                    if *cursor >= reveal_limit {
                        break;
                    }
                    apply_blocks(
                        &mut item.children,
                        cursor,
                        reveal_limit,
                        settled,
                        chunks,
                        now,
                        role,
                    );
                    if !item.children.is_empty() {
                        items.push(item);
                    }
                }
                if !items.is_empty() {
                    out.push(block);
                }
            }
            Block::CodeBlock(code) => {
                let len = code.code.chars().count();
                let start = *cursor;
                *cursor += len;
                if start < reveal_limit {
                    if *cursor > reveal_limit {
                        truncate_chars(&mut code.code, reveal_limit - start);
                    }
                    out.push(block);
                }
            }
            Block::Math { tex } => {
                let len = tex.chars().count();
                let start = *cursor;
                *cursor += len;
                if start < reveal_limit {
                    if *cursor > reveal_limit {
                        truncate_chars(tex, reveal_limit - start);
                    }
                    out.push(block);
                }
            }
            Block::Table(table) => {
                let mut kept = false;
                for cell in &mut table.head {
                    if *cursor >= reveal_limit {
                        cell.content.clear();
                    } else {
                        apply_inlines(
                            &mut cell.content,
                            cursor,
                            reveal_limit,
                            settled,
                            chunks,
                            now,
                            ColorRole::Text,
                        );
                        kept |= !cell.content.is_empty();
                    }
                }
                let rows = std::mem::take(&mut table.rows);
                for mut row in rows {
                    if *cursor >= reveal_limit {
                        break;
                    }
                    let mut row_has_content = false;
                    for cell in &mut row {
                        if *cursor >= reveal_limit {
                            cell.content.clear();
                        } else {
                            apply_inlines(
                                &mut cell.content,
                                cursor,
                                reveal_limit,
                                settled,
                                chunks,
                                now,
                                role,
                            );
                            row_has_content |= !cell.content.is_empty();
                        }
                    }
                    if row_has_content {
                        kept = true;
                        table.rows.push(row);
                    }
                }
                if kept {
                    out.push(block);
                }
            }
            Block::Rule => {
                *cursor += 1;
                out.push(block);
            }
            Block::Custom(node) => {
                let child_role = match node.name.as_str() {
                    "morino-modern-h2" => ColorRole::Text,
                    "morino-modern-quote" => ColorRole::Muted,
                    _ => role,
                };
                if !node.children.is_empty() {
                    apply_blocks(
                        &mut node.children,
                        cursor,
                        reveal_limit,
                        settled,
                        chunks,
                        now,
                        child_role,
                    );
                    if !node.children.is_empty() {
                        out.push(block);
                    }
                } else if !node.content.is_empty() {
                    apply_inlines(
                        &mut node.content,
                        cursor,
                        reveal_limit,
                        settled,
                        chunks,
                        now,
                        child_role,
                    );
                    if !node.content.is_empty() {
                        out.push(block);
                    }
                } else {
                    let len = node.text.chars().count();
                    let start = *cursor;
                    *cursor += len;
                    if start < reveal_limit {
                        if *cursor > reveal_limit {
                            truncate_chars(&mut node.text, reveal_limit - start);
                        }
                        out.push(block);
                    }
                }
            }
            _ => out.push(block),
        }
    }
    *blocks = out;
}

fn apply_inlines(
    inlines: &mut Vec<Inline>,
    cursor: &mut usize,
    reveal_limit: usize,
    settled: usize,
    chunks: &[FadeChunk],
    now: Instant,
    role: ColorRole,
) {
    let source = std::mem::take(inlines);
    let mut out = Vec::with_capacity(source.len());
    for mut inline in source {
        if *cursor >= reveal_limit {
            break;
        }
        match &mut inline {
            Inline::Text { text } => {
                let char_len = text.chars().count();
                let leaf_start = *cursor;
                let leaf_end = leaf_start + char_len;
                *cursor = leaf_end;
                let visible_end = leaf_end.min(reveal_limit);
                if visible_end <= settled && visible_end == leaf_end {
                    out.push(inline);
                } else if visible_end > leaf_start {
                    split_text_leaf(
                        text,
                        leaf_start,
                        visible_end,
                        settled,
                        chunks,
                        now,
                        role,
                        &mut out,
                    );
                }
            }
            Inline::Code { code } => {
                let char_len = code.chars().count();
                let leaf_start = *cursor;
                *cursor = leaf_start + char_len;
                if leaf_start < reveal_limit {
                    if *cursor > reveal_limit {
                        truncate_chars(code, reveal_limit - leaf_start);
                    }
                    out.push(inline);
                }
            }
            Inline::Keyboard { text } => {
                let char_len = text.chars().count();
                let leaf_start = *cursor;
                *cursor = leaf_start + char_len;
                if leaf_start < reveal_limit {
                    if *cursor > reveal_limit {
                        truncate_chars(text, reveal_limit - leaf_start);
                    }
                    out.push(inline);
                }
            }
            Inline::Math { tex } => {
                let char_len = tex.chars().count();
                let leaf_start = *cursor;
                *cursor = leaf_start + char_len;
                if leaf_start < reveal_limit {
                    if *cursor > reveal_limit {
                        truncate_chars(tex, reveal_limit - leaf_start);
                    }
                    out.push(inline);
                }
            }
            Inline::Strong { content } => {
                apply_inlines(
                    content,
                    cursor,
                    reveal_limit,
                    settled,
                    chunks,
                    now,
                    ColorRole::Text,
                );
                if !content.is_empty() {
                    out.push(inline);
                }
            }
            Inline::Link { content, .. } => {
                apply_inlines(
                    content,
                    cursor,
                    reveal_limit,
                    settled,
                    chunks,
                    now,
                    ColorRole::Accent,
                );
                if !content.is_empty() {
                    out.push(inline);
                }
            }
            Inline::Emphasis { content }
            | Inline::Strikethrough { content }
            | Inline::Underline { content }
            | Inline::Highlight { content, .. }
            | Inline::TextStyle { content, .. }
            | Inline::Superscript { content }
            | Inline::Subscript { content }
            | Inline::Small { content } => {
                apply_inlines(content, cursor, reveal_limit, settled, chunks, now, role);
                if !content.is_empty() {
                    out.push(inline);
                }
            }
            Inline::Custom(node) => {
                if !node.content.is_empty() {
                    apply_inlines(
                        &mut node.content,
                        cursor,
                        reveal_limit,
                        settled,
                        chunks,
                        now,
                        role,
                    );
                    if !node.content.is_empty() {
                        out.push(inline);
                    }
                } else {
                    let len = node.text.chars().count();
                    let start = *cursor;
                    *cursor += len;
                    if start < reveal_limit {
                        if *cursor > reveal_limit {
                            truncate_chars(&mut node.text, reveal_limit - start);
                        }
                        out.push(inline);
                    }
                }
            }
            Inline::Image(_) => {
                let start = *cursor;
                *cursor += 1;
                if start < reveal_limit {
                    out.push(inline);
                }
            }
            _ => out.push(inline),
        }
    }
    *inlines = out;
}

#[allow(clippy::too_many_arguments)]
fn split_text_leaf(
    text: &str,
    leaf_start: usize,
    visible_end: usize,
    settled: usize,
    chunks: &[FadeChunk],
    now: Instant,
    role: ColorRole,
    out: &mut Vec<Inline>,
) {
    let char_indices: Vec<usize> = text
        .char_indices()
        .map(|(byte, _)| byte)
        .chain(std::iter::once(text.len()))
        .collect();

    let mut pos = leaf_start;
    if settled > pos {
        let prefix_end = settled.min(visible_end);
        let slice = &text[char_indices[pos - leaf_start]..char_indices[prefix_end - leaf_start]];
        if !slice.is_empty() {
            out.push(Inline::text(slice.to_owned()));
        }
        pos = prefix_end;
    }

    for chunk in chunks {
        if chunk.end <= pos {
            continue;
        }
        if chunk.start >= visible_end {
            break;
        }
        if chunk.start > pos {
            let gap_end = chunk.start.min(visible_end);
            let slice = &text[char_indices[pos - leaf_start]..char_indices[gap_end - leaf_start]];
            if !slice.is_empty() {
                out.push(Inline::text(slice.to_owned()));
            }
            pos = gap_end;
        }
        let seg_end = chunk.end.min(visible_end);
        if seg_end > pos {
            let slice = &text[char_indices[pos - leaf_start]..char_indices[seg_end - leaf_start]];
            if !slice.is_empty() {
                let alpha = chunk_alpha(chunk.born_at, now);
                if alpha >= 0.995 {
                    out.push(Inline::text(slice.to_owned()));
                } else {
                    out.push(Inline::TextStyle {
                        content: vec![Inline::text(slice.to_owned())],
                        color: Some(style::role_hex_rgba(role, alpha)),
                    });
                }
            }
            pos = seg_end;
        }
    }

    if pos < visible_end {
        let slice = &text[char_indices[pos - leaf_start]..char_indices[visible_end - leaf_start]];
        if !slice.is_empty() {
            out.push(Inline::TextStyle {
                content: vec![Inline::text(slice.to_owned())],
                color: Some(style::role_hex_rgba(role, MIN_ALPHA)),
            });
        }
    }
}

fn chunk_alpha(born_at: Instant, now: Instant) -> f32 {
    if now <= born_at {
        return MIN_ALPHA;
    }
    let elapsed_ms = now.duration_since(born_at).as_secs_f32() * 1000.0;
    let t = (elapsed_ms / FADE_DURATION_MS).clamp(0.0, 1.0);
    let eased = 1.0 - (1.0 - t).powi(2);
    MIN_ALPHA + (1.0 - MIN_ALPHA) * eased
}

#[cfg(test)]
mod tests {
    use nsh_core::{ApproxTextEngine, Core, Points, element::Root};

    use super::*;

    fn paragraph_doc(text: &str) -> Document {
        Document::new(vec![Block::paragraph(vec![Inline::text(text.to_owned())])])
    }

    fn plain_text_of(doc: &Document) -> String {
        fn collect_inlines(inlines: &[Inline], out: &mut String) {
            for inline in inlines {
                match inline {
                    Inline::Text { text } | Inline::Keyboard { text } => out.push_str(text),
                    Inline::Code { code } => out.push_str(code),
                    Inline::TextStyle { content, .. }
                    | Inline::Strong { content }
                    | Inline::Emphasis { content } => collect_inlines(content, out),
                    _ => {}
                }
            }
        }
        let mut out = String::new();
        for block in &doc.blocks {
            if let Block::Paragraph { content, .. } = block {
                collect_inlines(content, &mut out);
            }
        }
        out
    }

    fn run_in_runtime(run: impl FnOnce() + 'static) {
        thread_local! {
            static TASK: RefCell<Option<Box<dyn FnOnce()>>> = RefCell::new(None);
        }

        #[component]
        fn Runner() -> impl IntoElement {
            if let Some(f) = TASK.with(|slot| slot.borrow_mut().take()) {
                f();
            }
            view()
        }

        TASK.with(|slot| *slot.borrow_mut() = Some(Box::new(run)));
        let mut core = Core::new(
            ApproxTextEngine,
            nsh_core::Size::new(Points(400.0), Points(300.0)),
        );
        core.set_components(nsh_base::registry());
        core.mount_root(&Root::new::<Runner>(|| ()));
        core.commit();
    }

    #[test]
    fn existing_history_does_not_fade_on_mount_but_appended_stream_chunks_fade_and_settle() {
        run_in_runtime(|| {
            let mut schedule = FadeSchedule::default();
            let t0 = Instant::now();

            // History mount: no initial fade.
            let (doc, active) =
                schedule.step(paragraph_doc("Hello"), false, ColorRole::Body, t0, false);
            assert!(!active);
            assert!(matches!(
                &doc.blocks[0],
                Block::Paragraph { content, .. } if matches!(&content[0], Inline::Text { text } if text == "Hello")
            ));

            // Appended streaming characters enter the buffer and reveal smoothly as translucent TextStyle spans.
            let t1 = t0 + Duration::from_millis(20);
            let (doc, active) = schedule.step(
                paragraph_doc("Hello world!"),
                false,
                ColorRole::Body,
                t1,
                false,
            );
            assert!(active);
            let Block::Paragraph { content, .. } = &doc.blocks[0] else {
                panic!("expected paragraph");
            };
            assert!(matches!(&content[0], Inline::Text { text } if text == "Hello"));
            assert!(
                content[1..]
                    .iter()
                    .all(|inline| matches!(inline, Inline::TextStyle { color: Some(_), .. }))
            );

            // Once buffer drains and fade duration elapses, chunks settle back to plain Text.
            let t2 = t1 + Duration::from_millis(500);
            let (doc, active) = schedule.step(
                paragraph_doc("Hello world!"),
                false,
                ColorRole::Body,
                t2,
                false,
            );
            assert!(!active);
            assert!(matches!(
                &doc.blocks[0],
                Block::Paragraph { content, .. } if content.len() == 1 && matches!(&content[0], Inline::Text { text } if text == "Hello world!")
            ));
        });
    }

    #[test]
    fn large_burst_buffers_continuously_without_snapping_or_leaking_ahead_code() {
        run_in_runtime(|| {
            let mut schedule = FadeSchedule::default();
            let t0 = Instant::now();
            let full = Document::new(vec![Block::paragraph(vec![
                Inline::text("A".repeat(120)),
                Inline::Code {
                    code: "inline_code()".to_owned(),
                },
            ])]);

            let (doc1, active1) = schedule.step(full.clone(), true, ColorRole::Body, t0, false);
            assert!(active1);
            let shown1 = plain_text_of(&doc1);
            assert!(!shown1.is_empty() && shown1.chars().count() < 30);
            assert!(!shown1.contains("inline_code"));

            // Step frame-by-frame: visible text grows monotonically with no sudden jump/snap.
            let (doc2, active2) = schedule.step(
                full.clone(),
                true,
                ColorRole::Body,
                t0 + Duration::from_millis(48),
                false,
            );
            assert!(active2);
            let shown2 = plain_text_of(&doc2);
            assert!(shown2.chars().count() > shown1.chars().count());
            assert!(shown2.chars().count() < 120);

            // Eventually drains and settles completely.
            let (doc3, active3) = schedule.step(
                full,
                true,
                ColorRole::Body,
                t0 + Duration::from_millis(1600),
                false,
            );
            assert!(!active3);
            assert_eq!(
                plain_text_of(&doc3),
                format!("{}inline_code()", "A".repeat(120))
            );
        });
    }

    #[test]
    fn fresh_message_with_allow_initial_fade_and_reduce_motion_respects_preference() {
        run_in_runtime(|| {
            let t0 = Instant::now();
            let mut fresh = FadeSchedule::default();
            let (doc, active) = fresh.step(paragraph_doc("Hi!"), true, ColorRole::Body, t0, false);
            assert!(active);
            assert!(matches!(
                &doc.blocks[0],
                Block::Paragraph { content, .. } if matches!(&content[0], Inline::TextStyle { color: Some(_), .. })
            ));

            let mut reduced = FadeSchedule::default();
            let (doc, active) = reduced.step(paragraph_doc("Hi!"), true, ColorRole::Body, t0, true);
            assert!(!active);
            assert!(matches!(
                &doc.blocks[0],
                Block::Paragraph { content, .. } if matches!(&content[0], Inline::Text { text } if text == "Hi!")
            ));
        });
    }

    #[test]
    fn inline_image_is_gated_behind_preceding_text_reveal() {
        run_in_runtime(|| {
            let t0 = Instant::now();
            let mut schedule = FadeSchedule::default();
            let full = Document::new(vec![Block::paragraph(vec![
                Inline::text("A".repeat(120)),
                Inline::Image(nsh_base::text_view::Image::new("assets/chart.png")),
            ])]);
            let (doc1, active1) = schedule.step(full.clone(), true, ColorRole::Body, t0, false);
            assert!(active1);
            let Block::Paragraph { content, .. } = &doc1.blocks[0] else {
                panic!("expected paragraph");
            };
            assert!(
                !content
                    .iter()
                    .any(|inline| matches!(inline, Inline::Image(_))),
                "image must wait until preceding text finishes revealing"
            );

            let (doc2, active2) = schedule.step(
                full,
                true,
                ColorRole::Body,
                t0 + Duration::from_millis(2000),
                false,
            );
            assert!(!active2);
            let Block::Paragraph { content, .. } = &doc2.blocks[0] else {
                panic!("expected paragraph");
            };
            assert!(
                content
                    .iter()
                    .any(|inline| matches!(inline, Inline::Image(_))),
                "image reveals once preceding text finishes"
            );
        });
    }
}
