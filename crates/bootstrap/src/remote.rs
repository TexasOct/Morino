//! Client-side remote daemon profile.
//!
//! A remote profile names the endpoint and the pinned server identity a client
//! expects. It deliberately stores no private key and performs no TLS: the QUIC
//! link and enrollment exchange live in `octarium-quic`, and OS credential
//! storage is a client concern. This type is the stable input those layers share.
use std::{error::Error, fmt};

/// A remote endpoint a client can attempt to reach.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RemoteEndpoint {
    host: String,
    port: u16,
}

impl RemoteEndpoint {
    /// Validate and construct a remote endpoint.
    pub fn new(host: impl Into<String>, port: u16) -> Result<Self, RemoteProfileError> {
        let host = host.into();
        let host = host.trim();
        if host.is_empty() || host.chars().any(char::is_whitespace) {
            return Err(RemoteProfileError::InvalidHost);
        }
        if port == 0 {
            return Err(RemoteProfileError::ZeroPort);
        }
        Ok(Self {
            host: host.to_owned(),
            port,
        })
    }

    /// Host name or IP literal.
    pub fn host(&self) -> &str {
        &self.host
    }

    /// UDP port.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// `host:port`, bracketing an IPv6 literal.
    pub fn authority(&self) -> String {
        if self.host.contains(':') && !self.host.starts_with('[') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }
}

/// SHA-256 of the server SubjectPublicKeyInfo.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ServerPin([u8; 32]);

impl ServerPin {
    /// Wrap raw SPKI bytes.
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// Parse 64 hex characters, with or without the `sha256:` prefix.
    pub fn from_hex(text: &str) -> Result<Self, RemoteProfileError> {
        let hex = text.strip_prefix("sha256:").unwrap_or(text);
        if hex.len() != 64 {
            return Err(RemoteProfileError::InvalidPinLength);
        }
        let mut bytes = [0u8; 32];
        let (pairs, remainder) = hex.as_bytes().as_chunks::<2>();
        if !remainder.is_empty() {
            return Err(RemoteProfileError::InvalidPinLength);
        }
        for (index, pair) in pairs.iter().enumerate() {
            bytes[index] = (hex_nibble(pair[0])? << 4) | hex_nibble(pair[1])?;
        }
        Ok(Self(bytes))
    }

    /// Raw SPKI bytes.
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// Lowercase hex without the `sha256:` prefix.
    pub fn to_hex(self) -> String {
        let mut text = String::with_capacity(64);
        for byte in self.0 {
            use std::fmt::Write as _;
            write!(text, "{byte:02x}").expect("writing to a String cannot fail");
        }
        text
    }
}

impl fmt::Display for ServerPin {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "sha256:{}", self.to_hex())
    }
}

/// The endpoint and pinned identity a remote bootstrap will use.
///
/// Future fields (client identity reference, keychain entry and enrollment
/// state) belong here. They must reference credentials, never store the secret
/// itself.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RemoteProfile {
    endpoint: RemoteEndpoint,
    pin: ServerPin,
}

impl RemoteProfile {
    /// Combine a validated endpoint with the expected server pin.
    pub fn new(endpoint: RemoteEndpoint, pin: ServerPin) -> Self {
        Self { endpoint, pin }
    }

    /// The remote endpoint.
    pub fn endpoint(&self) -> &RemoteEndpoint {
        &self.endpoint
    }

    /// The pinned server identity.
    pub fn pin(&self) -> ServerPin {
        self.pin
    }
}

/// Why a remote profile could not be constructed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RemoteProfileError {
    /// The host was empty or contained whitespace.
    InvalidHost,
    /// The UDP port was zero.
    ZeroPort,
    /// The pin was not exactly 64 hex characters.
    InvalidPinLength,
    /// The pin contained a non-hex character.
    InvalidPinHex,
}

impl fmt::Display for RemoteProfileError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidHost => formatter.write_str("remote host is empty or invalid"),
            Self::ZeroPort => formatter.write_str("remote UDP port must be nonzero"),
            Self::InvalidPinLength => {
                formatter.write_str("server pin must contain exactly 64 hex characters")
            }
            Self::InvalidPinHex => formatter.write_str("server pin contains a non-hex character"),
        }
    }
}

impl Error for RemoteProfileError {}

fn hex_nibble(byte: u8) -> Result<u8, RemoteProfileError> {
    match byte {
        b'0'..=b'9' => Ok(byte - b'0'),
        b'a'..=b'f' => Ok(byte - b'a' + 10),
        b'A'..=b'F' => Ok(byte - b'A' + 10),
        _ => Err(RemoteProfileError::InvalidPinHex),
    }
}

#[cfg(test)]
mod tests {
    use super::{RemoteEndpoint, RemoteProfile, RemoteProfileError, ServerPin};

    #[test]
    fn endpoint_validation_rejects_empty_hosts_and_zero_ports() {
        assert_eq!(
            RemoteEndpoint::new("", 7878).expect_err("empty host"),
            RemoteProfileError::InvalidHost
        );
        assert_eq!(
            RemoteEndpoint::new("host name", 7878).expect_err("whitespace"),
            RemoteProfileError::InvalidHost
        );
        assert_eq!(
            RemoteEndpoint::new("example.test", 0).expect_err("zero port"),
            RemoteProfileError::ZeroPort
        );
    }

    #[test]
    fn endpoint_authority_brackets_ipv6_literals() {
        assert_eq!(
            RemoteEndpoint::new("example.test", 7878)
                .expect("hostname")
                .authority(),
            "example.test:7878"
        );
        assert_eq!(
            RemoteEndpoint::new("::1", 7878).expect("ipv6").authority(),
            "[::1]:7878"
        );
    }

    #[test]
    fn pin_parses_with_and_without_the_sha256_prefix() {
        let plain = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let with_prefix = format!("sha256:{plain}");
        let pin = ServerPin::from_hex(&with_prefix).expect("prefixed pin");
        assert_eq!(pin.to_hex(), plain);
        assert_eq!(pin.to_string(), with_prefix);
        assert_eq!(ServerPin::from_hex(plain).expect("plain pin"), pin);
        assert_eq!(
            ServerPin::from_hex("abc").expect_err("short"),
            RemoteProfileError::InvalidPinLength
        );
        assert_eq!(
            ServerPin::from_hex(&"z".repeat(64)).expect_err("non-hex"),
            RemoteProfileError::InvalidPinHex
        );
    }

    #[test]
    fn profile_keeps_endpoint_and_pin_together() {
        let endpoint = RemoteEndpoint::new("example.test", 7878).expect("endpoint");
        let pin = ServerPin::from_bytes([7u8; 32]);
        let profile = RemoteProfile::new(endpoint.clone(), pin);
        assert_eq!(profile.endpoint(), &endpoint);
        assert_eq!(profile.pin(), pin);
    }
}
