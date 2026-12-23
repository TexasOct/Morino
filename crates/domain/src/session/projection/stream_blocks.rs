//! Sparse live blocks with immutable, shared versions for snapshot readers.

use std::{collections::BTreeMap, fmt, ops::Index, sync::Arc};

use ropey::Rope;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::session::message::{ContentBlock, MessageBlock};

pub type StreamingBlock = MessageBlock<StreamingText>;

// Avoid allocating a rope node for empty buffers and short tool arguments.
const SMALL_TEXT_LIMIT: usize = 1024;

#[derive(Clone, Debug)]
enum TextStorage {
    Small(String),
    Large(Rope),
}

/// UTF-8 text whose large versions share unchanged rope nodes on append.
#[derive(Clone, Debug)]
pub struct StreamingText(TextStorage);

impl Default for StreamingText {
    fn default() -> Self {
        Self(TextStorage::Small(String::new()))
    }
}

impl StreamingText {
    pub fn len(&self) -> usize {
        match &self.0 {
            TextStorage::Small(text) => text.len(),
            TextStorage::Large(text) => text.len_bytes(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Return only the appended UTF-8 bytes, if the previous text is an exact prefix.
    pub fn suffix_after(&self, previous: &Self) -> Option<String> {
        fn bytes(text: &StreamingText) -> impl Iterator<Item = u8> + '_ {
            let (small, large) = match &text.0 {
                TextStorage::Small(text) => (Some(text.as_str()), None),
                TextStorage::Large(text) => (None, Some(text)),
            };
            small.into_iter().flat_map(str::bytes).chain(
                large
                    .into_iter()
                    .flat_map(|rope| rope.chunks())
                    .flat_map(str::bytes),
            )
        }
        let mut next = bytes(self);
        for byte in bytes(previous) {
            if next.next() != Some(byte) {
                return None;
            }
        }
        String::from_utf8(next.collect()).ok()
    }

    pub(super) fn starts_with(&self, prefix: &str) -> bool {
        match &self.0 {
            TextStorage::Small(text) => text.starts_with(prefix),
            TextStorage::Large(text) => {
                self.len() >= prefix.len()
                    && text
                        .chunks()
                        .flat_map(str::bytes)
                        .take(prefix.len())
                        .eq(prefix.bytes())
            }
        }
    }

    pub(super) fn push_str(&mut self, suffix: &str) {
        match &mut self.0 {
            TextStorage::Small(text) if suffix.len() <= SMALL_TEXT_LIMIT - text.len() => {
                text.push_str(suffix);
            }
            TextStorage::Small(text) => {
                let mut rope = Rope::from_str(text);
                rope.insert(rope.len_chars(), suffix);
                self.0 = TextStorage::Large(rope);
            }
            TextStorage::Large(text) => text.insert(text.len_chars(), suffix),
        }
    }

    fn into_string(self) -> String {
        match self.0 {
            TextStorage::Small(text) => text,
            TextStorage::Large(text) => text.into(),
        }
    }
}

impl From<String> for StreamingText {
    fn from(text: String) -> Self {
        if text.len() <= SMALL_TEXT_LIMIT {
            Self(TextStorage::Small(text))
        } else {
            Self(TextStorage::Large(Rope::from_str(&text)))
        }
    }
}

impl From<&str> for StreamingText {
    fn from(text: &str) -> Self {
        if text.len() <= SMALL_TEXT_LIMIT {
            Self(TextStorage::Small(text.to_owned()))
        } else {
            Self(TextStorage::Large(Rope::from_str(text)))
        }
    }
}

impl fmt::Display for StreamingText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.0 {
            TextStorage::Small(text) => f.write_str(text),
            TextStorage::Large(text) => {
                for chunk in text.chunks() {
                    f.write_str(chunk)?;
                }
                Ok(())
            }
        }
    }
}

impl PartialEq<str> for StreamingText {
    fn eq(&self, other: &str) -> bool {
        match &self.0 {
            TextStorage::Small(text) => text == other,
            TextStorage::Large(text) => text == other,
        }
    }
}

