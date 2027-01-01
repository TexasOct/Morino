//! macOS `WKWebView` backend implementing the plugin's native view contract.
//!
//! Configured for modern web apps and local dev servers:
//! - Complete desktop Safari User-Agent (dynamically matched to system Safari)
//! - Forced desktop content mode (`WKContentModeDesktop = 2`)
//! - Web Inspector enabled in both Debug and Release builds
//! - Self-signed TLS trust scoped strictly to loopback dev hosts
//! - Real-time KVO sync for SPA `history.pushState` URL/title/nav updates
//! - Ephemeral per-tab `WKWebsiteDataStore` with `clearSiteData` support
//! - Complete `WKUIDelegate` (popups, JS alert/confirm/prompt, file open panel,
//!   loopback media capture)

use std::{
    ffi::{c_char, c_int, c_void},
    ops::Deref,
    sync::OnceLock,
};

use block2::Block;
use morino_plugin_sdk::{
    NativeComponentRegistrar,
    native::{NativeEventSink, NativeViewHandle, NativeViewRegistrar, PluginNativeView},
};
use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, define_class,
    encode::{Encoding, RefEncode},
    msg_send,
    rc::{Allocated, Retained},
    runtime::{AnyClass, AnyObject, Bool, Sel},
    sel,
};
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSAutoresizingMaskOptions, NSOpenPanel, NSTextField, NSView,
};
use objc2_foundation::{
    NSArray, NSDate, NSDictionary, NSKeyValueObservingOptions, NSObject, NSObjectProtocol, NSPoint,
    NSRect, NSSize, NSString, NSURL, NSURLRequest,
};
use serde_json::{Value, json};

use super::policy::{self, BrowserEngineConfig, EngineKind, TargetPlatform};
use crate::component;

