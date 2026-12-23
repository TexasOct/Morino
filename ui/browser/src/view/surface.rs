use nsh_core::{element::WebNavigation, prelude::*};
use octarium_domain::workspace::BrowserUrl;
use serde_json::Value;

use super::{CHROMIUM_COMPONENT, ChromiumHost};

#[derive(Clone, Copy)]
pub(super) struct Surface {
    element: ElementRef,
    chromium: bool,
}

impl Surface {
    pub(super) fn new() -> Self {
        let chromium = use_context::<ChromiumHost>().is_some_and(|host| (host.0)());
        Self {
            element: element_ref(),
            chromium,
        }
    }

    pub(super) fn has_dev_tools(self) -> bool {
        self.chromium
    }

    pub(super) async fn available(self) -> bool {
        self.chromium || web_view_available().await
    }

    pub(super) fn load(self, url: &BrowserUrl) {
        if self.chromium {
            self.element
                .command("load", serde_json::json!(url.as_str()));
        } else if let Some(load) = nsh_core::WebLoad::new(url.as_str(), vec![]) {
            self.element.load(load);
        }
    }

    pub(super) fn go_back(self) {
        if self.chromium {
            self.command("back");
        } else {
            self.element.go_back();
        }
    }

    pub(super) fn go_forward(self) {
        if self.chromium {
            self.command("forward");
        } else {
            self.element.go_forward();
        }
    }

    pub(super) fn reload(self) {
        if self.chromium {
            self.command("reload");
        } else {
            self.element.reload();
        }
    }

    pub(super) fn stop_loading(self) {
        if self.chromium {
            self.command("stop");
        } else {
            self.element.stop_loading();
        }
    }

    pub(super) fn dev_tools(self) {
        self.command("devTools");
    }

    fn command(self, name: &str) {
        self.element.command(name, Value::Null);
    }

    pub(super) fn render(
        self,
        source: String,
        covered: impl Fn() -> bool + Copy + 'static,
        unavailable: impl Fn(&str) + 'static,
        error: impl Fn(&str) + 'static,
        navigation: impl Fn(&WebNavigation) + 'static,
        loaded: impl Fn(&WebNavigation) + 'static,
    ) -> AnyElement {
        if self.chromium {
            let native = native(CHROMIUM_COMPONENT)
                .prop("initialUrl", serde_json::json!(source))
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
                            url: event.data["url"].as_str().unwrap_or_default().to_owned(),
                            title: event.data["title"].as_str().unwrap_or_default().to_owned(),
                            loading: event.data["loading"].as_bool() == Some(true),
                            can_go_back: event.data["canGoBack"].as_bool() == Some(true),
                            can_go_forward: event.data["canGoForward"].as_bool() == Some(true),
                        }),
                        "loaded" => {
                            if let Some(url) = event.data.as_str() {
                                loaded(&WebNavigation {
                                    url: url.to_owned(),
                                    ..Default::default()
                                });
                            } else if let Some(url) = event.data["url"].as_str() {
                                loaded(&WebNavigation {
                                    url: url.to_owned(),
                                    title: event.data["title"]
                                        .as_str()
                                        .unwrap_or_default()
                                        .to_owned(),
                                    ..Default::default()
                                });
                            }
                        }
                        _ => {}
                    }
                });
            return octarium_ui_kit::native::present(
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
            );
        }
        web_view(source)
            .flex_1()
            .min_h(px(0.0))
            .min_w(px(0.0))
            .style_when(covered, |style| style.hidden())
            .element_ref(&self.element)
            .on_unavailable(unavailable)
            .on_error(error)
            .on_navigation_state_change(navigation)
            .on_load(loaded)
            .into_element()
    }
}
