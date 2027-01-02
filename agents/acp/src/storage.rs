//! Session-private memory-first spill storage. Small and ordinary sessions stay
//! in memory with zero disk I/O; oversized sessions spill into a private
//! append-only temporary file that is removed when the owner closes.
use std::{
    collections::HashMap,
    io::{Read as _, Seek as _, SeekFrom, Write as _},
    sync::Mutex,
};

use agent_client_protocol::v1::schema::{
    ContentBlock, SessionNotification, SessionUpdate, ToolCallContent,
};
use morino_domain::session::{
    history::{EntryMeta, SessionEntry, SessionEntryKind},
    message::NormalizedMessage,
};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use tempfile::NamedTempFile;

const DEFAULT_SPILL_THRESHOLD_BYTES: usize = 8 * 1024 * 1024;

struct SpillFile {
    // Drop the handle before unlinking if needed; NamedTempFile cleans up on drop.
    file: NamedTempFile,
    write_offset: u64,
}

impl SpillFile {
    fn new() -> Result<Self, String> {
        let file = NamedTempFile::new().map_err(|error| error.to_string())?;
        Ok(Self {
            file,
            write_offset: 0,
        })
    }

    fn append(&mut self, bytes: &[u8]) -> Result<(u64, usize), String> {
        let offset = self.write_offset;
        let file = self.file.as_file_mut();
        file.seek(SeekFrom::Start(offset))
            .map_err(|error| error.to_string())?;
        file.write_all(bytes).map_err(|error| error.to_string())?;
        self.write_offset = offset
            .checked_add(u64::try_from(bytes.len()).map_err(|_| "ACP spill offset overflow")?)
            .ok_or_else(|| "ACP spill file size overflow".to_owned())?;
        Ok((offset, bytes.len()))
    }

    fn read(&mut self, offset: u64, len: usize) -> Result<Vec<u8>, String> {
        let file = self.file.as_file_mut();
        file.seek(SeekFrom::Start(offset))
            .map_err(|error| error.to_string())?;
        let mut buf = vec![0_u8; len];
        file.read_exact(&mut buf)
            .map_err(|error| error.to_string())?;
        Ok(buf)
    }
}

enum StoredValue {
    Inline(Vec<u8>),
    Spilled { offset: u64, len: usize },
}

struct Record {
    position: usize,
    value: StoredValue,
}

#[derive(Default)]
struct Lane {
    by_id: HashMap<String, Record>,
    order: Vec<String>,
}

struct StoreInner {
    spill_threshold: usize,
    inline_bytes: usize,
    spill: Option<SpillFile>,
    lanes: HashMap<String, Lane>,
}

impl StoreInner {
    fn new(spill_threshold: usize) -> Self {
        Self {
            spill_threshold,
            inline_bytes: 0,
            spill: None,
            lanes: HashMap::new(),
        }
    }

    fn spill_existing(&mut self) -> Result<&mut SpillFile, String> {
        if self.spill.is_none() {
            let mut spill = SpillFile::new()?;
            for lane in self.lanes.values_mut() {
                for id in &lane.order {
                    let Some(record) = lane.by_id.get_mut(id) else {
                        continue;
                    };
                    if let StoredValue::Inline(existing) = &record.value {
                        let (offset, len) = spill.append(existing)?;
                        record.value = StoredValue::Spilled { offset, len };
                    }
                }
            }
            self.inline_bytes = 0;
            self.spill = Some(spill);
        }
        Ok(self.spill.as_mut().expect("initialized spill file"))
    }

    fn put_bytes(&mut self, lane_name: &str, id: &str, bytes: Vec<u8>) -> Result<(), String> {
        if let Some(old_len) = self
            .lanes
            .get_mut(lane_name)
            .and_then(|lane| lane.by_id.get_mut(id))
            .and_then(|record| {
                if let StoredValue::Inline(old) = &mut record.value {
                    let len = old.len();
                    old.clear();
                    Some(len)
                } else {
                    None
                }
            })
        {
            self.inline_bytes = self.inline_bytes.saturating_sub(old_len);
        }

        let stored = if self.spill.is_none()
            && self.inline_bytes.saturating_add(bytes.len()) <= self.spill_threshold
        {
            self.inline_bytes = self.inline_bytes.saturating_add(bytes.len());
            StoredValue::Inline(bytes)
        } else {
            let spill = self.spill_existing()?;
            let (offset, len) = spill.append(&bytes)?;
            StoredValue::Spilled { offset, len }
        };

        let lane = self.lanes.entry(lane_name.to_owned()).or_default();
        if let Some(record) = lane.by_id.get_mut(id) {
            record.value = stored;
        } else {
            let position = lane.order.len();
            lane.order.push(id.to_owned());
            lane.by_id.insert(
                id.to_owned(),
                Record {
                    position,
                    value: stored,
                },
            );
        }
        Ok(())
    }

