//! Chromium-backed browser surface: the native component, its commands and events.

use nsh_core::{element::WebNavigation, prelude::*};
use octarium_domain::workspace::BrowserUrl;
use serde_json::{Value, json};

use super::{CHROMIUM_COMPONENT, ChromiumHost};

#[derive(Clone, Copy)]
pub(super) struct Surface {
    element: ElementRef,
    available: bool,
}

impl Surface {
    pub(super) fn new() -> Self {
        let available = use_context::<ChromiumHost>().is_some_and(|host| (host.0)());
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
        self.element.command("load", json!(url.as_str()));
    }

    pub(super) fn go_back(self) {
        self.command("back");
    }

    pub(super) fn go_forward(self) {
        self.command("forward");
    }

    pub(super) fn reload(self) {
        self.command("reload");
    }

    pub(super) fn stop_loading(self) {
        self.command("stop");
    }

    pub(super) fn dev_tools(self) {
        self.command("devTools");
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
        popup: impl Fn(&str) + 'static,
    ) -> AnyElement {
        let native = native(CHROMIUM_COMPONENT)
            .prop("initialUrl", json!(source))
            .flex_1()
            .min_h(px(0.0))
            .min_w(px(0.0))
            .style_when(covered, |style| style.hidden())
            .element_ref(&self.element)
            .on_native_event(move |event: &nsh_core::element::NativeEvent| {
                match event.name.as_ref() {
                    "unavailable" => unavailable(""),
                    "error" => error(""),
                    "navigation" => navigation(&WebNavigation {
                        loading: event.data["loading"].as_bool() == Some(true),
                        can_go_back: event.data["canGoBack"].as_bool() == Some(true),
                        can_go_forward: event.data["canGoForward"].as_bool() == Some(true),
                        ..Default::default()
                    }),
                    "loaded" | "address" => {
                        if let Some(url) = event.data.as_str() {
                            page_changed(&WebNavigation {
                                url: url.to_owned(),
                                ..Default::default()
                            });
                        }
                    }
                    "title" => {
                        if let Some(value) = event.data.as_str() {
                            page_changed(&WebNavigation {
                                title: value.to_owned(),
                                ..Default::default()
                            });
                        }
                    }
                    "popup" => popup(event.data.as_str().unwrap_or("")),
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