const KVO_KEY_PATHS: &[&str] = &["URL", "title", "canGoBack", "canGoForward", "loading"];
const MAX_FAVICON_CANDIDATES: usize = 4;
const FAVICON_QUERY_JS: &str = r#"(() => {
  const MAX_ICONS = 4;
  const MAX_DATA = 65536;
  const out = [];
  const seen = new Set();
  const push = (raw, score) => {
    if (!raw || typeof raw !== 'string') return;
    let resolved = raw.trim();
    if (!resolved) return;
    try {
      resolved = new URL(resolved, document.baseURI).href;
    } catch {
      return;
    }
    const lower = resolved.toLowerCase();
    const isData = lower.startsWith('data:image/');
    if (isData && resolved.length > MAX_DATA) return;
    if (!isData && !lower.startsWith('http://') && !lower.startsWith('https://')) return;
    if (seen.has(resolved)) return;
    seen.add(resolved);
    out.push({ href: resolved, score });
  };
  const links = document.querySelectorAll('link[rel]');
  for (const link of links) {
    const rel = (link.getAttribute('rel') || '').toLowerCase().trim().split(/\s+/);
    const isIcon = rel.includes('icon');
    const isApple = rel.includes('apple-touch-icon') || rel.includes('apple-touch-icon-precomposed');
    if (!isIcon && !isApple) continue;
    const href = link.getAttribute('href');
    if (!href) continue;
    let score = isIcon ? 40 : 25;
    const type = (link.getAttribute('type') || '').toLowerCase();
    if (type.includes('svg') || /\.svg(?:[?#]|$)/i.test(href)) score += 30;
    else if (type.includes('png') || /\.png(?:[?#]|$)/i.test(href)) score += 26;
    else if (type.includes('webp') || /\.webp(?:[?#]|$)/i.test(href)) score += 24;
    else if (type.includes('icon') || /\.ico(?:[?#]|$)/i.test(href)) score += 18;
    const sizes = (link.getAttribute('sizes') || '').toLowerCase().trim();
    if (sizes === 'any') {
      score += 20;
    } else if (sizes) {
      let best = 0;
      for (const token of sizes.split(/\s+/)) {
        const m = token.match(/^(\d+)x(\d+)$/);
        if (!m) continue;
        const n = Math.min(parseInt(m[1], 10), parseInt(m[2], 10));
        if (n >= 32 && n <= 64) best = Math.max(best, 22);
        else if (n > 64 && n <= 128) best = Math.max(best, 16);
        else if (n >= 16 && n < 32) best = Math.max(best, 14);
        else if (n > 128) best = Math.max(best, 8);
      }
      score += best;
    }
    push(href, score);
  }
  out.sort((a, b) => b.score - a.score);
  const icons = out.slice(0, MAX_ICONS).map((item) => item.href);
  if (location.protocol === 'http:' || location.protocol === 'https:') {
    try {
      const fallback = new URL('/favicon.ico', location.origin).href;
      if (!seen.has(fallback) && icons.length < MAX_ICONS) icons.push(fallback);
    } catch {}
  }
  return JSON.stringify({ url: location.href, icons });
})()"#;
const WK_CONTENT_MODE_DESKTOP: isize = 2;
const NS_URL_ERROR_CANCELLED: isize = -999;
const NS_URL_AUTH_USE_CREDENTIAL: isize = 0;
const NS_URL_AUTH_PERFORM_DEFAULT: isize = 1;
const WK_NAV_POLICY_CANCEL: isize = 0;
const WK_NAV_POLICY_ALLOW: isize = 1;
const WK_PERMISSION_PROMPT: isize = 0;
const WK_PERMISSION_GRANT: isize = 1;
const NS_MODAL_RESPONSE_OK: isize = 1;
const RTLD_LAZY: c_int = 1;

unsafe extern "C" {
    fn dlopen(filename: *const c_char, flag: c_int) -> *mut c_void;
}

fn load_webkit() -> bool {
    static LOADED: OnceLock<bool> = OnceLock::new();
    *LOADED.get_or_init(|| {
        // SAFETY: loading the system WebKit framework once by absolute path.
        unsafe {
            let handle = dlopen(
                c"/System/Library/Frameworks/WebKit.framework/WebKit".as_ptr(),
                RTLD_LAZY,
            );
            !handle.is_null() && AnyClass::get(c"WKWebView").is_some()
        }
    })
}

pub(super) fn engine_kind() -> EngineKind {
    EngineKind::MacOsWkWebView
}

pub(super) fn available() -> bool {
    load_webkit()
}

fn detect_system_safari_version() -> Option<String> {
    let path = NSString::from_str("/Applications/Safari.app/Contents/Info.plist");
    // SAFETY: reading a standard system property list dictionary.
    let dict: Option<Retained<NSDictionary<NSString, AnyObject>>> =
        unsafe { msg_send![AnyClass::get(c"NSDictionary")?, dictionaryWithContentsOfFile: &*path] };
    let dict = dict?;
    let key = NSString::from_str("CFBundleShortVersionString");
    let value: Option<Retained<AnyObject>> = unsafe { msg_send![&dict, objectForKey: &*key] };
    let value = value?;
    let ns_string: Retained<NSString> = value.downcast::<NSString>().ok()?;
    Some(ns_string.to_string())
}

pub(super) fn default_config() -> BrowserEngineConfig {
    let version = detect_system_safari_version();
    BrowserEngineConfig::for_platform(TargetPlatform::MacOs, version.as_deref())
}

pub(super) fn register_native_views(registrar: &mut NativeComponentRegistrar<'_>) {
    registrar.register_with::<NativeViewRegistrar>(|views| {
        views.register_view(component::WEBVIEW_COMPONENT, create_native_view);
    });
}

fn create_native_view(emit: NativeEventSink) -> Box<dyn PluginNativeView> {
    Box::new(WebViewComponent::new(emit))
}

struct DelegateIvars {
    emit: NativeEventSink,
    allow_loopback_tls: bool,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = DelegateIvars]
    struct WebViewDelegate;

    unsafe impl NSObjectProtocol for WebViewDelegate {}

    impl WebViewDelegate {
        #[unsafe(method(observeValueForKeyPath:ofObject:change:context:))]
        fn observe_value(
            &self,
            key_path: Option<&NSString>,
            object: Option<&AnyObject>,
            _change: Option<&NSDictionary<NSString, AnyObject>>,
            _context: *mut c_void,
        ) {
            let (Some(key_path), Some(web)) = (key_path, object) else {
                return;
            };
            let key = key_path.to_string();
            match key.as_str() {
                "URL" => {
                    if let Some(url) = current_url_string(web) {
                        (self.ivars().emit)(component::ADDRESS, json!(url));
                    }
                    query_favicons(web, &self.ivars().emit);
                }
                "title" => {
                    let title = current_title_string(web);
                    (self.ivars().emit)(component::TITLE, json!(title));
                }
                "canGoBack" | "canGoForward" | "loading" => {
                    emit_navigation_state(web, &self.ivars().emit);
                }
                _ => {}
            }
        }

        #[unsafe(method(webView:didReceiveAuthenticationChallenge:completionHandler:))]
        fn did_receive_auth_challenge(
            &self,
            _web: &AnyObject,
            challenge: Option<&AnyObject>,
            completion: &Block<dyn Fn(isize, *mut AnyObject)>,
        ) {
            if self.ivars().allow_loopback_tls
                && let Some(challenge) = challenge
                && let Some(credential) = loopback_server_trust_credential(challenge)
            {
                completion.call((
                    NS_URL_AUTH_USE_CREDENTIAL,
                    Retained::as_ptr(&credential).cast_mut(),
                ));
                return;
            }
            completion.call((NS_URL_AUTH_PERFORM_DEFAULT, std::ptr::null_mut()));
        }

        #[unsafe(method(webView:decidePolicyForNavigationAction:decisionHandler:))]
        fn decide_navigation(
            &self,
            _web: &AnyObject,
            action: &AnyObject,
            decision: &Block<dyn Fn(isize)>,
        ) {
            // SAFETY: WKNavigationAction -> request -> URL -> absoluteString.
            let url = unsafe {
                let request: Option<Retained<AnyObject>> = msg_send![action, request];
                request.as_deref().and_then(|req| {
                    let url: Option<Retained<NSURL>> = msg_send![req, URL];
                    url
                })
            };
            let allowed = url
                .as_deref()
                .and_then(|u| u.absoluteString())
                .is_none_or(|s| policy::is_allowed_navigation_scheme(&s.to_string()));
            if allowed
                && let Some(url) = url.as_deref()
                && let Some(scheme) = url.scheme().map(|value| value.to_string().to_ascii_lowercase())
                && !matches!(
                    scheme.as_str(),
                    "http" | "https" | "file" | "about" | "blob" | "data" | "view-source"
                )
            {
                open_external_url(url);
                decision.call((WK_NAV_POLICY_CANCEL,));
                return;
            }
            decision.call((if allowed {
                WK_NAV_POLICY_ALLOW
            } else {
                WK_NAV_POLICY_CANCEL
            },));
        }

        #[unsafe(method(webView:didStartProvisionalNavigation:))]
        fn did_start(&self, web: &AnyObject, _navigation: Option<&AnyObject>) {
            emit_navigation_state(web, &self.ivars().emit);
        }

        #[unsafe(method(webView:didFinishNavigation:))]
        fn did_finish(&self, web: &AnyObject, _navigation: Option<&AnyObject>) {
            emit_navigation_state(web, &self.ivars().emit);
            if let Some(url) = current_url_string(web) {
                (self.ivars().emit)(component::LOADED, json!(url));
            }
            let title = current_title_string(web);
            if !title.is_empty() {
                (self.ivars().emit)(component::TITLE, json!(title));
            }
            query_favicons(web, &self.ivars().emit);
        }

        #[unsafe(method(webView:didFailNavigation:withError:))]
        fn did_fail(&self, web: &AnyObject, _navigation: Option<&AnyObject>, error: &AnyObject) {
            self.emit_navigation_error(web, error);
        }

        #[unsafe(method(webView:didFailProvisionalNavigation:withError:))]
        fn did_fail_provisional(
            &self,
            web: &AnyObject,
            _navigation: Option<&AnyObject>,
            error: &AnyObject,
        ) {
            self.emit_navigation_error(web, error);
        }

        #[unsafe(method(webViewWebContentProcessDidTerminate:))]
        fn content_process_terminated(&self, web: &AnyObject) {
            emit_navigation_state(web, &self.ivars().emit);
            (self.ivars().emit)(
                component::ERROR,
                json!("The web content process terminated."),
            );
        }

        #[unsafe(method(webView:createWebViewWithConfiguration:forNavigationAction:windowFeatures:))]
        fn create_popup(
            &self,
            _web: &AnyObject,
            _configuration: &AnyObject,
            action: &AnyObject,
            _features: &AnyObject,
        ) -> *mut AnyObject {
            // SAFETY: WKNavigationAction -> request -> URL -> absoluteString.
            let url_str = unsafe {
                let request: Option<Retained<AnyObject>> = msg_send![action, request];
                let url: Option<Retained<NSURL>> = request
                    .as_deref()
                    .and_then(|req| msg_send![req, URL]);
                url.and_then(|u| u.absoluteString())
                    .map(|s| s.to_string())
                    .unwrap_or_default()
            };
            (self.ivars().emit)(component::POPUP, json!(url_str));
            std::ptr::null_mut()
        }

        #[unsafe(method(webView:runJavaScriptAlertPanelWithMessage:initiatedByFrame:completionHandler:))]
        fn js_alert(
            &self,
            _web: &AnyObject,
            message: &NSString,
            _frame: &AnyObject,
            completion: &Block<dyn Fn()>,
        ) {
            if let Some(mtm) = MainThreadMarker::new() {
                let alert = NSAlert::new(mtm);
                alert.setMessageText(message);
                alert.addButtonWithTitle(&NSString::from_str("OK"));
                let _ = alert.runModal();
            }
            completion.call(());
        }

        #[unsafe(method(webView:runJavaScriptConfirmPanelWithMessage:initiatedByFrame:completionHandler:))]
        fn js_confirm(
            &self,
            _web: &AnyObject,
            message: &NSString,
            _frame: &AnyObject,
            completion: &Block<dyn Fn(Bool)>,
        ) {
            let confirmed = if let Some(mtm) = MainThreadMarker::new() {
                let alert = NSAlert::new(mtm);
                alert.setMessageText(message);
                alert.addButtonWithTitle(&NSString::from_str("OK"));
                alert.addButtonWithTitle(&NSString::from_str("Cancel"));
                alert.runModal() == NSAlertFirstButtonReturn
            } else {
                false
            };
            completion.call((Bool::new(confirmed),));
        }

        #[unsafe(method(webView:runJavaScriptTextInputPanelWithPrompt:defaultText:initiatedByFrame:completionHandler:))]
        fn js_prompt(
            &self,
            _web: &AnyObject,
            prompt: &NSString,
            default_text: Option<&NSString>,
            _frame: &AnyObject,
            completion: &Block<dyn Fn(*mut NSString)>,
        ) {
            if let Some(mtm) = MainThreadMarker::new() {
                let alert = NSAlert::new(mtm);
                alert.setMessageText(prompt);
                alert.addButtonWithTitle(&NSString::from_str("OK"));
                alert.addButtonWithTitle(&NSString::from_str("Cancel"));
                let input = NSTextField::initWithFrame(
                    NSTextField::alloc(mtm),
                    NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(260.0, 24.0)),
                );
                if let Some(text) = default_text {
                    input.setStringValue(text);
                }
                alert.setAccessoryView(Some(&input));
                if alert.runModal() == NSAlertFirstButtonReturn {
                    let result = input.stringValue();
                    completion.call((Retained::as_ptr(&result).cast_mut(),));
                    return;
                }
            }
            completion.call((std::ptr::null_mut(),));
        }

        #[unsafe(method(webView:runOpenPanelWithParameters:initiatedByFrame:completionHandler:))]
        fn run_open_panel(
            &self,
            _web: &AnyObject,
            parameters: &AnyObject,
            _frame: &AnyObject,
            completion: &Block<dyn Fn(*mut NSArray<NSURL>)>,
        ) {
            let Some(mtm) = MainThreadMarker::new() else {
                completion.call((std::ptr::null_mut(),));
                return;
            };
            // SAFETY: WKOpenPanelParameters documented boolean getters.
            let (multiple, directories): (bool, bool) = unsafe {
                (
                    msg_send![parameters, allowsMultipleSelection],
                    msg_send![parameters, allowsDirectories],
                )
            };
            let panel = NSOpenPanel::openPanel(mtm);
            panel.setAllowsMultipleSelection(multiple);
            panel.setCanChooseDirectories(directories);
            panel.setCanChooseFiles(true);
            if panel.runModal() == NS_MODAL_RESPONSE_OK {
                let urls = panel.URLs();
                completion.call((Retained::as_ptr(&urls).cast_mut(),));
            } else {
                completion.call((std::ptr::null_mut(),));
            }
        }

        #[unsafe(method(webView:requestMediaCapturePermissionForOrigin:initiatedByFrame:type:decisionHandler:))]
        fn media_capture_permission(
            &self,
            _web: &AnyObject,
            origin: &AnyObject,
            _frame: &AnyObject,
            _media_type: isize,
            decision: &Block<dyn Fn(isize)>,
        ) {
            // SAFETY: WKSecurityOrigin documented `host` getter.
            let host: Option<Retained<NSString>> = unsafe { msg_send![origin, host] };
            let policy = if host.is_some_and(|h| policy::is_loopback_dev_host(&h.to_string())) {
                WK_PERMISSION_GRANT
            } else {
                WK_PERMISSION_PROMPT
            };
            decision.call((policy,));
        }
    }
);

impl WebViewDelegate {
    fn new(
        mtm: MainThreadMarker,
        emit: NativeEventSink,
        allow_loopback_tls: bool,
    ) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(DelegateIvars {
            emit,
            allow_loopback_tls,
        });
        // SAFETY: NSObject designated initializer.
        unsafe { msg_send![super(this), init] }
    }

    fn emit_navigation_error(&self, web: &AnyObject, error: &AnyObject) {
        emit_navigation_state(web, &self.ivars().emit);
        // SAFETY: NSError documented code and localizedDescription getters.
        let (code, message): (isize, Retained<NSString>) = unsafe {
            (
                msg_send![error, code],
                msg_send![error, localizedDescription],
            )
        };
        if code == NS_URL_ERROR_CANCELLED {
            return;
        }
        (self.ivars().emit)(component::ERROR, json!(message.to_string()));
    }
}

fn open_external_url(url: &NSURL) {
    // SAFETY: NSWorkspace is the documented AppKit service for handing a URL to
    // the application that handles its scheme.
    unsafe {
        let Some(workspace_cls) = AnyClass::get(c"NSWorkspace") else {
            return;
        };
        let workspace: Option<Retained<AnyObject>> = msg_send![workspace_cls, sharedWorkspace];
        let Some(workspace) = workspace else {
            return;
        };
        let _: Bool = msg_send![&workspace, openURL: url];
    }
}

fn current_url_string(web: &AnyObject) -> Option<String> {
    // SAFETY: WKWebView URL getter.
    let url: Option<Retained<NSURL>> = unsafe { msg_send![web, URL] };
    url.and_then(|u| u.absoluteString())
        .map(|s| s.to_string())
        .filter(|s| !s.is_empty())
}

fn current_title_string(web: &AnyObject) -> String {
    // SAFETY: WKWebView title getter.
    let title: Option<Retained<NSString>> = unsafe { msg_send![web, title] };
    title.map(|t| t.to_string()).unwrap_or_default()
}

fn query_favicons(web: &AnyObject, emit: &NativeEventSink) {
    let script = NSString::from_str(FAVICON_QUERY_JS);
    let emit = emit.clone();
    let completion = block2::RcBlock::new(move |result: *mut AnyObject, error: *mut AnyObject| {
        if !error.is_null() || result.is_null() {
            return;
        }
        // SAFETY: validate the ObjC return object is an NSString before reading it.
        let Some(raw_json) = (|| -> Option<String> {
            unsafe {
                let string_cls = AnyClass::get(c"NSString")?;
                let is_str: Bool = msg_send![&*result, isKindOfClass: string_cls];
                if !is_str.as_bool() {
                    return None;
                }
                Some((&*(result.cast::<NSString>())).to_string())
            }
        })() else {
            return;
        };
        let Ok(parsed) = serde_json::from_str::<Value>(&raw_json) else {
            return;
        };
        let page_url = parsed
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let mut valid = Vec::new();
        if let Some(items) = parsed.get("icons").and_then(Value::as_array) {
            for item in items {
                let Some(src) = item.as_str().map(str::trim) else {
                    continue;
                };
                if policy::is_valid_favicon_src(src) && !valid.iter().any(|existing| existing == src)
                {
                    valid.push(src.to_owned());
                    if valid.len() >= MAX_FAVICON_CANDIDATES {
                        break;
                    }
                }
            }
        }
        emit(
            component::FAVICON,
            json!({
                "url": page_url,
                "icons": valid,
            }),
        );
    });
    // SAFETY: WKWebView evaluateJavaScript:completionHandler: on the main thread.
    unsafe {
        let _: () = msg_send![
            web,
            evaluateJavaScript: &*script,
            completionHandler: &*completion
        ];
    }
}

fn emit_navigation_state(web: &AnyObject, emit: &NativeEventSink) {
    // SAFETY: WKWebView navigation state boolean getters.
    let (loading, can_go_back, can_go_forward): (Bool, Bool, Bool) = unsafe {
        (
            msg_send![web, isLoading],
            msg_send![web, canGoBack],
            msg_send![web, canGoForward],
        )
    };
    emit(
        component::NAVIGATION,
        json!({
            "loading": loading.as_bool(),
            "canGoBack": can_go_back.as_bool(),
            "canGoForward": can_go_forward.as_bool(),
        }),
    );
}

#[repr(C)]
struct SecTrustOpaque {
    _priv: [u8; 0],
}

// SAFETY: `SecTrustRef` is an opaque CoreFoundation pointer encoded in
// Objective-C method signatures as `^{__SecTrust=}`.
unsafe impl RefEncode for SecTrustOpaque {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Encoding::Struct("__SecTrust", &[]));
}

enum ResolvedTarget<'a> {
    Borrowed(&'a AnyObject),
    Retained(Retained<AnyObject>),
}

impl Deref for ResolvedTarget<'_> {
    type Target = AnyObject;

    fn deref(&self) -> &Self::Target {
        match self {
            Self::Borrowed(obj) => obj,
            Self::Retained(obj) => obj,
        }
    }
}

/// Resolve Objective-C message forwarding targets (such as WebKit's
/// `WKNSURLAuthenticationChallenge : WKObject : NSProxy`) before invoking
/// `msg_send!`, which asserts `class_getInstanceMethod` in debug builds.
unsafe fn resolve_message_target(obj: &AnyObject, sel: Sel) -> Option<ResolvedTarget<'_>> {
    let mut owned: Option<Retained<AnyObject>> = None;
    let fwd_sel = sel!(forwardingTargetForSelector:);
    for _ in 0..4 {
        let candidate: &AnyObject = owned.as_deref().unwrap_or(obj);
        if candidate.class().instance_method(sel).is_some() {
            return Some(match owned {
                Some(retained) => ResolvedTarget::Retained(retained),
                None => ResolvedTarget::Borrowed(obj),
            });
        }
        if candidate.class().instance_method(fwd_sel).is_none() {
            return None;
        }
        // SAFETY: checked above that `candidate` directly implements
        // `forwardingTargetForSelector:` with standard ObjC return semantics.
        let next: Option<Retained<AnyObject>> =
            unsafe { msg_send![candidate, forwardingTargetForSelector: sel] };
        let next = next?;
        if std::ptr::eq(Retained::as_ptr(&next), std::ptr::from_ref(candidate)) {
            return None;
        }
        owned = Some(next);
    }
    None
}

fn loopback_server_trust_credential(challenge: &AnyObject) -> Option<Retained<AnyObject>> {
    // SAFETY: Foundation NSURLAuthenticationChallenge / NSURLProtectionSpace /
    // NSURLCredential documented APIs, unwrapping WebKit NSProxy forwarding
    // targets before sending messages.
    unsafe {
        let challenge_target = resolve_message_target(challenge, sel!(protectionSpace))?;
        let space: Option<Retained<AnyObject>> = msg_send![&*challenge_target, protectionSpace];
        let space = space?;

        let method_target = resolve_message_target(&space, sel!(authenticationMethod))?;
        let method: Option<Retained<NSString>> = msg_send![&*method_target, authenticationMethod];
        if method?.to_string() != "NSURLAuthenticationMethodServerTrust" {
            return None;
        }

        let host_target = resolve_message_target(&space, sel!(host))?;
        let host: Option<Retained<NSString>> = msg_send![&*host_target, host];
        if !policy::is_loopback_dev_host(&host?.to_string()) {
            return None;
        }

        let trust_target = resolve_message_target(&space, sel!(serverTrust))?;
        let trust: *mut SecTrustOpaque = msg_send![&*trust_target, serverTrust];
        if trust.is_null() {
            return None;
        }
        let cls = AnyClass::get(c"NSURLCredential")?;
        msg_send![cls, credentialForTrust: trust]
    }
}

fn ns_number_bool(value: bool) -> Option<Retained<AnyObject>> {
    // SAFETY: Foundation NSNumber factory.
    unsafe {
        let cls = AnyClass::get(c"NSNumber")?;
        msg_send![cls, numberWithBool: Bool::new(value)]
    }
}

/// Retained macOS `WKWebView` wrapped in a container `NSView`.
pub struct WebViewComponent {
    container: Retained<NSView>,
    web: Option<Retained<AnyObject>>,
    delegate: Option<Retained<WebViewDelegate>>,
    initial_loaded: bool,
}

impl WebViewComponent {
    fn new(emit: NativeEventSink) -> Self {
        let mtm = MainThreadMarker::new().expect("WKWebView must be created on the main thread");
        let container = NSView::initWithFrame(
            NSView::alloc(mtm),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(0.0, 0.0)),
        );
        if !load_webkit() {
            emit(
                component::UNAVAILABLE,
                json!("WebKit framework is unavailable on this host."),
            );
            return Self {
                container,
                web: None,
                delegate: None,
                initial_loaded: false,
            };
        }

        let config = default_config();
        let delegate = WebViewDelegate::new(mtm, emit.clone(), config.allow_loopback_insecure_tls);
        let web = Self::build_webview(&container, &delegate, &config);
        if web.is_none() {
            emit(
                component::UNAVAILABLE,
                json!("Could not initialize WKWebView."),
            );
        }

        Self {
            container,
            web,
            delegate: Some(delegate),
            initial_loaded: false,
        }
    }

    fn build_webview(
        container: &NSView,
        delegate: &WebViewDelegate,
        cfg: &BrowserEngineConfig,
    ) -> Option<Retained<AnyObject>> {
        // SAFETY: WebKit documented configuration, WKWebView, and KVO APIs.
        unsafe {
            let config_cls = AnyClass::get(c"WKWebViewConfiguration")?;
            let config: Retained<AnyObject> = msg_send![config_cls, new];

            if cfg.private_storage
                && let Some(store_cls) = AnyClass::get(c"WKWebsiteDataStore")
            {
                let store: Retained<AnyObject> = msg_send![store_cls, nonPersistentDataStore];
                let _: () = msg_send![&config, setWebsiteDataStore: &*store];
            }

            let page_prefs: Retained<AnyObject> = msg_send![&config, defaultWebpagePreferences];
            let _: () = msg_send![&page_prefs, setAllowsContentJavaScript: Bool::YES];
            if cfg.desktop_mode {
                let _: () = msg_send![
                    &page_prefs,
                    setPreferredContentMode: WK_CONTENT_MODE_DESKTOP
                ];
            }

            let prefs: Retained<AnyObject> = msg_send![&config, preferences];
            let _: () = msg_send![&prefs, setElementFullscreenEnabled: Bool::YES];
            let _: () = msg_send![&prefs, setJavaScriptCanOpenWindowsAutomatically: Bool::YES];
            if cfg.devtools_enabled
                && let Some(yes) = ns_number_bool(true)
            {
                let _: () = msg_send![
                    &prefs,
                    setValue: &*yes,
                    forKey: &*NSString::from_str("developerExtrasEnabled")
                ];
            }

            let web_cls = AnyClass::get(c"WKWebView")?;
            let alloc: Allocated<AnyObject> = msg_send![web_cls, alloc];
            let web: Retained<AnyObject> = msg_send![
                alloc,
                initWithFrame: container.bounds(),
                configuration: &*config
            ];

            let ua = NSString::from_str(&cfg.user_agent);
            let _: () = msg_send![&web, setCustomUserAgent: &*ua];

            let _: () = msg_send![
                &web,
                setAllowsBackForwardNavigationGestures: Bool::new(cfg.back_forward_gestures)
            ];

            if cfg.devtools_enabled {
                let responds: Bool = msg_send![&web, respondsToSelector: sel!(setInspectable:)];
                if responds.as_bool() {
                    let _: () = msg_send![&web, setInspectable: Bool::YES];
                }
            }

            let _: () = msg_send![&web, setNavigationDelegate: delegate];
            let _: () = msg_send![&web, setUIDelegate: delegate];

            let ns_web: &NSView = &*(Retained::as_ptr(&web).cast::<NSView>());
            ns_web.setAutoresizingMask(
                NSAutoresizingMaskOptions::ViewWidthSizable
                    | NSAutoresizingMaskOptions::ViewHeightSizable,
            );
            ns_web.setFrame(container.bounds());
            container.addSubview(ns_web);

            for key_path in KVO_KEY_PATHS {
                let _: () = msg_send![
                    &web,
                    addObserver: delegate,
                    forKeyPath: &*NSString::from_str(key_path),
                    options: NSKeyValueObservingOptions::New,
                    context: std::ptr::null_mut::<c_void>()
                ];
            }

            Some(web)
        }
    }

    fn load_url(&self, raw: &str) {
        let Some(web) = &self.web else { return };
        let trimmed = raw.trim();
        if trimmed.is_empty() || !policy::is_allowed_navigation_scheme(trimmed) {
            return;
        }
        let ns_str = NSString::from_str(trimmed);
        let Some(url) = NSURL::URLWithString(&ns_str) else {
            return;
        };
        let scheme = url
            .scheme()
            .map(|value| value.to_string().to_ascii_lowercase())
            .unwrap_or_default();
        // WebKit renders web pages and local files itself. External app schemes
        // (mailto, tel, ssh, …) are handed to the operating system instead of
        // being loaded as a blank document.
        if !matches!(
            scheme.as_str(),
            "http" | "https" | "file" | "about" | "blob" | "data" | "view-source"
        ) {
            open_external_url(&url);
            return;
        }
        let request = NSURLRequest::requestWithURL(&url);
        // SAFETY: WKWebView loadRequest: on the main thread.
        unsafe {
            let _: Option<Retained<AnyObject>> = msg_send![web, loadRequest: &*request];
        }
    }

    fn open_devtools(&self) {
        let Some(web) = &self.web else { return };
        // SAFETY: guard private WebKit inspector selector with respondsToSelector:.
        unsafe {
            let has_inspector: Bool = msg_send![web, respondsToSelector: sel!(_inspector)];
            if !has_inspector.as_bool() {
                return;
            }
            let inspector: Option<Retained<AnyObject>> = msg_send![web, _inspector];
            let Some(inspector) = inspector else { return };
            let can_show: Bool = msg_send![&inspector, respondsToSelector: sel!(show)];
            if can_show.as_bool() {
                let _: () = msg_send![&inspector, show];
            }
        }
    }

    fn clear_site_data(&self) {
        let Some(web) = &self.web else { return };
        // SAFETY: WKWebsiteDataStore removeDataOfTypes:modifiedSince:completionHandler:.
        unsafe {
            let config: Retained<AnyObject> = msg_send![web, configuration];
            let store: Retained<AnyObject> = msg_send![&config, websiteDataStore];
            let Some(store_cls) = AnyClass::get(c"WKWebsiteDataStore") else {
                return;
            };
            let types: Retained<AnyObject> = msg_send![store_cls, allWebsiteDataTypes];
            let since = NSDate::distantPast();
            let done = block2::RcBlock::new(|| {});
            let _: () = msg_send![
                &store,
                removeDataOfTypes: &*types,
                modifiedSince: &*since,
                completionHandler: &*done
            ];
        }
    }
}

impl PluginNativeView for WebViewComponent {
    fn native_handle(&self) -> NativeViewHandle {
        NativeViewHandle::new(self.container.clone())
    }

    fn set_prop(&mut self, name: &str, value: Option<&Value>) {
        if name == component::INITIAL_URL
            && !self.initial_loaded
            && let Some(url) = value.and_then(Value::as_str)
            && !url.trim().is_empty()
            && url != "about:blank"
        {
            self.initial_loaded = true;
            self.load_url(url);
        }
    }

    fn command(&mut self, name: &str, args: &Value) {
        let Some(web) = &self.web else { return };
        match name {
            component::LOAD => {
                if let Some(url) = args.as_str() {
                    self.load_url(url);
                }
            }
            component::BACK => {
                let _: Option<Retained<AnyObject>> = unsafe { msg_send![web, goBack] };
            }
            component::FORWARD => {
                let _: Option<Retained<AnyObject>> = unsafe { msg_send![web, goForward] };
            }
            component::RELOAD => {
                let _: Option<Retained<AnyObject>> = unsafe { msg_send![web, reload] };
            }
            component::HARD_RELOAD => {
                let _: Option<Retained<AnyObject>> = unsafe { msg_send![web, reloadFromOrigin] };
            }
            component::STOP => {
                let _: () = unsafe { msg_send![web, stopLoading] };
            }
            component::DEV_TOOLS => self.open_devtools(),
            component::CLEAR_SITE_DATA => self.clear_site_data(),
            _ => {}
        }
    }
}

impl Drop for WebViewComponent {
    fn drop(&mut self) {
        if let Some(web) = self.web.take() {
            // SAFETY: clear delegates and unregister every KVO observer before
            // releasing WKWebView so WebKit never calls into a freed delegate
            // or throws NSInternalInconsistencyException.
            unsafe {
                let nil: *const AnyObject = std::ptr::null();
                let _: () = msg_send![&web, setNavigationDelegate: nil];
                let _: () = msg_send![&web, setUIDelegate: nil];
                if let Some(delegate) = &self.delegate {
                    for key_path in KVO_KEY_PATHS {
                        let _: () = msg_send![
                            &web,
                            removeObserver: &**delegate,
                            forKeyPath: &*NSString::from_str(key_path)
                        ];
                    }
                }
                let ns_web: &NSView = &*(Retained::as_ptr(&web).cast::<NSView>());
                ns_web.removeFromSuperview();
            }
        }
        self.delegate = None;
    }
}

#[cfg(test)]
mod tests {
    use objc2::AnyThread;

    use super::*;

    struct ProxyIvars {
        target: Option<Retained<AnyObject>>,
        loop_self: bool,
    }

    define_class!(
        #[unsafe(super(NSObject))]
        #[ivars = ProxyIvars]
        struct ForwardingChallengeProxy;

        unsafe impl NSObjectProtocol for ForwardingChallengeProxy {}

        impl ForwardingChallengeProxy {
            #[unsafe(method(forwardingTargetForSelector:))]
            fn forwarding_target_for_selector(&self, _sel: Sel) -> *mut AnyObject {
                if self.ivars().loop_self {
                    return std::ptr::from_ref(self).cast::<AnyObject>().cast_mut();
                }
                self.ivars()
                    .target
                    .as_ref()
                    .map_or(std::ptr::null_mut(), |target| {
                        Retained::as_ptr(target).cast_mut()
                    })
            }
        }
    );

    impl ForwardingChallengeProxy {
        fn new(target: Option<Retained<AnyObject>>, loop_self: bool) -> Retained<Self> {
            let this = Self::alloc().set_ivars(ProxyIvars { target, loop_self });
            // SAFETY: NSObject designated initializer.
            unsafe { msg_send![super(this), init] }
        }
    }

    #[test]
    fn webkit_auth_challenge_proxy_and_sec_trust_encodings_verify() {
        assert!(load_webkit(), "WebKit framework should load on macOS");
        let wk_challenge = AnyClass::get(c"WKNSURLAuthenticationChallenge")
            .expect("WKNSURLAuthenticationChallenge class");
        wk_challenge
            .verify_sel::<(Sel,), *mut AnyObject>(sel!(forwardingTargetForSelector:))
            .expect("WKNSURLAuthenticationChallenge forwardingTargetForSelector:");

        let ns_challenge =
            AnyClass::get(c"NSURLAuthenticationChallenge").expect("NSURLAuthenticationChallenge");
        ns_challenge
            .verify_sel::<(), *mut AnyObject>(sel!(protectionSpace))
            .expect("NSURLAuthenticationChallenge protectionSpace");

        let space = AnyClass::get(c"NSURLProtectionSpace").expect("NSURLProtectionSpace");
        space
            .verify_sel::<(), *mut AnyObject>(sel!(authenticationMethod))
            .expect("NSURLProtectionSpace authenticationMethod");
        space
            .verify_sel::<(), *mut AnyObject>(sel!(host))
            .expect("NSURLProtectionSpace host");
        space
            .verify_sel::<(), *mut SecTrustOpaque>(sel!(serverTrust))
            .expect("NSURLProtectionSpace serverTrust");

        let credential_meta = AnyClass::get(c"NSURLCredential")
            .expect("NSURLCredential")
            .metaclass();
        credential_meta
            .verify_sel::<(*mut SecTrustOpaque,), *mut AnyObject>(sel!(credentialForTrust:))
            .expect("NSURLCredential credentialForTrust:");
    }

    #[test]
    fn resolve_message_target_unwraps_forwarding_proxy_and_guards_loops() {
        let inner = NSString::from_str("localhost");
        let inner_obj = Retained::into_super(Retained::into_super(inner));
        let proxy = ForwardingChallengeProxy::new(Some(inner_obj), false);
        let proxy_obj: &AnyObject = &proxy;

        // SAFETY: `NSString` directly implements `length` returning `NSUInteger`.
        unsafe {
            let target = resolve_message_target(proxy_obj, sel!(length))
                .expect("forwarding proxy should resolve NSString target");
            let len: usize = msg_send![&*target, length];
            assert_eq!(len, "localhost".len());

            assert!(
                resolve_message_target(proxy_obj, sel!(nonExistentBrowserTestSelector:)).is_none(),
                "unknown selector must return None"
            );

            let looping = ForwardingChallengeProxy::new(None, true);
            assert!(
                resolve_message_target(&looping, sel!(length)).is_none(),
                "self-forwarding proxy must not recurse infinitely"
            );
        }
    }

    #[test]
    fn webkit_favicon_eval_and_string_check_selectors_verify() {
        assert!(load_webkit(), "WebKit framework should load on macOS");
        let wk_webview = AnyClass::get(c"WKWebView").expect("WKWebView class");
        wk_webview
            .verify_sel::<(&NSString, &Block<dyn Fn(*mut AnyObject, *mut AnyObject)>), ()>(
                sel!(evaluateJavaScript:completionHandler:),
            )
            .expect("WKWebView evaluateJavaScript:completionHandler:");

        let ns_object = AnyClass::get(c"NSObject").expect("NSObject class");
        ns_object
            .verify_sel::<(*const AnyClass,), Bool>(sel!(isKindOfClass:))
            .expect("NSObject isKindOfClass:");
    }
}