    fn decode_record<T: DeserializeOwned>(
        spill: &mut Option<SpillFile>,
        record: &Record,
    ) -> Result<T, String> {
        match &record.value {
            StoredValue::Inline(bytes) => {
                serde_json::from_slice(bytes).map_err(|error| error.to_string())
            }
            StoredValue::Spilled { offset, len } => {
                let spill = spill
                    .as_mut()
                    .ok_or_else(|| "ACP spill file missing".to_owned())?;
                let bytes = spill.read(*offset, *len)?;
                serde_json::from_slice(&bytes).map_err(|error| error.to_string())
            }
        }
    }
}

pub(crate) struct Store {
    state: Mutex<StoreInner>,
}

impl Default for Store {
    fn default() -> Self {
        Self::with_spill_threshold(DEFAULT_SPILL_THRESHOLD_BYTES)
    }
}

impl Store {
    pub(crate) fn with_spill_threshold(spill_threshold: usize) -> Self {
        Self {
            state: Mutex::new(StoreInner::new(spill_threshold)),
        }
    }

    fn with<T>(
        &self,
        action: impl FnOnce(&mut StoreInner) -> Result<T, String>,
    ) -> Result<T, String> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| "ACP storage lock poisoned".to_owned())?;
        action(&mut state)
    }

    pub(crate) fn put<T: Serialize>(&self, lane: &str, id: &str, value: &T) -> Result<(), String> {
        let payload = serde_json::to_vec(value).map_err(|error| error.to_string())?;
        self.with(|inner| inner.put_bytes(lane, id, payload))
    }

    pub(crate) fn get<T: DeserializeOwned>(
        &self,
        lane: &str,
        id: &str,
    ) -> Result<Option<T>, String> {
        self.with(|inner| {
            let StoreInner { lanes, spill, .. } = inner;
            let Some(record) = lanes.get(lane).and_then(|l| l.by_id.get(id)) else {
                return Ok(None);
            };
            StoreInner::decode_record(spill, record).map(Some)
        })
    }

    #[cfg(test)]
    pub(crate) fn contains(&self, lane: &str, id: &str) -> Result<bool, String> {
        self.with(|inner| {
            Ok(inner
                .lanes
                .get(lane)
                .is_some_and(|l| l.by_id.contains_key(id)))
        })
    }

    /// Cursor validation and the suffix come from the same immutable order.
    /// Full responses remain explicit allocations required by the History port.
    pub(crate) fn entries(&self, after: Option<&str>) -> Result<Option<Vec<SessionEntry>>, String> {
        self.with(|inner| {
            let StoreInner { lanes, spill, .. } = inner;
            let Some(history) = lanes.get("history") else {
                return Ok(if after.is_some() {
                    None
                } else {
                    Some(Vec::new())
                });
            };
            let start = if let Some(id) = after {
                let Some(record) = history.by_id.get(id) else {
                    return Ok(None);
                };
                record.position + 1
            } else {
                0
            };
            let mut entries = Vec::with_capacity(history.order.len().saturating_sub(start));
            for id in &history.order[start..] {
                let Some(record) = history.by_id.get(id) else {
                    return Err("Missing ACP history record".to_owned());
                };
                let value: Value = StoreInner::decode_record(spill, record)?;
                entries.push(decode_entry(value)?);
            }
            Ok(Some(entries))
        })
    }

    pub(crate) fn put_entry(&self, entry: &SessionEntry) -> Result<(), String> {
        let (id, payload) = encode_entry_bytes(entry)?;
        self.with(|inner| inner.put_bytes("history", id, payload))
    }

    pub(crate) fn put_entries(&self, entries: &[SessionEntry]) -> Result<(), String> {
        if entries.is_empty() {
            return Ok(());
        }
        self.with(|inner| {
            for entry in entries {
                let (id, payload) = encode_entry_bytes(entry)?;
                inner.put_bytes("history", id, payload)?;
            }
            Ok(())
        })
    }

    pub(crate) fn entry(&self, id: &str) -> Result<Option<SessionEntry>, String> {
        self.get::<Value>("history", id)?
            .map(decode_entry)
            .transpose()
    }

    pub(crate) fn put_message(&self, id: &str, message: &NormalizedMessage) -> Result<(), String> {
        self.put("messages", id, &crate::history::encode(message))
    }

    pub(crate) fn message(&self, id: &str) -> Result<Option<NormalizedMessage>, String> {
        self.get::<Value>("messages", id)?
            .map(|raw| {
                let meta = EntryMeta::new(Some(id.to_owned()), None, None, raw);
                let entry = crate::history::retained(&[meta], None)
                    .map_err(|error| format!("{error:?}"))?
                    .entries
                    .into_iter()
                    .next()
                    .ok_or_else(|| "Missing ACP message".to_owned())?;
                let SessionEntryKind::Message(mut message) = entry.kind else {
                    return Err("Invalid ACP message".into());
                };
                // Accumulators are source messages, not yet committed entries.
                message.source_entry_id = None;
                Ok(message)
            })
            .transpose()
    }

    #[cfg(test)]
    fn is_spilled(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .spill
            .is_some()
    }

    #[cfg(test)]
    fn inline_bytes(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .inline_bytes
    }
}

