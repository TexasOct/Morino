//! Evidence for the read-only member stream. Neither an attached process, a
//! command ACK, nor settlement alone is proof that a task succeeded.
use std::num::NonZeroU64;

use morino_api::observe::summary::{MAX_OUTCOME_PREVIEW_CHARS, TaskEvidence, Work};
use morino_domain::session::{
    activity::ActivityState,
    event::SessionEvent,
    message::{ContentBlock, MessageRole},
};

use super::SessionResource;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct Task {
    sequence: u64,
    active: bool,
    outcome: Option<TaskEvidence>,
    outcome_preview: Option<String>,
}

impl Task {
    pub(super) fn observe(&mut self, event: &SessionEvent) {
        use TaskEvidence::*;
        match event {
            SessionEvent::AgentStart | SessionEvent::TurnStart => {
                if !self.active {
                    self.sequence = self
                        .sequence
                        .checked_add(1)
                        .expect("task generation exhausted");
                    self.active = true;
                }
                self.outcome = None;
                self.outcome_preview = None;
            }
            SessionEvent::MessageEnd { message }
                if self.active && message.role == MessageRole::Assistant =>
            {
                let completed_without_tool_call = message.stop_reason.is_none()
                    && message.state == Some(ActivityState::Succeeded)
                    && !message
                        .blocks
                        .iter()
                        .any(|block| matches!(block, ContentBlock::ToolCall { .. }));
                self.outcome = if message.was_aborted() {
                    Some(Interrupted)
                } else if message.was_failed() {
                    Some(Failed)
                } else if matches!(message.stop_reason.as_deref(), Some("stop" | "end_turn"))
                    || completed_without_tool_call
                {
                    Some(Succeeded)
                } else {
                    None
                };
                self.outcome_preview = (self.outcome == Some(Succeeded))
                    .then(|| extract_outcome_preview(&message.blocks))
                    .flatten();
            }
            SessionEvent::RetryStart { .. } if self.active => {
                self.outcome = None;
                self.outcome_preview = None;
            }
            SessionEvent::AgentSettled => self.active = false,
            _ => (),
        }
    }

    fn work(&self, generation: u64, attached: bool) -> Work {
        match (NonZeroU64::new(generation), NonZeroU64::new(self.sequence)) {
            (Some(runtime_generation), Some(task_generation)) => Work::Task {
                runtime_generation,
                task_generation,
                evidence: if self.active {
                    if attached {
                        TaskEvidence::Running
                    } else {
                        TaskEvidence::Interrupted
                    }
                } else {
                    self.outcome.unwrap_or(TaskEvidence::Unknown)
                },
            },
            _ => Work::Unknown,
        }
    }

    fn outcome_preview(&self, generation: u64, attached: bool) -> Option<String> {
        matches!(
            self.work(generation, attached),
            Work::Task {
                evidence: TaskEvidence::Succeeded,
                ..
            }
        )
        .then(|| self.outcome_preview.clone())
        .flatten()
    }
}

fn is_horizontal_rule(line: &str) -> bool {
    let bytes = line.trim();
    if bytes.len() < 3 {
        return false;
    }
    let mut marker = None;
    let mut count = 0usize;
    for ch in bytes.chars() {
        if ch.is_whitespace() {
            continue;
        }
        if !matches!(ch, '-' | '*' | '_') {
            return false;
        }
        match marker {
            None => {
                marker = Some(ch);
                count = 1;
            }
            Some(prev) if prev == ch => count += 1,
            Some(_) => return false,
        }
    }
    count >= 3
}

fn strip_markdown_line_prefix(line: &str) -> &str {
    let mut rest = line.trim_start();
    loop {
        if let Some(after) = rest.strip_prefix('>') {
            rest = after.trim_start();
            continue;
        }
        break;
    }
    let hash_count = rest.bytes().take_while(|&b| b == b'#').count();
    if hash_count > 0 {
        let after = &rest[hash_count..];
        if after.is_empty() || after.starts_with([' ', '\t']) {
            rest = after.trim_start();
        }
    }
    if let Some(after) = rest
        .strip_prefix("- ")
        .or_else(|| rest.strip_prefix("* "))
        .or_else(|| rest.strip_prefix("+ "))
    {
        rest = after.trim_start();
    }
    if let Some(after) = rest
        .strip_prefix("[ ] ")
        .or_else(|| rest.strip_prefix("[x] "))
        .or_else(|| rest.strip_prefix("[X] "))
    {
        rest = after.trim_start();
    }
    rest
}

