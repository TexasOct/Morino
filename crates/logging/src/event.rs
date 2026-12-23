//! Reviewed, bounded event definitions. No API accepts arbitrary payload text.
use std::{
    borrow::Cow,
    fmt::{Display, Formatter},
};

use serde::{Deserialize, Serialize, de::value::StrDeserializer};

use crate::identity::OpaqueRef;

pub const MAX_FIELDS: usize = 24;
pub const MAX_RECORD_BYTES: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all(serialize = "UPPERCASE", deserialize = "lowercase"))]
pub enum Level {
    Error,
    Warn,
    Info,
    Debug,
    Trace,
}

impl Level {
    pub(crate) fn parse(value: &str) -> Option<Option<Self>> {
        if value == "off" {
            return Some(None);
        }
        Self::deserialize(StrDeserializer::<serde::de::value::Error>::new(value))
            .ok()
            .map(Some)
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Error => "ERROR",
            Self::Warn => "WARN",
            Self::Info => "INFO",
            Self::Debug => "DEBUG",
            Self::Trace => "TRACE",
        }
    }
}

/// The only accepted field shapes. Labels enumerate reviewed values in source.
#[derive(Clone, Copy, Debug)]
pub enum FieldKind {
    Unsigned,
    Boolean,
    Label(&'static [&'static str]),
    Version,
    Reference,
    Event,
}

#[derive(Clone, Copy, Debug)]
pub struct FieldSpec {
    pub(crate) name: &'static str,
    pub(crate) kind: FieldKind,
}

impl FieldSpec {
    pub const fn new(name: &'static str, kind: FieldKind) -> Self {
        Self { name, kind }
    }

    pub fn name(&self) -> &'static str {
        self.name
    }
}

/// Owner-local static declarations are the reviewable schema inventory.
/// This is not a security sandbox against malicious instrumentation code.
#[derive(Debug)]
pub struct EventSpec {
    pub(crate) target: &'static str,
    pub(crate) level: Level,
    pub(crate) name: &'static str,
    pub(crate) message: &'static str,
    pub(crate) fields: &'static [FieldSpec],
    pub(crate) advisory: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SchemaError {
    InvalidMetadata,
    TooManyFields,
    InvalidField,
    DuplicateField,
    DuplicateEvent,
    InventoryTooLarge,
}

impl Display for SchemaError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{self:?}")
    }
}
impl std::error::Error for SchemaError {}

impl EventSpec {
    pub const fn new(
        target: &'static str,
        level: Level,
        name: &'static str,
        message: &'static str,
        fields: &'static [FieldSpec],
    ) -> Self {
        Self {
            target,
            level,
            name,
            message,
            fields,
            advisory: false,
        }
    }

    /// Coalesce a recurrent WARN by event and safe context in ten-second windows.
    /// Terminal failures must never opt into this policy.
    pub const fn with_advisory_limit(mut self) -> Self {
        self.advisory = true;
        self
    }

    pub fn validate(&self) -> Result<(), SchemaError> {
        if (self.advisory && self.level != Level::Warn)
            || !valid_identifier(self.target, true)
            || !valid_identifier(self.name, false)
            || self.message.is_empty()
            || self.message.len() > 128
            || !self
                .message
                .bytes()
                .all(|b| b.is_ascii_graphic() || b == b' ')
        {
            return Err(SchemaError::InvalidMetadata);
        }
        if self.fields.len() > MAX_FIELDS {
            return Err(SchemaError::TooManyFields);
        }
        for (ix, field) in self.fields.iter().enumerate() {
            if !valid_identifier(field.name, false) {
                return Err(SchemaError::InvalidField);
            }
            if self.fields[..ix]
                .iter()
                .any(|other| other.name == field.name)
            {
                return Err(SchemaError::DuplicateField);
            }
            if let FieldKind::Label(labels) = field.kind
                && (labels.is_empty()
                    || labels.len() > 64
                    || labels.iter().any(|label| !valid_identifier(label, false)))
            {
                return Err(SchemaError::InvalidField);
            }
        }
        Ok(())
    }

    pub fn name(&self) -> &'static str {
        self.name
    }

    pub fn level(&self) -> Level {
        self.level
    }

    pub fn target(&self) -> &'static str {
        self.target
    }

    pub fn fields(&self) -> &[FieldSpec] {
        self.fields
    }
}

/// Validate an owner-local schema inventory without retaining a global registry.
pub fn validate_inventory(events: &[&EventSpec]) -> Result<(), SchemaError> {
    if events.len() > 1024 {
        return Err(SchemaError::InventoryTooLarge);
    }
    for (ix, event) in events.iter().enumerate() {
        event.validate()?;
        if events[..ix]
            .iter()
            .any(|previous| previous.name == event.name)
        {
            return Err(SchemaError::DuplicateEvent);
        }
    }
    Ok(())
}

pub(crate) fn valid_identifier(value: &str, target: bool) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'.' || (target && b == b':'))
}

/// Validates the bounded version shape permitted in safe fields, not secret content.
pub fn is_valid_version(value: &str) -> bool {
    if value == "unknown" {
        return true;
    }
    let value = value.strip_prefix('v').unwrap_or(value);
    !value.is_empty()
        && value.len() <= 63
        && value.as_bytes()[0].is_ascii_digit()
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-+_".contains(&b))
}

