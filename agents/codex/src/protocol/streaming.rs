//! Serializes native item previews into the product's single stream slot.
use octarium_domain::session::{
    event::SessionEvent,
    message::{ContentBlock, MessageDelta, NormalizedMessage},
};
use serde_json::{Value, json};

use super::{MAX_FRAME, MAX_HISTORY, Projection, normalize, token};

pub(super) fn streamable(item: &Value) -> bool {
    matches!(
        item["type"].as_str(),
        Some("agentMessage" | "reasoning" | "plan")
    )
}

/// Reasoning parts have two separate native index spaces. A single thinking
/// preview avoids unstable block indices as summary parts arrive after content.
pub(super) fn preview(item: &Value) -> NormalizedMessage {
    let mut message = normalize(item);
    message.state = Some(octarium_domain::session::activity::ActivityState::Running);
    message
}

impl Projection {
    pub(super) fn show_stream(&mut self, key: &(String, String), events: &mut Vec<SessionEvent>) {
        if let Some(item) = self.items.get(key) {
            let mut message = preview(item);
            self.identify(&mut message, &key.0, item, 0);
            self.streaming = Some(key.clone());
            events.push(SessionEvent::MessageStart { message });
        }
    }

    pub(super) fn stream_delta(
        &mut self,
        method: &str,
        params: &Value,
        events: &mut Vec<SessionEvent>,
    ) -> Result<(), String> {
        if params["threadId"].as_str() != Some(&self.thread) {
            return Err("missing or foreign stream thread identity".into());
        }
        let turn = token(&params["turnId"]).ok_or("missing delta turn ID")?;
        let id = token(&params["itemId"]).ok_or("missing delta item ID")?;
        let key = (turn.to_owned(), id.to_owned());
        // Hydration may already cover buffered lifecycle notifications. Their
        // tuple is canonical; never restart it or turn covered deltas into noise.
        if self.committed.contains(&key) {
            return Ok(());
        }
        if self.turn.as_deref() != Some(turn) {
            return Err("stale Codex stream delta".into());
        }
        let Some(previous) = self.items.get(&key) else {
            // Unmatched evidence is never applied to whichever stream is visible.
            events.push(SessionEvent::Unknown {
                event_type: Some(method.into()),
                raw: params.clone(),
            });
            return Ok(());
        };
        let (kind, field, index_field) = match method {
            "item/agentMessage/delta" => ("agentMessage", "text", None),
            "item/plan/delta" => ("plan", "text", None),
            "item/reasoning/textDelta" => ("reasoning", "content", Some("contentIndex")),
            _ => ("reasoning", "summary", Some("summaryIndex")),
        };
        if previous["type"] != kind {
            return Err("Codex delta kind does not match its item".into());
        }
        let old_bytes = serde_json::to_vec(previous)
            .map_err(|error| error.to_string())?
            .len();
        let mut next = previous.clone();
        let part_added = method == "item/reasoning/summaryPartAdded";
        let delta = if part_added {
            ""
        } else {
            params["delta"]
                .as_str()
                .ok_or("invalid native text delta")?
        };
        if let Some(index_field) = index_field {
            let index = params[index_field]
                .as_u64()
                .filter(|index| *index < 1024)
                .ok_or("invalid or excessive reasoning part index")?
                as usize;
            if next[field].is_null() {
                next[field] = json!([]);
            }
            let parts = next[field]
                .as_array_mut()
                .ok_or("invalid reasoning parts")?;
            while parts.len() <= index {
                parts.push(json!(""));
            }
            let part = parts[index].as_str().ok_or("invalid reasoning part")?;
            if part.len().saturating_add(delta.len()) > MAX_FRAME {
                return Err("Codex streaming text exceeds bound".into());
            }
            parts[index] = json!(format!("{part}{delta}"));
        } else {
            let text = next[field].as_str().ok_or("invalid native item text")?;
            if text.len().saturating_add(delta.len()) > MAX_FRAME {
                return Err("Codex streaming text exceeds bound".into());
            }
            next[field] = json!(format!("{text}{delta}"));
        }
        let new_bytes = serde_json::to_vec(&next)
            .map_err(|error| error.to_string())?
            .len();
        let active_bytes = self
            .active_bytes
            .saturating_sub(old_bytes)
            .saturating_add(new_bytes);
        if new_bytes > MAX_FRAME || active_bytes > MAX_HISTORY {
            return Err("Codex active item byte capacity exceeded".into());
        }
        let switched = self.streaming.as_ref() != Some(&key);
        if switched {
            self.show_stream(&key, events);
        }
        self.items.insert(key.clone(), next);
        self.active_bytes = active_bytes;
        let delta = if kind == "reasoning" {
            let message = preview(&self.items[&key]);
            let ContentBlock::Thinking(content) = &message.blocks[0] else {
                unreachable!()
            };
            MessageDelta::ThinkingEnd {
                index: 0,
                content: content.clone(),
            }
        } else {
            MessageDelta::Text {
                index: 0,
                delta: delta.into(),
            }
        };
        events.push(SessionEvent::MessageUpdate { delta });
        Ok(())
    }
}
