//! Chromium-backed browser surface: the native component, its commands and events.

use nsh_core::{element::WebNavigation, prelude::*};
use octarium_domain::workspace::BrowserUrl;
use serde_json::{Value, json};

use crate::component;

#[derive(Clone, Copy)]
pub(super) struct Surface {
    element: ElementRef,
    available: bool,
}

impl Surface {
    pub(super) fn new() -> Self {
        #[cfg(all(feature = "chromium", target_os = "macos", target_arch = "aarch64"))]
        let available = crate::chromium::available();
        #[cfg(not(all(feature = "chromium", target_os = "macos", target_arch = "aarch64")))]
        let available = false;
        #[cfg(test)]
        let available = use_context::<super::TestChromiumAvailable>().is_some() || available;
        Self {
            element: element_ref(),
            available,
        }
    }

    pub(super) fn has_dev_tools(self) -> bool {
        self.available
    }

    pub(super) fn available(self) -> bool {
        self.available
    }

    pub(super) fn load(self, url: &BrowserUrl) {
        self.element.command(component::LOAD, json!(url.as_str()));
    }

    pub(super) fn go_back(self) {
        self.command(component::BACK);
    }

    pub(super) fn go_forward(self) {
        self.command(component::FORWARD);
    }

    pub(super) fn reload(self) {
        self.command(component::RELOAD);
    }

    pub(super) fn stop_loading(self) {
        self.command(component::STOP);
    }

    pub(super) fn dev_tools(self) {
        self.command(component::DEV_TOOLS);
    }

    fn command(self, name: &str) {
        self.element.command(name, Value::Null);
    }

    #[allow(clippy::too_many_arguments)] // Keeps the plugin's event bindings explicit.
    pub(super) fn render(
        self,
        source: String,
        covered: impl Fn() -> bool + Copy + 'static,
        unavailable: impl Fn(&str) + 'static,
        error: impl Fn(&str) + 'static,
        navigation: impl Fn(&WebNavigation) + 'static,
        page_changed: impl Fn(&WebNavigation) + 'static,
        close: impl Fn() + 'static,
        popup: impl Fn(Option<BrowserUrl>) + 'static,
    ) -> AnyElement {
        let native = native(component::CHROMIUM_COMPONENT)
            .prop(component::INITIAL_URL, json!(source))
            .flex_1()
            .min_h(px(0.0))
            .min_w(px(0.0))
            .style_when(covered, |style| style.hidden())
            .element_ref(&self.element)
            .on_native_event(move |event: &nsh_core::element::NativeEvent| {
                match event.name.as_ref() {
                    component::UNAVAILABLE => unavailable(""),
                    component::ERROR => error(""),
                    component::NAVIGATION => navigation(&WebNavigation {
                        loading: event.data["loading"].as_bool() == Some(true),
                        can_go_back: event.data["canGoBack"].as_bool() == Some(true),
                        can_go_forward: event.data["canGoForward"].as_bool() == Some(true),
                        ..Default::default()
                    }),
                    component::LOADED | component::ADDRESS => {
                        if let Some(url) = event.data.as_str() {
                            page_changed(&WebNavigation {
                                url: url.to_owned(),
                                ..Default::default()
                            });
                        }
                    }
                    component::TITLE => {
                        if let Some(value) = event.data.as_str() {
                            page_changed(&WebNavigation {
                                title: value.to_owned(),
                                ..Default::default()
                            });
                        }
                    }
                    component::CLOSE => close(),
                    component::POPUP => dispatch_popup(&event.data, &popup),
                    _ => {}
                }
            });
        octarium_ui_kit::native::present(
            native,
            view()
                .flex_1()
                .min_h(px(0.0))
                .min_w(px(0.0))
                .style_when(covered, |style| style.hidden()),
            |native| {
                native
                    .flex_1()
                    .min_h(px(0.0))
                    .min_w(px(0.0))
                    .style_when(covered, |style| style.hidden())
            },
        )
    }
}

fn dispatch_popup(data: &Value, open: impl FnOnce(Option<BrowserUrl>)) {
    match data.as_str() {
        Some("" | "about:blank") => open(None),
        Some(url) => {
            if let Some(target) = BrowserUrl::parse(url) {
                open(Some(target));
            }
        }
        None => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_blank_and_web_popups_open_tabs() {
        let mut opened = Vec::new();
        for data in [
            json!(""),
            json!("about:blank"),
            json!("https://example.com/"),
            json!("file:///tmp/x"),
            json!("javascript:void(0)"),
            Value::Null,
        ] {
            dispatch_popup(&data, |target| opened.push(target));
        }
        assert_eq!(
            opened,
            vec![None, None, BrowserUrl::parse("https://example.com/")]
        );
    }
}
