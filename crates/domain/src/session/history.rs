use std::{
    borrow::Cow,
    io::{Read as _, Write as _},
    ops::{Deref, DerefMut},
    sync::Arc,
};

use flate2::{Compression, read::DeflateDecoder, write::DeflateEncoder};
use serde_json::{Value, value::RawValue};

use super::message::NormalizedMessage;

mod raw_json;

#[derive(Clone, Debug, PartialEq)]
pub struct HistoryBatch {
    pub entries: Vec<SessionEntry>,
    pub leaf_id: Option<String>,
    /// Absolute non-transcript metadata; absence is not a usage-clear observation.
    pub usage: Option<super::usage::UsageSnapshot>,
    /// Read-only lifecycle observations, not native transcript entries/cursors.
    /// An empty set does not erase newer live observations.
    pub hooks: Vec<super::hook::HookObservation>,
    pub hook_retention: Option<super::hook::HookRetention>,
}

impl HistoryBatch {
    /// Select exact active ancestry, rejecting duplicate IDs and cycles. An
    /// omitted ancestor ends a bounded prefix; an unknown leaf selects no rows.
    pub fn child_ancestry(&self) -> Result<Self, String> {
        let mut entries = std::collections::HashMap::new();
        for entry in &self.entries {
            if matches!(entry.kind, SessionEntryKind::SessionHeader) {
                continue;
            }
            let id = entry
                .meta
                .id
                .as_ref()
                .filter(|id| !id.is_empty())
                .ok_or("missing child entry ID")?;
            if entries.insert(id, entry).is_some() {
                return Err("duplicate child entry ID".into());
            }
        }
        let mut selected = Vec::new();
        let mut visited = std::collections::HashSet::new();
        let mut current = self.leaf_id.as_ref();
        while let Some(id) = current {
            if !visited.insert(id) {
                return Err("child ancestry cycle".into());
            }
            let Some(entry) = entries.get(id) else {
                break;
            };
            selected.push((*entry).clone());
            current = entry.meta.parent_id.as_ref();
        }
        selected.reverse();
        Ok(Self {
            entries: selected,
            leaf_id: self.leaf_id.clone(),
            usage: self.usage.clone(),
            hooks: self.hooks.clone(),
            hook_retention: self.hook_retention.clone(),
        })
    }
}

/// Original JSON value, shared by the metadata and hidden-history projection.
#[derive(Clone, Debug)]
pub struct HistoryRaw(Option<Arc<RawStorage>>);

#[derive(Debug)]
enum RawStorage {
    Value(Value),
    Json(Box<RawValue>),
    Deflate(Box<[u8]>),
}

const COMPACT_TEXT_THRESHOLD: usize = 128;
const COMPACT_DEFLATE_THRESHOLD: usize = 512;

impl HistoryRaw {
    pub fn is_null(&self) -> bool {
        match self.0.as_deref() {
            None => true,
            Some(RawStorage::Value(value)) => value.is_null(),
            _ => false,
        }
    }

    /// Uncompressed JSON bytes charged to retained payload limits.
    pub fn json_len(&self) -> usize {
        match self.0.as_deref() {
            None => 4,
            Some(RawStorage::Json(json)) => json.get().len(),
            Some(RawStorage::Value(value)) => value.to_string().len(),
            Some(RawStorage::Deflate(bytes)) => {
                std::io::copy(&mut DeflateDecoder::new(&bytes[..]), &mut std::io::sink())
                    .expect("verified compressed history JSON") as usize
            }
        }
    }