fn encode_entry_bytes(entry: &SessionEntry) -> Result<(&str, Vec<u8>), String> {
    let id = entry
        .meta
        .id
        .as_deref()
        .ok_or("ACP history entry has no identity")?;
    let SessionEntryKind::Message(message) = &entry.kind else {
        return Err("ACP retained a non-message history entry".into());
    };
    let payload = serde_json::to_vec(&json!({
        "id": entry.meta.id,
        "parent": entry.meta.parent_id,
        "time": entry.meta.timestamp,
        "raw": entry.meta.raw,
        "message": crate::history::encode(message),
    }))
    .map_err(|error| error.to_string())?;
    Ok((id, payload))
}

enum ReplayBacking {
    Memory {
        items: Vec<SessionNotification>,
        approx_bytes: usize,
    },
    Spilled {
        file: SpillFile,
        records: Vec<(u64, usize)>,
    },
}

/// The Load callback owns this capture until its receive-ordered response
/// frontier. Ordinary replays stay typed in memory; huge sessions spill to a
/// private temporary file without a session-length queue budget.
pub(crate) struct ReplayCapture {
    backing: Mutex<ReplayBacking>,
    spill_threshold: usize,
    len: usize,
}

impl Default for ReplayCapture {
    fn default() -> Self {
        Self::with_spill_threshold(DEFAULT_SPILL_THRESHOLD_BYTES)
    }
}

impl ReplayCapture {
    pub(crate) fn with_spill_threshold(spill_threshold: usize) -> Self {
        Self {
            backing: Mutex::new(ReplayBacking::Memory {
                items: Vec::new(),
                approx_bytes: 0,
            }),
            spill_threshold,
            len: 0,
        }
    }

    pub(crate) fn push(&mut self, update: &SessionNotification) -> Result<(), String> {
        let item_bytes = approx_notification_bytes(update);
        let mut backing = self
            .backing
            .lock()
            .map_err(|_| "ACP replay storage lock poisoned".to_owned())?;
        let transition = match &mut *backing {
            ReplayBacking::Memory {
                items,
                approx_bytes,
            } => {
                if approx_bytes.saturating_add(item_bytes) <= self.spill_threshold {
                    *approx_bytes = approx_bytes.saturating_add(item_bytes);
                    items.push(update.clone());
                    None
                } else {
                    let mut file = SpillFile::new()?;
                    let mut records = Vec::with_capacity(items.len() + 1);
                    for existing in items.drain(..) {
                        let bytes =
                            serde_json::to_vec(&existing).map_err(|error| error.to_string())?;
                        records.push(file.append(&bytes)?);
                    }
                    let bytes = serde_json::to_vec(update).map_err(|error| error.to_string())?;
                    records.push(file.append(&bytes)?);
                    Some(ReplayBacking::Spilled { file, records })
                }
            }
            ReplayBacking::Spilled { file, records } => {
                let bytes = serde_json::to_vec(update).map_err(|error| error.to_string())?;
                records.push(file.append(&bytes)?);
                None
            }
        };
        if let Some(spilled) = transition {
            *backing = spilled;
        }
        self.len += 1;
        Ok(())
    }