fn replace_inline_links_and_images(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while !rest.is_empty() {
        let (is_image, bracket_start) = if let Some(after_bang) = rest.strip_prefix("![") {
            (true, after_bang)
        } else if let Some(after_open) = rest.strip_prefix('[') {
            (false, after_open)
        } else {
            let ch = rest.chars().next().expect("non-empty");
            out.push(ch);
            rest = &rest[ch.len_utf8()..];
            continue;
        };
        if let Some(close_bracket) = bracket_start.find(']') {
            let after_bracket = &bracket_start[close_bracket + 1..];
            if let Some(after_paren) = after_bracket.strip_prefix('(')
                && let Some(close_paren) = after_paren.find(')')
            {
                let label = &bracket_start[..close_bracket];
                out.push_str(label);
                rest = &after_paren[close_paren + 1..];
                continue;
            }
        }
        if is_image {
            out.push('!');
        }
        out.push('[');
        rest = bracket_start;
    }
    out
}

fn strip_inline_delimiters(input: &str) -> String {
    let without_backticks = input.replace('`', "");
    without_backticks
        .replace("**", "")
        .replace("__", "")
        .replace("~~", "")
}

fn extract_outcome_preview(blocks: &[ContentBlock]) -> Option<String> {
    let mut joined = String::new();
    for block in blocks {
        if let ContentBlock::Text(text) = block {
            if !joined.is_empty() {
                joined.push('\n');
            }
            joined.push_str(text);
        }
    }
    if joined.is_empty() {
        return None;
    }

    let mut cleaned = String::new();
    let mut pending_space = false;
    for line in joined.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty()
            || trimmed.starts_with("```")
            || trimmed.starts_with("~~~")
            || is_horizontal_rule(trimmed)
        {
            continue;
        }
        let without_prefix = strip_markdown_line_prefix(trimmed);
        let with_links = replace_inline_links_and_images(without_prefix);
        let plain = strip_inline_delimiters(&with_links);
        for ch in plain.chars() {
            if ch.is_whitespace() {
                if !cleaned.is_empty() {
                    pending_space = true;
                }
            } else if ch.is_control() {
                continue;
            } else {
                if pending_space {
                    cleaned.push(' ');
                    pending_space = false;
                }
                cleaned.push(ch);
            }
        }
        if !cleaned.is_empty() {
            pending_space = true;
        }
    }
    if cleaned.is_empty() {
        return None;
    }
    if cleaned.chars().count() > MAX_OUTCOME_PREVIEW_CHARS {
        let prefix: String = cleaned
            .chars()
            .take(MAX_OUTCOME_PREVIEW_CHARS - 1)
            .collect();
        let trimmed = prefix.trim_end();
        if trimmed.is_empty() {
            return None;
        }
        Some(format!("{trimmed}…"))
    } else {
        Some(cleaned)
    }
}

impl SessionResource {
    pub fn member_work(&self) -> Work {
        self.runtime
            .task
            .work(self.runtime.generation, self.runtime.attached)
    }

    pub fn member_outcome_preview(&self) -> Option<String> {
        self.runtime
            .task
            .outcome_preview(self.runtime.generation, self.runtime.attached)
    }
}

#[cfg(test)]
mod tests {
    use morino_api::observe::summary::validate_outcome_preview;
    use morino_domain::session::message::NormalizedMessage;
    use serde_json::Value;

    use super::*;

