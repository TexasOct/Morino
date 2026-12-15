//! Client-local identities. None denotes a backend resource or live OS window.
use serde::{Deserialize, Deserializer, Serialize, de};

use crate::error::{BackendError, ErrorCode};

macro_rules! local_identity {
    ($name:ident) => {
        #[derive(Clone, Debug, Eq, PartialEq, Hash, Serialize)]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            /// Allocate once and persist; reopening must reuse the saved value.
            pub fn generate() -> Result<Self, BackendError> {
                let mut bytes = [0u8; 24];
                getrandom::fill(&mut bytes).map_err(|error| {
                    BackendError::new(ErrorCode::WorkerFailed, format!("local identity: {error}"))
                })?;
                let value = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
                Ok(Self(value))
            }
            pub fn parse(value: impl Into<String>) -> Result<Self, &'static str> {
                let value = value.into();
                if value.len() != 48
                    || !value
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
                {
                    return Err("invalid client-local draft identity");
                }
                Ok(Self(value))
            }
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }
        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                Self::parse(String::deserialize(deserializer)?).map_err(de::Error::custom)
            }
        }
    };
}

local_identity!(ClientWindowId);
local_identity!(WorkspaceDraftId);
local_identity!(WorkspaceProvisioningId);
