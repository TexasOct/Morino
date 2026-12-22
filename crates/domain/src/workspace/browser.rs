//! Identity and address shared by the Dock's browser persistence adapters.
use serde::{Deserialize, Deserializer, Serialize, de};

use super::identity::WorkspaceId;

pub const MAX_SHARED_BROWSER_LINKS: usize = 32;
pub const MAX_SHARED_BROWSER_LINKS_TOTAL: usize = 512;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SharedBrowserLink {
    pub id: BrowserTabId,
    pub url: BrowserUrl,
    pub revision: u64,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq, PartialOrd, Ord, Serialize)]
#[serde(transparent)]
pub struct BrowserTabId(String);

impl BrowserTabId {
    pub fn new() -> Self {
        Self(WorkspaceId::new().as_str().to_owned())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Default for BrowserTabId {
    fn default() -> Self {
        Self::new()
    }
}

impl<'de> Deserialize<'de> for BrowserTabId {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let id = String::deserialize(d)?;
        if id.is_empty()
            || id.len() > 128
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Err(de::Error::custom("invalid browser tab ID"));
        }
        Ok(Self(id))
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq, PartialOrd, Ord, Serialize)]
#[serde(transparent)]
pub struct BrowserUrl(String);

impl BrowserUrl {
    /// Accept only bounded HTTP(S) addresses without embedded credentials.
    pub fn parse(value: &str) -> Option<Self> {
        if value.len() > 4096 || value.chars().any(char::is_control) {
            return None;
        }
        let parsed = url::Url::parse(value).ok()?;
        (matches!(parsed.scheme(), "http" | "https")
            && parsed.has_host()
            && parsed.username().is_empty()
            && parsed.password().is_none()
            && parsed.as_str().len() <= 4096)
            .then(|| Self(parsed.into()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// A shared address cannot carry a query or fragment (often session or access tokens).
    pub fn for_sharing(&self) -> Self {
        let mut url = url::Url::parse(&self.0).expect("validated browser URL");
        url.set_query(None);
        url.set_fragment(None);
        Self(url.into())
    }
}

impl<'de> Deserialize<'de> for BrowserUrl {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Self::parse(&String::deserialize(d)?)
            .ok_or_else(|| de::Error::custom("invalid browser URL"))
    }
}