impl PartialEq for StreamingText {
    fn eq(&self, other: &Self) -> bool {
        if self.len() != other.len() {
            return false;
        }
        match (&self.0, &other.0) {
            (TextStorage::Small(text), _) => other.eq(text.as_str()),
            (_, TextStorage::Small(text)) => self.eq(text.as_str()),
            (TextStorage::Large(left), TextStorage::Large(right)) => {
                left.is_instance(right) || left == right
            }
        }
    }
}

impl Serialize for StreamingText {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for StreamingText {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct TextVisitor;

        impl serde::de::Visitor<'_> for TextVisitor {
            type Value = StreamingText;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a string")
            }

            fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<Self::Value, E> {
                Ok(value.into())
            }

            fn visit_string<E: serde::de::Error>(self, value: String) -> Result<Self::Value, E> {
                Ok(value.into())
            }
        }

        deserializer.deserialize_str(TextVisitor)
    }
}

impl StreamingBlock {
    pub fn to_content_block(&self) -> ContentBlock {
        self.clone().map_text(StreamingText::into_string)
    }

    pub fn payload_bytes(&self) -> usize {
        self.payload_bytes_with(StreamingText::len)
    }

    pub fn matches_content(&self, block: &ContentBlock) -> bool {
        match (self, block) {
            (Self::Text(left), ContentBlock::Text(right))
            | (Self::Thinking(left), ContentBlock::Thinking(right)) => left.eq(right.as_str()),
            (
                Self::ToolCall {
                    id,
                    name,
                    arguments,
                    argument_buffer,
                },
                ContentBlock::ToolCall {
                    id: expected_id,
                    name: expected_name,
                    arguments: expected_arguments,
                    argument_buffer: expected_buffer,
                },
            ) => {
                id == expected_id
                    && name == expected_name
                    && arguments == expected_arguments
                    && argument_buffer.eq(expected_buffer.as_str())
            }
            (
                Self::Image { mime_type, data },
                ContentBlock::Image {
                    mime_type: m,
                    data: d,
                },
            ) => mime_type == m && data == d,
            (Self::Unknown(value), ContentBlock::Unknown(expected)) => value == expected,
            _ => false,
        }
    }
}

/// Ordered sparse slots. Cloning a published draft shares the map and every
/// block. Mutating a shared draft copies the index and the touched block.
#[derive(Clone, Debug, Default)]
pub struct StreamingBlocks(Arc<BTreeMap<usize, Arc<StreamingBlock>>>);

impl PartialEq for StreamingBlocks {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || self.0 == other.0
    }
}

impl Serialize for StreamingBlocks {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        crate::numeric_map::serialize(&self.0, serializer)
    }
}

impl<'de> Deserialize<'de> for StreamingBlocks {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        crate::numeric_map::deserialize(deserializer).map(|blocks| Self(Arc::new(blocks)))
    }
}

impl StreamingBlocks {
    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn get(&self, index: &usize) -> Option<&StreamingBlock> {
        self.0.get(index).map(Arc::as_ref)
    }

    pub fn contains_key(&self, index: &usize) -> bool {
        self.0.contains_key(index)
    }

    pub fn keys(&self) -> impl DoubleEndedIterator<Item = &usize> {
        self.0.keys()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&usize, &StreamingBlock)> {
        self.0.iter().map(|(index, block)| (index, block.as_ref()))
    }

    pub fn values(&self) -> impl Iterator<Item = &StreamingBlock> {
        self.0.values().map(Arc::as_ref)
    }

    pub fn insert(&mut self, index: usize, block: ContentBlock) {
        self.insert_streaming(index, block.map_text(Into::into));
    }

    pub fn remove(&mut self, index: &usize) {
        if self.contains_key(index) {
            Arc::make_mut(&mut self.0).remove(index);
        }
    }