    /// Pack opaque records without changing the parsed JSON value. Fall back if
    /// the configured JSON parser cannot round-trip an exact number.
    pub fn compact(value: Value) -> Self {
        fn has_f64(value: &Value) -> bool {
            match value {
                Value::Number(number) => number.is_f64(),
                Value::Array(items) => items.iter().any(has_f64),
                Value::Object(fields) => fields.values().any(has_f64),
                _ => false,
            }
        }
        fn exact(a: &Value, b: &Value) -> bool {
            match (a, b) {
                (Value::Number(a), Value::Number(b)) if a.is_f64() && b.is_f64() => {
                    a.as_f64().map(f64::to_bits) == b.as_f64().map(f64::to_bits)
                }
                (Value::Object(a), Value::Object(b)) => {
                    a.len() == b.len()
                        && a.iter()
                            .all(|(k, v)| b.get(k).is_some_and(|other| exact(v, other)))
                }
                (Value::Array(a), Value::Array(b)) => {
                    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| exact(a, b))
                }
                _ => a == b,
            }
        }
        if value.is_null() {
            return Self(None);
        }
        if let Ok(encoded) = serde_json::to_string(&value)
            && encoded.len() >= COMPACT_TEXT_THRESHOLD
            && (!has_f64(&value)
                || serde_json::from_str(&encoded).is_ok_and(|decoded| exact(&decoded, &value)))
        {
            if encoded.len() >= COMPACT_DEFLATE_THRESHOLD {
                let mut encoder = DeflateEncoder::new(Vec::new(), Compression::fast());
                if encoder.write_all(encoded.as_bytes()).is_ok()
                    && let Ok(compressed) = encoder.finish()
                    && compressed.len() <= encoded.len() * 3 / 4
                {
                    return Self(Some(Arc::new(RawStorage::Deflate(
                        compressed.into_boxed_slice(),
                    ))));
                }
            }
            let json = RawValue::from_string(encoded).expect("serialized history JSON");
            return Self(Some(Arc::new(RawStorage::Json(json))));
        }
        Self(Some(Arc::new(RawStorage::Value(value))))
    }

    pub fn value(&self) -> Cow<'_, Value> {
        match self.0.as_deref() {
            None => Cow::Borrowed(&Value::Null),
            Some(RawStorage::Value(value)) => Cow::Borrowed(value),
            Some(RawStorage::Json(json)) => {
                Cow::Owned(serde_json::from_str(json.get()).expect("verified history JSON"))
            }
            Some(RawStorage::Deflate(bytes)) => {
                let mut decoder = DeflateDecoder::new(&bytes[..]);
                let mut decoded = Vec::new();
                decoder
                    .read_to_end(&mut decoded)
                    .expect("verified compressed history JSON");
                Cow::Owned(serde_json::from_slice(&decoded).expect("verified history JSON"))
            }
        }
    }

    pub fn value_mut(&mut self) -> &mut Value {
        if !matches!(
            self.0.as_mut().and_then(Arc::get_mut),
            Some(RawStorage::Value(_))
        ) {
            self.0 = Some(Arc::new(RawStorage::Value(self.value().into_owned())));
        }
        let Some(RawStorage::Value(value)) = self.0.as_mut().and_then(Arc::get_mut) else {
            unreachable!("exclusive history JSON")
        };
        value
    }

    pub fn ptr_eq(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        }
    }
}

impl From<Value> for HistoryRaw {
    fn from(value: Value) -> Self {
        Self::compact(value)
    }
}

impl PartialEq for HistoryRaw {
    fn eq(&self, other: &Self) -> bool {
        self.ptr_eq(other)
            || matches!((self.0.as_deref(), other.0.as_deref()),
                (Some(RawStorage::Json(a)), Some(RawStorage::Json(b))) if a.get() == b.get())
            || matches!((self.0.as_deref(), other.0.as_deref()),
                (Some(RawStorage::Deflate(a)), Some(RawStorage::Deflate(b))) if a == b)
            || self.value() == other.value()
    }
}

impl PartialEq<Value> for HistoryRaw {
    fn eq(&self, other: &Value) -> bool {
        self.value().as_ref() == other
    }
}

impl serde::Serialize for HistoryRaw {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.0.as_deref() {
            Some(RawStorage::Json(json)) => json.serialize(serializer),
            Some(RawStorage::Deflate(bytes)) => {
                let mut decoded = String::new();
                DeflateDecoder::new(&bytes[..])
                    .read_to_string(&mut decoded)
                    .expect("verified compressed history JSON");
                let raw: &RawValue = serde_json::from_str(&decoded).expect("verified history JSON");
                raw.serialize(serializer)
            }
            _ => self.value().as_ref().serialize(serializer),
        }
    }
}

