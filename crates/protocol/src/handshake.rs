//! Handshake envelopes carried on the control lane.
//!
//! The client sends [`Hello`], the server answers [`Ready`] or [`Refuse`]. The
//! exchange is the only place limits and the backend epoch are established, and
//! no operation frame may precede it.
use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

use crate::{
    limits::{Limits, LimitsError, intersect},
    version::{MIN_PROTOCOL_VERSION, PROTOCOL_VERSION, compatible},
    wire_schema::{WireSchemaRange, WireSchemaRefusal},
};

/// A backend epoch wider than a JSON number can carry safely.
///
/// Epochs compare for equality and are never arithmetic on the wire, but they
/// are `u128` locally. They travel as decimal strings so no peer loses precision.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct Epoch(pub u128);

impl fmt::Display for Epoch {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.0)
    }
}

impl Serialize for Epoch {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for Epoch {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;

        impl de::Visitor<'_> for Visitor {
            type Value = Epoch;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a decimal epoch string or unsigned integer")
            }

            fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
                value.parse::<u128>().map(Epoch).map_err(E::custom)
            }

            fn visit_u64<E: de::Error>(self, value: u64) -> Result<Self::Value, E> {
                Ok(Epoch(u128::from(value)))
            }

            fn visit_u128<E: de::Error>(self, value: u128) -> Result<Self::Value, E> {
                Ok(Epoch(value))
            }
        }

        deserializer.deserialize_any(Visitor)
    }
}

/// Who is connecting. Diagnostic only; authority comes from the transport.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ClientIdentity {
    /// Product name, e.g. `morino-desktop`.
    pub name: String,
    /// Product version, for diagnostics.
    pub version: String,
}

/// First frame from the client.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Hello {
    /// Wire version the client speaks.
    pub version: u16,
    /// Lowest payload schema the client can decode.
    pub wire_schema_min: u32,
    /// Highest payload schema the client can decode.
    pub wire_schema_max: u32,
    /// Client identity, for logs.
    pub client: ClientIdentity,
    /// Limits the client is willing to honor.
    pub limits: Limits,
    /// User token read from the daemon's private runtime directory. `None`
    /// only describes a peer that has no credential; the daemon refuses it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential: Option<String>,
}

impl Hello {
    /// Payload-schema range this client offered.
    pub const fn wire_schema(&self) -> WireSchemaRange {
        WireSchemaRange::new(self.wire_schema_min, self.wire_schema_max)
    }

    /// Refuse a version this build cannot speak or limits it cannot honor.
    pub fn check(&self) -> Result<(), Refusal> {
        if !compatible(self.version) {
            return Err(Refusal::version_mismatch(self.version));
        }
        self.wire_schema()
            .validate()
            .map_err(Refusal::invalid_request)?;
        self.limits.validate().map_err(invalid_request)?;
        Ok(())
    }
}

/// Identity of the running backend process.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ServerIdentity {
    /// Stable backend id; distinguishes processes that share a socket path.
    pub backend_id: String,
    /// Changes whenever retained state is rebuilt; caches keyed by it are void.
    pub epoch: Epoch,
    /// Daemon-reported machine name for display only, never a trust or identity key.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub hostname: Option<String>,
    /// Daemon-reported application version for display and mismatch diagnostics.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_version: Option<String>,
}

impl ServerIdentity {
    /// Validate optional display metadata independently of authority checks.
    pub fn check_display_metadata(&self) -> Result<(), Refusal> {
        if let Some(name) = &self.hostname {
            Self::validate_hostname(name)?;
        }
        if let Some(version) = &self.app_version {
            Self::validate_app_version(version)?;
        }
        Ok(())
    }

    /// Shared producer/consumer bound for optional server application version strings.
    pub fn validate_app_version(version: &str) -> Result<(), Refusal> {
        if version.is_empty()
            || version.len() > 64
            || version.trim() != version
            || version.chars().any(char::is_control)
        {
            return Err(Refusal::invalid_request(
                "invalid server app_version metadata",
            ));
        }
        Ok(())
    }

    /// Shared producer/consumer bound; an unavailable name is represented by None.
    pub fn validate_hostname(name: &str) -> Result<(), Refusal> {
        if name.is_empty()
            || name.len() > 255
            || name.trim() != name
            || name.chars().any(char::is_control)
        {
            return Err(Refusal::invalid_request("invalid server hostname metadata"));
        }
        Ok(())
    }
}

