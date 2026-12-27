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

/// Returns whether a top-level navigation URL uses an allowed web scheme.
pub fn is_allowed_navigation_scheme(url: &str) -> bool {
    let trimmed = url.trim();
    let Some((scheme, _)) = trimmed.split_once(':') else {
        return false;
    };
    matches!(
        scheme.to_ascii_lowercase().as_str(),
        "http" | "https" | "about" | "blob" | "data"
    )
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
    fn allowed_navigation_schemes_block_local_files_and_javascript() {
        for url in [
            "http://localhost:5173/",
            "https://morino.app",
            "HTTPS://example.com",
            "about:blank",
            "blob:https://example.com/123",
            "data:text/html,<h1>Hi</h1>",
        ] {
            assert!(is_allowed_navigation_scheme(url), "expected allowed: {url}");
        }
        for url in [
            "",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "ftp://example.com/file",
            "not-a-url",
        ] {
            assert!(
                !is_allowed_navigation_scheme(url),
                "expected blocked: {url}"
            );
        }
    }
}