impl<'de> serde::Deserialize<'de> for HistoryRaw {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        raw_json::deserialize(deserializer)
    }
}

/// Shared original entry bytes and identity; snapshots never duplicate its JSON tree.
#[derive(Clone, Debug)]
pub struct EntryMeta(Arc<EntryMetadata>);

impl PartialEq for EntryMeta {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || self.0 == other.0
    }
}

/// Proven classification of a native entry relative to the chat transcript.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CanonicalEntryKind {
    /// The producer type was not recognized, so branch completeness is unproven.
    #[default]
    Unknown,
    /// A native transcript message that belongs on the canonical branch.
    Message,
    /// A known non-message entry that cannot contribute a message ID.
    Other,
}

/// Adapter-certified continuity evidence for entries in one pinned history page.
///
/// Regular paging works when this is absent. When present, each listed entry
/// index is certified by the adapter within this pinned view to carry complete,
/// source-owned `(meta.id, meta.parent_id)` predecessor links, without relying
/// on transport order or omitting uncertified sibling fragments.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct HistoryPageContinuity {
    /// Strictly increasing 0-based indices into the enclosing page's `entries`.
    pub certified_entries: Vec<u16>,
}

impl HistoryPageContinuity {
    pub fn from_mask(mask: &[bool]) -> Self {
        let certified_entries = mask
            .iter()
            .enumerate()
            .filter_map(|(index, &certified)| {
                certified.then(|| u16::try_from(index).ok()).flatten()
            })
            .collect();
        Self { certified_entries }
    }

    pub fn all(entry_count: usize) -> Self {
        Self::from_mask(&vec![true; entry_count])
    }

    pub fn is_valid_for(&self, entry_count: usize) -> bool {
        let mut previous = None;
        for &index in &self.certified_entries {
            if usize::from(index) >= entry_count || previous.is_some_and(|prev| prev >= index) {
                return false;
            }
            previous = Some(index);
        }
        true
    }

    pub fn is_certified(&self, index: usize) -> bool {
        u16::try_from(index)
            .ok()
            .is_some_and(|index| self.certified_entries.binary_search(&index).is_ok())
    }
}

#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct EntryMetadata {
    pub id: Option<String>,
    pub parent_id: Option<String>,
    pub timestamp: Option<String>,
    pub raw: HistoryRaw,
    /// Confirmed only when a typed entry kind was applied; appended observations
    /// remain [`CanonicalEntryKind::Unknown`] until reconciled.
    pub canonical_kind: CanonicalEntryKind,
}

impl EntryMeta {
    pub fn new(
        id: Option<String>,
        parent_id: Option<String>,
        timestamp: Option<String>,
        raw: impl Into<HistoryRaw>,
    ) -> Self {
        Self(Arc::new(EntryMetadata {
            id,
            parent_id,
            timestamp,
            raw: raw.into(),
            canonical_kind: CanonicalEntryKind::Unknown,
        }))
    }

    /// Metadata-only row for an observer window that deliberately drops raw content.
    pub fn without_raw(
        id: Option<String>,
        parent_id: Option<String>,
        timestamp: Option<String>,
    ) -> Self {
        Self::new(id, parent_id, timestamp, Value::Null)
    }
}

impl EntryMeta {
    /// Compare source-owned metadata, ignoring the derived canonical class.
    ///
    /// Unconfirmed observations are retained before classification; a later
    /// confirmed row with the same source metadata is the same observation.
    pub(crate) fn same_source(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
            || (self.id == other.id
                && self.parent_id == other.parent_id
                && self.timestamp == other.timestamp
                && self.raw == other.raw)
    }
}