    pub(super) fn insert_streaming(&mut self, index: usize, block: StreamingBlock) {
        Arc::make_mut(&mut self.0).insert(index, Arc::new(block));
    }

    pub(super) fn edit_if(
        &mut self,
        index: usize,
        should_edit: impl FnOnce(&StreamingBlock) -> bool,
    ) -> Option<&mut StreamingBlock> {
        if !self.get(&index).is_some_and(should_edit) {
            return None;
        }
        Arc::make_mut(&mut self.0)
            .get_mut(&index)
            .map(Arc::make_mut)
    }
}

impl Extend<(usize, ContentBlock)> for StreamingBlocks {
    fn extend<I: IntoIterator<Item = (usize, ContentBlock)>>(&mut self, iter: I) {
        for (index, block) in iter {
            self.insert(index, block);
        }
    }
}

impl From<BTreeMap<usize, ContentBlock>> for StreamingBlocks {
    fn from(blocks: BTreeMap<usize, ContentBlock>) -> Self {
        blocks.into_iter().collect()
    }
}

impl FromIterator<(usize, ContentBlock)> for StreamingBlocks {
    fn from_iter<I: IntoIterator<Item = (usize, ContentBlock)>>(iter: I) -> Self {
        let mut result = Self::default();
        result.extend(iter);
        result
    }
}

impl FromIterator<(usize, StreamingBlock)> for StreamingBlocks {
    fn from_iter<T: IntoIterator<Item = (usize, StreamingBlock)>>(iter: T) -> Self {
        Self(Arc::new(
            iter.into_iter()
                .map(|(index, block)| (index, Arc::new(block)))
                .collect(),
        ))
    }
}

impl Index<&usize> for StreamingBlocks {
    type Output = StreamingBlock;

    fn index(&self, index: &usize) -> &Self::Output {
        &self.0[index]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{
        message::MessageDelta,
        projection::{ConversationSnapshot, ConversationState, StreamingMessage},
    };

    #[test]
    fn publishing_then_appending_shares_prefix_without_mutating_old_snapshot() {
        let prefix = "前文🙂\n".repeat(4096);
        let suffix = "追加\\\"🙂";
        let mut draft = StreamingMessage::default();
        draft.blocks.insert(3, ContentBlock::Text(prefix.clone()));
        draft
            .blocks
            .insert(9, ContentBlock::Thinking("keep".into()));
        let mut state = ConversationState {
            streaming: Some(draft),
            ..Default::default()
        };
        let published = ConversationSnapshot::from(&state).streaming.unwrap();
        let current = state.streaming.as_mut().unwrap();
        assert!(Arc::ptr_eq(&published.blocks.0, &current.blocks.0));

        current.apply_delta(MessageDelta::ToolArguments {
            index: 3,
            delta: "ignored".into(),
        });
        current.apply_delta(MessageDelta::Text {
            index: 3,
            delta: String::new(),
        });
        assert!(Arc::ptr_eq(&published.blocks.0, &current.blocks.0));

        current.apply_delta(MessageDelta::Text {
            index: 3,
            delta: suffix.into(),
        });
        assert!(Arc::ptr_eq(&published.blocks.0[&9], &current.blocks.0[&9]));
        let StreamingBlock::Text(old) = &published.blocks[&3] else {
            panic!("text slot")
        };
        let StreamingBlock::Text(new) = &current.blocks[&3] else {
            panic!("text slot")
        };
        let (TextStorage::Large(old_rope), TextStorage::Large(new_rope)) = (&old.0, &new.0) else {
            panic!("large text storage")
        };
        assert_eq!(
            old_rope.chunks().next().unwrap().as_ptr(),
            new_rope.chunks().next().unwrap().as_ptr()
        );
        assert!(old.eq(prefix.as_str()));
        assert!(new.eq(format!("{prefix}{suffix}").as_str()));
        assert_eq!(
            current.blocks[&3].payload_bytes(),
            prefix.len() + suffix.len()
        );
    }
}