/// First frame from the server after accepting [`Hello`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Ready {
    /// Wire version the server speaks.
    pub version: u16,
    /// Lowest payload schema the server can decode.
    pub wire_schema_min: u32,
    /// Highest payload schema the server can decode.
    pub wire_schema_max: u32,
    /// Backend identity and epoch.
    pub server: ServerIdentity,
    /// Limits the server is willing to honor.
    pub limits: Limits,
}

impl Ready {
    /// Payload-schema range this server offered.
    pub const fn wire_schema(&self) -> WireSchemaRange {
        WireSchemaRange::new(self.wire_schema_min, self.wire_schema_max)
    }

    /// Validate the answer and return the limits both peers agreed on.
    pub fn check(&self, client: &Limits) -> Result<Limits, Refusal> {
        if !compatible(self.version) {
            return Err(Refusal::version_mismatch(self.version));
        }
        self.wire_schema()
            .validate()
            .map_err(Refusal::invalid_request)?;
        self.limits.validate().map_err(invalid_request)?;
        self.server.check_display_metadata()?;
        client.validate().map_err(invalid_request)?;
        Ok(intersect(*client, self.limits))
    }

    /// The highest payload schema both peers can decode.
    pub fn negotiate_wire_schema(&self, client: WireSchemaRange) -> Result<u32, Refusal> {
        client
            .negotiated(self.wire_schema())
            .ok_or_else(|| Refusal::wire_schema_mismatch(client, self.wire_schema()))
    }
}

/// Why the server refused the connection before any operation frame.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum RefusalReason {
    /// The peer's version is outside the server's window.
    VersionMismatch {
        /// Lowest version the server accepts.
        supported_min: u16,
        /// Highest version the server accepts.
        supported_max: u16,
        /// Version the client sent.
        received: u16,
    },
    /// The transport credential was missing or wrong.
    Unauthorized,
    /// The backend cannot accept another client right now.
    Busy,
    /// The backend is stopping.
    ShuttingDown,
    /// The handshake itself was malformed or inconsistent.
    InvalidRequest,
}

/// Server refusal with an optional diagnostic message.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Refusal {
    /// Machine-readable cause.
    pub reason: RefusalReason,
    /// Human-readable detail; never parsed by the client.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// Structured payload-schema detail for a range mismatch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wire_schema: Option<WireSchemaRefusal>,
    /// Server application version reported even when refusing a handshake before `Ready`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_app_version: Option<String>,
}

impl Refusal {
    /// Attach the server's application version for mismatch diagnostics.
    pub fn with_server_app_version(mut self, version: impl Into<String>) -> Self {
        let value = version.into();
        if ServerIdentity::validate_app_version(&value).is_ok() {
            self.server_app_version = Some(value);
        }
        self
    }

    /// Refuse a version outside this build's window.
    pub fn version_mismatch(received: u16) -> Self {
        Self {
            reason: RefusalReason::VersionMismatch {
                supported_min: MIN_PROTOCOL_VERSION,
                supported_max: PROTOCOL_VERSION,
                received,
            },
            message: Some(format!(
                "protocol version {received} is outside {MIN_PROTOCOL_VERSION}..={PROTOCOL_VERSION}"
            )),
            wire_schema: None,
            server_app_version: None,
        }
    }

    /// Refuse a handshake that parsed but cannot be honored.
    pub fn invalid_request(error: impl fmt::Display) -> Self {
        Self {
            reason: RefusalReason::InvalidRequest,
            message: Some(error.to_string()),
            wire_schema: None,
            server_app_version: None,
        }
    }

    /// Refuse because the payload-schema ranges do not overlap.
    pub fn wire_schema_mismatch(client: WireSchemaRange, server: WireSchemaRange) -> Self {
        Self {
            reason: RefusalReason::InvalidRequest,
            message: Some(format!(
                "wire schema {}..={} does not overlap {}..={}",
                client.min, client.max, server.min, server.max
            )),
            wire_schema: Some(WireSchemaRefusal::new(server, client)),
            server_app_version: None,
        }
    }

    /// Refuse a missing or rejected transport credential.
    pub fn unauthorized() -> Self {
        Self {
            reason: RefusalReason::Unauthorized,
            message: None,
            wire_schema: None,
            server_app_version: None,
        }
    }

    /// Refuse because the backend cannot take another client.
    pub fn busy() -> Self {
        Self {
            reason: RefusalReason::Busy,
            message: None,
            wire_schema: None,
            server_app_version: None,
        }
    }

    /// Refuse because the backend is stopping.
    pub fn shutting_down() -> Self {
        Self {
            reason: RefusalReason::ShuttingDown,
            message: None,
            wire_schema: None,
            server_app_version: None,
        }
    }
}