    #[test]
    fn settlement_needs_final_evidence_and_exit_is_not_success() {
        let mut task = Task::default();
        let evidence = |task: &Task, attached| match task.work(1, attached) {
            Work::Task {
                task_generation,
                evidence,
                ..
            } => (task_generation.get(), evidence),
            _ => panic!("expected task"),
        };
        task.observe(&SessionEvent::AgentStart);
        task.observe(&SessionEvent::TurnStart);
        assert_eq!(evidence(&task, true), (1, TaskEvidence::Running));
        assert_eq!(evidence(&task, false), (1, TaskEvidence::Interrupted));
        task.observe(&SessionEvent::AgentSettled);
        assert_eq!(evidence(&task, true), (1, TaskEvidence::Unknown));
        for (i, (reason, expected)) in [
            ("stop", TaskEvidence::Succeeded),
            ("end_turn", TaskEvidence::Succeeded),
            ("aborted", TaskEvidence::Interrupted),
            ("error", TaskEvidence::Failed),
            ("tool_use", TaskEvidence::Unknown),
        ]
        .into_iter()
        .enumerate()
        {
            task.observe(&SessionEvent::TurnStart);
            let mut message = NormalizedMessage::new(MessageRole::Assistant, vec![], Value::Null);
            message.stop_reason = Some(reason.into());
            task.observe(&SessionEvent::MessageEnd { message });
            task.observe(&SessionEvent::AgentSettled);
            assert_eq!(evidence(&task, false), (i as u64 + 2, expected));
        }

        // Codex completed assistant message without stop_reason and without ToolCall succeeds.
        task.observe(&SessionEvent::TurnStart);
        let mut codex_done = NormalizedMessage::new(MessageRole::Assistant, vec![], Value::Null);
        codex_done.state = Some(ActivityState::Succeeded);
        task.observe(&SessionEvent::MessageEnd {
            message: codex_done,
        });
        task.observe(&SessionEvent::AgentSettled);
        assert_eq!(evidence(&task, false), (7, TaskEvidence::Succeeded));

        // Message with a ToolCall block never proves final task completion.
        task.observe(&SessionEvent::TurnStart);
        let mut with_tool = NormalizedMessage::new(
            MessageRole::Assistant,
            vec![ContentBlock::ToolCall {
                id: "call-1".into(),
                name: "shell".into(),
                arguments: Value::Null.into(),
                argument_buffer: String::new(),
            }],
            Value::Null,
        );
        with_tool.state = Some(ActivityState::Succeeded);
        task.observe(&SessionEvent::MessageEnd { message: with_tool });
        task.observe(&SessionEvent::AgentSettled);
        assert_eq!(evidence(&task, false), (8, TaskEvidence::Unknown));
    }

    #[test]
    fn outcome_preview_cleans_markdown_and_gates_on_settled_success() {
        let mut task = Task::default();
        task.observe(&SessionEvent::AgentStart);
        task.observe(&SessionEvent::TurnStart);
        let mut message = NormalizedMessage::new(
            MessageRole::Assistant,
            vec![
                ContentBlock::Thinking("private chain of thought".into()),
                ContentBlock::Text(
                    "## Summary\n> - [x] Fixed **auth** via `token_check`\n---\n```rust\nlet x = 1;\n```\nSee [docs](https://example.com) and ![icon](https://example.com/i.png) [unclosed".into(),
                ),
            ],
            Value::Null,
        );
        message.stop_reason = Some("end_turn".into());
        task.observe(&SessionEvent::MessageEnd { message });
        // Hidden while task is still active.
        assert_eq!(task.outcome_preview(1, true), None);

        task.observe(&SessionEvent::AgentSettled);
        let preview = task
            .outcome_preview(1, false)
            .expect("settled success preview");
        assert_eq!(
            preview,
            "Summary Fixed auth via token_check let x = 1; See docs and icon [unclosed"
        );
        assert_eq!(validate_outcome_preview(Some(&preview)), Ok(()));

        // Starting a new turn clears the previous turn's preview.
        task.observe(&SessionEvent::TurnStart);
        assert_eq!(task.outcome_preview(1, true), None);
        let mut failed = NormalizedMessage::new(
            MessageRole::Assistant,
            vec![ContentBlock::Text("Should not leak".into())],
            Value::Null,
        );
        failed.stop_reason = Some("error".into());
        task.observe(&SessionEvent::MessageEnd { message: failed });
        task.observe(&SessionEvent::AgentSettled);
        assert_eq!(task.outcome_preview(1, false), None);

        // RetryStart clears preview captured earlier in the active turn.
        task.observe(&SessionEvent::TurnStart);
        let mut transient = NormalizedMessage::new(
            MessageRole::Assistant,
            vec![ContentBlock::Text("Draft answer".into())],
            Value::Null,
        );
        transient.stop_reason = Some("stop".into());
        task.observe(&SessionEvent::MessageEnd { message: transient });
        task.observe(&SessionEvent::RetryStart {
            retry: morino_domain::session::event::RetryInfo {
                attempt: Some(1),
                max_attempts: Some(2),
                delay_ms: Some(10),
            },
            raw: Value::Null,
        });
        task.observe(&SessionEvent::AgentSettled);
        assert_eq!(task.outcome_preview(1, false), None);
    }

    #[test]
    fn outcome_preview_truncates_cjk_and_emoji_on_scalar_boundaries() {
        let long_text = format!("已完成验证🎉{}", "测试内容。".repeat(40));
        let preview =
            extract_outcome_preview(&[ContentBlock::Text(long_text)]).expect("truncated preview");
        assert!(preview.ends_with('…'));
        assert!(preview.chars().count() <= MAX_OUTCOME_PREVIEW_CHARS);
        assert_eq!(validate_outcome_preview(Some(&preview)), Ok(()));
    }
}
