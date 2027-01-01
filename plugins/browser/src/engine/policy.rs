//! Platform-neutral WebView engine policy, user-agent formatting, and
//! local dev-server safety rules.

/// Target OS family used to select WebView engine defaults.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TargetPlatform {
    MacOs,
    Ios,
    Android,
    Windows,
    Linux,
    Other,
}

impl TargetPlatform {
    /// Returns the platform for the current compile target.
    pub const fn current() -> Self {
        #[cfg(target_os = "macos")]
        {
            Self::MacOs
        }
        #[cfg(target_os = "ios")]
        {
            Self::Ios
        }
        #[cfg(target_os = "android")]
        {
            Self::Android
        }
        #[cfg(target_os = "windows")]
        {
            Self::Windows
        }
        #[cfg(target_os = "linux")]
        {
            Self::Linux
        }
        #[cfg(not(any(
            target_os = "macos",
            target_os = "ios",
            target_os = "android",
            target_os = "windows",
            target_os = "linux"
        )))]
        {
            Self::Other
        }
    }
}

/// Identifier of the native WebView engine implementation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EngineKind {
    MacOsWkWebView,
    IosWkWebView,
    WindowsWebView2,
    LinuxWebKitGtk,
    Unsupported,
}

impl EngineKind {
    /// Stable lowercase engine identifier exposed to TSX diagnostics.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MacOsWkWebView => "macos-wkwebview",
            Self::IosWkWebView => "ios-wkwebview",
            Self::WindowsWebView2 => "windows-webview2",
            Self::LinuxWebKitGtk => "linux-webkitgtk",
            Self::Unsupported => "unsupported",
        }
    }
}

/// Cross-platform configuration shared by every native WebView backend.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrowserEngineConfig {
    /// Full desktop-compatible User-Agent matching the actual rendering engine.
    pub user_agent: String,
    /// Request desktop layouts even inside narrow split panes.
    pub desktop_mode: bool,
    /// Enable Web Inspector / DevTools (including Release builds for dev servers).
    pub devtools_enabled: bool,
    /// Trust self-signed TLS certificates on loopback dev hosts only.
    pub allow_loopback_insecure_tls: bool,
    /// Use an ephemeral, non-persistent data store per tab by default.
    pub private_storage: bool,
    /// Enable swipe/trackpad back-forward navigation gestures where supported.
    pub back_forward_gestures: bool,
}

impl BrowserEngineConfig {
    /// Builds the recommended dev-server-ready defaults for `platform`.
    pub fn for_platform(platform: TargetPlatform, engine_version: Option<&str>) -> Self {
        Self {
            user_agent: build_desktop_user_agent(platform, engine_version),
            desktop_mode: true,
            devtools_enabled: true,
            allow_loopback_insecure_tls: true,
            private_storage: true,
            back_forward_gestures: true,
        }
    }
}

/// Fallback Safari marketing version used when the host Safari bundle cannot be read.
pub const DEFAULT_SAFARI_VERSION: &str = "18.3";

/// Fallback Edge/WebView2 major version for future Windows backends.
pub const DEFAULT_EDGE_VERSION: &str = "134.0.0.0";

/// Keeps only well-formed dotted numeric version strings (e.g. `"18.3"` or `"134.0.0.0"`).
pub fn sanitize_version(raw: Option<&str>, fallback: &str) -> String {
    let Some(candidate) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return fallback.to_owned();
    };
    let valid_chars = candidate.bytes().all(|b| b.is_ascii_digit() || b == b'.');
    let valid_edges = candidate.as_bytes().first().is_some_and(u8::is_ascii_digit)
        && candidate.as_bytes().last().is_some_and(u8::is_ascii_digit);
    let no_double_dot = !candidate.contains("..");
    if valid_chars && valid_edges && no_double_dot {
        candidate.to_owned()
    } else {
        fallback.to_owned()
    }
}

/// Builds a complete desktop User-Agent matching the real engine of `platform`.
///
/// WebKit platforms (`MacOs`, `Ios`, `Linux`) deliberately advertise Safari
/// rather than Chrome so modern sites do not enable Blink-only APIs while
/// still recognizing an up-to-date desktop browser version.
pub fn build_desktop_user_agent(platform: TargetPlatform, version: Option<&str>) -> String {
    match platform {
        TargetPlatform::MacOs
        | TargetPlatform::Ios
        | TargetPlatform::Android
        | TargetPlatform::Other => {
            let ver = sanitize_version(version, DEFAULT_SAFARI_VERSION);
            format!(
                "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/{ver} Safari/605.1.15"
            )
        }
        TargetPlatform::Windows => {
            let ver = sanitize_version(version, DEFAULT_EDGE_VERSION);
            format!(
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{ver} Safari/537.36 Edg/{ver}"
            )
        }
        TargetPlatform::Linux => {
            let ver = sanitize_version(version, DEFAULT_SAFARI_VERSION);
            format!(
                "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/{ver} Safari/605.1.15"
            )
        }
    }
}