fn invalid_request(error: LimitsError) -> Refusal {
    Refusal::invalid_request(error)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn hello(version: u16) -> Hello {
        Hello {
            version,
            wire_schema_min: 8,
            wire_schema_max: 8,
            client: ClientIdentity {
                name: "morino-desktop".to_owned(),
                version: "0.1.0".to_owned(),
            },
            limits: Limits::default(),
            credential: None,
        }
    }

    fn ready(version: u16, limits: Limits) -> Ready {
        Ready {
            version,
            wire_schema_min: 8,
            wire_schema_max: 8,
            server: ServerIdentity {
                backend_id: "local".to_owned(),
                epoch: Epoch(7),
                hostname: None,
                app_version: None,
            },
            limits,
        }
    }

    #[test]
    fn optional_hostname_is_additive_display_metadata() {
        let mut value = serde_json::to_value(ready(PROTOCOL_VERSION, Limits::default())).unwrap();
        assert!(value["server"]["hostname"].is_null());
        let null_host: Ready = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(null_host.server.hostname, None);
        let mut missing = value.clone();
        missing["server"]
            .as_object_mut()
            .unwrap()
            .remove("hostname");
        assert!(serde_json::from_value::<Ready>(missing).is_err());
        value["server"]["hostname"] = json!("工作机");
        value["server"]["future_display_field"] = json!(true);
        let current: Ready = serde_json::from_value(value).unwrap();
        assert_eq!(current.server.hostname.as_deref(), Some("工作机"));
        assert!(current.check(&Limits::default()).is_ok());
        assert_eq!(current.server.backend_id, null_host.server.backend_id);
        assert_eq!(current.server.epoch, null_host.server.epoch);
    }

    #[test]
    fn hostname_is_bounded_complete_utf8_without_controls() {
        for name in [
            "".into(),
            " host".into(),
            "host\n".into(),
            "a".repeat(256),
            "机".repeat(86),
        ] {
            let mut offer = ready(PROTOCOL_VERSION, Limits::default());
            offer.server.hostname = Some(name);
            assert_eq!(
                offer.check(&Limits::default()).unwrap_err().reason,
                RefusalReason::InvalidRequest
            );
        }
        for name in ["a".repeat(255), "机".repeat(85)] {
            let mut offer = ready(PROTOCOL_VERSION, Limits::default());
            offer.server.hostname = Some(name);
            assert!(offer.check(&Limits::default()).is_ok());
        }
    }

    #[test]
    fn current_version_is_accepted() {
        assert_eq!(hello(PROTOCOL_VERSION).check(), Ok(()));
        assert_eq!(
            ready(PROTOCOL_VERSION, Limits::default()).check(&Limits::default()),
            Ok(Limits::default())
        );
    }

    #[test]
    fn future_and_past_versions_are_refused() {
        let refusal = hello(PROTOCOL_VERSION + 1).check().expect_err("future");
        assert_eq!(
            refusal.reason,
            RefusalReason::VersionMismatch {
                supported_min: MIN_PROTOCOL_VERSION,
                supported_max: PROTOCOL_VERSION,
                received: PROTOCOL_VERSION + 1,
            }
        );

        let refusal = ready(0, Limits::default())
            .check(&Limits::default())
            .expect_err("past");
        assert!(matches!(
            refusal.reason,
            RefusalReason::VersionMismatch { received: 0, .. }
        ));
    }

    #[test]
    fn previous_protocol_is_refused_on_both_handshake_sides() {
        let previous = PROTOCOL_VERSION - 1;
        for refusal in [
            hello(previous).check().expect_err("legacy hello"),
            ready(previous, Limits::default())
                .check(&Limits::default())
                .expect_err("legacy ready"),
        ] {
            assert_eq!(
                refusal.reason,
                RefusalReason::VersionMismatch {
                    supported_min: MIN_PROTOCOL_VERSION,
                    supported_max: PROTOCOL_VERSION,
                    received: previous,
                }
            );
        }
    }

    #[test]
    fn invalid_limits_are_refused_as_invalid_request() {
        let mut hello = hello(PROTOCOL_VERSION);
        hello.limits.max_in_flight = 0;
        assert!(matches!(
            hello.check().expect_err("zero limit").reason,
            RefusalReason::InvalidRequest
        ));

        let offer = Limits {
            max_replay_events: 0,
            ..Limits::default()
        };
        assert!(matches!(
            ready(PROTOCOL_VERSION, offer)
                .check(&Limits::default())
                .expect_err("zero limit")
                .reason,
            RefusalReason::InvalidRequest
        ));
    }

    #[test]
    fn ready_returns_the_negotiated_limits() {
        let client = Limits {
            max_in_flight: 4,
            ..Limits::default()
        };
        let server = Limits {
            max_event_backlog: 8,
            ..Limits::default()
        };

        let agreed = ready(PROTOCOL_VERSION, server)
            .check(&client)
            .expect("ready");

        assert_eq!(agreed.max_in_flight, 4);
        assert_eq!(agreed.max_event_backlog, 8);
    }

    #[test]
    fn wire_schema_negotiation_picks_the_highest_common_version() {
        let mut server = ready(PROTOCOL_VERSION, Limits::default());
        server.wire_schema_min = 8;
        server.wire_schema_max = 9;

        assert_eq!(
            server.negotiate_wire_schema(WireSchemaRange::new(8, 8)),
            Ok(8)
        );
        assert_eq!(
            server.negotiate_wire_schema(WireSchemaRange::new(8, 10)),
            Ok(9)
        );

        let refusal = server
            .negotiate_wire_schema(WireSchemaRange::new(10, 10))
            .expect_err("disjoint ranges");
        assert_eq!(
            refusal.wire_schema.expect("structured detail"),
            WireSchemaRefusal::new(WireSchemaRange::new(8, 9), WireSchemaRange::new(10, 10))
        );
    }

    #[test]
    fn inverted_wire_schema_ranges_are_invalid_requests() {
        let mut greeting = hello(PROTOCOL_VERSION);
        greeting.wire_schema_min = 9;
        greeting.wire_schema_max = 8;

        assert!(matches!(
            greeting.check().expect_err("inverted range").reason,
            RefusalReason::InvalidRequest
        ));
    }

    #[test]
    fn epoch_travels_as_a_decimal_string() {
        let epoch = Epoch(u128::MAX);
        let encoded = serde_json::to_string(&epoch).expect("serialize");

        assert_eq!(encoded, "\"340282366920938463463374607431768211455\"");
        assert_eq!(
            serde_json::from_str::<Epoch>(&encoded).expect("string"),
            epoch
        );
        assert_eq!(
            serde_json::from_str::<Epoch>("42").expect("integer"),
            Epoch(42)
        );
    }

    #[test]
    fn refusal_keeps_a_stable_wire_shape() {
        let refusal = Refusal {
            reason: RefusalReason::VersionMismatch {
                supported_min: 1,
                supported_max: 1,
                received: 9,
            },
            message: None,
            wire_schema: None,
            server_app_version: None,
        };

        assert_eq!(
            serde_json::to_value(&refusal).expect("serialize"),
            json!({
                "reason": {
                    "code": "version_mismatch",
                    "supported_min": 1,
                    "supported_max": 1,
                    "received": 9,
                }
            })
        );
        assert_eq!(
            serde_json::from_value::<Refusal>(serde_json::to_value(&refusal).expect("value"))
                .expect("roundtrip"),
            refusal
        );
    }

    #[test]
    fn refusal_constructors_cover_the_transport_causes() {
        assert!(matches!(
            Refusal::unauthorized().reason,
            RefusalReason::Unauthorized
        ));
        assert!(matches!(Refusal::busy().reason, RefusalReason::Busy));
        assert!(matches!(
            Refusal::shutting_down().reason,
            RefusalReason::ShuttingDown
        ));
        assert!(Refusal::invalid_request("bad limits").message.is_some());
    }

    #[test]
    fn app_version_metadata_round_trips_and_validates() {
        let mut offer = ready(PROTOCOL_VERSION, Limits::default());
        offer.server.app_version = Some("0.2.4".to_owned());
        assert!(offer.check(&Limits::default()).is_ok());

        for bad in ["", " 0.2.4", "0.2.4\n", &"1".repeat(65)] {
            let mut invalid = ready(PROTOCOL_VERSION, Limits::default());
            invalid.server.app_version = Some(bad.to_owned());
            assert_eq!(
                invalid.check(&Limits::default()).unwrap_err().reason,
                RefusalReason::InvalidRequest
            );
        }

        let refusal = Refusal::wire_schema_mismatch(
            WireSchemaRange::new(29, 29),
            WireSchemaRange::new(30, 30),
        )
        .with_server_app_version("0.2.4");
        let json = serde_json::to_value(&refusal).unwrap();
        assert_eq!(json["server_app_version"], "0.2.4");
        assert_eq!(serde_json::from_value::<Refusal>(json).unwrap(), refusal);
    }
}
