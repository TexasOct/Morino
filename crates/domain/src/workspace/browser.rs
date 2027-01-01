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

/// Navigation schemes accepted in the built-in browser.
///
/// Web addresses and local `file:` pages are first-class. `about`, `blob`,
/// and `data` remain allowed for engine-internal navigation. Common external
/// schemes (`mailto`, `tel`, `ftp`, `ssh`, `git`, `news`) are accepted so a
/// pasted address is not rejected outright; engines may hand them off to the
/// operating system. `javascript:` and other executable schemes are never
/// accepted.
pub const BROWSER_SCHEMES: &[&str] = &[
    "http", "https", "file", "about", "blob", "data", "mailto", "tel", "ftp", "ftps", "ssh",
    "sftp", "git", "news", "irc", "ircs", "sms", "geo", "magnet", "feed", "view-source",
];

/// Returns whether `scheme` (case-insensitive) is an accepted browser address scheme.
pub fn is_browser_scheme(scheme: &str) -> bool {
    BROWSER_SCHEMES
        .iter()
        .any(|allowed| allowed.eq_ignore_ascii_case(scheme))
}

impl BrowserUrl {
    /// Accepts bounded addresses using a supported scheme without embedded credentials.
    ///
    /// Network schemes (`http`, `https`, `ftp`, …) require a host and may not carry
    /// credentials. Local `file:` addresses require an absolute path and carry no host
    /// beyond `localhost`. Opaque schemes (`mailto:`, `tel:`, `data:`, …) require a
    /// non-empty body. `javascript:` and unknown schemes are rejected.
    pub fn parse(value: &str) -> Option<Self> {
        if value.len() > 4096 || value.chars().any(char::is_control) {
            return None;
        }
        let parsed = url::Url::parse(value).ok()?;
        let scheme = parsed.scheme();
        if !is_browser_scheme(scheme) {
            return None;
        }
        let valid = match scheme {
            "http" | "https" | "ftp" | "ftps" => {
                parsed.has_host()
                    && parsed.username().is_empty()
                    && parsed.password().is_none()
            }
            "ssh" | "sftp" | "git" => parsed.has_host() && parsed.password().is_none(),
            "file" => {
                value
                    .get(..7)
                    .is_some_and(|prefix| prefix.eq_ignore_ascii_case("file://"))
                    && (parsed.host_str().is_none()
                        || parsed
                            .host_str()
                            .is_some_and(|host| host.eq_ignore_ascii_case("localhost")))
                    && parsed.path().starts_with('/')
                    && !parsed.path().is_empty()
            }
            _ => parsed.as_str().len() > scheme.len() + 1,
        };
        (valid && parsed.as_str().len() <= 4096).then(|| Self(parsed.into()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Whether this address is a local `file:` document rather than a network page.
    pub fn is_local_file(&self) -> bool {
        self.0.starts_with("file:")
    }

    /// A shared address cannot carry a query or fragment (often session or access tokens).
    pub fn for_sharing(&self) -> Self {
        let mut url = url::Url::parse(&self.0).expect("validated browser URL");
        url.set_query(None);
        url.set_fragment(None);
        Self(url.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_url_accepts_web_local_and_common_schemes() {
        for value in [
            "https://example.com/docs?x=1#top",
            "http://localhost:5173/app",
            "file:///Users/me/index.html",
            "file://localhost/tmp/page.html",
            "FILE:///tmp/page.html",
            "mailto:dev@example.com",
            "tel:+15551234567",
            "ftp://files.example.com/pub/readme.txt",
            "ssh://git@example.com/repo.git",
            "data:text/plain,hello",
            "about:blank",
            "blob:https://example.com/123",
            "view-source:https://example.com/",
        ] {
            assert!(BrowserUrl::parse(value).is_some(), "expected valid: {value}");
        }
    }

    #[test]
    fn browser_url_rejects_unsafe_or_malformed_addresses() {
        for value in [
            "",
            "javascript:alert(1)",
            "vbscript:msgbox(1)",
            "file:relative/path",
            "file://remote-host/share/index.html",
            "https://user:pass@example.com/",
            "https://example.com/with\nnewline",
            "not a url",
            "unknown-scheme:value",
        ] {
            assert!(BrowserUrl::parse(value).is_none(), "expected rejected: {value}");
        }
    }

    #[test]
    fn sharing_strips_query_and_fragment_for_local_files_too() {
        let local = BrowserUrl::parse("file:///tmp/page.html?token=1#frag").unwrap();
        assert!(local.is_local_file());
        assert_eq!(local.for_sharing().as_str(), "file:///tmp/page.html");
    }
}

impl<'de> Deserialize<'de> for BrowserUrl {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Self::parse(&String::deserialize(d)?)
            .ok_or_else(|| de::Error::custom("invalid browser URL"))
    }
}