/// Returns whether `host` refers exclusively to the local loopback interface
/// (eligible for self-signed HTTPS dev-server certificates).
pub fn is_loopback_dev_host(host: &str) -> bool {
    let normalized = host.trim().trim_end_matches('.').to_ascii_lowercase();
    if matches!(
        normalized.as_str(),
        "localhost" | "127.0.0.1" | "::1" | "[::1]"
    ) {
        return true;
    }
    normalized
        .strip_suffix(".localhost")
        .is_some_and(|prefix| !prefix.is_empty() && !prefix.ends_with('.'))
}

/// Returns whether a top-level navigation URL uses an accepted browser scheme.
///
/// Web, local `file:` and common external schemes are allowed; executable
/// schemes such as `javascript:` are rejected.
pub fn is_allowed_navigation_scheme(url: &str) -> bool {
    let trimmed = url.trim();
    let Some((scheme, rest)) = trimmed.split_once(':') else {
        return false;
    };
    morino_domain::workspace::is_browser_scheme(scheme) && !rest.is_empty()
}

/// Maximum accepted length of a `data:image/` favicon URI.
pub const MAX_DATA_FAVICON_BYTES: usize = 65_536;

/// Maximum accepted length of an `http(s)://` favicon URL.
pub const MAX_HTTP_FAVICON_BYTES: usize = 2048;

/// Validates a webpage favicon source URL (`http(s)://` or bounded `data:image/`).
pub fn is_valid_favicon_src(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return false;
    }
    if trimmed
        .get(..11)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("data:image/"))
    {
        return trimmed.len() <= MAX_DATA_FAVICON_BYTES;
    }
    if trimmed.len() > MAX_HTTP_FAVICON_BYTES {
        return false;
    }
    let is_http = trimmed
        .get(..7)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("http://"))
        || trimmed
            .get(..8)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("https://"));
    is_http && morino_domain::workspace::BrowserUrl::parse(trimmed).is_some()
}

/// Returns a normalized origin/document key used to detect cross-origin navigation.
///
/// For `http://` and `https://`, returns lowercase `scheme://authority`.
/// For `file://`, returns the path before query or fragment.
pub fn url_origin_key(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower_scheme = trimmed.split_once(':')?.0.to_ascii_lowercase();
    match lower_scheme.as_str() {
        "http" | "https" => {
            let rest = trimmed.split_once("://")?.1;
            let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
            if authority.is_empty() {
                return None;
            }
            Some(format!("{lower_scheme}://{}", authority.to_ascii_lowercase()))
        }
        "file" => {
            let rest = trimmed.split_once("://")?.1;
            let path = rest.split(['?', '#']).next().unwrap_or_default();
            if path.is_empty() {
                return None;
            }
            Some(format!("file://{path}"))
        }
        _ => None,
    }
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3])
            && let Ok(value) = u8::from_str_radix(hex, 16)
        {
            out.push(value);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| input.to_owned())
}