    #[cfg(test)]
    fn is_spilled(&self) -> bool {
        matches!(
            *self.backing.lock().unwrap_or_else(|e| e.into_inner()),
            ReplayBacking::Spilled { .. }
        )
    }
}

fn approx_content_bytes(block: &ContentBlock) -> usize {
    match block {
        ContentBlock::Text(text) => text.text.len(),
        ContentBlock::Image(image) => image.data.len() + image.mime_type.len(),
        ContentBlock::Audio(audio) => audio.data.len() + audio.mime_type.len(),
        ContentBlock::ResourceLink(link) => link.uri.len() + link.name.len(),
        _ => 256,
    }
}

fn approx_notification_bytes(notification: &SessionNotification) -> usize {
    let payload = match &notification.update {
        SessionUpdate::UserMessageChunk(chunk)
        | SessionUpdate::AgentMessageChunk(chunk)
        | SessionUpdate::AgentThoughtChunk(chunk) => approx_content_bytes(&chunk.content),
        SessionUpdate::ToolCall(call) => {
            call.title.len()
                + call
                    .content
                    .iter()
                    .map(|c| match c {
                        ToolCallContent::Content(value) => approx_content_bytes(&value.content),
                        ToolCallContent::Diff(diff) => {
                            diff.path.as_os_str().len()
                                + diff.old_text.as_deref().map_or(0, str::len)
                                + diff.new_text.len()
                                + 64
                        }
                        _ => 128,
                    })
                    .sum::<usize>()
        }
        SessionUpdate::ToolCallUpdate(update) => update
            .fields
            .content
            .as_ref()
            .map(|items| {
                items
                    .iter()
                    .map(|c| match c {
                        ToolCallContent::Content(value) => approx_content_bytes(&value.content),
                        ToolCallContent::Diff(diff) => {
                            diff.path.as_os_str().len()
                                + diff.old_text.as_deref().map_or(0, str::len)
                                + diff.new_text.len()
                                + 64
                        }
                        _ => 128,
                    })
                    .sum::<usize>()
            })
            .unwrap_or(64),
        SessionUpdate::Plan(plan) => plan
            .entries
            .iter()
            .map(|entry| entry.content.len() + 32)
            .sum(),
        _ => 128,
    };
    payload.saturating_add(256)
}

pub(crate) trait ReplaySource {
    fn len(&self) -> usize;
    fn get(&self, index: usize) -> Result<SessionNotification, String>;
}
impl ReplaySource for ReplayCapture {
    fn len(&self) -> usize {
        self.len
    }
    fn get(&self, index: usize) -> Result<SessionNotification, String> {
        let mut backing = self
            .backing
            .lock()
            .map_err(|_| "ACP replay storage lock poisoned".to_owned())?;
        match &mut *backing {
            ReplayBacking::Memory { items, .. } => items
                .as_slice()
                .get(index)
                .cloned()
                .ok_or_else(|| "Missing ACP replay record".into()),
            ReplayBacking::Spilled { file, records } => {
                let &(offset, len) = records
                    .get(index)
                    .ok_or_else(|| "Missing ACP replay record".to_owned())?;
                let bytes = file.read(offset, len)?;
                serde_json::from_slice(&bytes).map_err(|error| error.to_string())
            }
        }
    }
}
#[cfg(test)]
impl ReplaySource for Vec<SessionNotification> {
    fn len(&self) -> usize {
        Vec::len(self)
    }
    fn get(&self, index: usize) -> Result<SessionNotification, String> {
        self.as_slice()
            .get(index)
            .cloned()
            .ok_or_else(|| "Missing fixture replay record".into())
    }
}

fn decode_entry(value: Value) -> Result<SessionEntry, String> {
    let optional = |field: &str| -> Result<Option<String>, String> {
        match &value[field] {
            Value::Null => Ok(None),
            Value::String(text) => Ok(Some(text.clone())),
            _ => Err("Invalid ACP history identity".into()),
        }
    };
    let meta = EntryMeta::new(
        optional("id")?,
        optional("parent")?,
        optional("time")?,
        value["raw"].clone(),
    );
    let encoded = EntryMeta::new(
        meta.id.clone(),
        meta.parent_id.clone(),
        meta.timestamp.clone(),
        value["message"].clone(),
    );
    let mut entry = crate::history::retained(&[encoded], None)
        .map_err(|error| format!("{error:?}"))?
        .entries
        .into_iter()
        .next()
        .ok_or_else(|| "Missing ACP history entry".to_owned())?;
    entry.meta = meta;
    Ok(entry)
}

