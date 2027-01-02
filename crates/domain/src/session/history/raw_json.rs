use std::{fmt, sync::Arc};

use serde::de::{self, Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use serde_json::{Value, value::RawValue};

use super::{HistoryRaw, RawStorage};

pub(super) fn deserialize<'de, D: Deserializer<'de>>(input: D) -> Result<HistoryRaw, D::Error> {
    let mut buffered = None;
    let json = Box::<RawValue>::deserialize(RawInput {
        input,
        buffered: &mut buffered,
    })?;
    if let Some(value) = buffered {
        return Ok(HistoryRaw::compact(value));
    }
    if json.get() == "null" {
        return Ok(HistoryRaw(None));
    }
    // RawValue checks JSON syntax, but accepts numbers and nesting beyond the
    // range of Value. Match the legacy decoder before admitting lazy payloads.
    let checked: CheckedJson = serde_json::from_str(json.get()).map_err(de::Error::custom)?;
    if checked.has_serde_marker {
        // Keep Value's existing interpretation of its reserved map key.
        return serde_json::from_str::<Value>(json.get())
            .map(HistoryRaw::from)
            .map_err(de::Error::custom);
    }
    if let Some(storage) = super::deflate_json_str(json.get()) {
        return Ok(HistoryRaw(Some(Arc::new(storage))));
    }
    Ok(HistoryRaw(Some(Arc::new(RawStorage::Json(json)))))
}

/// Preserve RawValue's fast path when the decoder still has the input bytes.
/// Serde's tagged enums may have buffered them as data model values instead.
struct RawInput<'a, D> {
    input: D,
    buffered: &'a mut Option<Value>,
}

impl<'de, D: Deserializer<'de>> Deserializer<'de> for RawInput<'_, D> {
    type Error = D::Error;

    fn deserialize_newtype_struct<V>(
        self,
        name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        self.input.deserialize_newtype_struct(
            name,
            RawVisitor {
                visitor,
                name,
                buffered: self.buffered,
            },
        )
    }

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.input.deserialize_any(visitor)
    }

    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string bytes
        byte_buf option unit unit_struct seq tuple tuple_struct map struct enum identifier ignored_any
    }
}

struct RawVisitor<'a, V> {
    visitor: V,
    name: &'static str,
    buffered: &'a mut Option<Value>,
}

impl<'de, V: Visitor<'de>> Visitor<'de> for RawVisitor<'_, V> {
    type Value = V::Value;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.visitor.expecting(formatter)
    }

    fn visit_map<M: MapAccess<'de>>(self, map: M) -> Result<Self::Value, M::Error> {
        self.visitor.visit_map(map)
    }

    fn visit_newtype_struct<D: Deserializer<'de>>(self, input: D) -> Result<Self::Value, D::Error> {
        *self.buffered = Some(Value::deserialize(input)?);
        // The caller uses the already buffered value above. Supply a null raw
        // value to complete RawValue's newtype handshake without re-encoding it.
        let mut null = serde_json::Deserializer::from_str("null");
        null.deserialize_newtype_struct(self.name, self.visitor)
            .map_err(de::Error::custom)
    }
}

#[derive(Default)]
struct CheckedJson {
    has_serde_marker: bool,
}

impl<'de> Deserialize<'de> for CheckedJson {
    fn deserialize<D: Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        input.deserialize_any(Self::default())
    }
}

impl<'de> Visitor<'de> for CheckedJson {
    type Value = Self;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a JSON value")
    }

    fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self, E> {
        Ok(self)
    }
    fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self, E> {
        Ok(self)
    }
    fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self, E> {
        Ok(self)
    }
    fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self, E> {
        Ok(self)
    }
    fn visit_str<E: de::Error>(self, text: &str) -> Result<Self, E> {
        Ok(Self {
            has_serde_marker: text == "$serde_json::private::RawValue",
        })
    }
    fn visit_unit<E: de::Error>(self) -> Result<Self, E> {
        Ok(self)
    }

    fn visit_seq<S: SeqAccess<'de>>(mut self, mut seq: S) -> Result<Self, S::Error> {
        while let Some(child) = seq.next_element::<Self>()? {
            self.has_serde_marker |= child.has_serde_marker;
        }
        Ok(self)
    }

    fn visit_map<M: MapAccess<'de>>(mut self, mut map: M) -> Result<Self, M::Error> {
        while let Some((key, value)) = map.next_entry::<Self, Self>()? {
            self.has_serde_marker |= key.has_serde_marker || value.has_serde_marker;
        }
        Ok(self)
    }
}