/// Derives a concise tab fallback title from a URL before the page title arrives.
pub fn fallback_title_for_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("about:blank") {
        return None;
    }
    let scheme = trimmed.split_once(':')?.0.to_ascii_lowercase();
    match scheme.as_str() {
        "http" | "https" => {
            let rest = trimmed.split_once("://")?.1;
            let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
            let host_port = authority
                .rsplit_once('@')
                .map_or(authority, |(_, hp)| hp)
                .trim();
            if host_port.is_empty() {
                return None;
            }
            let stripped = host_port
                .get(..4)
                .filter(|prefix| prefix.eq_ignore_ascii_case("www."))
                .and_then(|_| {
                    let tail = &host_port[4..];
                    tail.contains('.').then_some(tail)
                })
                .unwrap_or(host_port);
            Some(stripped.to_owned())
        }
        "file" => {
            let rest = trimmed.split_once("://")?.1;
            let path = rest.split(['?', '#']).next().unwrap_or_default();
            let segment = path
                .rsplit('/')
                .find(|part| !part.is_empty())
                .map(percent_decode)?;
            let trimmed_seg = segment.trim();
            (!trimmed_seg.is_empty()).then(|| trimmed_seg.to_owned())
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_safari_ua_includes_version_and_never_spoofs_chrome() {
        let ua = build_desktop_user_agent(TargetPlatform::MacOs, Some("18.4"));
        assert!(ua.contains("Version/18.4 Safari/605.1.15"));
        assert!(!ua.contains("Chrome/"));

        let fallback = build_desktop_user_agent(TargetPlatform::Ios, Some("invalid-ua/1.0"));
        assert!(fallback.contains(&format!("Version/{DEFAULT_SAFARI_VERSION} Safari/605.1.15")));
        assert!(!fallback.contains("Chrome/"));
    }

    #[test]
    fn windows_and_linux_user_agents_match_their_engines() {
        let win = build_desktop_user_agent(TargetPlatform::Windows, Some("135.0.0.0"));
        assert!(win.contains("Windows NT 10.0"));
        assert!(win.contains("Chrome/135.0.0.0"));
        assert!(win.contains("Edg/135.0.0.0"));

        let linux = build_desktop_user_agent(TargetPlatform::Linux, None);
        assert!(linux.contains("X11; Linux x86_64"));
        assert!(linux.contains(&format!("Version/{DEFAULT_SAFARI_VERSION} Safari/605.1.15")));
        assert!(!linux.contains("Chrome/"));
    }

    #[test]
    fn version_sanitization_rejects_malformed_inputs() {
        assert_eq!(sanitize_version(Some(" 18.2.1 "), "18.3"), "18.2.1");
        assert_eq!(sanitize_version(Some(""), "18.3"), "18.3");
        assert_eq!(sanitize_version(Some(".18.2"), "18.3"), "18.3");
        assert_eq!(sanitize_version(Some("18.2."), "18.3"), "18.3");
        assert_eq!(sanitize_version(Some("18..2"), "18.3"), "18.3");
        assert_eq!(sanitize_version(Some("18.2 beta"), "18.3"), "18.3");
    }

    #[test]
    fn loopback_host_allowlist_accepts_local_dev_and_rejects_spoofs() {
        for host in [
            "localhost",
            "LOCALHOST",
            "localhost.",
            "127.0.0.1",
            "::1",
            "[::1]",
            "app.localhost",
            "sub.app.localhost",
        ] {
            assert!(is_loopback_dev_host(host), "expected loopback: {host}");
        }
        for host in [
            "",
            ".localhost",
            "evil-localhost.com",
            "localhost.evil.com",
            "127.0.0.2.evil.com",
            "192.168.1.10",
            "example.com",
        ] {
            assert!(!is_loopback_dev_host(host), "expected rejected: {host}");
        }
    }

    #[test]
    fn allowed_navigation_schemes_accept_web_local_and_common_schemes_but_block_javascript() {
        for url in [
            "http://localhost:5173/",
            "https://morino.app",
            "HTTPS://example.com",
            "file:///tmp/page.html",
            "FILE:///Users/me/index.html",
            "about:blank",
            "blob:https://example.com/123",
            "data:text/html,<h1>Hi</h1>",
            "mailto:dev@example.com",
            "tel:+15551234567",
            "ftp://example.com/file",
            "ssh://git@example.com/repo.git",
        ] {
            assert!(is_allowed_navigation_scheme(url), "expected allowed: {url}");
        }
        for url in [
            "",
            "javascript:alert(1)",
            "vbscript:msgbox(1)",
            "not-a-url",
            "http:",
        ] {
            assert!(
                !is_allowed_navigation_scheme(url),
                "expected blocked: {url}"
            );
        }
    }

    #[test]
    fn favicon_validation_allows_http_and_bounded_data_images() {
        assert!(is_valid_favicon_src("https://example.com/favicon.png"));
        assert!(is_valid_favicon_src("http://localhost:3000/icon.svg"));
        assert!(is_valid_favicon_src("data:image/png;base64,AA=="));
        assert!(is_valid_favicon_src("DATA:IMAGE/svg+xml,<svg/>"));

        assert!(!is_valid_favicon_src(""));
        assert!(!is_valid_favicon_src("javascript:alert(1)"));
        assert!(!is_valid_favicon_src("file:///tmp/icon.png"));
        assert!(!is_valid_favicon_src("data:text/html,<script></script>"));
        assert!(!is_valid_favicon_src("https://user:pass@example.com/icon.png"));
        assert!(!is_valid_favicon_src(&format!(
            "https://example.com/{}.png",
            "a".repeat(MAX_HTTP_FAVICON_BYTES)
        )));
        assert!(!is_valid_favicon_src(&format!(
            "data:image/png;base64,{}",
            "A".repeat(MAX_DATA_FAVICON_BYTES)
        )));
    }

    #[test]
    fn origin_key_and_fallback_title_extract_expected_values() {
        assert_eq!(
            url_origin_key("HTTPS://Example.COM:8443/docs?a=1#top").as_deref(),
            Some("https://example.com:8443")
        );
        assert_eq!(
            url_origin_key("http://localhost:5173/page").as_deref(),
            Some("http://localhost:5173")
        );
        assert_eq!(
            url_origin_key("file:///tmp/my%20doc.html?v=1#s").as_deref(),
            Some("file:///tmp/my%20doc.html")
        );
        assert_eq!(url_origin_key("about:blank"), None);

        assert_eq!(
            fallback_title_for_url("https://www.example.com/docs").as_deref(),
            Some("example.com")
        );
        assert_eq!(
            fallback_title_for_url("https://www.com/").as_deref(),
            Some("www.com")
        );
        assert_eq!(
            fallback_title_for_url("http://localhost:5173/app").as_deref(),
            Some("localhost:5173")
        );
        assert_eq!(
            fallback_title_for_url("file:///Users/me/My%20Report.html").as_deref(),
            Some("My Report.html")
        );
        assert_eq!(fallback_title_for_url("about:blank"), None);
        assert_eq!(fallback_title_for_url(""), None);
    }
}
