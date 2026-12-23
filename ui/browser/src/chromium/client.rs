use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::{Arc, Mutex},
};

use cef::*;
use objc2::{MainThreadMarker, MainThreadOnly, rc::Retained};
use objc2_app_kit::{NSAutoresizingMaskOptions, NSView};
use objc2_foundation::NSRect;
use octarium_domain::workspace::BrowserUrl;
use serde_json::{Value, json};

use crate::component;

wrap_app! {
    pub(super) struct PrivateApp {}
    impl App {
        fn on_before_command_line_processing(
            &self, _process_type: Option<&CefString>, command: Option<&mut CommandLine>,
        ) {
            // Keep Chromium Safe Storage away from the macOS login keychain.
            if let Some(command) = command {
                command.append_switch(Some(&CefString::from("use-mock-keychain")));
            }
        }
    }
}

type Events = Arc<Mutex<Vec<(&'static str, Value)>>>;
type Emit = Box<dyn Fn(&str, Value)>;

pub(super) struct Mount {
    view: Retained<NSView>,
    emit: Emit,
    events: Events,
    initial_url: RefCell<Option<String>>,
    id: Cell<Option<i32>>,
    reported_focus: Cell<bool>,
}

pub fn native_host(emit: impl Fn(&str, Value) + 'static) -> Component {
    let mtm = MainThreadMarker::new().expect("CEF mount must be on the main thread");
    let mount = Rc::new(Mount {
        view: NSView::initWithFrame(NSView::alloc(mtm), NSRect::ZERO),
        emit: Box::new(emit),
        events: Events::default(),
        initial_url: RefCell::default(),
        id: Cell::default(),
        reported_focus: Cell::new(false),
    });
    Component(mount)
}

pub struct Component(Rc<Mount>);

impl Component {
    pub fn view(&self) -> Retained<NSView> {
        self.0.view.clone()
    }

    pub fn set_prop(&mut self, name: &str, value: Option<&Value>) {
        if name != component::INITIAL_URL
            || self.0.id.get().is_some()
            || self.0.initial_url.borrow().is_some()
        {
            return;
        }
        if super::available() {
            let url = value.and_then(Value::as_str).unwrap_or("about:blank");
            self.0.initial_url.replace(Some(url.to_owned()));
            super::watch(&self.0);
        } else {
            (self.0.emit)(component::UNAVAILABLE, Value::Null);
        }
    }

    pub fn command(&mut self, name: &str, args: &Value) {
        let Some(browser) = self.0.id.get().and_then(super::browser) else {
            if name == component::LOAD
                && let Some(url) = args.as_str().and_then(BrowserUrl::parse)
            {
                let _ = self
                    .0
                    .initial_url
                    .borrow_mut()
                    .replace(url.as_str().to_owned());
            }
            return;
        };
        match name {
            component::LOAD => {
                if let (Some(url), Some(frame)) = (
                    args.as_str().and_then(BrowserUrl::parse),
                    browser.main_frame(),
                ) {
                    frame.load_url(Some(&CefString::from(url.as_str())));
                }
            }
            component::BACK => browser.go_back(),
            component::FORWARD => browser.go_forward(),
            component::RELOAD => browser.reload(),
            component::STOP => browser.stop_load(),
            component::DEV_TOOLS => {
                if let Some(host) = browser.host() {
                    let mut tools = ChromiumClient::new(Events::default(), false);
                    host.show_dev_tools(None, Some(&mut tools), None, None);
                }
            }
            _ => {}
        }
    }
}

impl Drop for Component {
    fn drop(&mut self) {
        if let Some(id) = self.0.id.take() {
            super::close(id);
        }
    }
}

impl Mount {
    pub(super) fn tick(&self) {
        // The two hosts create the NativeView before attaching it to the app's
        // window. CEF needs a real parent with non-zero bounds for windowed mode.
        if self.view.window().is_some() {
            let bounds = self.view.bounds();
            if bounds.size.width > 0.0 && bounds.size.height > 0.0 {
                let initial = self.initial_url.borrow_mut().take();
                if let Some(url) = initial {
                    self.create(&url, bounds);
                }
            }
        }
        let focused = self
            .view
            .window()
            .and_then(|window| window.firstResponder())
            .is_some_and(|responder| {
                responder
                    .downcast::<NSView>()
                    .ok()
                    .is_some_and(|view| view.isDescendantOf(&self.view))
            });
        if focused && !self.reported_focus.replace(true) {
            (self.emit)("focused", Value::Null);
        } else if !focused {
            self.reported_focus.set(false);
        }
        let events = std::mem::take(&mut *self.events.lock().expect("CEF mount events"));
        for (name, value) in events {
            (self.emit)(name, value);
        }
    }

    fn create(&self, url: &str, bounds: NSRect) {
        let info = WindowInfo {
            bounds: Rect {
                x: 0,
                y: 0,
                width: bounds.size.width as i32,
                height: bounds.size.height as i32,
            },
            parent_view: Retained::as_ptr(&self.view).cast_mut().cast(),
            runtime_style: RuntimeStyle::ALLOY,
            ..Default::default()
        };
        let mut client = ChromiumClient::new(self.events.clone(), true);
        let url = CefString::from(url);
        // Never fall back to the shared context. Each tab owns a fresh
        // off-the-record storage partition, including cookies and origin data.
        let Some(mut context) =
            request_context_create_context(Some(&RequestContextSettings::default()), None)
        else {
            (self.emit)(component::UNAVAILABLE, Value::Null);
            return;
        };
        let browser = browser_host_create_browser_sync(
            Some(&info),
            Some(&mut client),
            Some(&url),
            Some(&BrowserSettings::default()),
            None,
            Some(&mut context),
        );
        let Some(browser) = browser else {
            (self.emit)(component::UNAVAILABLE, Value::Null);
            return;
        };
        self.id.set(Some(browser.identifier()));
        if let Some(host) = browser.host() {
            let view = host.window_handle().cast::<NSView>();
            // SAFETY: the live windowed BrowserHost returns its child NSView.
            if let Some(view) = unsafe { view.as_ref() } {
                view.setAutoresizingMask(
                    NSAutoresizingMaskOptions::ViewWidthSizable
                        | NSAutoresizingMaskOptions::ViewHeightSizable,
                );
            }
        }
        (self.emit)("ready", Value::Null);
    }
}

wrap_client! {
    struct ChromiumClient { events: Events, embedded: bool }
    impl Client {
        fn life_span_handler(&self) -> Option<LifeSpanHandler> {
            Some(Lifespan::new(self.events.clone(), self.embedded))
        }
        fn load_handler(&self) -> Option<LoadHandler> {
            Some(Navigation::new(self.events.clone()))
        }
        fn display_handler(&self) -> Option<DisplayHandler> {
            Some(Display::new(self.events.clone()))
        }
    }
}

thread_local! {
    static CLOSING: RefCell<Vec<Retained<NSView>>> = const { RefCell::new(Vec::new()) };
}

pub(super) fn detach_closed_views() {
    for view in CLOSING.take() {
        view.removeFromSuperview();
    }
}

wrap_life_span_handler! {
    struct Lifespan { events: Events, embedded: bool }
    impl LifeSpanHandler {
        fn on_after_created(&self, browser: Option<&mut Browser>) {
            if let Some(browser) = browser {
                super::created(browser);
            }
        }
        fn do_close(&self, browser: Option<&mut Browser>) -> i32 {
            if !self.embedded {
                return 0;
            }
            // The default Alloy close sends performClose: to the enclosing
            // NSWindow. Only tear down this browser's child after CEF returns.
            if let Some(host) = browser.and_then(|browser| browser.host()) {
                let view = host.window_handle().cast::<NSView>();
                // SAFETY: DoClose runs on the UI thread with a live child view.
                if let Some(view) = unsafe { Retained::retain(view) } {
                    CLOSING.with_borrow_mut(|views| views.push(view));
                }
            }
            self.events.lock().expect("CEF mount events").push((component::CLOSE, Value::Null));
            1
        }
        fn on_before_close(&self, browser: Option<&mut Browser>) {
            if let Some(browser) = browser {
                super::closed(browser);
            }
        }
        fn on_before_popup(
            &self, _browser: Option<&mut Browser>, _frame: Option<&mut Frame>, _popup_id: i32,
            url: Option<&CefString>, _target: Option<&CefString>, _disposition: WindowOpenDisposition,
            _gesture: i32, _features: Option<&PopupFeatures>, _info: Option<&mut WindowInfo>,
            _client: Option<&mut Option<Client>>, _settings: Option<&mut BrowserSettings>,
            _extra: Option<&mut Option<DictionaryValue>>, _javascript: Option<&mut i32>,
        ) -> i32 {
            // Browser windows must have a Dock owner. DevTools has its own hook.
            let url = url.map(|url| CefStringUtf8::from(url).to_string()).unwrap_or_default();
            self.events.lock().expect("CEF mount events").push((component::POPUP, json!(url)));
            1
        }
    }
}

wrap_display_handler! {
    struct Display { events: Events }
    impl DisplayHandler {
        fn on_title_change(&self, _browser: Option<&mut Browser>, title: Option<&CefString>) {
            if let Some(title) = title {
                let title = CefStringUtf8::from(title).to_string();
                if !title.is_empty() {
                    self.events.lock().expect("CEF mount events").push((component::TITLE, json!(title)));
                }
            }
        }
        fn on_address_change(
            &self, browser: Option<&mut Browser>, frame: Option<&mut Frame>, url: Option<&CefString>,
        ) {
            // Full navigations commit on successful load. Same-document changes
            // (e.g. pushState) can arrive without a load-end event.
            if browser.is_some_and(|browser| browser.is_loading() == 0)
                && frame.is_some_and(|frame| frame.is_main() != 0)
                && let Some(url) = url
            {
                let url = CefStringUtf8::from(url).to_string();
                if !url.is_empty() {
                    self.events.lock().expect("CEF mount events").push((component::ADDRESS, json!(url)));
                }
            }
        }
    }
}

wrap_load_handler! {
    struct Navigation { events: Events }
    impl LoadHandler {
        fn on_loading_state_change(
            &self, _browser: Option<&mut Browser>, loading: i32, back: i32, forward: i32,
        ) {
            self.events.lock().expect("CEF mount events").push((component::NAVIGATION, json!({
                "loading": loading != 0, "canGoBack": back != 0, "canGoForward": forward != 0,
            })));
        }
        fn on_load_end(&self, _browser: Option<&mut Browser>, frame: Option<&mut Frame>, status: i32) {
            if let Some(frame) = frame.filter(|frame| frame.is_main() != 0) {
                if (200..400).contains(&status) {
                    self.events.lock().expect("CEF mount events").push((component::LOADED, json!(CefString::from(&frame.url()).to_string())));
                } else if status >= 400 {
                    self.events.lock().expect("CEF mount events").push((component::ERROR, Value::Null));
                }
            }
        }
        fn on_load_error(
            &self, _browser: Option<&mut Browser>, frame: Option<&mut Frame>, code: Errorcode,
            _error: Option<&CefString>, _url: Option<&CefString>,
        ) {
            if code != Errorcode::ABORTED && frame.is_some_and(|frame| frame.is_main() != 0) {
                self.events.lock().expect("CEF mount events").push((component::ERROR, Value::Null));
            }
        }
    }
}
