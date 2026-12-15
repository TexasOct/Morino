//! Absolute, bounded usage observations, independent of transcript capacity.
use octarium_domain::session::{
    event::SessionEvent,
    usage::{TokenUsage, UsageObservation, UsageSnapshot},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{Projection, token};

fn count(value: &Value) -> Option<u64> {
    value.as_i64().and_then(|value| value.try_into().ok())
}
fn breakdown(value: &Value) -> Option<TokenUsage> {
    let mut usage = TokenUsage::default();
    usage.input = count(&value["inputTokens"])?;
    usage.cached_input = count(&value["cachedInputTokens"])?;
    usage.cache_write_input = match value.get("cacheWriteInputTokens") {
        Some(value) => count(value)?,
        None => 0,
    };
    usage.output = count(&value["outputTokens"])?;
    usage.reasoning_output = count(&value["reasoningOutputTokens"])?;
    usage.total = count(&value["totalTokens"])?;
    Some(usage)
}
fn decode(record: &Value) -> Option<UsageSnapshot> {
    let native = &record["params"]["tokenUsage"];
    let mut usage = UsageSnapshot::default();
    usage.last = breakdown(&native["last"])?;
    usage.total = breakdown(&native["total"])?;
    // Codex 0.165.0 TokenUsage::tokens_in_context_window returns total_tokens
    // of LAST usage, not the cumulative total or a sum of overlapping subsets.
    usage.context_tokens = Some(usage.last.total);
    usage.context_window = match native.get("modelContextWindow") {
        None | Some(Value::Null) => None,
        Some(value) => Some(count(value)?).filter(|value| *value > 0),
    };
    usage.provider = record["provider"].as_str().map(Into::into);
    usage.model = record["model"].as_str().map(Into::into);
    usage.observation = match record.get("sequence") {
        Some(sequence) => Some(UsageObservation::new(
            serde_json::to_string(&json!([
                "codex-usage",
                token(&record["params"]["threadId"])?
            ]))
            .ok()?,
            sequence.as_u64()?,
        )),
        None => None,
    };
    usage.raw = record["params"].clone();
    Some(usage)
}

impl Projection {
    fn native_items_digest(&self) -> String {
        let items: Vec<_> = self
            .records
            .iter()
            .map(|record| (&record["turnId"], &record["item"]))
            .collect();
        Sha256::digest(serde_json::to_vec(&items).expect("JSON values serialize"))
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    pub(super) fn valid_usage(&self, params: &Value) -> bool {
        params["threadId"].as_str() == Some(&self.thread)
            && token(&params["turnId"]).is_some()
            && decode(&json!({"params":params})).is_some()
            && serde_json::to_vec(params).is_ok_and(|bytes| bytes.len() <= 64 * 1024)
    }

    pub(super) fn usage_notification(
        &mut self,
        params: &Value,
    ) -> Result<Option<SessionEvent>, String> {
        if !self.valid_usage(params) {
            return Ok(None);
        }
        let turn = token(&params["turnId"]).expect("validated usage turn");
        // A late old-turn observation must not overwrite a newer turn's usage
        // or borrow the current selection's identity after a model switch.
        if self
            .last_turn
            .as_deref()
            .is_some_and(|latest| latest != turn)
        {
            self.control
                .insert("thread/tokenUsage/updated:stale".into(), params.clone());
            return Ok(None);
        }
        if !self.turn_models.contains_key(turn) {
            // Public history does not report usage. A subscription replay for
            // a hydrated turn cannot certify current occupancy. Retain evidence
            // without inventing counts or replacing newer live observations.
            self.control.insert(
                "thread/tokenUsage/updated:historical".into(),
                params.clone(),
            );
            return Ok(None);
        }
        let identity = self.turn_models.get(turn).and_then(Option::as_ref);
        let mut record = json!({"params":params,
            "provider":identity.map(|model| &model.provider), "model":identity.map(|model| &model.id),
            "nativeItemsHash":self.native_items_digest()});
        if self.usage_record.as_ref().is_some_and(|previous| {
            previous["params"] == record["params"]
                && previous["nativeItemsHash"] == record["nativeItemsHash"]
        }) {
            return Ok(None);
        }
        self.usage_sequence = self
            .usage_sequence
            .checked_add(1)
            .ok_or("Codex usage sequence exhausted")?;
        record["sequence"] = json!(self.usage_sequence);
        let usage = decode(&record).expect("validated usage");
        self.usage_record = Some(record);
        self.usage = Some(usage.clone());
        Ok(Some(SessionEvent::UsageUpdated(usage)))
    }
}
