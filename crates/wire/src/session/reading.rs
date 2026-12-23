//! Service-persisted read positions and unread observations.
//!
//! A read position is identified by the exact session, durable source epoch,
//! immutable native session identity and canonical entry ID. Unread `unknown`
//! is not zero, and a read-through key survives incomplete branch evidence.

use octarium_api::{MessageKey, SessionReadState, UnreadCount};
use octarium_domain::SessionId;
use serde::{Deserialize, Serialize};

use crate::{error::WireBackendError, ids::WireSessionKey};

#[derive(Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub struct WireMessageKey {
    pub session: WireSessionKey,
    pub source_epoch: u64,
    pub native_session: String,
    pub entry_id: String,
}

impl WireMessageKey {
    pub fn to_api(&self) -> Result<MessageKey, WireBackendError> {
        if self.native_session.is_empty() {
            return Err(WireBackendError::invalid("native session id is empty"));
        }
        if self.source_epoch == 0 {
            return Err(WireBackendError::invalid("source epoch must be nonzero"));
        }
        if self.entry_id.is_empty() {
            return Err(WireBackendError::invalid("message entry id is empty"));
        }
        if self.entry_id.encode_utf16().count() > octarium_api::MAX_ENTRY_ID_UTF16 {
            return Err(WireBackendError::invalid(format!(
                "message entry id exceeds {} UTF-16 units",
                octarium_api::MAX_ENTRY_ID_UTF16
            )));
        }
        Ok(MessageKey {
            session: self.session.to_api()?,
            source_epoch: self.source_epoch,
            native_session: SessionId::new(self.native_session.clone()),
            entry_id: self.entry_id.clone(),
        })
    }
}

impl From<&MessageKey> for WireMessageKey {
    fn from(value: &MessageKey) -> Self {
        Self {
            session: WireSessionKey::from(&value.session),
            source_epoch: value.source_epoch,
            native_session: value.native_session.0.clone(),
            entry_id: value.entry_id.clone(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireUnreadCount {
    #[default]
    Unknown,
    Count(u32),
    AtLeast(u32),
}

impl From<UnreadCount> for WireUnreadCount {
    fn from(value: UnreadCount) -> Self {
        match value {
            UnreadCount::Unknown => Self::Unknown,
            UnreadCount::Count(count) => Self::Count(count),
            UnreadCount::AtLeast(count) => Self::AtLeast(count),
        }
    }
}

impl From<WireUnreadCount> for UnreadCount {
    fn from(value: WireUnreadCount) -> Self {
        match value {
            WireUnreadCount::Unknown => Self::Unknown,
            WireUnreadCount::Count(count) => Self::Count(count),
            WireUnreadCount::AtLeast(count) => Self::AtLeast(count),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireSessionReadState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_through: Option<WireMessageKey>,
    #[serde(default)]
    pub unread: WireUnreadCount,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest: Option<WireMessageKey>,
}

impl From<&SessionReadState> for WireSessionReadState {
    fn from(value: &SessionReadState) -> Self {
        Self {
            read_through: value.read_through.as_ref().map(WireMessageKey::from),
            unread: value.unread.into(),
            latest: value.latest.as_ref().map(WireMessageKey::from),
        }
    }
}

impl TryFrom<WireSessionReadState> for SessionReadState {
    type Error = WireBackendError;

    fn try_from(value: WireSessionReadState) -> Result<Self, WireBackendError> {
        Ok(Self {
            read_through: value
                .read_through
                .as_ref()
                .map(WireMessageKey::to_api)
                .transpose()?,
            unread: value.unread.into(),
            latest: value
                .latest
                .as_ref()
                .map(WireMessageKey::to_api)
                .transpose()?,
        })
    }
}