impl Deref for EntryMeta {
    type Target = EntryMetadata;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl DerefMut for EntryMeta {
    fn deref_mut(&mut self) -> &mut Self::Target {
        Arc::make_mut(&mut self.0)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SessionEntry {
    pub meta: EntryMeta,
    pub kind: SessionEntryKind,
}

impl SessionEntry {
    /// Compare a pending observation with confirmation evidence without
    /// treating the derived canonical class as a source conflict.
    pub(crate) fn same_unclassified(&self, other: &Self) -> bool {
        self.meta.same_source(&other.meta) && self.kind == other.kind
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum SessionEntryKind {
    Message(NormalizedMessage),
    ModelChange {
        provider: Option<String>,
        model_id: Option<String>,
    },
    ThinkingLevelChange {
        level: Option<String>,
    },
    Usage,
    /// Source-owned model-context metadata; does not alter transcript history.
    ContextMetadata,
    CustomState {
        custom_type: Option<String>,
    },
    CustomMessage(NormalizedMessage),
    Label,
    SessionInfo {
        name: Option<String>,
    },
    BranchSummary(NormalizedMessage),
    Compaction(NormalizedMessage),
    /// Completed native compaction with no exposed summary. Not a chat message.
    CompactionMarker,
    SessionHeader,
    Unknown {
        entry_type: Option<String>,
    },
}

impl SessionEntryKind {
    pub(crate) fn canonical_kind(&self) -> CanonicalEntryKind {
        match self {
            Self::Message(_) | Self::CustomMessage(_) | Self::BranchSummary(_) => {
                CanonicalEntryKind::Message
            }
            Self::ModelChange { .. }
            | Self::ThinkingLevelChange { .. }
            | Self::Usage
            | Self::ContextMetadata
            | Self::CustomState { .. }
            | Self::Label
            | Self::SessionInfo { .. }
            | Self::Compaction(_)
            | Self::CompactionMarker
            | Self::SessionHeader => CanonicalEntryKind::Other,
            Self::Unknown { .. } => CanonicalEntryKind::Unknown,
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn compact_selects_value_json_and_deflate_tiers_without_losing_exactness() {
        let small = json!({"k": 1});
        let compacted_small = HistoryRaw::compact(small.clone());
        assert!(matches!(compacted_small.value(), Cow::Borrowed(_)));
        assert_eq!(compacted_small, small);

        let medium = json!({
            "type": "message",
            "id": "m-1",
            "parentId": "m-0",
            "message": {"role": "user", "content": "abcdefghijklmnopqrstuvwxyz0123456789abcdefghijklmnopqrstuvwxyz"}
        });
        let compacted_medium = HistoryRaw::compact(medium.clone());
        assert!(matches!(
            compacted_medium.0.as_deref(),
            Some(RawStorage::Json(_))
        ));
        assert_eq!(compacted_medium, medium);
        assert_eq!(compacted_medium, HistoryRaw::from(medium.clone()));

        let large_compressible = json!({
            "type": "message",
            "payload": "hello-world-".repeat(200),
            "neg_zero": -0.0,
            "float": 0.125,
            "u64_max": u64::MAX,
            "i64_min": i64::MIN
        });
        let mut compacted_large = HistoryRaw::compact(large_compressible.clone());
        assert!(matches!(
            compacted_large.0.as_deref(),
            Some(RawStorage::Deflate(_))
        ));
        assert_eq!(compacted_large, large_compressible);
        assert_eq!(
            compacted_large,
            HistoryRaw::from(large_compressible.clone())
        );
        assert_eq!(
            compacted_large.value()["neg_zero"]
                .as_f64()
                .unwrap()
                .to_bits(),
            (-0.0f64).to_bits()
        );
        compacted_large.value_mut()["payload"] = Value::Null;
        assert_ne!(compacted_large, large_compressible);

        let incompressible_payload: String = {
            let mut state = 0x1234_5678_9abc_def0u64;
            (0..540)
                .map(|_| {
                    state = state
                        .wrapping_mul(6364136223846793005)
                        .wrapping_add(1442695040888963407);
                    let mut ch = b'!' + ((state >> 32) % 90) as u8;
                    if ch == b'"' || ch == b'\\' {
                        ch = b'~';
                    }
                    ch as char
                })
                .collect()
        };
        let incompressible = json!({"blob": incompressible_payload});
        let compacted_incompressible = HistoryRaw::compact(incompressible.clone());
        assert!(matches!(
            compacted_incompressible.0.as_deref(),
            Some(RawStorage::Json(_))
        ));
        assert_eq!(compacted_incompressible, incompressible);
    }
}