#[cfg(test)]
mod tests {
    use morino_domain::session::{
        history::SessionEntryKind,
        message::{ContentBlock, MessageRole, NormalizedMessage},
    };

    use super::*;

    fn test_entry(id: &str, text: &str) -> SessionEntry {
        let mut message = NormalizedMessage::new(
            MessageRole::Assistant,
            vec![ContentBlock::Text(text.into())],
            Value::Null,
        );
        message.source_entry_id = Some(id.into());
        SessionEntry {
            meta: EntryMeta::new(Some(id.into()), None, None, Value::Null),
            kind: SessionEntryKind::Message(message),
        }
    }

    #[test]
    fn store_stays_in_memory_under_threshold_and_preserves_insertion_order_on_overwrite() {
        let store = Store::default();
        store
            .put_entries(&[test_entry("a", "one"), test_entry("b", "two")])
            .unwrap();
        store.put_entry(&test_entry("a", "one-updated")).unwrap();
        store.put_entry(&test_entry("c", "three")).unwrap();

        assert!(!store.is_spilled());
        assert!(store.contains("history", "a").unwrap());
        assert!(!store.contains("history", "missing").unwrap());

        let all = store.entries(None).unwrap().unwrap();
        let ids: Vec<_> = all
            .iter()
            .map(|entry| entry.meta.id.as_deref().unwrap())
            .collect();
        assert_eq!(ids, vec!["a", "b", "c"]);
        let SessionEntryKind::Message(first) = &all[0].kind else {
            panic!("expected message");
        };
        assert_eq!(first.plain_text(), "one-updated");

        let suffix = store.entries(Some("a")).unwrap().unwrap();
        let suffix_ids: Vec<_> = suffix
            .iter()
            .map(|entry| entry.meta.id.as_deref().unwrap())
            .collect();
        assert_eq!(suffix_ids, vec!["b", "c"]);
        assert!(store.entries(Some("missing")).unwrap().is_none());
    }

    #[test]
    fn store_spills_transparently_above_threshold_without_losing_entries_or_order() {
        let store = Store::with_spill_threshold(600);
        let first = test_entry("e1", &"a".repeat(200));
        let second = test_entry("e2", &"b".repeat(200));
        let third = test_entry("e3", &"c".repeat(200));

        store.put_entry(&first).unwrap();
        assert!(!store.is_spilled());
        store.put_entries(&[second.clone(), third.clone()]).unwrap();
        assert!(store.is_spilled());
        assert_eq!(store.inline_bytes(), 0);

        let updated_first = test_entry("e1", &"d".repeat(220));
        store.put_entry(&updated_first).unwrap();
        assert_eq!(store.entry("e1").unwrap().as_ref(), Some(&updated_first));

        let all = store.entries(None).unwrap().unwrap();
        assert_eq!(all, vec![updated_first, second.clone(), third.clone()]);
        assert_eq!(
            store.entries(Some("e1")).unwrap().unwrap(),
            vec![second, third]
        );
    }

    #[test]
    fn replay_capture_stays_in_memory_then_spills_losslessly_above_threshold() {
        let make = |text: String| -> SessionNotification {
            serde_json::from_value(json!({
                "sessionId": "session",
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": { "type": "text", "text": text }
                }
            }))
            .unwrap()
        };

        let mut capture = ReplayCapture::with_spill_threshold(600);
        let n1 = make("short".into());
        let n2 = make("x".repeat(500));
        let n3 = make("y".repeat(500));

        capture.push(&n1).unwrap();
        assert!(!capture.is_spilled());
        capture.push(&n2).unwrap();
        assert!(capture.is_spilled());
        capture.push(&n3).unwrap();

        assert_eq!(capture.len(), 3);
        assert_eq!(capture.get(0).unwrap(), n1);
        assert_eq!(capture.get(1).unwrap(), n2);
        assert_eq!(capture.get(2).unwrap(), n3);
        assert!(capture.get(3).is_err());
    }
}