#[derive(Clone, Debug, Serialize)]
#[serde(untagged)]
pub(crate) enum SafeValue {
    Unsigned(u64),
    Boolean(bool),
    Text(Cow<'static, str>),
    Reference(OpaqueRef),
}

/// A bounded builder bound to one schema. Invalid fields are omitted and counted.
pub struct EventFields {
    spec: &'static EventSpec,
    pub(crate) values: Vec<(&'static str, SafeValue)>,
    pub(crate) invalid: u64,
}

impl EventFields {
    pub(crate) fn new(spec: &'static EventSpec) -> Self {
        Self {
            spec,
            values: Vec::with_capacity(MAX_FIELDS),
            invalid: 0,
        }
    }

    fn insert(&mut self, name: &str, value: SafeValue, matches: impl FnOnce(FieldKind) -> bool) {
        let Some(field) = self.spec.fields.iter().find(|field| field.name == name) else {
            self.invalid += 1;
            return;
        };
        if self.values.len() == MAX_FIELDS
            || self.values.iter().any(|(key, _)| *key == name)
            || !matches(field.kind)
        {
            self.invalid += 1;
            return;
        }
        self.values.push((field.name, value));
    }

    pub fn unsigned(&mut self, name: &str, value: u64) -> &mut Self {
        self.insert(name, SafeValue::Unsigned(value), |kind| {
            matches!(kind, FieldKind::Unsigned)
        });
        self
    }

    pub fn boolean(&mut self, name: &str, value: bool) -> &mut Self {
        self.insert(name, SafeValue::Boolean(value), |kind| {
            matches!(kind, FieldKind::Boolean)
        });
        self
    }

    pub fn label(&mut self, name: &str, value: &str) -> &mut Self {
        let label = self.spec.fields.iter().find_map(|field| match field.kind {
            FieldKind::Label(labels) if field.name == name => {
                labels.iter().copied().find(|label| *label == value)
            }
            _ => None,
        });
        if let Some(label) = label {
            self.insert(name, SafeValue::Text(Cow::Borrowed(label)), |kind| {
                matches!(kind, FieldKind::Label(_))
            });
        } else {
            self.invalid += 1;
        }
        self
    }

    pub fn version(&mut self, name: &str, value: &str) -> &mut Self {
        if is_valid_version(value) {
            self.insert(
                name,
                SafeValue::Text(Cow::Owned(value.to_owned())),
                |kind| matches!(kind, FieldKind::Version),
            );
        } else {
            self.invalid += 1;
        }
        self
    }

    pub fn event(&mut self, name: &str, value: &'static EventSpec) -> &mut Self {
        if value.validate().is_ok() {
            self.insert(name, SafeValue::Text(Cow::Borrowed(value.name)), |kind| {
                matches!(kind, FieldKind::Event)
            });
        } else {
            self.invalid += 1;
        }
        self
    }

    pub fn reference(&mut self, name: &str, value: &OpaqueRef) -> &mut Self {
        self.insert(name, SafeValue::Reference(value.clone()), |kind| {
            matches!(kind, FieldKind::Reference)
        });
        self
    }
}

#[cfg(test)]
mod tests {
    use super::{
        EventSpec, FieldKind, FieldSpec, Level, SchemaError, is_valid_version, validate_inventory,
    };

    #[test]
    fn schema_rejects_ambiguous_fields_controls_and_error_suppression() {
        static DUPLICATES: EventSpec = EventSpec::new(
            "octarium::app",
            Level::Info,
            "app.ready",
            "Application ready",
            &[
                FieldSpec::new("count", FieldKind::Unsigned),
                FieldSpec::new("count", FieldKind::Boolean),
            ],
        );
        assert!(DUPLICATES.validate().is_err());
        let injection = EventSpec::new(
            "octarium::app",
            Level::Info,
            "app.ready",
            "Application\nSECRET",
            &[],
        );
        assert!(injection.validate().is_err());
        let error = EventSpec::new(
            "octarium::app",
            Level::Error,
            "app.failed",
            "Application failed",
            &[],
        )
        .with_advisory_limit();
        assert!(error.validate().is_err());
        let event = EventSpec::new(
            "octarium::app",
            Level::Info,
            "app.ready",
            "Application ready",
            &[],
        );
        assert!(validate_inventory(&[&event]).is_ok());
        assert_eq!(
            validate_inventory(&[&event, &event]),
            Err(SchemaError::DuplicateEvent)
        );
    }

    #[test]
    fn shared_version_shape_validation_keeps_existing_grammar_and_bounds() {
        for version in ["unknown", "v22.1.0", "1.4.2", "2.0.0-rc.1+build_2"] {
            assert!(is_valid_version(version));
        }
        for version in [
            "",
            "v",
            "PRIVATE_VERSION",
            "1.2\nPRIVATE",
            "\u{1b}[31m1.2",
            "1/2",
            "1 2",
        ] {
            assert!(!is_valid_version(version));
        }
        assert!(is_valid_version(&format!("1{}", "a".repeat(62))));
        assert!(!is_valid_version(&format!("1{}", "a".repeat(63))));
    }
}
